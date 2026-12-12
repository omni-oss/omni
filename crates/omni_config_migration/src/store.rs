//! Multi-file workspace configuration migration store, planner, applier and
//! recovery engine built on `omni_migration` (RFC 0024 §14.5 & RFC 0032).

use std::collections::BTreeMap;
use std::io;
use std::path::{Component, Path};

use omni_migration::{
    AuthorizedStep, BackendSupport, Catalog, CatalogId, ChainBinding,
    Direction, Error as MigrationError, GuardedObservation, MigrationGuard,
    MigrationSession, MigrationStore, MigrationSys, Policy, Revision, Run,
    Stamp, Step, StepCapabilities, StepId, StepOutcome, StoreId, Version,
    build_plan, execute, open_lock,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use system_traits::{
    FsFileLock, FsFileSyncAll, FsMetadata, FsRemoveFile, FsRename, OpenOptions,
};

use crate::catalog::{
    ConfigCatalog, LEGACY_BASELINE_VERSION, WORKSPACE_CONFIG_CHAIN,
};
use crate::error::ConfigMigrationError;
use crate::types::{
    ApplyResult, ApplyStatus, FileApplyOutcome, FilePlanEntry,
    JournalFileEntry, ManualStep, MigrationPlanView, PlanStatus,
    RecoveryJournal, UnsupportedTransform,
};

const WORKSPACE_CONFIG_CANDIDATES: &[&str] = &[
    "workspace.omni.yaml",
    "workspace.omni.yml",
    "workspace.omni.json",
    "workspace.omni.toml",
];

const LOCK_REL_PATH: &str = ".omni/locks/workspace-config-migration.lock";
const JOURNAL_REL_PATH: &str = ".omni/scratch/migrations/journal.json";
const LAST_APPLIED_REL_PATH: &str =
    ".omni/scratch/migrations/last-applied.json";
const MIGRATION_GUIDE: &str =
    "apps/site/content/docs/guides/migrating-workspace-configuration.mdx";

/// Read-only filesystem operations required by `plan_migration`.
/// Enforces at the type level that planning cannot write to disk.
pub trait ConfigMigrationReadSys: system_traits::FsRead + FsMetadata {}

impl<T> ConfigMigrationReadSys for T where T: system_traits::FsRead + FsMetadata {}

/// Filesystem operations required by the workspace configuration migration
/// adapter. Routes all I/O through `system_traits` (no direct `std::fs`).
pub trait ConfigMigrationSys:
    ConfigMigrationReadSys + MigrationSys + FsRename + FsRemoveFile
{
}

impl<T> ConfigMigrationSys for T where
    T: ConfigMigrationReadSys + MigrationSys + FsRename + FsRemoveFile
{
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct LastAppliedRecord {
    plan_digest: String,
    post_revision: u64,
    target_version: u32,
}

#[derive(Debug, Clone)]
struct ObservedSnapshot {
    workspace_file: String,
    version: Version,
    files: BTreeMap<String, Vec<u8>>,
    stamp: Stamp,
}

fn sys_read_digest<S: ConfigMigrationReadSys>(
    sys: &S,
    path: &Path,
) -> Option<String> {
    sys.fs_read(path).ok().map(|bytes| hash_bytes(&bytes))
}

fn hash_bytes(bytes: &[u8]) -> String {
    blake3::hash(bytes).to_hex().to_string()
}

fn store_id_for_root(root: &Path) -> StoreId {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"omni.config_migration.store\0");
    hasher.update(root.to_string_lossy().as_bytes());
    let hash = hasher.finalize();
    let bytes: [u8; 8] = hash.as_bytes()[..8].try_into().expect("8 bytes");
    StoreId(u64::from_le_bytes(bytes))
}

fn revision_for_files(files: &BTreeMap<String, Vec<u8>>) -> Revision {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"omni.config_migration.revision\0");
    for (rel, bytes) in files {
        hasher.update(&(rel.len() as u64).to_le_bytes());
        hasher.update(rel.as_bytes());
        hasher.update(&(bytes.len() as u64).to_le_bytes());
        hasher.update(blake3::hash(bytes).as_bytes());
    }
    let hash = hasher.finalize();
    let bytes: [u8; 8] = hash.as_bytes()[..8].try_into().expect("8 bytes");
    Revision(u64::from_le_bytes(bytes))
}

fn normalize_scoped_path(raw: &str) -> Result<String, ConfigMigrationError> {
    let path = Path::new(raw);
    if path.is_absolute() {
        return Err(ConfigMigrationError::EscapingApplyPath {
            path: raw.to_owned(),
        });
    }
    let mut parts = Vec::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::Normal(seg) => {
                parts.push(seg.to_string_lossy().into_owned());
            }
            Component::ParentDir
            | Component::RootDir
            | Component::Prefix(_) => {
                return Err(ConfigMigrationError::EscapingApplyPath {
                    path: raw.to_owned(),
                });
            }
        }
    }
    if parts.is_empty() {
        return Err(ConfigMigrationError::EscapingApplyPath {
            path: raw.to_owned(),
        });
    }
    Ok(parts.join("/"))
}

fn parse_config_value(
    path: &Path,
    bytes: &[u8],
) -> Result<Value, ConfigMigrationError> {
    let ext = path.extension().unwrap_or_default();
    let format = omni_file_data_serde::ext_to_format(ext).map_err(|error| {
        ConfigMigrationError::InvalidWorkspaceConfig {
            path: path.to_path_buf(),
            message: error.to_string(),
        }
    })?;
    omni_file_data_serde::from_slice::<Value>(bytes, format).map_err(|error| {
        ConfigMigrationError::InvalidWorkspaceConfig {
            path: path.to_path_buf(),
            message: error.to_string(),
        }
    })
}

