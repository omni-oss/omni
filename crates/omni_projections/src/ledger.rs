use std::collections::HashSet;
use std::path::{Path, PathBuf};

use omni_migration::{MigrationGuard, MigrationSys, open_lock};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use system_traits::{
    BaseFsOpen, FsCreateDirAllAsync, FsFileLock, FsReadAsync, FsRemoveFile,
    FsRename,
};

use crate::apply::{ApplierSys, ResolvedKind};
use crate::error::Result;

/// The applied-link ledger: derived, machine-local state (not committed).
///
/// Versioned like the lockfile: the `version` tag selects the payload, so the
/// schema can evolve without breaking older on-disk files.
///
/// # Chain, sidecar and guard
///
/// The ledger belongs to the `projection-ledger` migration chain (see
/// [`crate::migration`]). A normal save publishes the document and then an
/// additive `<ledger>.chain` sidecar beside it. Ledgers written before the
/// sidecar existed stay readable as the legacy chain.
///
/// Every mutation takes `<ledger>.lock` exclusively for the whole
/// read-modify-write: [`begin_guard`] before loading, then [`save_locked`]
/// through publication. Observation and status reads take no guard and write
/// nothing. A migration session takes the same guard and holds it while it
/// applies steps.
///
/// Lock order: the projection layer works on workspace files. It must acquire
/// this ledger guard only after any source-store or generator-session lock has
/// been released, and must never wait on one of those locks while holding this
/// guard. See the module docs on [`crate::migration`].
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
#[serde(tag = "version", rename_all = "kebab-case")]
pub enum Ledger {
    #[serde(rename = "1.0.0")]
    V1_0_0(LedgerV1_0_0),
}

impl Default for Ledger {
    fn default() -> Self {
        Self::V1_0_0(LedgerV1_0_0::default())
    }
}

impl Ledger {
    /// Build a current-version ledger from a set of links.
    pub fn from_links(links: Vec<LedgerLink>) -> Self {
        Self::V1_0_0(LedgerV1_0_0 { links })
    }

    /// The recorded links, regardless of version.
    pub fn links(&self) -> &[LedgerLink] {
        let Ledger::V1_0_0(v) = self;
        &v.links
    }

    /// Mutable access to the recorded links.
    pub fn links_mut(&mut self) -> &mut Vec<LedgerLink> {
        let Ledger::V1_0_0(v) = self;
        &mut v.links
    }
}

/// The `1.0.0` ledger payload.
#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq, Eq)]
pub struct LedgerV1_0_0 {
    #[serde(default)]
    pub links: Vec<LedgerLink>,
}

/// One recorded link, keyed by the projection source `id`.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct LedgerLink {
    pub source_id: String,
    /// Workspace-relative destination.
    pub dest: String,
    /// What the link points at (the source).
    pub target: String,
    pub kind: ResolvedKind,
    pub source_pin: String,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backup: Option<String>,
}

omni_codes::prefixes!("projections");

/// The projection ledger could not be read.
///
/// The ledger at `path` is corrupt or unparseable, so it is treated as empty:
/// the configuration stays authoritative and nothing is torn down. Links
/// recorded only in the ledger are no longer tracked, so a later `sync` may
/// leave them in place.
///
/// Fix: inspect or delete the ledger file, then run `omni projection sync`.
#[derive(omni_notice::Notice)]
#[notice(
    code = "projections.ledger_unreadable",
    level = warn,
    message = "projection ledger at {path} is unreadable, treating as empty: {reason}"
)]
pub struct LedgerUnreadable {
    pub path: String,
    pub reason: String,
}

/// Load the ledger from `ledger_path`. A missing, corrupt, or unparseable
/// ledger is treated as empty (config stays authoritative) and never triggers a
/// destructive teardown. The caller owns where the ledger lives.
pub async fn load<S: FsReadAsync + Sync>(
    sys: &S,
    ledger_path: &Path,
) -> Ledger {
    load_checked(sys, ledger_path).await.0
}

/// Like [`load`], also reporting a ledger that exists but is unreadable so the
/// caller can tell the user.
pub async fn load_checked<S: FsReadAsync + Sync>(
    sys: &S,
    ledger_path: &Path,
) -> (Ledger, Option<LedgerUnreadable>) {
    let (ledger, bad, _) = load_guarded(sys, ledger_path).await;
    (ledger, bad)
}

/// Like [`load_checked`], also reporting whether reading failed for a reason
/// other than a missing file (for example permission denied), or because the
/// ledger carries a version this build does not know. Callers must not save
/// over the ledger in that case, because recorded links could be lost. A parse
/// failure of an unversioned or garbled document returns a notice but leaves
/// this flag false: the configuration stays authoritative and sync rebuilds it.
pub async fn load_guarded<S: FsReadAsync + Sync>(
    sys: &S,
    ledger_path: &Path,
) -> (Ledger, Option<LedgerUnreadable>, bool) {
    let unreadable = |reason: String| LedgerUnreadable {
        path: ledger_path.display().to_string(),
        reason,
    };
    // The chain sidecar is part of the observable identity. A ledger whose
    // marker names another chain (or cannot be read as a chain name) must not
    // be overwritten or torn down; treat it like an unreadable ledger so every
    // caller gates on the same state.
    if let Err(error) =
        crate::migration::check_chain_async(sys, ledger_path).await
    {
        return (
            Ledger::default(),
            Some(unreadable(format!(
                "ledger chain sidecar was rejected: {error}"
            ))),
            true,
        );
    }
    match sys.fs_read_async(ledger_path).await {
        Ok(bytes) => match serde_json::from_slice(&bytes) {
            Ok(l) => (l, None, false),
            Err(e) => match unsupported_version(&bytes) {
                Some(version) => (
                    Ledger::default(),
                    Some(unreadable(format!(
                        "unsupported ledger version `{version}`; it was written by a newer omni"
                    ))),
                    true,
                ),
                None => {
                    (Ledger::default(), Some(unreadable(e.to_string())), false)
                }
            },
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            (Ledger::default(), None, false)
        }
        Err(e) => (Ledger::default(), Some(unreadable(e.to_string())), true),
    }
}

/// The `version` of a well-formed ledger document this build does not know.
fn unsupported_version(bytes: &[u8]) -> Option<String> {
    let value: serde_json::Value = serde_json::from_slice(bytes).ok()?;
    let version = value.get("version")?.as_str()?;
    (version != "1.0.0").then(|| version.to_string())
}

/// The guard file that serializes ledger mutations: `<ledger>.lock`.
pub fn guard_path_for(ledger_path: &Path) -> PathBuf {
    crate::migration::sidecar_path(ledger_path, ".lock")
}

