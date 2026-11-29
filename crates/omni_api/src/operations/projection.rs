use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use omni_configuration_discovery::ConfigurationDiscovery;
use omni_configurations::{
    OwnedProjectionBody, OwnedProjectionConfiguration, ProjectionProfile,
    SourceConfig, types::SingleOrMany,
};
use omni_context::{Context, ContextSys};
use omni_meta::{
    DEFAULT_META_PROJECTION_DEPTH, Materialized, MetaExpand, Node,
    SourceIdentity, expand, matches as meta_matches,
};
use omni_projection_configurations::Projection;
pub use omni_projections::BackupHandling;
use omni_projections::{
    ApplierSys, ConflictReport, LinkState, ProjectionError, ResolvedSource,
    SourcePlan, SyncParams, apply_source, collision_conflicts,
    existing_file_conflicts, plan_source,
};
use omni_remote_source::{
    RemoteSourceRef, lease::LeaseSet, manager::RemoteSourceManager,
    sys::RemoteSourceSys,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use system_traits::{FsCanonicalizeAsync, FsReadAsync};

// ── Request / response types ────────────────────────────────────────────────

/// Parameters for [`handle_projection_sync`].
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct ProjectionSyncRequest {
    /// Compute the full plan without touching the filesystem.
    pub dry_run: bool,
    /// Re-apply and repair every link even when its pin is unchanged.
    pub force: bool,
    /// Re-resolve mutable git revisions (e.g. branches) before applying.
    pub update: bool,
    /// Limit the pass to the projection source with this `id`.
    pub source: Option<String>,
    /// Override the maximum meta-bundle nesting depth. `None` uses the
    /// default backstop.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_depth: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct PlannedLinkInfo {
    pub source_id: String,
    pub dest: String,
    pub target: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct AppliedLinkInfo {
    pub dest: String,
    pub kind: String,
    pub backup: Option<String>,
    pub skipped: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ProjectionSyncResponse {
    pub dry_run: bool,
    pub planned: Vec<PlannedLinkInfo>,
    pub applied: Vec<AppliedLinkInfo>,
    pub removed: Vec<String>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct ProjectionStatusRequest {
    pub verbose: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct StatusEntryInfo {
    pub source_id: String,
    pub dest: String,
    pub state: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ProjectionStatusResponse {
    pub entries: Vec<StatusEntryInfo>,
    pub ok: usize,
    pub missing: usize,
    pub broken: usize,
    pub drifted: usize,
    pub has_problems: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ProjectionUnlinkRequest {
    pub id: String,
    /// How to dispose of each removed link's recorded backup. Absent means
    /// leave backups in place.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backup_handling: Option<BackupHandling>,
}

impl ProjectionUnlinkRequest {
    /// Resolve the effective backup handling, defaulting to `Leave`.
    fn resolved_backup_handling(&self) -> BackupHandling {
        self.backup_handling.unwrap_or_default()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ProjectionUnlinkResponse {
    pub removed: Vec<String>,
    pub restored: Vec<String>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct ProjectionPruneRequest {
    pub dry_run: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ProjectionPruneResponse {
    pub dry_run: bool,
    pub removed: Vec<String>,
}

// ── The system surface a projection pass needs ──────────────────────────────

/// Everything a projection sync/teardown pass requires from a system handle.
///
/// The sync `FsWrite`/`FsCreateDirAll`/`FsOpen`/`FsRename`/`FsRemoveFile`
/// bounds back the guarded, atomic ledger publisher. `ContextSys` already
/// supplies the `Clone + Send + Sync + 'static` bounds that the blocking
/// publisher needs.
pub trait ProjectionSys:
    ContextSys
    + RemoteSourceSys
    + ApplierSys
    + FsReadAsync
    + FsCanonicalizeAsync
    + system_traits::FsWrite
    + system_traits::FsCreateDirAll
    + system_traits::FsOpen
    + system_traits::FsRename
    + system_traits::FsRemoveFile
{
}
impl<T> ProjectionSys for T where
    T: ContextSys
        + RemoteSourceSys
        + ApplierSys
        + FsReadAsync
        + FsCanonicalizeAsync
        + system_traits::FsWrite
        + system_traits::FsCreateDirAll
        + system_traits::FsOpen
        + system_traits::FsRename
        + system_traits::FsRemoveFile
{
}

// ── Operations ──────────────────────────────────────────────────────────────

/// A source materialized and planned, held so the whole-run preflight can run
/// over every source's plan before a single link is written.
struct PreparedSource {
    id: String,
    qualified_id: String,
    source_root: PathBuf,
    store_pin: Option<String>,
    routes: Vec<Projection>,
    plan: SourcePlan,
}

/// Resolve every configured projection source, plan and apply its links, and
/// persist the ledger. `resolve -> plan -> apply -> ledger -> retain -> lock`.
pub async fn handle_projection_sync<TSys>(
    ctx: &Context<TSys>,
    req: ProjectionSyncRequest,
    notices: &mut Vec<omni_messages::NoticeEvent>,
) -> eyre::Result<ProjectionSyncResponse>
where
    TSys: ProjectionSys,
    <TSys as system_traits::BaseFsOpen>::File:
        system_traits::FsFileLock + Send + 'static,
{
    let sys = ctx.sys().clone();
    let workspace_root = ctx.root_dir().to_path_buf();
    let env_files = env_file_names(ctx);

    let remote =
        crate::operations::remote_source::open_source_store(ctx, &sys).await?;

    // Pack-contributed projection sources (author-opt-in, `provides`-gated) join
    // the workspace's own list before expansion: their `local` paths are already
    // rebased onto the materialized pack root and their ids prefixed with the
    // pack qualified id, so they slot in as ordinary top-level sources.
    let packs = ctx.workspace_configuration().packs.clone();
    let mut sources = ctx.workspace_configuration().projections.clone();
    // Leases on every checkout this sync reads (pack roots and projection
    // sources). Held until the function returns, after the last file is
    // projected, so a concurrent `remote-sources prune` cannot delete a source
    // mid-sync.
    let leases = LeaseSet::new();
    let mut pack_refs = Vec::new();
    let mut non_local_ids = std::collections::HashSet::new();
    if !packs.is_empty() {
        let (expanded, refs) = omni_remote_source_contributors::expand_packs(
            &remote,
            &packs,
            &workspace_root,
            req.update,
            None,
        )
        .await?;
        pack_refs = refs;
        leases.absorb(&expanded.leases);
        non_local_ids = expanded.non_local_projection_ids();
        sources.extend(expanded.effective_projection_sources());
    }
    let sources = &sources;

    let mut response = ProjectionSyncResponse {
        dry_run: req.dry_run,
        planned: Vec::new(),
        applied: Vec::new(),
        removed: Vec::new(),
        warnings: Vec::new(),
    };

    let params = SyncParams {
        workspace_root: &workspace_root,
        env_files: &env_files,
        force: req.force,
        dry_run: req.dry_run,
    };

    // Expand every workspace source into its effective leaf sources, flattening
    // any meta bundles. All git/local materialization happens inside the
    // expander, which also records every git ref it pulls for GC retention.
    let expander = ProjectionMetaExpand {
        sys: &sys,
        remote: &remote,
        update: req.update,
        git_refs: Mutex::new(Vec::new()),
        leases: leases.clone(),
        non_local_ids: &non_local_ids,
        locality: omni_remote_source_contributors::Locality::default(),
    };
    let max_depth = req.max_depth.unwrap_or(DEFAULT_META_PROJECTION_DEPTH);
    let effective = expand(
        &expander,
        sources,
        &workspace_root,
        max_depth,
        req.source.as_deref(),
    )
    .await?;

    // A targeted `--source` that resolves to nothing is a hard error, not a
    // silent no-op.
    if let Some(arg) = &req.source
        && effective.is_empty()
    {
        return Err(eyre::eyre!("no projection source matches '{arg}'"));
    }

    // Expansion above may wait on source-store locks (materialization, pack
    // expansion, leases). The ledger guard is taken only after that, so it is
    // never held while waiting on a source-store or generator-session lock.
    // From here through publication it serializes the whole read-modify-write.
    let ledger_path = ledger_path(ctx);
    let ledger_guard = if req.dry_run {
        None
    } else {
        Some(omni_projections::begin_guard(&sys, &ledger_path).await?)
    };
    let (mut ledger, ledger_state) =
        load_ledger(&sys, &ledger_path, notices).await;
    if ledger_state == LedgerLoadState::Unreadable && !req.dry_run {
        eyre::bail!(
            "the projection ledger at {} could not be read; refusing to apply links that could not be recorded",
            ledger_path.display()
        );
    }
    let prior_ledger = ledger.clone();

    // A targeted run never garbage-collects, so a member dropped from a re-read
    // bundle manifest keeps its links. Warn (naming the member and its lingering
    // links) and point the user at a full sync to reconcile.
    if let Some(arg) = &req.source {
        let live: HashSet<&str> =
            effective.iter().map(|e| e.qualified_id.as_str()).collect();
        let mut dropped: std::collections::BTreeMap<&str, Vec<&str>> =
            std::collections::BTreeMap::new();
        for link in prior_ledger.links() {
            if meta_matches(&link.source_id, arg)
                && !live.contains(link.source_id.as_str())
            {
                dropped
                    .entry(link.source_id.as_str())
                    .or_default()
                    .push(link.dest.as_str());
            }
        }
        for (qualified_id, dests) in dropped {
            response.warnings.push(format!(
                "bundle member '{qualified_id}' is no longer present but still has {} lingering link(s) ({}); run a full `omni projection sync` to reconcile",
                dests.len(),
                dests.join(", ")
            ));
        }
    }

    // Every git ref pulled during expansion (meta repos and git children at any
    // depth) is recorded so a full sync can refresh the projection reference
    // set that guards the shared store from garbage collection.
    let all_git: Vec<RemoteSourceRef> = {
        let mut refs = expander.git_refs.into_inner().unwrap_or_default();
        refs.extend(pack_refs);
        refs
    };

    // Phase 1: plan every expanded source without writing.
    let mut prepared: Vec<PreparedSource> = Vec::new();
    for eff in effective {
        let plan = {
            let resolved = ResolvedSource {
                id: &eff.id,
                qualified_id: &eff.qualified_id,
                source_root: &eff.root,
                store_pin: eff.pin.clone(),
                projections: &eff.leaf,
            };
            plan_source(&sys, &resolved, &params).await?
        };

        prepared.push(PreparedSource {
            id: eff.id,
            qualified_id: eff.qualified_id,
            source_root: eff.root,
            store_pin: eff.pin,
            routes: eff.leaf,
            plan,
        });
    }

    // Phase 2: run the whole-run preflight over every planned link. A conflict
    // aborts before any filesystem write, in dry-run and real runs alike.
    let all_items: Vec<_> = prepared
        .iter()
        .flat_map(|p| p.plan.items.iter().cloned())
        .collect();
    let (duplicate_dests, nested) = collision_conflicts(&all_items);
    let existing =
        existing_file_conflicts(&sys, &all_items, &prior_ledger).await?;
    let report = ConflictReport {
        duplicate_dests,
        nested,
        existing,
    };
    if !report.is_empty() {
        return Err(ProjectionError::conflicts(report).into());
    }

    if req.dry_run {
        for prep in &prepared {
            response.planned.extend(prep.plan.planned.iter().map(|p| {
                PlannedLinkInfo {
                    source_id: p.source_id.clone(),
                    dest: p.dest.clone(),
                    target: p.source_abs.to_string_lossy().into_owned(),
                }
            }));
        }

        if req.source.is_none() {
            let keep_ids: HashSet<&str> =
                prepared.iter().map(|p| p.qualified_id.as_str()).collect();
            let report = omni_projections::plan_retain_sources(
                &sys,
                &workspace_root,
                &prior_ledger,
                &keep_ids,
            )
            .await?;
            response.removed.extend(
                report
                    .removed
                    .iter()
                    .map(|p| p.to_string_lossy().into_owned()),
            );
            response.warnings.extend(report.warnings);
        }

        return Ok(response);
    }

    // Phase 3: apply each source's plan and update the ledger.
    for prep in &prepared {
        let resolved = ResolvedSource {
            id: &prep.id,
            qualified_id: &prep.qualified_id,
            source_root: &prep.source_root,
            store_pin: prep.store_pin.clone(),
            projections: &prep.routes,
        };
        let outcome =
            apply_source(&sys, &resolved, &params, &prior_ledger, &prep.plan)
                .await?;

        response.planned.extend(outcome.planned.iter().map(|p| {
            PlannedLinkInfo {
                source_id: p.source_id.clone(),
                dest: p.dest.clone(),
                target: p.source_abs.to_string_lossy().into_owned(),
            }
        }));
        response.applied.extend(outcome.applied.iter().map(|a| {
            AppliedLinkInfo {
                dest: a.dest.clone(),
                kind: a.kind.to_string(),
                backup: a.backup.clone(),
                skipped: a.skipped,
            }
        }));
        response.removed.extend(
            outcome
                .removed
                .iter()
                .map(|p| p.to_string_lossy().into_owned()),
        );
        response.warnings.extend(outcome.warnings.iter().cloned());

        ledger
            .links_mut()
            .retain(|l| l.source_id != prep.qualified_id);
        ledger.links_mut().extend(outcome.links);
    }

    // Orphan reconciliation runs only on a full, unfiltered sync. A
    // `--source=X` run is targeted and idempotent: it must not touch any
    // other source's footprint, neither its ledger links nor its git
    // checkout. Both reconcilers are gated on the same condition so a git
    // source's links can never outlive its checkout.
    let full_sync = req.source.is_none();

    if full_sync {
        let keep_ids: HashSet<&str> =
            prepared.iter().map(|p| p.qualified_id.as_str()).collect();
        let report = omni_projections::retain_sources(
            &sys,
            &workspace_root,
            &mut ledger,
            &keep_ids,
        )
        .await?;
        response.removed.extend(
            report
                .removed
                .iter()
                .map(|p| p.to_string_lossy().into_owned()),
        );
        response.warnings.extend(report.warnings);
    }

    let guard = ledger_guard.expect("a real sync holds the ledger guard");
    omni_projections::save_locked(&sys, &ledger_path, &ledger, guard).await?;

    // Refresh the projection reference set on a full sync so `install`'s union
    // GC keeps every source this sync materialized. A targeted run sees only a
    // subset, so it leaves the recorded set untouched to avoid under-retaining.
    if full_sync {
        remote
            .update_refs_holding(
                "projection",
                omni_remote_source::refs::RefUpdate::ReplaceComplete,
                &all_git,
                &leases,
            )
            .await?;
    }
    remote.persist_pins().await?;

    Ok(response)
}

/// Classify every recorded link against the current filesystem. Read-only.
pub async fn handle_projection_status<TSys>(
    ctx: &Context<TSys>,
    _req: ProjectionStatusRequest,
    notices: &mut Vec<omni_messages::NoticeEvent>,
) -> eyre::Result<ProjectionStatusResponse>
where
    TSys: ContextSys,
{
    let sys = ctx.sys().clone();
    let workspace_root = ctx.root_dir().to_path_buf();

    let (ledger, _) = load_ledger(&sys, &ledger_path(ctx), notices).await;
    let report =
        omni_projections::status(&sys, &workspace_root, &ledger).await?;

    let mut resp = ProjectionStatusResponse {
        entries: Vec::new(),
        ok: 0,
        missing: 0,
        broken: 0,
        drifted: 0,
        has_problems: report.has_problems(),
    };

    for entry in &report.entries {
        match entry.state {
            LinkState::Ok => resp.ok += 1,
            LinkState::Missing => resp.missing += 1,
            LinkState::Broken => resp.broken += 1,
            LinkState::Drifted => resp.drifted += 1,
        }
        resp.entries.push(StatusEntryInfo {
            source_id: entry.source_id.clone(),
            dest: entry.dest.clone(),
            state: entry.state.to_string(),
        });
    }

    Ok(resp)
}

/// Remove only the ledger-recorded links for one source `id`.
pub async fn handle_projection_unlink<TSys>(
    ctx: &Context<TSys>,
    req: ProjectionUnlinkRequest,
    notices: &mut Vec<omni_messages::NoticeEvent>,
) -> eyre::Result<ProjectionUnlinkResponse>
where
    TSys: ContextSys
        + ApplierSys
        + FsReadAsync
        + system_traits::FsWrite
        + system_traits::FsCreateDirAll
        + system_traits::FsOpen
        + system_traits::FsRename
        + system_traits::FsRemoveFile,
    <TSys as system_traits::BaseFsOpen>::File:
        system_traits::FsFileLock + Send + 'static,
{
    let sys = ctx.sys().clone();
    let workspace_root = ctx.root_dir().to_path_buf();

    let ledger_path = ledger_path(ctx);
    let guard = omni_projections::begin_guard(&sys, &ledger_path).await?;
    let (mut ledger, ledger_state) =
        load_ledger(&sys, &ledger_path, notices).await;
    if ledger_state != LedgerLoadState::Ready {
        eyre::bail!(
            "the projection ledger at {} could not be read or parsed; refusing to unlink links that cannot be identified",
            ledger_path.display()
        );
    }
    let report = omni_projections::unlink(
        &sys,
        &workspace_root,
        &mut ledger,
        &req.id,
        req.resolved_backup_handling(),
    )
    .await?;
    omni_projections::save_locked(&sys, &ledger_path, &ledger, guard).await?;

    Ok(ProjectionUnlinkResponse {
        removed: report
            .removed
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect(),
        restored: report
            .restored
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect(),
        warnings: report.warnings,
    })
}

/// Remove ledger-recorded links whose destination has become a dangling
/// symlink. Never touches unrecorded files.
pub async fn handle_projection_prune<TSys>(
    ctx: &Context<TSys>,
    req: ProjectionPruneRequest,
    notices: &mut Vec<omni_messages::NoticeEvent>,
) -> eyre::Result<ProjectionPruneResponse>
where
    TSys: ContextSys
        + ApplierSys
        + system_traits::FsWrite
        + system_traits::FsCreateDirAll
        + system_traits::FsOpen
        + system_traits::FsRename
        + system_traits::FsRemoveFile,
    <TSys as system_traits::BaseFsOpen>::File:
        system_traits::FsFileLock + Send + 'static,
{
    let sys = ctx.sys().clone();
    let workspace_root = ctx.root_dir().to_path_buf();

    let ledger_path = ledger_path(ctx);

    if req.dry_run {
        // A prune preview classifies broken links without removing them and
        // takes no ledger guard.
        let (ledger, _) = load_ledger(&sys, &ledger_path, notices).await;
        let report =
            omni_projections::status(&sys, &workspace_root, &ledger).await?;
        let removed = report
            .entries
            .iter()
            .filter(|e| e.state == LinkState::Broken)
            .map(|e| {
                workspace_root.join(&e.dest).to_string_lossy().into_owned()
            })
            .collect();
        return Ok(ProjectionPruneResponse {
            dry_run: true,
            removed,
        });
    }

    let guard = omni_projections::begin_guard(&sys, &ledger_path).await?;
    let (mut ledger, ledger_state) =
        load_ledger(&sys, &ledger_path, notices).await;
    if ledger_state != LedgerLoadState::Ready {
        eyre::bail!(
            "the projection ledger at {} could not be read or parsed; refusing to prune links that cannot be identified",
            ledger_path.display()
        );
    }

    let report =
        omni_projections::prune(&sys, &workspace_root, &mut ledger).await?;
    omni_projections::save_locked(&sys, &ledger_path, &ledger, guard).await?;

    Ok(ProjectionPruneResponse {
        dry_run: false,
        removed: report
            .removed
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect(),
    })
}

// ── Helpers ─────────────────────────────────────────────────────────────────

/// The directory holding all projection-source state (git checkouts, lockfile,
/// and the link ledger), alongside the other subsystem source caches.
fn projection_sources_dir<TSys: ContextSys>(
    ctx: &Context<TSys>,
) -> std::path::PathBuf {
    ctx.omni_dir()
        .join(omni_constants::SOURCES_SEGMENT)
        .join("projection")
}

/// The link ledger location. Owned by this layer, not the projection engine.
pub(crate) fn ledger_path<TSys: ContextSys>(
    ctx: &Context<TSys>,
) -> std::path::PathBuf {
    projection_sources_dir(ctx).join("links.json")
}

/// The projection subsystem's implementation of the meta-expansion seam.
/// `classify` is the only place that touches the network or filesystem;
/// `classify_routes` (below) is the pure route-resolution decision it delegates
/// to.
struct ProjectionMetaExpand<'a, TSys: RemoteSourceSys> {
    sys: &'a TSys,
    remote: &'a RemoteSourceManager<TSys>,
    update: bool,
    /// Every git ref pulled during expansion, recorded so a full sync can
    /// retain the meta repos and every git child from garbage collection.
    git_refs: Mutex<Vec<RemoteSourceRef>>,
    leases: LeaseSet,
    /// Ids of pack-contributed sources whose pack is not local. They are
    /// appended as top-level sources, so position alone cannot tell they are
    /// inside the store.
    non_local_ids: &'a std::collections::HashSet<String>,
    locality: omni_remote_source_contributors::Locality,
}

impl<TSys> MetaExpand for ProjectionMetaExpand<'_, TSys>
where
    TSys: RemoteSourceSys + FsReadAsync + FsCanonicalizeAsync + Send + Sync,
{
    type Profile = ProjectionProfile;
    type Leaf = Vec<Projection>;
    type Error = eyre::Report;

    async fn classify(
        &self,
        src: &SourceConfig<ProjectionProfile>,
        qualified_id: &str,
        parent_root: &Path,
        depth: usize,
    ) -> eyre::Result<Materialized<Vec<Projection>, ProjectionProfile>> {
        let workspace_routes = src.base().routes.as_deref();

        // An explicit empty `routes` list projects nothing: caught before the
        // source is materialized.
        if matches!(workspace_routes, Some(routes) if routes.is_empty()) {
            return Err(eyre::eyre!(
                "projection source '{qualified_id}' declares an empty `routes` list; a projection source must project at least one route"
            ));
        }

        let (root, pin, identity) = match src {
            SourceConfig::Local(local) => {
                let path = single_path(qualified_id, &local.path)?;
                let root =
                    resolve_child_root(parent_root, path, depth, qualified_id)?;
                let identity = SourceIdentity::Local(root.clone());
                (root, None, identity)
            }
            SourceConfig::Git(git) => {
                let source =
                    omni_remote_source_contributors::remote_source_for_git(git);
                if self.update {
                    self.remote.invalidate(&source).await?;
                }
                let materialized =
                    self.remote.materialize_into(&source, &self.leases).await?;
                let pin = Some(materialized.pin.clone());
                if let Ok(mut refs) = self.git_refs.lock() {
                    refs.push(RemoteSourceRef {
                        source,
                        pin: materialized.pin,
                    });
                }
                let identity = SourceIdentity::Git {
                    uri: git.uri.clone(),
                    rev: git.rev.clone(),
                };
                (materialized.root, pin, identity)
            }
            SourceConfig::Registry(_) => {
                unreachable!("registry sources are never constructed")
            }
        };

        // Local only if reached from the workspace alone; a git source, or a
        // source nested in one, lives in the store and must not see the
        // workspace's ignore rules.
        let is_local = self.locality.resolve(
            qualified_id,
            self.declared_id(src),
            depth,
            pin.is_some(),
            depth == 0 && self.non_local_ids.contains(qualified_id),
        );
        let manifest =
            discover_owned_manifest(self.sys, &root, is_local).await?;
        let trusted = depth == 0 && workspace_routes.is_some();
        let node =
            classify_routes(qualified_id, workspace_routes, manifest, trusted)?;

        Ok(Materialized {
            node,
            identity,
            root,
            pin,
        })
    }

    fn declared_id<'a>(
        &self,
        src: &'a SourceConfig<ProjectionProfile>,
    ) -> &'a str {
        match src {
            SourceConfig::Local(local) => local.extra.id.as_str(),
            SourceConfig::Git(git) => git.extra.id.as_str(),
            SourceConfig::Registry(registry) => {
                registry.extra.id.as_deref().unwrap_or_default()
            }
        }
    }
}

/// Decide whether a source is a leaf (contributing routes) or a bundle
/// (contributing member sources), given its own declared `routes` and its
/// discovered manifest.
///
/// Everything reachable through a manifest is untrusted: only a top-level
/// workspace `routes` override may set the control-plane flags, so the floor is
/// applied to every other route set.
///
/// This deliberately produces only leaf-only or meta-only [`Node`]s, never a
/// both-and node, preserving RFC 0010's `Leaf` XOR `Meta` constraint: a
/// `projection.omni.*` either declares routes or composes member sources, not
/// both. `omni_meta::Node` now supports both-and (generalized as a prerequisite
/// for source packs, RFC 0014), so projections could relax this in the future
/// if a need arises; until then the existing behaviour is kept unchanged.
fn classify_routes(
    qualified_id: &str,
    workspace_routes: Option<&[Projection]>,
    manifest: Option<OwnedProjectionConfiguration>,
    trusted: bool,
) -> eyre::Result<Node<Vec<Projection>, ProjectionProfile>> {
    match workspace_routes {
        Some(routes) => {
            if matches!(
                manifest.as_ref().map(|m| &m.body),
                Some(OwnedProjectionBody::Meta { .. })
            ) {
                return Err(eyre::eyre!(
                    "projection source '{qualified_id}' declares `routes` but its source ships a bundle manifest; a bundle cannot be overridden wholesale"
                ));
            }
            if !trusted {
                reject_privilege_escalation(qualified_id, routes)?;
            }
            Ok(Node::leaf(routes.to_vec()))
        }
        None => match manifest.map(|m| m.body) {
            Some(OwnedProjectionBody::Meta { sources }) => {
                Ok(Node::meta(sources))
            }
            Some(OwnedProjectionBody::Leaf { routes })
                if !routes.is_empty() =>
            {
                reject_privilege_escalation(qualified_id, &routes)?;
                Ok(Node::leaf(routes))
            }
            Some(OwnedProjectionBody::Leaf { .. }) | None => Err(eyre::eyre!(
                "projection source '{qualified_id}' declares no routes and its source ships no projection.omni.yaml"
            )),
        },
    }
}

/// Discover a `projection.omni.{yaml,yml,json,toml}` at the source root, honoring
/// `.omniignore`. Mirrors `omni_generator::discover_one_in_dir`.
async fn discover_owned_manifest<TSys>(
    sys: &TSys,
    source_root: &std::path::Path,
    is_local: bool,
) -> eyre::Result<Option<OwnedProjectionConfiguration>>
where
    TSys: FsReadAsync + Send + Sync,
{
    // The candidate names for a source-owned projection manifest, computed once
    // from the shared config extensions.
    static NAMES: std::sync::LazyLock<Vec<String>> =
        std::sync::LazyLock::new(|| {
            omni_constants::config_file_names(omni_constants::PROJECTION_OMNI)
        });
    const IGNORE_FILES: [&str; 1] = [omni_constants::OMNI_IGNORE];

    let no_exclude: &[String] = &[];
    let discovery = ConfigurationDiscovery::new(
        source_root,
        &NAMES[..],
        no_exclude,
        &NAMES[..],
        &IGNORE_FILES[..],
        "projection",
    )
    .with_parent_ignores(is_local);

    let Some(file) = discovery.discover().await?.into_iter().next() else {
        return Ok(None);
    };
    let owned: OwnedProjectionConfiguration =
        omni_file_data_serde::read_async(file.as_path(), sys).await?;

    Ok(Some(owned))
}

/// The `allow_omni_config`/`allow_git` escape hatches are honored only when set
/// in the workspace configuration; a source-declared route setting either is
/// rejected so a source cannot grant itself control-plane access.
fn reject_privilege_escalation(
    id: &str,
    routes: &[Projection],
) -> eyre::Result<()> {
    for route in routes {
        let common = route.common();
        if common.allow_omni_config || common.allow_git {
            return Err(eyre::eyre!(
                "owned projection from source '{id}' sets `allow_omni_config`/`allow_git`; those are honored only in workspace configuration"
            ));
        }
    }
    Ok(())
}

fn single_path<'a>(
    id: &str,
    path: &'a SingleOrMany<String>,
) -> eyre::Result<&'a str> {
    match path {
        SingleOrMany::Single(p) => Ok(p.as_str()),
        SingleOrMany::Many(items) if items.len() == 1 => Ok(items[0].as_str()),
        SingleOrMany::Many(_) => Err(eyre::eyre!(
            "projection source '{id}' must specify a single `path` (its source root)"
        )),
    }
}

/// Resolve a local source's root against its parent. A member reached through a
/// bundle (`depth > 0`) must stay within its parent's root; only a top-level
/// workspace source may point anywhere.
fn resolve_child_root(
    parent_root: &Path,
    path: &str,
    depth: usize,
    id: &str,
) -> eyre::Result<PathBuf> {
    let root = path_clean::clean(parent_root.join(path));
    if depth > 0 {
        let base = path_clean::clean(parent_root);
        if !root.starts_with(&base) {
            return Err(eyre::eyre!(
                "local member '{id}' resolves outside its bundle root {}",
                base.display()
            ));
        }
    }
    Ok(root)
}

fn env_file_names<TSys: ContextSys>(ctx: &Context<TSys>) -> Vec<String> {
    ctx.env_files()
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ledger_link(
        source_id: &str,
        dest: &str,
        target: &str,
    ) -> omni_projections::LedgerLink {
        omni_projections::LedgerLink {
            source_id: source_id.to_string(),
            dest: dest.to_string(),
            target: target.to_string(),
            kind: omni_projections::ResolvedKind::Symlink,
            source_pin: "p".to_string(),
            backup: None,
        }
    }

    #[tokio::test]
    async fn status_reports_are_deterministic() {
        use system_traits::impls::RealSys;

        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path();
        let ledger = omni_projections::Ledger::from_links(vec![ledger_link(
            "s",
            "missing.txt",
            "somewhere",
        )]);
        omni_projections::save(&RealSys, &ws.join("links.json"), &ledger)
            .await
            .unwrap();

        let report = omni_projections::status(&RealSys, ws, &ledger)
            .await
            .unwrap();
        assert!(report.has_problems());
        assert_eq!(report.entries.len(), 1);
        assert_eq!(report.entries[0].state, LinkState::Missing);
    }

    #[test]
    fn single_path_rejects_multiple() {
        let many = SingleOrMany::Many(vec!["a".into(), "b".into()]);
        assert!(single_path("id", &many).is_err());
        let single = SingleOrMany::Single("a".into());
        assert_eq!(single_path("id", &single).unwrap(), "a");
    }

    #[test]
    fn child_root_containment_is_enforced_only_below_the_top_level() {
        let parent = Path::new("/ws/bundle");

        // A top-level source (depth 0) may point anywhere.
        assert!(
            resolve_child_root(parent, "../outside", 0, "top").is_ok(),
            "a top-level source is not contained"
        );

        // A bundled member (depth > 0) that stays within its parent is fine.
        let ok = resolve_child_root(parent, "child", 1, "b::child").unwrap();
        assert_eq!(ok, Path::new("/ws/bundle/child"));

        // A bundled member escaping its parent root is rejected.
        assert!(
            resolve_child_root(parent, "../../etc", 1, "b::child").is_err(),
            "a bundled member escaping its root must be rejected"
        );
    }

    fn route(json: &str) -> Projection {
        serde_json::from_str(json).expect("valid route")
    }

    fn leaf(routes: Vec<Projection>) -> Option<OwnedProjectionConfiguration> {
        Some(OwnedProjectionConfiguration {
            name: "@org/anon".to_string(),
            version: None,
            description: None,
            body: OwnedProjectionBody::Leaf { routes },
        })
    }

    fn named_leaf(
        name: &str,
        routes: Vec<Projection>,
    ) -> Option<OwnedProjectionConfiguration> {
        Some(OwnedProjectionConfiguration {
            name: name.to_string(),
            version: Some("1.0.0".to_string()),
            description: Some("desc".to_string()),
            body: OwnedProjectionBody::Leaf { routes },
        })
    }

    #[test]
    fn author_name_does_not_affect_classification() {
        // The ledger keys links by the consumer id / qualified id, never by the
        // author `name`. Adding a name to a manifest must produce the identical
        // classification, proving the name never enters the keyed output.
        let routes = vec![route(
            r#"{"strategy":"namespaced","target":"@workspace/vendored"}"#,
        )];
        let anonymous =
            classify_routes("id", None, leaf(routes.clone()), false).unwrap();
        let named = classify_routes(
            "id",
            None,
            named_leaf("@org/skills", routes),
            false,
        )
        .unwrap();
        assert_eq!(anonymous.leaf, named.leaf);
        assert_eq!(anonymous.children.len(), named.children.len());
    }

    #[test]
    fn owned_manifest_is_inherited_when_workspace_omits_routes() {
        let manifest = leaf(vec![route(
            r#"{"strategy":"namespaced","target":"@workspace/vendored"}"#,
        )]);
        let node = classify_routes("id", None, manifest, false).unwrap();
        let Node {
            leaf: Some(routes),
            children,
        } = node
        else {
            panic!("expected a leaf");
        };
        assert!(children.is_empty(), "a leaf contributes no member sources");
        assert_eq!(routes.len(), 1);
        assert!(matches!(routes[0], Projection::Namespaced(_)));
    }

    #[test]
    fn workspace_routes_override_owned_manifest() {
        let ws = vec![route(r#"{"strategy":"mirror"}"#)];
        let manifest = leaf(vec![route(r#"{"strategy":"namespaced"}"#)]);
        let node = classify_routes("id", Some(&ws), manifest, true).unwrap();
        let Node {
            leaf: Some(routes),
            children,
        } = node
        else {
            panic!("expected a leaf");
        };
        assert!(children.is_empty(), "a leaf contributes no member sources");
        assert_eq!(routes, ws, "workspace routes win wholesale");
    }

    #[test]
    fn no_routes_anywhere_is_an_error() {
        let result = classify_routes("id", None, None, false);
        assert!(
            result.is_err(),
            "no workspace routes and no manifest is an error"
        );
    }

    #[test]
    fn owned_routes_cannot_escalate_privileges() {
        let manifest =
            leaf(vec![route(r#"{"strategy":"namespaced","allow_git":true}"#)]);
        let result = classify_routes("id", None, manifest, false);
        assert!(
            result.is_err(),
            "an owned route setting allow_git must be rejected"
        );
    }

    #[test]
    fn inline_child_routes_are_untrusted_and_cannot_escalate() {
        // A child's own `routes` arriving through a bundle are untrusted even
        // though they are the source's declared routes.
        let child =
            vec![route(r#"{"strategy":"namespaced","allow_git":true}"#)];
        let result = classify_routes("org::child", Some(&child), None, false);
        assert!(
            result.is_err(),
            "inline child routes must not set control-plane flags"
        );
    }

    #[test]
    fn workspace_routes_may_set_allow_flags() {
        let ws = vec![route(r#"{"strategy":"namespaced","allow_git":true}"#)];
        let node = classify_routes("id", Some(&ws), None, true).unwrap();
        let Node {
            leaf: Some(routes),
            children,
        } = node
        else {
            panic!("expected a leaf");
        };
        assert!(children.is_empty(), "a leaf contributes no member sources");
        assert_eq!(routes, ws, "workspace config may relax the safety floor");
    }

    #[test]
    fn a_bundle_manifest_classifies_as_meta() {
        let sources: Vec<SourceConfig<ProjectionProfile>> = vec![
            serde_json::from_str(
                r#"{"source":"local","path":"./child","id":"child"}"#,
            )
            .unwrap(),
        ];
        let manifest = Some(OwnedProjectionConfiguration {
            name: "@org/bundle".to_string(),
            version: None,
            description: None,
            body: OwnedProjectionBody::Meta { sources },
        });
        let node = classify_routes("org", None, manifest, false).unwrap();
        assert!(node.leaf.is_none(), "a bundle contributes no routes itself");
        assert_eq!(node.children.len(), 1);
    }

    #[test]
    fn workspace_routes_cannot_override_a_bundle_manifest() {
        let ws = vec![route(r#"{"strategy":"mirror"}"#)];
        let manifest = Some(OwnedProjectionConfiguration {
            name: "@org/bundle".to_string(),
            version: None,
            description: None,
            body: OwnedProjectionBody::Meta {
                sources: Vec::new(),
            },
        });
        let result = classify_routes("id", Some(&ws), manifest, true);
        assert!(
            result.is_err(),
            "a bundle manifest cannot be overridden by top-level routes"
        );
    }
}

/// Distinguishes sync's recoverable parse errors from failed filesystem reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LedgerLoadState {
    Ready,
    Corrupt,
    Unreadable,
}

/// Loads the ledger and queues a notice for either read or parse failure.
/// Teardown requires `Ready`; sync may rebuild a `Corrupt` ledger from config.
async fn load_ledger<S: system_traits::FsReadAsync + Sync>(
    sys: &S,
    path: &std::path::Path,
    notices: &mut Vec<omni_messages::NoticeEvent>,
) -> (omni_projections::Ledger, LedgerLoadState) {
    let (ledger, bad, read_failed) =
        omni_projections::load_guarded(sys, path).await;
    let state = if read_failed {
        LedgerLoadState::Unreadable
    } else if bad.is_some() {
        LedgerLoadState::Corrupt
    } else {
        LedgerLoadState::Ready
    };
    if let Some(n) = bad {
        notices.push(omni_messages::notice_event!(n));
    }
    (ledger, state)
}