fn detect_version(
    value: &Value,
    path: &Path,
) -> Result<Version, ConfigMigrationError> {
    let Some(obj) = value.as_object() else {
        return Err(ConfigMigrationError::InvalidWorkspaceConfig {
            path: path.to_path_buf(),
            message: "workspace configuration must be a mapping/object".into(),
        });
    };
    match obj.get("schema_version") {
        None | Some(Value::Null) => Ok(LEGACY_BASELINE_VERSION),
        Some(Value::Number(n)) => {
            let v = n
                .as_u64()
                .and_then(|v| u32::try_from(v).ok())
                .filter(|&v| v > 0);
            match v {
                Some(v) => Ok(Version(v)),
                None => Err(ConfigMigrationError::InvalidWorkspaceConfig {
                    path: path.to_path_buf(),
                    message: format!("invalid `schema_version`: {n}"),
                }),
            }
        }
        Some(other) => Err(ConfigMigrationError::InvalidWorkspaceConfig {
            path: path.to_path_buf(),
            message: format!(
                "`schema_version` must be a positive integer, got {other}"
            ),
        }),
    }
}

fn extract_apply_paths(
    value: &Value,
) -> Result<Vec<String>, ConfigMigrationError> {
    let mut paths = Vec::new();
    let Some(plugins) = value.get("plugins").and_then(Value::as_array) else {
        return Ok(paths);
    };
    for plugin in plugins {
        let Some(apply) = plugin
            .get("modules")
            .and_then(|m| m.get("project_discovery"))
            .and_then(|pd| pd.get("apply"))
            .and_then(Value::as_array)
        else {
            continue;
        };
        for item in apply {
            if let Some(raw) = item.as_str() {
                paths.push(normalize_scoped_path(raw)?);
            }
        }
    }
    paths.sort();
    paths.dedup();
    Ok(paths)
}

fn find_workspace_config<S: ConfigMigrationReadSys>(
    sys: &S,
    root: &Path,
) -> Result<String, ConfigMigrationError> {
    for candidate in WORKSPACE_CONFIG_CANDIDATES {
        let path = root.join(candidate);
        if sys.fs_exists_no_err(&path) {
            return Ok((*candidate).to_owned());
        }
    }
    Err(ConfigMigrationError::WorkspaceConfigNotFound {
        root: root.to_path_buf(),
    })
}

fn read_snapshot_once<S: ConfigMigrationReadSys>(
    sys: &S,
    root: &Path,
) -> Result<ObservedSnapshot, ConfigMigrationError> {
    let ws_rel = find_workspace_config(sys, root)?;
    let ws_abs = root.join(&ws_rel);
    let ws_bytes =
        sys.fs_read(&ws_abs)
            .map_err(|source| ConfigMigrationError::Io {
                path: ws_abs.clone(),
                source,
            })?;
    let ws_value = parse_config_value(&ws_abs, &ws_bytes)?;
    let version = detect_version(&ws_value, &ws_abs)?;
    let apply_paths = extract_apply_paths(&ws_value)?;

    let mut files = BTreeMap::new();
    files.insert(ws_rel.clone(), ws_bytes.into_owned());

    for rel in apply_paths {
        let abs = root.join(&rel);
        let bytes = sys
            .fs_read(&abs)
            .map_err(|source| ConfigMigrationError::Io { path: abs, source })?;
        files.insert(rel, bytes.into_owned());
    }

    let stamp = Stamp {
        store: store_id_for_root(root),
        chain: WORKSPACE_CONFIG_CHAIN,
        revision: revision_for_files(&files),
        version,
    };

    Ok(ObservedSnapshot {
        workspace_file: ws_rel,
        version,
        files,
        stamp,
    })
}

/// Multi-file snapshot rule (RFC 0032): re-read until two consecutive passes
/// yield the same revision.
fn observe_stable_snapshot<S: ConfigMigrationReadSys>(
    sys: &S,
    root: &Path,
) -> Result<ObservedSnapshot, ConfigMigrationError> {
    let mut prev = read_snapshot_once(sys, root)?;
    for _ in 0..4 {
        let next = read_snapshot_once(sys, root)?;
        if next.stamp == prev.stamp && next.files == prev.files {
            return Ok(next);
        }
        prev = next;
    }
    Err(ConfigMigrationError::UnstableSnapshot)
}

fn read_journal<S: ConfigMigrationReadSys>(
    sys: &S,
    root: &Path,
) -> Result<Option<RecoveryJournal>, ConfigMigrationError> {
    let path = root.join(JOURNAL_REL_PATH);
    match sys.fs_read(&path) {
        Ok(bytes) => {
            let journal = serde_json::from_slice(&bytes)?;
            Ok(Some(journal))
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(source) => Err(ConfigMigrationError::Io { path, source }),
    }
}

fn read_last_applied<S: ConfigMigrationReadSys>(
    sys: &S,
    root: &Path,
) -> Result<Option<LastAppliedRecord>, ConfigMigrationError> {
    let path = root.join(LAST_APPLIED_REL_PATH);
    match sys.fs_read(&path) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes).ok()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(source) => Err(ConfigMigrationError::Io { path, source }),
    }
}

fn compute_unified_diff(path: &str, before: &[u8], after: &[u8]) -> String {
    if before == after {
        return String::new();
    }
    let before_str = String::from_utf8_lossy(before);
    let after_str = String::from_utf8_lossy(after);
    let mut out = format!("--- a/{path}\n+++ b/{path}\n");
    for line in before_str.lines() {
        out.push('-');
        out.push_str(line);
        out.push('\n');
    }
    for line in after_str.lines() {
        out.push('+');
        out.push_str(line);
        out.push('\n');
    }
    out
}

fn pinned_git_plugins(value: &Value) -> Vec<Value> {
    let Some(plugins) = value.get("plugins").and_then(Value::as_array) else {
        return Vec::new();
    };
    plugins
        .iter()
        .filter(|entry| {
            entry
                .get("source")
                .and_then(Value::as_str)
                .is_some_and(|s| s == "git")
                || entry.get("rev").is_some()
                || entry.get("tag").is_some()
                || entry.get("lock").is_some()
        })
        .cloned()
        .collect()
}