/// The exclusive ledger guard for a filesystem handle.
pub type LedgerGuard<S> = MigrationGuard<<S as BaseFsOpen>::File>;

/// Take the ledger guard exclusively through the caller's filesystem.
///
/// The guard is opened and locked through `sys`, so a virtual filesystem stays
/// virtual. Call this before loading a ledger that will be mutated, and hand
/// the guard to [`save_locked`] so it is held through publication. [`save`]
/// does this itself when the caller has no read-modify-write to protect.
pub async fn begin_guard<S>(
    sys: &S,
    ledger_path: &Path,
) -> Result<LedgerGuard<S>>
where
    S: MigrationSys + Clone + Send + Sync + 'static,
    <S as BaseFsOpen>::File: FsFileLock + Send + 'static,
{
    let sys = sys.clone();
    let guard_path = guard_path_for(ledger_path);
    let guard = tokio::task::spawn_blocking(
        move || -> std::io::Result<LedgerGuard<S>> {
            if let Some(parent) = guard_path.parent() {
                sys.fs_create_dir_all(parent)?;
            }
            let file = open_lock(&sys, &guard_path)?;
            MigrationGuard::acquire_exclusive(file)
        },
    )
    .await
    .map_err(std::io::Error::other)??;
    Ok(guard)
}

/// Persist the ledger atomically under a freshly acquired guard.
///
/// The document is staged in the same directory, flushed, synced and renamed
/// over the destination; a failure leaves the previous ledger byte-for-byte.
/// The additive chain sidecar is written after the document and is best
/// effort: a sidecar failure is logged, `save_locked` still succeeds, the
/// ledger reads as the legacy chain, and a later save retries the sidecar.
/// This does not sync the parent directory, so publication is atomic but not
/// durable across a power loss.
pub async fn save<S>(sys: &S, ledger_path: &Path, ledger: &Ledger) -> Result<()>
where
    S: MigrationSys
        + FsCreateDirAllAsync
        + FsRename
        + FsRemoveFile
        + Clone
        + Send
        + Sync
        + 'static,
    <S as BaseFsOpen>::File: FsFileLock + Send + 'static,
{
    let guard = begin_guard(sys, ledger_path).await?;
    save_locked(sys, ledger_path, ledger, guard).await
}

/// Persist the ledger while retaining the caller's guard through publication.
///
/// The guard is moved into the blocking publisher, so a dropped future still
/// finishes the write before releasing it. Callers must have acquired
/// [`begin_guard`] before they read the ledger they pass here.
pub async fn save_locked<S>(
    sys: &S,
    ledger_path: &Path,
    ledger: &Ledger,
    guard: LedgerGuard<S>,
) -> Result<()>
where
    S: MigrationSys
        + FsCreateDirAllAsync
        + FsRename
        + FsRemoveFile
        + Clone
        + Send
        + Sync
        + 'static,
    <S as BaseFsOpen>::File: FsFileLock + Send + 'static,
{
    if let Some(parent) = ledger_path.parent() {
        sys.fs_create_dir_all_async(parent).await?;
    }
    let bytes = serde_json::to_vec_pretty(ledger)?;
    let sys = sys.clone();
    let path = ledger_path.to_path_buf();
    let chain_path = crate::migration::chain_path_for(ledger_path);
    tokio::task::spawn_blocking(move || -> std::io::Result<()> {
        let _guard = guard;
        omni_utils::atomic_file::write(&sys, &path, &bytes)?;
        // The sidecar is additive. If it fails, the ledger still reads as the
        // legacy chain and the next save retries the marker.
        if let Err(error) = omni_utils::atomic_file::write(
            &sys,
            &chain_path,
            crate::migration::chain_bytes(),
        ) {
            tracing::warn!(
                %error,
                path = %chain_path.display(),
                "could not write the projection-ledger chain sidecar"
            );
        }
        Ok(())
    })
    .await
    .map_err(std::io::Error::other)??;
    Ok(())
}

/// Compute a `local` source pin: a content hash over the matched files (sorted
/// by relative path), including each path so renames are reflected.
pub async fn local_source_pin<S: FsReadAsync + Sync>(
    sys: &S,
    source_root: &Path,
    matched_rel: &[PathBuf],
) -> Result<String> {
    let mut sorted = matched_rel.to_vec();
    sorted.sort();

    let mut buf = Vec::new();
    for rel in &sorted {
        let bytes = sys.fs_read_async(source_root.join(rel)).await?;
        buf.extend_from_slice(rel.to_string_lossy().as_bytes());
        buf.push(0);
        buf.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
        buf.extend_from_slice(&bytes);
    }

    Ok(hex(&omni_hasher::default::hash_bytes(&buf)?))
}

/// How a teardown disposes of a link's recorded backup file.
#[derive(
    Serialize,
    Deserialize,
    JsonSchema,
    Debug,
    Clone,
    Copy,
    Default,
    PartialEq,
    Eq,
)]
#[serde(rename_all = "kebab-case")]
pub enum BackupHandling {
    /// Remove the link; leave any recorded `.bak.<ts>` in place.
    #[default]
    Leave,
    /// Remove the link and delete the recorded `.bak.<ts>`.
    Clean,
    /// Remove the link and rename the recorded `.bak.<ts>` back to the
    /// link's original destination.
    Restore,
}

/// The outcome of a teardown operation.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TeardownReport {
    pub removed: Vec<PathBuf>,
    pub restored: Vec<PathBuf>,
    pub warnings: Vec<String>,
}

/// Remove the ledger-recorded links selected by `source_id`. A link is selected
/// when its recorded id equals `source_id` or is a descendant of it
/// (`source_id::...`), so tearing down a bundle removes every member it
/// contributed. A `copy`-kind link is removed only when its destination content
/// still matches the source (else it is kept and a warning is recorded), so user
/// edits are never silently lost. `handling` chooses what happens to each
/// removed link's recorded backup.
pub async fn unlink<S>(
    sys: &S,
    workspace_root: &Path,
    ledger: &mut Ledger,
    source_id: &str,
    handling: BackupHandling,
) -> Result<TeardownReport>
where
    S: ApplierSys + FsReadAsync,
{
    let prefix = format!("{source_id}::");
    let links = std::mem::take(ledger.links_mut());
    let (kept, report) = teardown_matching(
        sys,
        workspace_root,
        links,
        |l| l.source_id == source_id || l.source_id.starts_with(&prefix),
        handling,
        false,
    )
    .await?;
    *ledger.links_mut() = kept;
    Ok(report)
}