fn check_pinned_artifact_rewrite(
    ws_rel: &str,
    root: &Path,
    before_bytes: &[u8],
    after_bytes: &[u8],
) -> Option<UnsupportedTransform> {
    let ws_abs = root.join(ws_rel);
    let before_val = parse_config_value(&ws_abs, before_bytes).ok()?;
    let after_val = parse_config_value(&ws_abs, after_bytes).ok()?;
    let before_pins = pinned_git_plugins(&before_val);
    if before_pins.is_empty() {
        return None;
    }
    let after_pins = pinned_git_plugins(&after_val);
    if before_pins != after_pins {
        return Some(UnsupportedTransform {
            path: ws_rel.to_owned(),
            boundary: "pinned third-party plugin artifact or lock identity"
                .into(),
            upgrade_path: "update the plugin source pin explicitly and re-run normal verification".into(),
            guide: MIGRATION_GUIDE.into(),
            partial_automation: None,
        });
    }
    None
}

fn compute_plan_digest(
    stamp: &Stamp,
    binding: ChainBinding,
    direction: Direction,
    target: Version,
    policy: Policy,
    files: &[FilePlanEntry],
) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"omni.config_migration.plan\0");
    hasher.update(&stamp.store.0.to_le_bytes());
    hasher.update(&stamp.revision.0.to_le_bytes());
    hasher.update(&stamp.version.0.to_le_bytes());
    hasher.update(binding.name.as_str().as_bytes());
    hasher.update(&binding.digest);
    hasher.update(&[match direction {
        Direction::Upgrade => 1,
        Direction::Downgrade => 2,
    }]);
    hasher.update(&target.0.to_le_bytes());
    hasher.update(&[
        u8::from(policy.allow_non_atomic),
        u8::from(policy.allow_derivable_loss),
        u8::from(policy.allow_irreversible_loss),
    ]);
    for entry in files {
        hasher.update(entry.path.as_bytes());
        hasher.update(b"\0");
        hasher.update(entry.before_digest.as_bytes());
        hasher.update(b"\0");
        hasher.update(entry.after_digest.as_bytes());
        hasher.update(b"\0");
    }
    hasher.finalize().to_hex().to_string()
}

fn default_policy() -> Policy {
    Policy {
        allow_non_atomic: true,
        allow_derivable_loss: false,
        allow_irreversible_loss: false,
    }
}

/// Write bytes atomically via an exclusive same-directory temp file + rename.
fn write_file_atomic<S: ConfigMigrationSys>(
    sys: &S,
    path: &Path,
    bytes: &[u8],
) -> Result<(), ConfigMigrationError>
where
    <S as system_traits::BaseFsOpen>::File: FsFileSyncAll,
{
    if let Some(parent) = path.parent() {
        sys.fs_create_dir_all(parent).map_err(|source| {
            ConfigMigrationError::Io {
                path: parent.to_path_buf(),
                source,
            }
        })?;
    }
    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "config".to_owned());
    let tmp_path =
        path.with_file_name(format!(".{file_name}.omni-migrate.tmp"));
    let _ = sys.fs_remove_file(&tmp_path);

    let mut opts = OpenOptions::new();
    opts.write = true;
    opts.create_new = true;
    let mut file = sys.fs_open(&tmp_path, &opts).map_err(|source| {
        ConfigMigrationError::Io {
            path: tmp_path.clone(),
            source,
        }
    })?;
    std::io::Write::write_all(&mut file, bytes).map_err(|source| {
        ConfigMigrationError::Io {
            path: tmp_path.clone(),
            source,
        }
    })?;
    file.fs_file_sync_all()
        .map_err(|source| ConfigMigrationError::Io {
            path: tmp_path.clone(),
            source,
        })?;
    drop(file);

    sys.fs_rename(&tmp_path, path).map_err(|source| {
        ConfigMigrationError::Io {
            path: path.to_path_buf(),
            source,
        }
    })?;

    #[cfg(unix)]
    if let Some(parent) = path.parent() {
        let mut dir_opts = OpenOptions::new();
        dir_opts.read = true;
        if let Ok(mut dir) = sys.fs_open(parent, &dir_opts) {
            dir.fs_file_sync_all().map_err(|source| {
                ConfigMigrationError::Io {
                    path: parent.to_path_buf(),
                    source,
                }
            })?;
        }
    }

    Ok(())
}

fn write_journal<S: ConfigMigrationSys>(
    sys: &S,
    root: &Path,
    journal: &RecoveryJournal,
) -> Result<(), ConfigMigrationError>
where
    <S as system_traits::BaseFsOpen>::File: FsFileSyncAll,
{
    let path = root.join(JOURNAL_REL_PATH);
    let bytes = serde_json::to_vec_pretty(journal)?;
    write_file_atomic(sys, &path, &bytes)
}

/// Plan a workspace configuration migration (strictly read-only; never writes).
pub fn plan_migration<S, Step>(
    sys: &S,
    root: &Path,
    catalog: &impl ConfigCatalog<Step>,
    target: Option<Version>,
    policy: Option<Policy>,
) -> Result<MigrationPlanView, ConfigMigrationError>
where
    S: ConfigMigrationReadSys,
    Step: StepId,
{
    let (view, _stamp) =
        plan_migration_with_stamp(sys, root, catalog, target, policy)?;
    Ok(view)
}

/// The single verified observation behind a plan: the stamp the plan binds and
/// the revision each step is planned to read, keyed by the step's `from` version.
struct PlanObservation {
    stamp: Stamp,
    step_revisions: BTreeMap<u32, Revision>,
}

fn plan_migration_with_stamp<S, Step>(
    sys: &S,
    root: &Path,
    catalog: &impl ConfigCatalog<Step>,
    target: Option<Version>,
    policy: Option<Policy>,
) -> Result<(MigrationPlanView, Option<PlanObservation>), ConfigMigrationError>
where
    S: ConfigMigrationReadSys,
    Step: StepId,
{
    let target = target.unwrap_or_else(|| catalog.latest_version());
    let policy = policy.unwrap_or_else(default_policy);

    if let Some(journal) = read_journal(sys, root)? {
        let files = journal
            .files
            .iter()
            .map(|f| FilePlanEntry {
                path: f.path.clone(),
                before_digest: f.before_digest.clone(),
                after_digest: f.after_digest.clone(),
                changed: f.before_digest != f.after_digest,
                diff: String::new(),
            })
            .collect();
        return Ok((
            MigrationPlanView {
                chain: catalog.binding().name.as_str().to_owned(),
                source_version: journal.from_version,
                target_version: journal.to_version,
                status: PlanStatus::RecoveryRequired,
                plan_digest: journal.plan_digest.clone(),
                files,
                choices: Vec::new(),
                unsupported: Vec::new(),
                manual_steps: vec![ManualStep {
                    path: JOURNAL_REL_PATH.into(),
                    description: format!(
                        "Interrupted migration detected; run `omni migrate apply --resume {}` or restore backups from `{}`.",
                        journal.plan_digest, journal.backup_dir
                    ),
                    guide: MIGRATION_GUIDE.into(),
                }],
                pending_recovery_digest: Some(journal.plan_digest),
            },
            None,
        ));
    }

    let snapshot = observe_stable_snapshot(sys, root)?;

    if snapshot.version == target {
        let files: Vec<FilePlanEntry> = snapshot
            .files
            .iter()
            .map(|(path, bytes)| {
                let d = hash_bytes(bytes);
                FilePlanEntry {
                    path: path.clone(),
                    before_digest: d.clone(),
                    after_digest: d,
                    changed: false,
                    diff: String::new(),
                }
            })
            .collect();
        let digest = compute_plan_digest(
            &snapshot.stamp,
            catalog.binding(),
            Direction::Upgrade,
            target,
            policy,
            &files,
        );
        return Ok((
            MigrationPlanView {
                chain: catalog.binding().name.as_str().to_owned(),
                source_version: snapshot.version.0,
                target_version: target.0,
                status: PlanStatus::UpToDate,
                plan_digest: digest,
                files,
                choices: Vec::new(),
                unsupported: Vec::new(),
                manual_steps: Vec::new(),
                pending_recovery_digest: None,
            },
            Some(PlanObservation {
                stamp: snapshot.stamp,
                step_revisions: BTreeMap::new(),
            }),
        ));
    }

    let direction = if target.0 >= snapshot.version.0 {
        Direction::Upgrade
    } else {
        Direction::Downgrade
    };
    let plan = build_plan(
        catalog.chain(),
        catalog,
        snapshot.stamp.clone(),
        target,
        direction,
        policy,
    )?;

    let mut current_files = snapshot.files.clone();
    let mut choices = Vec::new();
    let mut unsupported = Vec::new();
    let mut manual_steps = Vec::new();

    let mut step_revisions: BTreeMap<u32, Revision> = BTreeMap::new();
    for &(step, _caps) in plan.steps() {
        step_revisions.insert(step.from.0, revision_for_files(&current_files));
        let outcome = catalog.transform_step(step.id, &current_files);
        choices.extend(outcome.choices);
        unsupported.extend(outcome.unsupported);
        manual_steps.extend(outcome.manual_steps);
        for (rel, bytes) in outcome.files {
            current_files.insert(rel, bytes);
        }
    }

    // Refuse any transform that rewrites pinned third-party plugin artifacts.
    if let (Some(before_ws), Some(after_ws)) = (
        snapshot.files.get(&snapshot.workspace_file),
        current_files.get(&snapshot.workspace_file),
    ) && let Some(pin_err) = check_pinned_artifact_rewrite(
        &snapshot.workspace_file,
        root,
        before_ws,
        after_ws,
    ) {
        unsupported.push(pin_err);
    }

    let mut files = Vec::new();
    for (path, before_bytes) in &snapshot.files {
        let after_bytes = current_files
            .get(path)
            .map_or(before_bytes.as_slice(), Vec::as_slice);
        let before_digest = hash_bytes(before_bytes);
        let after_digest = hash_bytes(after_bytes);
        let changed = before_digest != after_digest;
        let diff = compute_unified_diff(path, before_bytes, after_bytes);
        files.push(FilePlanEntry {
            path: path.clone(),
            before_digest,
            after_digest,
            changed,
            diff,
        });
    }

    let plan_digest = compute_plan_digest(
        &snapshot.stamp,
        catalog.binding(),
        direction,
        target,
        policy,
        &files,
    );

    let status = if !unsupported.is_empty() || !manual_steps.is_empty() {
        PlanStatus::ManualRequired
    } else {
        PlanStatus::Ready
    };

    Ok((
        MigrationPlanView {
            chain: catalog.binding().name.as_str().to_owned(),
            source_version: snapshot.version.0,
            target_version: target.0,
            status,
            plan_digest,
            files,
            choices,
            unsupported,
            manual_steps,
            pending_recovery_digest: None,
        },
        Some(PlanObservation {
            stamp: snapshot.stamp,
            step_revisions,
        }),
    ))
}

struct WorkspaceConfigStore<'a, S, C, Step>
where
    S: ConfigMigrationSys,
    C: ConfigCatalog<Step>,
    Step: StepId,
{
    sys: &'a S,
    root: &'a Path,
    catalog: &'a C,
    plan_digest: String,
    step_revisions: BTreeMap<u32, Revision>,
    _step: std::marker::PhantomData<Step>,
}