/// Tear down and de-record every ledger link whose `source_id` is not in
/// `keep_ids`. Shares `unlink`'s safe-teardown body: a `copy`-kind link is
/// removed only when its destination still matches the source, else it is kept
/// and a warning is recorded. Recorded backups are always left in place.
pub async fn retain_sources<S>(
    sys: &S,
    workspace_root: &Path,
    ledger: &mut Ledger,
    keep_ids: &HashSet<&str>,
) -> Result<TeardownReport>
where
    S: ApplierSys + FsReadAsync,
{
    let links = std::mem::take(ledger.links_mut());
    let (kept, report) = teardown_matching(
        sys,
        workspace_root,
        links,
        |l| !keep_ids.contains(l.source_id.as_str()),
        BackupHandling::Leave,
        false,
    )
    .await?;
    *ledger.links_mut() = kept;
    Ok(report)
}

/// Read-only preview of [`retain_sources`]: report the destinations that would
/// be removed and the modified copies that would be kept, without touching disk
/// or mutating the ledger.
pub async fn plan_retain_sources<S>(
    sys: &S,
    workspace_root: &Path,
    ledger: &Ledger,
    keep_ids: &HashSet<&str>,
) -> Result<TeardownReport>
where
    S: ApplierSys + FsReadAsync,
{
    let (_, report) = teardown_matching(
        sys,
        workspace_root,
        ledger.links().to_vec(),
        |l| !keep_ids.contains(l.source_id.as_str()),
        BackupHandling::Leave,
        true,
    )
    .await?;
    Ok(report)
}

/// The shared teardown body behind [`unlink`], [`retain_sources`], and their
/// dry-run preview. Consumes `links`, removing every one the `should_teardown`
/// predicate selects, and returns the links kept alongside the report. A
/// modified `copy` is always kept and warned on. On `dry_run` nothing on disk
/// changes and every link is returned as kept.
async fn teardown_matching<S, P>(
    sys: &S,
    workspace_root: &Path,
    links: Vec<LedgerLink>,
    should_teardown: P,
    handling: BackupHandling,
    dry_run: bool,
) -> Result<(Vec<LedgerLink>, TeardownReport)>
where
    S: ApplierSys + FsReadAsync,
    P: Fn(&LedgerLink) -> bool,
{
    let mut report = TeardownReport::default();
    let mut kept = Vec::new();

    for link in links {
        if !should_teardown(&link) {
            kept.push(link);
            continue;
        }

        let dest = workspace_root.join(&link.dest);

        if matches!(link.kind, ResolvedKind::Copy | ResolvedKind::Reflink)
            && copy_was_modified(sys, &dest, &link.target).await
        {
            report.warnings.push(format!(
                "kept modified copy at {} (edited since projection)",
                dest.display()
            ));
            if handling == BackupHandling::Restore
                && let Some(backup) = &link.backup
            {
                report.warnings.push(format!(
                    "backup {backup} not restored: destination holds an edited copy"
                ));
            }
            kept.push(link);
            continue;
        }

        if dry_run {
            report.removed.push(dest);
            kept.push(link);
            continue;
        }

        let removed = remove_path(sys, &dest).await?;
        if removed {
            report.removed.push(dest.clone());
        }

        match handling {
            BackupHandling::Leave => {}
            BackupHandling::Clean => {
                if let Some(backup) = &link.backup {
                    let backup_path = workspace_root.join(backup);
                    let _ = sys.fs_remove_file_async(&backup_path).await;
                }
            }
            BackupHandling::Restore => {
                restore_backup(sys, workspace_root, &link, &dest, &mut report)
                    .await;
            }
        }

        if removed {
            prune_empty_ancestors(sys, workspace_root, &dest).await;
        }
    }

    Ok((kept, report))
}

/// Rename a removed link's recorded backup back to its original destination.
/// Non-destructive: a missing backup, an occupied destination, or a failed
/// rename degrades to a warning and a skip, never a clobber and never an error.
async fn restore_backup<S: ApplierSys>(
    sys: &S,
    workspace_root: &Path,
    link: &LedgerLink,
    dest: &Path,
    report: &mut TeardownReport,
) {
    let Some(backup) = &link.backup else {
        return;
    };
    let backup_path = workspace_root.join(backup);

    if !sys.fs_is_symlink_no_err_async(&backup_path).await
        && !sys.fs_exists_no_err_async(&backup_path).await
    {
        report.warnings.push(format!(
            "backup {backup} not restored: the recorded backup is missing"
        ));
        return;
    }

    if sys.fs_is_symlink_no_err_async(dest).await
        || sys.fs_exists_no_err_async(dest).await
    {
        report.warnings.push(format!(
            "backup {backup} not restored: destination {} is still occupied",
            dest.display()
        ));
        return;
    }

    if sys.fs_rename_async(&backup_path, dest).await.is_err() {
        report.warnings.push(format!(
            "backup {backup} not restored: could not rename it back to {}",
            dest.display()
        ));
        return;
    }

    report.restored.push(dest.to_path_buf());
}

/// Remove ledger-recorded links whose destination is now a dangling symlink
/// (the target no longer resolves). Never touches unrecorded files.
pub async fn prune<S>(
    sys: &S,
    workspace_root: &Path,
    ledger: &mut Ledger,
) -> Result<TeardownReport>
where
    S: ApplierSys,
{
    let mut report = TeardownReport::default();
    let mut kept = Vec::new();

    for link in std::mem::take(ledger.links_mut()) {
        let dest = workspace_root.join(&link.dest);
        let is_symlink = sys.fs_is_symlink_no_err_async(&dest).await;
        // Follow the link so a deleted target counts as dangling: a broken
        // symlink still has an lstat entry an existence check would accept.
        let resolves = sys.fs_metadata_async(&dest).await.is_ok();

        if is_symlink && !resolves {
            if remove_path(sys, &dest).await? {
                report.removed.push(dest);
            }
        } else {
            kept.push(link);
        }
    }

    *ledger.links_mut() = kept;
    Ok(report)
}

pub(crate) async fn copy_was_modified<S>(
    sys: &S,
    dest: &Path,
    source: &str,
) -> bool
where
    S: ApplierSys + FsReadAsync,
{
    if sys.fs_is_dir_no_err_async(dest).await
        && !sys.fs_is_symlink_no_err_async(dest).await
    {
        return dir_was_modified(sys, dest, Path::new(source)).await;
    }
    let dest_bytes = match sys.fs_read_async(dest).await {
        Ok(b) => b,
        Err(_) => return false,
    };
    let source_bytes = match sys.fs_read_async(Path::new(source)).await {
        Ok(b) => b,
        // Source gone: cannot prove it is unmodified, so keep it to be safe.
        Err(_) => return true,
    };
    dest_bytes != source_bytes
}