struct WorkspaceConfigSession<'a, S, C, Step>
where
    S: ConfigMigrationSys,
    <S as system_traits::BaseFsOpen>::File: FsFileLock + FsFileSyncAll,
    C: ConfigCatalog<Step>,
    Step: StepId,
{
    sys: &'a S,
    root: &'a Path,
    catalog: &'a C,
    plan_digest: String,
    step_revisions: BTreeMap<u32, Revision>,
    _guard: MigrationGuard<<S as system_traits::BaseFsOpen>::File>,
    _step: std::marker::PhantomData<Step>,
}

impl<'a, S, C, Step> MigrationStore<Step>
    for WorkspaceConfigStore<'a, S, C, Step>
where
    S: ConfigMigrationSys,
    <S as system_traits::BaseFsOpen>::File: FsFileLock + FsFileSyncAll,
    C: ConfigCatalog<Step>,
    Step: StepId,
{
    type Session<'s>
        = WorkspaceConfigSession<'s, S, C, Step>
    where
        Self: 's;

    fn begin_migration(&self) -> Result<Self::Session<'_>, MigrationError> {
        let lock_path = self.root.join(LOCK_REL_PATH);
        if let Some(parent) = lock_path.parent() {
            self.sys.fs_create_dir_all(parent)?;
        }
        let file = open_lock(self.sys, &lock_path)?;
        let guard = MigrationGuard::acquire_exclusive(file)?;
        Ok(WorkspaceConfigSession {
            sys: self.sys,
            root: self.root,
            catalog: self.catalog,
            plan_digest: self.plan_digest.clone(),
            step_revisions: self.step_revisions.clone(),
            _guard: guard,
            _step: std::marker::PhantomData,
        })
    }
}

impl<S, C, St> Catalog<St> for WorkspaceConfigSession<'_, S, C, St>
where
    S: ConfigMigrationSys,
    <S as system_traits::BaseFsOpen>::File: FsFileLock + FsFileSyncAll,
    C: ConfigCatalog<St>,
    St: StepId,
{
    fn id(&self) -> CatalogId {
        self.catalog.id()
    }

    fn binding(&self) -> ChainBinding {
        self.catalog.binding()
    }

    fn backend(&self) -> BackendSupport {
        self.catalog.backend()
    }

    fn capabilities(&self, step: Step<St>) -> Option<StepCapabilities> {
        self.catalog.capabilities(step)
    }
}

impl<S, C, St> MigrationSession<St> for WorkspaceConfigSession<'_, S, C, St>
where
    S: ConfigMigrationSys,
    <S as system_traits::BaseFsOpen>::File: FsFileLock + FsFileSyncAll,
    C: ConfigCatalog<St>,
    St: StepId,
{
    fn observe(&self) -> Result<GuardedObservation, MigrationError> {
        match read_journal(self.sys, self.root) {
            Ok(Some(_)) => return Ok(GuardedObservation::RecoveryRequired),
            Ok(None) => {}
            Err(error) => return Err(MigrationError::Io(error.to_string())),
        }
        let snap = observe_stable_snapshot(self.sys, self.root)
            .map_err(|error| MigrationError::Io(error.to_string()))?;
        Ok(GuardedObservation::Ready(snap.stamp))
    }

    fn probe(&self) -> BackendSupport {
        BackendSupport::DURABLE_NON_ATOMIC
    }

    fn apply(&mut self, step: AuthorizedStep<St>) -> StepOutcome {
        let step_def = step.step();
        if read_journal(self.sys, self.root).ok().flatten().is_some() {
            return StepOutcome::RecoveryRequired(MigrationError::Dirty);
        }

        let snap = match observe_stable_snapshot(self.sys, self.root) {
            Ok(s) => s,
            Err(_) => {
                return StepOutcome::NotCommitted(MigrationError::Io(
                    "io error".into(),
                ));
            }
        };
        if self
            .step_revisions
            .get(&step_def.from.0)
            .is_some_and(|expected| *expected != snap.stamp.revision)
        {
            return StepOutcome::NotCommitted(MigrationError::StalePlan);
        }
        if snap.version != step_def.from {
            return StepOutcome::NotCommitted(
                MigrationError::UnexpectedVersion,
            );
        }

        let outcome = self.catalog.transform_step(step_def.id, &snap.files);
        if !outcome.unsupported.is_empty() || !outcome.manual_steps.is_empty() {
            return StepOutcome::NotCommitted(MigrationError::Io(
                "io error".into(),
            ));
        }

        let original_backup_dir_rel =
            format!(".omni/scratch/migrations/{}/backups", self.plan_digest);
        let step_backup_dir_rel = format!(
            ".omni/scratch/migrations/{}/step-{}-{}/backups",
            self.plan_digest, step_def.from.0, step_def.to.0
        );
        let staged_dir_rel = format!(
            ".omni/scratch/migrations/{}/step-{}-{}/staged",
            self.plan_digest, step_def.from.0, step_def.to.0
        );

        let mut journal_entries = Vec::new();
        let mut to_replace: Vec<(String, Vec<u8>, Vec<u8>, String)> =
            Vec::new();

        for (idx, (rel, before_bytes)) in snap.files.iter().enumerate() {
            let after_bytes = outcome
                .files
                .get(rel)
                .map_or(before_bytes.as_slice(), Vec::as_slice);
            if before_bytes.as_slice() == after_bytes {
                continue;
            }
            let backup_rel = format!("{step_backup_dir_rel}/{rel}");
            let staged_rel = format!("{staged_dir_rel}/{idx}.bin");
            let staged_abs = self.root.join(&staged_rel);
            if write_file_atomic(self.sys, &staged_abs, after_bytes).is_err() {
                return StepOutcome::NotCommitted(MigrationError::Io(
                    "io error".into(),
                ));
            }
            journal_entries.push(JournalFileEntry {
                path: rel.clone(),
                before_digest: hash_bytes(before_bytes),
                after_digest: hash_bytes(after_bytes),
                backup_path: backup_rel.clone(),
                staged_path: staged_rel,
                completed: false,
            });
            to_replace.push((
                rel.clone(),
                before_bytes.clone(),
                after_bytes.to_vec(),
                backup_rel,
            ));
        }

        let mut journal = RecoveryJournal {
            plan_digest: self.plan_digest.clone(),
            from_version: step_def.from.0,
            to_version: step_def.to.0,
            backup_dir: original_backup_dir_rel.clone(),
            files: journal_entries,
        };

        // Write journal before the first mutation.
        if write_journal(self.sys, self.root, &journal).is_err() {
            return StepOutcome::NotCommitted(MigrationError::Io(
                "io error".into(),
            ));
        }

        // From this point on, any failure leaves a journal and requires recovery.
        for (idx, (rel, before_bytes, after_bytes, backup_rel)) in
            to_replace.into_iter().enumerate()
        {
            // Preserve the original pre-plan bytes once for manual user rollback.
            let orig_backup_abs =
                self.root.join(format!("{original_backup_dir_rel}/{rel}"));
            if !self.sys.fs_exists_no_err(&orig_backup_abs)
                && write_file_atomic(self.sys, &orig_backup_abs, &before_bytes)
                    .is_err()
            {
                return StepOutcome::RecoveryRequired(MigrationError::Io(
                    "original backup write failed".into(),
                ));
            }
            // Write the per-step backup matching this step's `before_digest`.
            let backup_abs = self.root.join(&backup_rel);
            if write_file_atomic(self.sys, &backup_abs, &before_bytes).is_err()
            {
                return StepOutcome::RecoveryRequired(MigrationError::Io(
                    "step backup write failed".into(),
                ));
            }
            let target_abs = self.root.join(&rel);
            // Re-check the target against the snapshot immediately before it is
            // replaced, so an external edit during staging is not overwritten.
            // The window between this read and the rename cannot be closed with
            // the available traits (no conditional rename), so it is a known
            // limitation. Stop here: earlier files are already migrated, so the
            // journal stays and resume fails closed on the unexpected bytes.
            let current_target = sys_read_digest(self.sys, &target_abs);
            if current_target.as_deref()
                != Some(hash_bytes(&before_bytes).as_str())
            {
                return StepOutcome::RecoveryRequired(
                    MigrationError::StalePlan,
                );
            }
            if write_file_atomic(self.sys, &target_abs, &after_bytes).is_err() {
                return StepOutcome::RecoveryRequired(MigrationError::Io(
                    "io error".into(),
                ));
            }
            journal.files[idx].completed = true;
            if write_journal(self.sys, self.root, &journal).is_err() {
                return StepOutcome::RecoveryRequired(MigrationError::Io(
                    "io error".into(),
                ));
            }
        }

        // All files replaced cleanly; remove journal.
        let journal_abs = self.root.join(JOURNAL_REL_PATH);
        if self.sys.fs_remove_file(&journal_abs).is_err() {
            return StepOutcome::RecoveryRequired(MigrationError::Io(
                "io error".into(),
            ));
        }

        StepOutcome::Committed
    }
}

/// Apply a previously planned migration after verifying its deterministic plan
/// digest. Observes unguarded, builds the plan, checks the digest, then drives
/// `omni_migration::execute` (which acquires the exclusive guard itself).
pub fn apply_migration<S, Step>(
    sys: &S,
    root: &Path,
    catalog: &impl ConfigCatalog<Step>,
    expected_plan_digest: &str,
    target: Option<Version>,
    policy: Option<Policy>,
) -> Result<ApplyResult, ConfigMigrationError>
where
    S: ConfigMigrationSys,
    <S as system_traits::BaseFsOpen>::File: FsFileLock + FsFileSyncAll,
    Step: StepId,
{
    let target = target.unwrap_or_else(|| catalog.latest_version());
    let policy = policy.unwrap_or_else(default_policy);

    if let Some(journal) = read_journal(sys, root)? {
        return Err(ConfigMigrationError::RecoveryRequired {
            plan_digest: journal.plan_digest,
            backup_dir: journal.backup_dir,
        });
    }

    let (plan_view, observed) = plan_migration_with_stamp(
        sys,
        root,
        catalog,
        Some(target),
        Some(policy),
    )?;
    let observation =
        observed.ok_or_else(|| ConfigMigrationError::RecoveryRequired {
            plan_digest: plan_view.plan_digest.clone(),
            backup_dir: format!(
                ".omni/scratch/migrations/{}/backups",
                plan_view.plan_digest
            ),
        })?;
    let stamp = observation.stamp.clone();
    let step_revisions = observation.step_revisions;

    // Already at target: idempotent UpToDate if digest matches either the
    // current UpToDate plan digest or the recorded last-applied plan digest
    // for the current unchanged revision.
    if plan_view.status == PlanStatus::UpToDate {
        let matches_last = read_last_applied(sys, root)?.is_some_and(|rec| {
            rec.plan_digest == expected_plan_digest
                && rec.post_revision == stamp.revision.0
                && rec.target_version == target.0
        });
        if plan_view.plan_digest == expected_plan_digest || matches_last {
            return Ok(ApplyResult {
                status: ApplyStatus::UpToDate,
                plan_digest: expected_plan_digest.to_owned(),
                source_version: plan_view.source_version,
                target_version: plan_view.target_version,
                backup_dir: None,
                files: plan_view
                    .files
                    .into_iter()
                    .map(|f| FileApplyOutcome {
                        path: f.path,
                        changed: false,
                        backup_path: None,
                    })
                    .collect(),
            });
        }
        return Err(ConfigMigrationError::StalePlan {
            expected: expected_plan_digest.to_owned(),
            actual: plan_view.plan_digest,
        });
    }

    if plan_view.plan_digest != expected_plan_digest {
        return Err(ConfigMigrationError::StalePlan {
            expected: expected_plan_digest.to_owned(),
            actual: plan_view.plan_digest,
        });
    }

    if plan_view.status == PlanStatus::ManualRequired {
        let reason = plan_view
            .unsupported
            .first()
            .map(|u| {
                format!("{}: {} (see {})", u.boundary, u.upgrade_path, u.guide)
            })
            .or_else(|| {
                plan_view
                    .manual_steps
                    .first()
                    .map(|m| format!("{} (see {})", m.description, m.guide))
            })
            .unwrap_or_else(|| "manual migration required".into());
        return Err(ConfigMigrationError::ManualMigrationRequired { reason });
    }

    let direction = if target.0 >= stamp.version.0 {
        Direction::Upgrade
    } else {
        Direction::Downgrade
    };
    let plan =
        build_plan(catalog.chain(), catalog, stamp, target, direction, policy)?;

    let store = WorkspaceConfigStore {
        sys,
        root,
        catalog,
        plan_digest: plan_view.plan_digest.clone(),
        step_revisions,
        _step: std::marker::PhantomData,
    };

    match execute(&store, &plan, || false)? {
        Run::Finished(_) => {}
        Run::Stopped { error, .. } => {
            return Err(ConfigMigrationError::Runner(error));
        }
        Run::NeedsRecovery { error, .. } => {
            if let Some(journal) = read_journal(sys, root)? {
                return Err(ConfigMigrationError::RecoveryRequired {
                    plan_digest: journal.plan_digest,
                    backup_dir: journal.backup_dir,
                });
            }
            return Err(ConfigMigrationError::Runner(error));
        }
    }

    let post_snap = observe_stable_snapshot(sys, root)?;
    let last_applied = LastAppliedRecord {
        plan_digest: plan_view.plan_digest.clone(),
        post_revision: post_snap.stamp.revision.0,
        target_version: target.0,
    };
    let _ = write_file_atomic(
        sys,
        &root.join(LAST_APPLIED_REL_PATH),
        &serde_json::to_vec_pretty(&last_applied)?,
    );

    let backup_dir =
        format!(".omni/scratch/migrations/{}/backups", plan_view.plan_digest);
    Ok(ApplyResult {
        status: ApplyStatus::Applied,
        plan_digest: plan_view.plan_digest,
        source_version: plan_view.source_version,
        target_version: plan_view.target_version,
        backup_dir: Some(backup_dir.clone()),
        files: plan_view
            .files
            .into_iter()
            .map(|f| {
                let backup_path =
                    f.changed.then(|| format!("{backup_dir}/{}", f.path));
                FileApplyOutcome {
                    path: f.path,
                    changed: f.changed,
                    backup_path,
                }
            })
            .collect(),
    })
}