/// Whether a projected directory differs from its source tree. Anything that
/// cannot be compared (the source is gone, a read fails) counts as modified, so
/// teardown keeps the user's files rather than deleting what it cannot vouch for.
async fn dir_was_modified<S>(sys: &S, dest: &Path, source: &Path) -> bool
where
    S: ApplierSys + FsReadAsync,
{
    let mut stack = vec![(dest.to_path_buf(), source.to_path_buf())];
    while let Some((dest_dir, source_dir)) = stack.pop() {
        let (Ok(dest_entries), Ok(source_entries)) = (
            sys.fs_read_dir_async(&dest_dir).await,
            sys.fs_read_dir_async(&source_dir).await,
        ) else {
            return true;
        };
        let names = |entries: &[PathBuf]| {
            let mut names: Vec<_> =
                entries.iter().filter_map(|e| e.file_name()).collect();
            names.sort();
            names.into_iter().map(|n| n.to_owned()).collect::<Vec<_>>()
        };
        if names(&dest_entries) != names(&source_entries) {
            return true;
        }
        for dest_entry in dest_entries {
            let Some(name) = dest_entry.file_name() else {
                continue;
            };
            let source_entry = source_dir.join(name);
            let dest_is_link =
                sys.fs_is_symlink_no_err_async(&dest_entry).await;
            // A projected symlink replaced by a file (or the reverse) is a
            // change even when the bytes match.
            if dest_is_link
                != sys.fs_is_symlink_no_err_async(&source_entry).await
            {
                return true;
            }
            if dest_is_link {
                // A symlink is compared by where it points, not followed. One
                // that points elsewhere than the source's (or cannot be read)
                // is the user's change.
                match (
                    sys.fs_read_link_async(&dest_entry).await,
                    sys.fs_read_link_async(&source_entry).await,
                ) {
                    (Ok(a), Ok(b)) if a == b => continue,
                    _ => return true,
                }
            }
            if sys.fs_is_dir_no_err_async(&dest_entry).await {
                stack.push((dest_entry, source_entry));
                continue;
            }
            match (
                sys.fs_read_async(&dest_entry).await,
                sys.fs_read_async(&source_entry).await,
            ) {
                (Ok(a), Ok(b)) if a == b => {}
                _ => return true,
            }
        }
    }
    false
}

pub(crate) async fn remove_path<S: ApplierSys>(
    sys: &S,
    path: &Path,
) -> Result<bool> {
    if !sys.fs_is_symlink_no_err_async(path).await
        && !sys.fs_exists_no_err_async(path).await
    {
        return Ok(false);
    }

    let is_real_dir = sys.fs_is_dir_no_err_async(path).await
        && !sys.fs_is_symlink_no_err_async(path).await;
    if is_real_dir || sys.fs_remove_file_async(path).await.is_err() {
        sys.fs_remove_dir_all_async(path).await?;
    }

    Ok(true)
}