/// Separate guarded recovery operation outside `omni_migration::execute`
/// (`omni migrate apply --resume <digest>`). Validates journal evidence and
/// fails closed with `RecoveryBlocked` on any inconsistency (RFC 0032).
pub fn resume_migration<S>(
    sys: &S,
    root: &Path,
    expected_plan_digest: &str,
) -> Result<ApplyResult, ConfigMigrationError>
where
    S: ConfigMigrationSys,
    <S as system_traits::BaseFsOpen>::File: FsFileLock + FsFileSyncAll,
{
    let lock_path = root.join(LOCK_REL_PATH);
    if let Some(parent) = lock_path.parent() {
        sys.fs_create_dir_all(parent).map_err(|source| {
            ConfigMigrationError::Io {
                path: parent.to_path_buf(),
                source,
            }
        })?;
    }
    let file = open_lock(sys, &lock_path).map_err(|source| {
        ConfigMigrationError::Io {
            path: lock_path.clone(),
            source,
        }
    })?;
    let _guard = MigrationGuard::acquire_exclusive(file).map_err(|source| {
        ConfigMigrationError::Io {
            path: lock_path,
            source,
        }
    })?;

    let mut journal = read_journal(sys, root)?
        .ok_or(ConfigMigrationError::NoRecoveryJournal)?;
    if journal.plan_digest != expected_plan_digest {
        return Err(ConfigMigrationError::RecoveryDigestMismatch {
            expected: expected_plan_digest.to_owned(),
            found: journal.plan_digest,
        });
    }

    // Validate journal paths before any read or write (untrusted input).
    let expected_prefix =
        format!(".omni/scratch/migrations/{}/", journal.plan_digest);
    let norm_backup_dir =
        normalize_scoped_path(&journal.backup_dir).map_err(|_| {
            ConfigMigrationError::RecoveryBlocked {
                reason: format!(
                    "invalid journal backup_dir `{}`",
                    journal.backup_dir
                ),
            }
        })?;
    if !norm_backup_dir.starts_with(&expected_prefix) {
        return Err(ConfigMigrationError::RecoveryBlocked {
            reason: format!(
                "journal backup_dir `{}` escapes migration scratch directory",
                journal.backup_dir
            ),
        });
    }
    let discovered_snap = observe_stable_snapshot(sys, root).map_err(|e| {
        ConfigMigrationError::RecoveryBlocked {
            reason: format!("cannot observe scoped workspace files: {e}"),
        }
    })?;

    // Validate all evidence before performing any recovery writes.
    for entry in &journal.files {
        let norm_path = normalize_scoped_path(&entry.path).map_err(|_| {
            ConfigMigrationError::RecoveryBlocked {
                reason: format!("invalid journal target path `{}`", entry.path),
            }
        })?;
        if !discovered_snap.files.contains_key(&norm_path) {
            return Err(ConfigMigrationError::RecoveryBlocked {
                reason: format!(
                    "journal target path `{}` is not a scoped workspace configuration file",
                    entry.path
                ),
            });
        }
        let norm_backup =
            normalize_scoped_path(&entry.backup_path).map_err(|_| {
                ConfigMigrationError::RecoveryBlocked {
                    reason: format!(
                        "invalid journal backup path `{}`",
                        entry.backup_path
                    ),
                }
            })?;
        if !norm_backup.starts_with(&expected_prefix)
            || !norm_backup.contains("/backups/")
        {
            return Err(ConfigMigrationError::RecoveryBlocked {
                reason: format!(
                    "journal backup path `{}` escapes migration backups directory",
                    entry.backup_path
                ),
            });
        }
        let norm_staged =
            normalize_scoped_path(&entry.staged_path).map_err(|_| {
                ConfigMigrationError::RecoveryBlocked {
                    reason: format!(
                        "invalid journal staged path `{}`",
                        entry.staged_path
                    ),
                }
            })?;
        if !norm_staged.starts_with(&expected_prefix)
            || !norm_staged.contains("/staged/")
        {
            return Err(ConfigMigrationError::RecoveryBlocked {
                reason: format!(
                    "journal staged path `{}` escapes migration staged directory",
                    entry.staged_path
                ),
            });
        }
        let target_abs = root.join(&entry.path);
        let current_bytes = sys.fs_read(&target_abs).map_err(|error| {
            ConfigMigrationError::RecoveryBlocked {
                reason: format!("cannot read `{}`: {error}", entry.path),
            }
        })?;
        let current_digest = hash_bytes(&current_bytes);

        let backup_abs = root.join(&entry.backup_path);
        if sys.fs_exists_no_err(&backup_abs) {
            let backup_bytes = sys.fs_read(&backup_abs).map_err(|error| {
                ConfigMigrationError::RecoveryBlocked {
                    reason: format!(
                        "cannot read backup `{}`: {error}",
                        entry.backup_path
                    ),
                }
            })?;
            if hash_bytes(&backup_bytes) != entry.before_digest {
                return Err(ConfigMigrationError::RecoveryBlocked {
                    reason: format!(
                        "backup `{}` digest does not match journal before_digest",
                        entry.backup_path
                    ),
                });
            }
        } else if entry.completed {
            return Err(ConfigMigrationError::RecoveryBlocked {
                reason: format!(
                    "completed entry `{}` is missing its backup `{}`",
                    entry.path, entry.backup_path
                ),
            });
        }

        if entry.completed {
            if current_digest != entry.after_digest {
                return Err(ConfigMigrationError::RecoveryBlocked {
                    reason: format!(
                        "completed entry `{}` on disk does not match journal after_digest",
                        entry.path
                    ),
                });
            }
        } else {
            if current_digest != entry.before_digest
                && current_digest != entry.after_digest
            {
                return Err(ConfigMigrationError::RecoveryBlocked {
                    reason: format!(
                        "pending entry `{}` on disk matches neither before_digest nor after_digest",
                        entry.path
                    ),
                });
            }
            let staged_abs = root.join(&entry.staged_path);
            let staged_bytes = sys.fs_read(&staged_abs).map_err(|error| {
                ConfigMigrationError::RecoveryBlocked {
                    reason: format!(
                        "missing staged target `{}`: {error}",
                        entry.staged_path
                    ),
                }
            })?;
            if hash_bytes(&staged_bytes) != entry.after_digest {
                return Err(ConfigMigrationError::RecoveryBlocked {
                    reason: format!(
                        "staged target `{}` digest does not match journal after_digest",
                        entry.staged_path
                    ),
                });
            }
        }
    }

    // Evidence is valid: complete remaining uncompleted files.
    for idx in 0..journal.files.len() {
        if journal.files[idx].completed {
            continue;
        }
        let rel = journal.files[idx].path.clone();
        let backup_rel = journal.files[idx].backup_path.clone();
        let staged_rel = journal.files[idx].staged_path.clone();
        let after_digest = journal.files[idx].after_digest.clone();

        let target_abs = root.join(&rel);
        let current_bytes = sys.fs_read(&target_abs).map_err(|source| {
            ConfigMigrationError::Io {
                path: target_abs.clone(),
                source,
            }
        })?;

        if hash_bytes(&current_bytes) != after_digest {
            let original_abs =
                root.join(format!("{}/{}", journal.backup_dir, rel));
            if !sys.fs_exists_no_err(&original_abs) {
                write_file_atomic(sys, &original_abs, &current_bytes)?;
            }
            let backup_abs = root.join(&backup_rel);
            if !sys.fs_exists_no_err(&backup_abs) {
                write_file_atomic(sys, &backup_abs, &current_bytes)?;
            }
            let staged_abs = root.join(&staged_rel);
            let staged_bytes = sys.fs_read(&staged_abs).map_err(|source| {
                ConfigMigrationError::Io {
                    path: staged_abs,
                    source,
                }
            })?;
            write_file_atomic(sys, &target_abs, &staged_bytes)?;
        }

        journal.files[idx].completed = true;
        write_journal(sys, root, &journal)?;
    }

    let journal_abs = root.join(JOURNAL_REL_PATH);
    sys.fs_remove_file(&journal_abs).map_err(|source| {
        ConfigMigrationError::Io {
            path: journal_abs,
            source,
        }
    })?;

    let post_snap = observe_stable_snapshot(sys, root)?;
    let last_applied = LastAppliedRecord {
        plan_digest: journal.plan_digest.clone(),
        post_revision: post_snap.stamp.revision.0,
        target_version: journal.to_version,
    };
    let _ = write_file_atomic(
        sys,
        &root.join(LAST_APPLIED_REL_PATH),
        &serde_json::to_vec_pretty(&last_applied)?,
    );

    Ok(ApplyResult {
        status: ApplyStatus::Resumed,
        plan_digest: journal.plan_digest,
        source_version: journal.from_version,
        target_version: journal.to_version,
        backup_dir: Some(journal.backup_dir),
        files: journal
            .files
            .into_iter()
            .map(|f| FileApplyOutcome {
                path: f.path,
                changed: true,
                backup_path: Some(f.backup_path),
            })
            .collect(),
    })
}