/// Remove now-empty ancestor directories of a removed dest, stopping at the
/// first non-empty directory or at the workspace root.
pub(crate) async fn prune_empty_ancestors<S: ApplierSys>(
    sys: &S,
    workspace_root: &Path,
    dest: &Path,
) {
    let mut current = dest.parent().map(Path::to_path_buf);

    while let Some(dir) = current {
        if dir == workspace_root || !dir.starts_with(workspace_root) {
            break;
        }
        match sys.fs_read_dir_async(&dir).await {
            Ok(entries) if entries.is_empty() => {
                if sys.fs_remove_dir_all_async(&dir).await.is_err() {
                    break;
                }
            }
            _ => break,
        }
        current = dir.parent().map(Path::to_path_buf);
    }
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(s, "{b:02x}");
    }
    s
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    use super::*;
    use std::borrow::Cow;

    use system_traits::{
        BaseFsCreateDir, BaseFsCreateDirAsync, BaseFsOpen, BaseFsRead,
        BaseFsRemoveFile, BaseFsRename, BaseFsWrite, CreateDirOptions,
        FsMetadata, FsRead, OpenOptions,
        impls::{InMemorySys, RealSys},
    };

    /// A real filesystem whose rename can be made to fail, so a save can be
    /// interrupted between staging and publication.
    #[derive(Clone)]
    struct FlakySys {
        inner: RealSys,
        fail_rename: Arc<AtomicBool>,
    }

    impl FlakySys {
        fn new() -> Self {
            Self {
                inner: RealSys,
                fail_rename: Arc::new(AtomicBool::new(false)),
            }
        }

        fn fail_renames(&self, fail: bool) {
            self.fail_rename.store(fail, Ordering::SeqCst);
        }
    }

    #[async_trait::async_trait]
    impl BaseFsCreateDirAsync for FlakySys {
        async fn base_fs_create_dir_async(
            &self,
            path: &Path,
            options: &CreateDirOptions,
        ) -> std::io::Result<()> {
            self.inner.base_fs_create_dir_async(path, options).await
        }
    }

    impl BaseFsOpen for FlakySys {
        type File = <RealSys as BaseFsOpen>::File;

        fn base_fs_open(
            &self,
            path: &Path,
            options: &OpenOptions,
        ) -> std::io::Result<Self::File> {
            self.inner.base_fs_open(path, options)
        }
    }

    impl BaseFsRead for FlakySys {
        fn base_fs_read(
            &self,
            path: &Path,
        ) -> std::io::Result<Cow<'static, [u8]>> {
            self.inner.base_fs_read(path)
        }
    }

    impl BaseFsWrite for FlakySys {
        fn base_fs_write(
            &self,
            path: &Path,
            data: &[u8],
        ) -> std::io::Result<()> {
            self.inner.base_fs_write(path, data)
        }
    }

    impl BaseFsCreateDir for FlakySys {
        fn base_fs_create_dir(
            &self,
            path: &Path,
            options: &CreateDirOptions,
        ) -> std::io::Result<()> {
            self.inner.base_fs_create_dir(path, options)
        }
    }

    impl BaseFsRename for FlakySys {
        fn base_fs_rename(
            &self,
            from: &Path,
            to: &Path,
        ) -> std::io::Result<()> {
            if self.fail_rename.load(Ordering::SeqCst) {
                return Err(std::io::Error::other("injected rename failure"));
            }
            self.inner.base_fs_rename(from, to)
        }
    }

    impl BaseFsRemoveFile for FlakySys {
        fn base_fs_remove_file(&self, path: &Path) -> std::io::Result<()> {
            self.inner.base_fs_remove_file(path)
        }
    }

    #[tokio::test]
    async fn a_failed_save_leaves_the_previous_ledger_byte_for_byte() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("links.json");
        let sys = FlakySys::new();
        let ledger = Ledger::from_links(vec![LedgerLink {
            source_id: "s".to_string(),
            dest: "d".to_string(),
            target: "t".to_string(),
            kind: ResolvedKind::Symlink,
            source_pin: "p".to_string(),
            backup: None,
        }]);
        save(&sys, &path, &ledger).await.unwrap();
        let before = std::fs::read(&path).unwrap();
        assert!(
            String::from_utf8_lossy(&before).contains("\"version\": \"1.0.0\""),
            "the save keeps the current JSON version"
        );

        sys.fail_renames(true);
        let mut changed = ledger.clone();
        changed.links_mut().clear();
        let error = save(&sys, &path, &changed).await.unwrap_err();
        assert!(
            error.to_string().contains("rename"),
            "unexpected error: {error}"
        );
        assert_eq!(
            std::fs::read(&path).unwrap(),
            before,
            "a failed save must not replace or truncate the ledger"
        );
        assert!(
            std::fs::read_dir(dir.path())
                .unwrap()
                .filter_map(Result::ok)
                .all(|entry| {
                    !entry
                        .file_name()
                        .to_string_lossy()
                        .starts_with(".omni-atomic-")
                }),
            "the staging file is cleaned up"
        );

        sys.fail_renames(false);
        save(&sys, &path, &changed).await.unwrap();
        let after: Ledger =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(after, changed);
    }

    #[tokio::test]
    async fn an_in_memory_caller_keeps_the_guard_in_the_virtual_filesystem() {
        let host = tempfile::tempdir().unwrap();
        let path = host.path().join("links.json");
        let sys = InMemorySys::default();

        save(&sys, &path, &Ledger::default()).await.unwrap();

        assert!(sys.fs_exists(&path).unwrap(), "ledger in the virtual fs");
        assert_eq!(
            &*sys
                .fs_read(crate::migration::chain_path_for(&path))
                .unwrap(),
            crate::migration::chain_bytes()
        );
        assert!(
            sys.fs_exists(&crate::ledger::guard_path_for(&path))
                .unwrap(),
            "guard in the virtual fs"
        );
        assert_eq!(
            std::fs::read_dir(host.path()).unwrap().count(),
            0,
            "nothing may be written to the host path"
        );
    }

    #[tokio::test]
    async fn a_missing_ledger_is_absent_but_a_read_error_blocks_saving() {
        let dir = tempfile::tempdir().unwrap();
        let (_, bad, blocked) =
            load_guarded(&RealSys, &dir.path().join("none.json")).await;
        assert!(bad.is_none() && !blocked);

        // A directory in place of the file fails with a non-NotFound error.
        let (_, bad, blocked) = load_guarded(&RealSys, dir.path()).await;
        assert!(bad.is_some() && blocked);

        let corrupt = dir.path().join("bad.json");
        std::fs::write(&corrupt, "{").unwrap();
        let (_, bad, blocked) = load_guarded(&RealSys, &corrupt).await;
        assert!(bad.is_some() && !blocked);
    }

    #[tokio::test]
    async fn a_ledger_from_a_newer_version_blocks_saving() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("links.json");
        // Valid JSON an older omni cannot interpret: not corruption, and
        // overwriting it would drop links the newer omni recorded.
        for doc in [
            r#"{"version":"2.0.0","links":[],"extra":1}"#,
            r#"{"version":"2.0.0","entries":{}}"#,
        ] {
            std::fs::write(&path, doc).unwrap();
            let (ledger, bad, blocked) = load_guarded(&RealSys, &path).await;
            assert!(ledger.links().is_empty());
            assert!(blocked, "{doc}");
            let bad = bad.expect("reported");
            assert!(bad.reason.contains("2.0.0"), "{}", bad.reason);
        }
        // Corruption, with no readable version, stays rebuildable.
        for doc in ["{", "[]", r#"{"links":[]}"#, r#"{"version":7}"#] {
            std::fs::write(&path, doc).unwrap();
            let (_, bad, blocked) = load_guarded(&RealSys, &path).await;
            assert!(bad.is_some() && !blocked, "{doc}");
        }
    }

    #[tokio::test]
    async fn a_foreign_chain_sidecar_blocks_loading_and_saving() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("links.json");
        std::fs::write(&path, r#"{"version":"1.0.0","links":[]}"#).unwrap();
        std::fs::write(
            crate::migration::chain_path_for(&path),
            b"source-pins\n",
        )
        .unwrap();

        let (ledger, bad, blocked) = load_guarded(&RealSys, &path).await;
        assert!(ledger.links().is_empty());
        assert!(blocked, "a foreign chain marker must block mutation");
        let bad = bad.expect("reported");
        assert!(bad.reason.contains("different chain"), "{}", bad.reason);

        // The legacy chain marker is accepted.
        std::fs::write(
            crate::migration::chain_path_for(&path),
            crate::migration::chain_bytes(),
        )
        .unwrap();
        let (_, bad, blocked) = load_guarded(&RealSys, &path).await;
        assert!(bad.is_none() && !blocked);
    }

    #[test]
    fn ledger_serde_round_trips() {
        let ledger = Ledger::from_links(vec![LedgerLink {
            source_id: "team-ai-skills".to_string(),
            dest: ".cursor/rules/main.md".to_string(),
            target: "/abs/src/main.md".to_string(),
            kind: ResolvedKind::Symlink,
            source_pin: "deadbeef".to_string(),
            backup: None,
        }]);
        let json = serde_json::to_string(&ledger).unwrap();
        let back: Ledger = serde_json::from_str(&json).unwrap();
        assert_eq!(ledger, back);
    }

    #[test]
    fn ledger_wire_shape_is_version_tagged() {
        // The versioned enum must serialize to the same `{version, links}`
        // object the pre-enum struct used, so existing files keep parsing.
        let json = r#"{"version":"1.0.0","links":[]}"#;
        let ledger: Ledger = serde_json::from_str(json).unwrap();
        assert_eq!(ledger, Ledger::default());
        assert_eq!(serde_json::to_string(&ledger).unwrap(), json);
    }

    #[tokio::test]
    async fn corrupt_ledger_is_treated_as_empty() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("links.json");
        std::fs::write(&path, b"{ not valid json").unwrap();

        let ledger = load(&RealSys, &path).await;
        assert!(ledger.links().is_empty());

        // ...and the caller can tell the user.
        let (_, bad) = load_checked(&RealSys, &path).await;
        let bad = bad.expect("an unreadable ledger is reported");
        assert!(bad.path.ends_with("links.json"));
    }

    #[tokio::test]
    async fn absent_ledger_is_not_reported() {
        let dir = tempfile::tempdir().unwrap();
        let (_, bad) =
            load_checked(&RealSys, &dir.path().join("links.json")).await;
        assert!(bad.is_none());
    }

    #[tokio::test]
    async fn absent_ledger_is_empty() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = load(&RealSys, &dir.path().join("links.json")).await;
        assert_eq!(ledger, Ledger::default());
    }

    #[tokio::test]
    async fn unlink_never_touches_unrecorded_files() {
        let dir = tempfile::tempdir().unwrap();
        let unrecorded = dir.path().join("keep.txt");
        std::fs::write(&unrecorded, b"user data").unwrap();

        let mut ledger = Ledger::default();
        let report = unlink(
            &RealSys,
            dir.path(),
            &mut ledger,
            "nonexistent",
            BackupHandling::Leave,
        )
        .await
        .unwrap();

        assert!(report.removed.is_empty());
        assert!(unrecorded.exists());
    }

    #[tokio::test]
    async fn unlink_preserves_modified_copy() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source.txt");
        std::fs::write(&source, b"original").unwrap();
        let dest = dir.path().join("dest.txt");
        std::fs::write(&dest, b"user edited this").unwrap();

        let mut ledger = Ledger::from_links(vec![LedgerLink {
            source_id: "id".to_string(),
            dest: "dest.txt".to_string(),
            target: source.to_string_lossy().into_owned(),
            kind: ResolvedKind::Copy,
            source_pin: "x".to_string(),
            backup: None,
        }]);

        let report = unlink(
            &RealSys,
            dir.path(),
            &mut ledger,
            "id",
            BackupHandling::Leave,
        )
        .await
        .unwrap();

        assert!(report.removed.is_empty());
        assert_eq!(report.warnings.len(), 1);
        assert!(dest.exists(), "modified copy must be preserved");
        assert_eq!(ledger.links().len(), 1, "link kept in ledger");
    }

    #[tokio::test]
    async fn unlink_removes_unmodified_copy() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source.txt");
        std::fs::write(&source, b"same").unwrap();
        let dest = dir.path().join("dest.txt");
        std::fs::write(&dest, b"same").unwrap();

        let mut ledger = Ledger::from_links(vec![LedgerLink {
            source_id: "id".to_string(),
            dest: "dest.txt".to_string(),
            target: source.to_string_lossy().into_owned(),
            kind: ResolvedKind::Copy,
            source_pin: "x".to_string(),
            backup: None,
        }]);

        let report = unlink(
            &RealSys,
            dir.path(),
            &mut ledger,
            "id",
            BackupHandling::Leave,
        )
        .await
        .unwrap();

        assert_eq!(report.removed.len(), 1);
        assert!(!dest.exists());
        assert!(ledger.links().is_empty());
    }

    #[tokio::test]
    async fn unlink_matches_a_bundle_prefix_but_not_a_lookalike() {
        let dir = tempfile::tempdir().unwrap();
        let make_symlink = |name: &str| {
            let target = dir.path().join(format!("{name}-target"));
            std::fs::write(&target, b"data").unwrap();
            let dest = dir.path().join(name);
            #[cfg(unix)]
            std::os::unix::fs::symlink(&target, &dest).unwrap();
            #[cfg(windows)]
            std::os::windows::fs::symlink_file(&target, &dest).unwrap();
        };
        make_symlink("a");
        make_symlink("b");
        make_symlink("c");

        let link = |source_id: &str, dest: &str| LedgerLink {
            source_id: source_id.to_string(),
            dest: dest.to_string(),
            target: dir
                .path()
                .join(format!("{dest}-target"))
                .to_string_lossy()
                .into_owned(),
            kind: ResolvedKind::Symlink,
            source_pin: "x".to_string(),
            backup: None,
        };
        let mut ledger = Ledger::from_links(vec![
            link("org::team-a", "a"),
            link("org::team-b", "b"),
            // A lookalike top-level id sharing a text prefix but not a `::`
            // boundary must be untouched.
            link("org-standard", "c"),
        ]);

        let report = unlink(
            &RealSys,
            dir.path(),
            &mut ledger,
            "org",
            BackupHandling::Leave,
        )
        .await
        .unwrap();

        assert_eq!(report.removed.len(), 2, "both org::* members removed");
        let kept: Vec<&str> = ledger
            .links()
            .iter()
            .map(|l| l.source_id.as_str())
            .collect();
        assert_eq!(kept, vec!["org-standard"], "the lookalike is untouched");
    }

    #[tokio::test]
    async fn unlink_can_target_a_single_member_subtree() {
        let dir = tempfile::tempdir().unwrap();
        let make_symlink = |name: &str| {
            let target = dir.path().join(format!("{name}-target"));
            std::fs::write(&target, b"data").unwrap();
            let dest = dir.path().join(name);
            #[cfg(unix)]
            std::os::unix::fs::symlink(&target, &dest).unwrap();
            #[cfg(windows)]
            std::os::windows::fs::symlink_file(&target, &dest).unwrap();
        };
        make_symlink("a");
        make_symlink("b");

        let link = |source_id: &str, dest: &str| LedgerLink {
            source_id: source_id.to_string(),
            dest: dest.to_string(),
            target: dir
                .path()
                .join(format!("{dest}-target"))
                .to_string_lossy()
                .into_owned(),
            kind: ResolvedKind::Symlink,
            source_pin: "x".to_string(),
            backup: None,
        };
        let mut ledger = Ledger::from_links(vec![
            link("org::team-a", "a"),
            link("org::team-b", "b"),
        ]);

        let report = unlink(
            &RealSys,
            dir.path(),
            &mut ledger,
            "org::team-a",
            BackupHandling::Leave,
        )
        .await
        .unwrap();

        assert_eq!(report.removed.len(), 1);
        let kept: Vec<&str> = ledger
            .links()
            .iter()
            .map(|l| l.source_id.as_str())
            .collect();
        assert_eq!(
            kept,
            vec!["org::team-b"],
            "only the targeted subtree is torn down"
        );
    }

    #[tokio::test]
    async fn prune_removes_symlink_with_deleted_target() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target.txt");
        std::fs::write(&target, b"data").unwrap();
        let dest = dir.path().join("dest.txt");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&target, &dest).unwrap();
        #[cfg(windows)]
        std::os::windows::fs::symlink_file(&target, &dest).unwrap();
        // Deleting the target leaves a dangling symlink the ledger still tracks.
        std::fs::remove_file(&target).unwrap();

        let mut ledger = Ledger::from_links(vec![LedgerLink {
            source_id: "id".to_string(),
            dest: "dest.txt".to_string(),
            target: target.to_string_lossy().into_owned(),
            kind: ResolvedKind::Symlink,
            source_pin: "x".to_string(),
            backup: None,
        }]);

        let report = prune(&RealSys, dir.path(), &mut ledger).await.unwrap();

        assert_eq!(report.removed.len(), 1);
        assert!(ledger.links().is_empty());
        assert!(std::fs::symlink_metadata(&dest).is_err());
    }

    #[tokio::test]
    async fn prune_keeps_healthy_symlink() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target.txt");
        std::fs::write(&target, b"data").unwrap();
        let dest = dir.path().join("dest.txt");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&target, &dest).unwrap();
        #[cfg(windows)]
        std::os::windows::fs::symlink_file(&target, &dest).unwrap();

        let mut ledger = Ledger::from_links(vec![LedgerLink {
            source_id: "id".to_string(),
            dest: "dest.txt".to_string(),
            target: target.to_string_lossy().into_owned(),
            kind: ResolvedKind::Symlink,
            source_pin: "x".to_string(),
            backup: None,
        }]);

        let report = prune(&RealSys, dir.path(), &mut ledger).await.unwrap();

        assert!(report.removed.is_empty());
        assert_eq!(ledger.links().len(), 1);
    }

    #[test]
    fn backup_handling_serde_round_trips_kebab_case() {
        for (value, wire) in [
            (BackupHandling::Leave, "\"leave\""),
            (BackupHandling::Clean, "\"clean\""),
            (BackupHandling::Restore, "\"restore\""),
        ] {
            let json = serde_json::to_string(&value).unwrap();
            assert_eq!(json, wire);
            let back: BackupHandling = serde_json::from_str(&json).unwrap();
            assert_eq!(value, back);
        }
    }

    #[test]
    fn backup_handling_defaults_to_leave() {
        assert_eq!(BackupHandling::default(), BackupHandling::Leave);
    }

    fn copy_link(source_id: &str, dest: &str, target: &Path) -> LedgerLink {
        LedgerLink {
            source_id: source_id.to_string(),
            dest: dest.to_string(),
            target: target.to_string_lossy().into_owned(),
            kind: ResolvedKind::Copy,
            source_pin: "x".to_string(),
            backup: None,
        }
    }

    #[tokio::test]
    async fn retain_sources_removes_orphan_and_keeps_configured() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source.txt");
        std::fs::write(&source, b"same").unwrap();

        let orphan = dir.path().join("orphan.txt");
        std::fs::write(&orphan, b"same").unwrap();
        let kept = dir.path().join("kept.txt");
        std::fs::write(&kept, b"same").unwrap();

        let mut ledger = Ledger::from_links(vec![
            copy_link("gone", "orphan.txt", &source),
            copy_link("present", "kept.txt", &source),
        ]);

        let keep_ids: HashSet<&str> = ["present"].into_iter().collect();
        let report =
            retain_sources(&RealSys, dir.path(), &mut ledger, &keep_ids)
                .await
                .unwrap();

        assert_eq!(report.removed.len(), 1);
        assert!(!orphan.exists(), "orphan dest removed");
        assert!(kept.exists(), "configured dest untouched");
        assert_eq!(ledger.links().len(), 1);
        assert_eq!(ledger.links()[0].source_id, "present");
    }

    #[tokio::test]
    async fn retain_sources_keeps_and_warns_modified_copy() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source.txt");
        std::fs::write(&source, b"original").unwrap();
        let dest = dir.path().join("dest.txt");
        std::fs::write(&dest, b"user edited").unwrap();

        let mut ledger =
            Ledger::from_links(vec![copy_link("gone", "dest.txt", &source)]);

        let keep_ids: HashSet<&str> = HashSet::new();
        let report =
            retain_sources(&RealSys, dir.path(), &mut ledger, &keep_ids)
                .await
                .unwrap();

        assert!(report.removed.is_empty());
        assert_eq!(report.warnings.len(), 1);
        assert!(dest.exists(), "edited copy preserved");
        assert_eq!(ledger.links().len(), 1, "kept link stays recorded");
    }

    #[tokio::test]
    async fn retain_sources_prunes_empty_ancestors() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source.txt");
        std::fs::write(&source, b"same").unwrap();
        let nested = dir.path().join("a/b/c/dest.txt");
        std::fs::create_dir_all(nested.parent().unwrap()).unwrap();
        std::fs::write(&nested, b"same").unwrap();

        let mut ledger = Ledger::from_links(vec![copy_link(
            "gone",
            "a/b/c/dest.txt",
            &source,
        )]);

        let keep_ids: HashSet<&str> = HashSet::new();
        retain_sources(&RealSys, dir.path(), &mut ledger, &keep_ids)
            .await
            .unwrap();

        assert!(!dir.path().join("a").exists(), "empty ancestors pruned");
    }

    #[tokio::test]
    async fn plan_retain_sources_reports_without_touching_disk() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source.txt");
        std::fs::write(&source, b"original").unwrap();
        let removable = dir.path().join("removable.txt");
        std::fs::write(&removable, b"original").unwrap();
        let edited = dir.path().join("edited.txt");
        std::fs::write(&edited, b"changed").unwrap();

        let ledger = Ledger::from_links(vec![
            copy_link("gone", "removable.txt", &source),
            copy_link("gone", "edited.txt", &source),
        ]);

        let keep_ids: HashSet<&str> = HashSet::new();
        let report =
            plan_retain_sources(&RealSys, dir.path(), &ledger, &keep_ids)
                .await
                .unwrap();

        assert_eq!(report.removed.len(), 1, "only the unmodified copy");
        assert_eq!(report.warnings.len(), 1, "edited copy reported as warning");
        assert!(removable.exists(), "dry-run touches nothing");
        assert!(edited.exists());
        assert_eq!(ledger.links().len(), 2, "ledger unchanged");
    }

    #[tokio::test]
    async fn unlink_clean_deletes_backup() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source.txt");
        std::fs::write(&source, b"same").unwrap();
        let dest = dir.path().join("dest.txt");
        std::fs::write(&dest, b"same").unwrap();
        let backup = dir.path().join("dest.txt.bak.1");
        std::fs::write(&backup, b"pre-existing").unwrap();

        let mut link = copy_link("id", "dest.txt", &source);
        link.backup = Some("dest.txt.bak.1".to_string());
        let mut ledger = Ledger::from_links(vec![link]);

        unlink(
            &RealSys,
            dir.path(),
            &mut ledger,
            "id",
            BackupHandling::Clean,
        )
        .await
        .unwrap();

        assert!(!dest.exists());
        assert!(!backup.exists(), "backup deleted");
    }

    #[tokio::test]
    async fn unlink_restore_renames_backup_back() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source.txt");
        std::fs::write(&source, b"same").unwrap();
        let dest = dir.path().join("dest.txt");
        std::fs::write(&dest, b"same").unwrap();
        let backup = dir.path().join("dest.txt.bak.1");
        std::fs::write(&backup, b"pre-existing").unwrap();

        let mut link = copy_link("id", "dest.txt", &source);
        link.backup = Some("dest.txt.bak.1".to_string());
        let mut ledger = Ledger::from_links(vec![link]);

        let report = unlink(
            &RealSys,
            dir.path(),
            &mut ledger,
            "id",
            BackupHandling::Restore,
        )
        .await
        .unwrap();

        assert_eq!(report.restored.len(), 1);
        assert!(!backup.exists(), "backup moved");
        assert!(dest.exists(), "backup restored to destination");
        assert_eq!(std::fs::read(&dest).unwrap(), b"pre-existing");
    }

    #[tokio::test]
    async fn unlink_restore_keeps_edited_copy_and_backup() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source.txt");
        std::fs::write(&source, b"original").unwrap();
        let dest = dir.path().join("dest.txt");
        std::fs::write(&dest, b"user edited").unwrap();
        let backup = dir.path().join("dest.txt.bak.1");
        std::fs::write(&backup, b"pre-existing").unwrap();

        let mut link = copy_link("id", "dest.txt", &source);
        link.backup = Some("dest.txt.bak.1".to_string());
        let mut ledger = Ledger::from_links(vec![link]);

        let report = unlink(
            &RealSys,
            dir.path(),
            &mut ledger,
            "id",
            BackupHandling::Restore,
        )
        .await
        .unwrap();

        assert!(report.restored.is_empty());
        assert_eq!(report.warnings.len(), 2, "kept-copy and skipped-restore");
        assert_eq!(std::fs::read(&dest).unwrap(), b"user edited");
        assert!(backup.exists(), "backup left in place");
        assert_eq!(ledger.links().len(), 1);
    }

    #[tokio::test]
    async fn unlink_restore_missing_backup_warns_and_skips() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source.txt");
        std::fs::write(&source, b"same").unwrap();
        let dest = dir.path().join("dest.txt");
        std::fs::write(&dest, b"same").unwrap();

        let mut link = copy_link("id", "dest.txt", &source);
        link.backup = Some("dest.txt.bak.1".to_string());
        let mut ledger = Ledger::from_links(vec![link]);

        let report = unlink(
            &RealSys,
            dir.path(),
            &mut ledger,
            "id",
            BackupHandling::Restore,
        )
        .await
        .unwrap();

        assert_eq!(report.removed.len(), 1);
        assert!(report.restored.is_empty());
        assert_eq!(report.warnings.len(), 1, "missing backup warned");
        assert!(!dest.exists());
    }

    #[tokio::test]
    async fn unlink_leave_keeps_backup() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source.txt");
        std::fs::write(&source, b"same").unwrap();
        let dest = dir.path().join("dest.txt");
        std::fs::write(&dest, b"same").unwrap();
        let backup = dir.path().join("dest.txt.bak.1");
        std::fs::write(&backup, b"pre-existing").unwrap();

        let mut link = copy_link("id", "dest.txt", &source);
        link.backup = Some("dest.txt.bak.1".to_string());
        let mut ledger = Ledger::from_links(vec![link]);

        unlink(
            &RealSys,
            dir.path(),
            &mut ledger,
            "id",
            BackupHandling::Leave,
        )
        .await
        .unwrap();

        assert!(!dest.exists());
        assert!(backup.exists(), "backup untouched under Leave");
    }

    #[tokio::test]
    async fn an_edited_projected_directory_counts_as_modified() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src");
        let dst = dir.path().join("dst");
        for root in [&src, &dst] {
            std::fs::create_dir_all(root.join("sub")).unwrap();
            std::fs::write(root.join("a.txt"), b"a").unwrap();
            std::fs::write(root.join("sub/b.txt"), b"b").unwrap();
        }
        let source = src.to_string_lossy().into_owned();
        let sys = RealSys;

        assert!(!copy_was_modified(&sys, &dst, &source).await, "identical");

        std::fs::write(dst.join("sub/b.txt"), b"edited").unwrap();
        assert!(copy_was_modified(&sys, &dst, &source).await, "edited file");
        std::fs::write(dst.join("sub/b.txt"), b"b").unwrap();

        std::fs::write(dst.join("extra.txt"), b"mine").unwrap();
        assert!(copy_was_modified(&sys, &dst, &source).await, "added file");
        std::fs::remove_file(dst.join("extra.txt")).unwrap();

        std::fs::remove_dir_all(&src).unwrap();
        assert!(
            copy_was_modified(&sys, &dst, &source).await,
            "an unverifiable copy is kept"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_retargeted_symlink_inside_a_projected_directory_counts_as_modified()
     {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src");
        let dst = dir.path().join("dst");
        for root in [&src, &dst] {
            std::fs::create_dir_all(root).unwrap();
            std::os::unix::fs::symlink("original", root.join("link")).unwrap();
        }
        let source = src.to_string_lossy().into_owned();
        assert!(!copy_was_modified(&RealSys, &dst, &source).await);

        std::fs::remove_file(dst.join("link")).unwrap();
        std::os::unix::fs::symlink("custom", dst.join("link")).unwrap();
        assert!(copy_was_modified(&RealSys, &dst, &source).await);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_symlink_replaced_by_a_file_with_the_same_bytes_counts_as_modified()
     {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src");
        let dst = dir.path().join("dst");
        for root in [&src, &dst] {
            std::fs::create_dir_all(root).unwrap();
            std::fs::write(root.join("real.txt"), b"same").unwrap();
        }
        std::os::unix::fs::symlink("real.txt", src.join("link")).unwrap();
        // The user swapped the projected link for a regular file of equal bytes.
        std::fs::write(dst.join("link"), b"same").unwrap();

        let source = src.to_string_lossy().into_owned();
        assert!(copy_was_modified(&RealSys, &dst, &source).await);
    }
}
