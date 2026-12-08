use std::{collections::HashSet, time::Duration};

use bytesize::ByteSize;

use omni_configurations::WorkspaceConfiguration;
use omni_context::{Context, ContextSys};
use omni_remote_source::{
    InstallOptions, RemoteSourceContributor,
    lease::LeaseSet,
    manager::{
        PruneReport, RemoteSourceManager, StoreEntry, StorePruneFilter,
        config::RemoteSourceConfig,
    },
    refs::{RefSetUpdate, RefUpdate},
    sys::RemoteSourceSys,
};
use omni_remote_source_contributors::{
    GeneratorRemoteContributor, PackRemoteContributor, PluginRemoteContributor,
    PluginSourceLimits, ProjectionRemoteContributor, ToolRemoteContributor,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use system_traits::FsReadAsync;

/// Open the single shared remote-source store for the workspace. The store
/// root is the context's resolved sources directory (a per-user location by
/// default); the lockfile and reference sets stay per workspace under
/// `.omni/sources/`. Every subsystem and `install` resolve remote sources
/// through the manager this returns, so fetch, pin, and deduplication behavior
/// is identical across them.
pub async fn open_source_store<TSys>(
    ctx: &Context<TSys>,
    sys: &TSys,
) -> eyre::Result<RemoteSourceManager<TSys>>
where
    TSys: ContextSys + RemoteSourceSys,
{
    let sources_dir = ctx.omni_dir().join(omni_constants::SOURCES_SEGMENT);
    let store_root = ctx.sources_dir()?.to_path_buf();
    let lockfile_path = sources_dir.join(omni_constants::SOURCE_LOCKFILE_NAME);

    Ok(RemoteSourceManager::new(
        RemoteSourceConfig::builder()
            .lockfile_path(lockfile_path)
            .store_root_path(store_root)
            .build(),
        sys.clone(),
    )
    .await?)
}

/// Filters for [`handle_remote_sources_prune`]. At least one of `all`, `unused`,
/// `older_than` and `larger_than` is required; an entry must satisfy every
/// filter that is set.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct RemoteSourcesPruneRequest {
    /// Select every checkout in the store.
    pub all: bool,
    /// Select only checkouts no lease and no registered workspace reference
    /// protects. New in RFC 0024 F08.7.
    #[serde(default)]
    pub unused: bool,
    /// Only checkouts last used longer ago than this.
    pub older_than: Option<Duration>,
    /// Only checkouts larger than this.
    #[schemars(with = "Option<u64>")]
    pub larger_than: Option<ByteSize>,
    /// Include checkouts a live workspace registration references when
    /// `older_than` or `larger_than` is set. The default (`None`, like
    /// `Some(false)`) skips them; it is invalid with `all` or `unused`, and
    /// without `older_than` or `larger_than`.
    #[serde(default)]
    pub include_referenced: Option<bool>,
    /// Only report what would be deleted.
    pub dry_run: bool,
    /// Restrict the prune to these checkouts (as returned by an earlier dry
    /// run). The CLI passes what the user confirmed so a checkout another
    /// workspace adds meanwhile is never deleted unseen.
    #[serde(default)]
    pub only: Option<Vec<StoreCheckoutId>>,
}

/// Identity of one store checkout.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
pub struct StoreCheckoutId {
    /// The source kind, e.g. `git`.
    pub kind: String,
    pub remote: String,
    pub pin: String,
}

/// One store checkout that matched a prune.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct StoreCheckoutView {
    /// The source kind, e.g. `git`.
    pub kind: String,
    /// The remote's directory name in the store.
    pub remote: String,
    /// The immutable content id (git: the commit).
    pub pin: String,
    pub size_bytes: u64,
    /// Seconds since the checkout was last used.
    pub unused_for_secs: u64,
}

/// A checkout a prune could not remove.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct StoreCheckoutFailure {
    #[serde(flatten)]
    pub checkout: StoreCheckoutView,
    /// Why the removal failed.
    pub error: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct RemoteSourcesPruneResponse {
    /// The checkouts that matched; deleted unless the request was a dry run.
    pub checkouts: Vec<StoreCheckoutView>,
    pub deleted: bool,
    /// Checkouts a running process holds a lease on. They were left in place;
    /// prune them again once the holder is done.
    #[serde(default)]
    pub skipped_in_use: Vec<StoreCheckoutView>,
    /// Checkouts a registered workspace (or this workspace's own references)
    /// names. They were left in place.
    #[serde(default)]
    pub skipped_referenced: Vec<StoreCheckoutView>,
    /// Checkouts that could not be removed. A partly removed checkout reads as
    /// incomplete and is cleared by the next prune or publish.
    #[serde(default)]
    pub failed: Vec<StoreCheckoutFailure>,
}

/// The core filter a request selects. Kept separate from the handler so the
/// default for [`RemoteSourcesPruneRequest::include_referenced`] is testable
/// without a store.
fn request_filter<'a>(
    req: &RemoteSourcesPruneRequest,
    only: Option<&'a [(String, String, String)]>,
) -> StorePruneFilter<'a> {
    StorePruneFilter {
        all: req.all,
        unused: req.unused,
        older_than: req.older_than,
        larger_than: req.larger_than.map(|size| size.as_u64()),
        only,
        // Age and size skip referenced checkouts by default (step 5); the flag
        // opts back into the pre-step-5 selection.
        include_referenced: req.include_referenced.unwrap_or(false),
    }
}

/// Delete checkouts from the shared remote-source store. This is the only
/// operation that does: install never deletes, because the store may be shared
/// by many workspaces. A deleted checkout is refetched the next time it is
/// used. Age and size filters skip checkouts a live workspace registration
/// references unless the request sets `include_referenced`.
pub async fn handle_remote_sources_prune<TSys>(
    ctx: &Context<TSys>,
    sys: &TSys,
    req: RemoteSourcesPruneRequest,
) -> eyre::Result<RemoteSourcesPruneResponse>
where
    TSys: ContextSys + RemoteSourceSys,
{
    let only: Option<Vec<(String, String, String)>> =
        req.only.as_ref().map(|ids| {
            ids.iter()
                .map(|id| (id.kind.clone(), id.remote.clone(), id.pin.clone()))
                .collect()
        });
    let filter = request_filter(&req, only.as_deref());
    if !filter.has_criteria() {
        eyre::bail!(
            "refusing to prune without a filter: pass --unused, --older-than, \
             --larger-than or --all"
        );
    }

    filter.validate()?;

    let manager = open_source_store(ctx, sys).await?;
    let report = manager.prune_store_report(&filter, req.dry_run).await?;
    Ok(prune_response(
        report,
        !req.dry_run,
        std::time::SystemTime::now(),
    ))
}

fn prune_response(
    report: PruneReport,
    deleted: bool,
    now: std::time::SystemTime,
) -> RemoteSourcesPruneResponse {
    let view = |entry: StoreEntry| StoreCheckoutView {
        kind: entry.kind,
        remote: entry.remote,
        pin: entry.pin,
        size_bytes: entry.size,
        unused_for_secs: now
            .duration_since(entry.last_used)
            .unwrap_or_default()
            .as_secs(),
    };
    RemoteSourcesPruneResponse {
        checkouts: report.removed.into_iter().map(view).collect(),
        deleted,
        skipped_in_use: report.skipped_in_use.into_iter().map(view).collect(),
        skipped_referenced: report
            .skipped_referenced
            .into_iter()
            .map(view)
            .collect(),
        failed: report
            .failed
            .into_iter()
            .map(|failure| StoreCheckoutFailure {
                checkout: view(failure.entry),
                error: failure.error,
            })
            .collect(),
    }
}

/// Derive plugin capture limits only when a capture can actually happen.
///
/// Empty, builtin-only and disabled-only lists may be written and released
/// under any valid workspace containment settings; a low `max_tracked_inputs`
/// or `max_operations` must not fail an install that reads no plugin source.
fn plugin_source_limits(
    workspace: &WorkspaceConfiguration,
) -> eyre::Result<PluginSourceLimits> {
    let needs_capture = workspace
        .plugins
        .iter()
        .any(|entry| entry.is_enabled() && !entry.is_builtin());
    if !needs_capture {
        return Ok(PluginSourceLimits::default());
    }
    let fs = workspace.containment.fs_read_limits().map_err(|error| {
        eyre::eyre!("invalid `containment` configuration: {error}")
    })?;
    Ok(PluginSourceLimits::from_input_limits(
        omni_contained_read::input_limits(&fs),
    )?)
}

/// Which subsystems an install pass processes. No flag set means all of them.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct SubsystemSelection {
    pub generators: bool,
    pub tools: bool,
    pub projections: bool,
    /// Enabled local/git plugin sources. Added after the original three-field
    /// wire shape; `#[serde(default)]` keeps older payloads readable.
    pub plugins: bool,
}

impl SubsystemSelection {
    /// Resolve an empty selection to "all subsystems".
    pub fn resolve(self) -> Self {
        if !self.generators && !self.tools && !self.projections && !self.plugins
        {
            Self {
                generators: true,
                tools: true,
                projections: true,
                plugins: true,
            }
        } else {
            self
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct RemoteSourcesInstallRequest {
    /// Advance mutable refs by re-resolving branches or tags and re-pinning
    /// them.
    pub update: bool,
    /// Which subsystems to process. Empty means all.
    pub select: SubsystemSelection,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SubsystemReportView {
    pub subsystem: String,
    /// Sources this subsystem was the first to materialize in this run.
    pub materialized: usize,
    /// Sources this subsystem shares with content already materialized by an
    /// earlier subsystem in this run.
    pub deduplicated: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct RemoteSourcesInstallResponse {
    pub subsystems: Vec<SubsystemReportView>,
}

/// The system capabilities `omni remote-sources install` needs: workspace
/// context, the shared store's filesystem operations, and the manifest reads
/// the projection walk performs.
pub trait RemoteSourceInstallSys:
    ContextSys + RemoteSourceSys + FsReadAsync
{
}
impl<T: ContextSys + RemoteSourceSys + FsReadAsync> RemoteSourceInstallSys
    for T
{
}

/// Prefetch and pin every remote source declared in the workspace across the
/// selected subsystems, then drop lockfile pins no subsystem references (the
/// store itself is never pruned here). Every subsystem materializes through one shared store, so a
/// repository used by more than one subsystem is fetched once.
pub async fn handle_remote_sources_install<TSys>(
    ctx: &Context<TSys>,
    sys: &TSys,
    req: RemoteSourcesInstallRequest,
) -> eyre::Result<RemoteSourcesInstallResponse>
where
    TSys: RemoteSourceInstallSys,
{
    let select = req.select.resolve();
    let options = InstallOptions { update: req.update };
    let manager = open_source_store(ctx, sys).await?;

    let ws = ctx.workspace_configuration();
    let workspace_root = ctx.root_dir().to_path_buf();

    // Tools materialize last; the order does not affect resolved commits, only
    // which subsystem is credited with first materializing a shared source.
    let mut contributors: Vec<Box<dyn RemoteSourceContributor<TSys>>> =
        Vec::new();
    if select.generators {
        contributors.push(Box::new(GeneratorRemoteContributor::new(
            ws.generators.clone(),
        )));
    }
    if select.projections {
        contributors.push(Box::new(ProjectionRemoteContributor::new(
            ws.projections.clone(),
            workspace_root.clone(),
        )));
    }
    if select.tools {
        contributors
            .push(Box::new(ToolRemoteContributor::new(ws.tools.clone())));
    }
    if select.plugins {
        let limits = plugin_source_limits(ws)?;
        contributors.push(Box::new(PluginRemoteContributor::new(
            ws.plugins.clone(),
            workspace_root.clone(),
            limits,
        )));
    }
    if !ws.packs.is_empty() {
        contributors.push(Box::new(PackRemoteContributor::new(
            ws.packs.clone(),
            ctx.root_dir().to_path_buf(),
        )));
    }

    run_contributors(&manager, contributors, &options).await
}

/// Drive a set of contributors against one shared store: materialize (via each
/// contributor), stage every subsystem's reference set before publishing any,
/// reconcile lockfile
/// pins, and aggregate per-subsystem counts. A source shared by
/// two subsystems is credited as materialized to the first and deduplicated to
/// the rest.
async fn run_contributors<TSys>(
    manager: &RemoteSourceManager<TSys>,
    contributors: Vec<Box<dyn RemoteSourceContributor<TSys>>>,
    options: &InstallOptions,
) -> eyre::Result<RemoteSourcesInstallResponse>
where
    TSys: RemoteSourceSys,
{
    let mut subsystems = Vec::with_capacity(contributors.len());
    let mut seen: HashSet<(&'static str, String, String)> = HashSet::new();
    let mut resolved = Vec::with_capacity(contributors.len());
    // Held for the whole install: a checkout is neither leased nor referenced
    // between its materialization and the reference write, so releasing any
    // lease earlier would let a concurrent prune delete it.
    let leases = LeaseSet::new();

    for contributor in &contributors {
        let id = contributor.id();
        let refs = contributor.contribute(manager, options, &leases).await?;

        let mut materialized = 0;
        let mut deduplicated = 0;
        for r in &refs {
            let key = (r.source.kind(), r.source.spec().locator, r.pin.clone());
            if seen.insert(key) {
                materialized += 1;
            } else {
                deduplicated += 1;
            }
        }

        subsystems.push(SubsystemReportView {
            subsystem: id.to_string(),
            materialized,
            deduplicated,
        });
        resolved.push((id, refs));
    }

    let updates: Vec<_> = resolved
        .iter()
        .map(|(id, refs)| RefSetUpdate {
            id,
            mode: RefUpdate::ReplaceComplete,
            refs,
        })
        .collect();
    manager.update_ref_sets_holding(&updates, &leases).await?;
    drop(leases);
    manager.reconcile_pins().await?;

    Ok(RemoteSourcesInstallResponse { subsystems })
}

#[cfg(test)]
mod tests {
    use super::*;
    use omni_input_view::{
        AuthDecision, AuthError, InputAuthorizer, InputBudget, InputError,
        InputLimits, InputView, InputViewOptions, SymlinkPolicy,
    };
    use omni_path_utils::WorkspacePath;
    use omni_remote_source::manager::PruneFailure;
    use std::sync::Arc;

    struct AllowAll;
    impl InputAuthorizer for AllowAll {
        fn authorize_read(
            &self,
            _path: &WorkspacePath,
        ) -> Result<AuthDecision, AuthError> {
            Ok(AuthDecision::Allow)
        }
    }

    fn containment_supported() -> bool {
        let dir = tempfile::tempdir().unwrap();
        let available = match InputView::open(
            dir.path(),
            InputViewOptions {
                authorizer: Arc::new(AllowAll),
                limits: InputLimits::default(),
                symlinks: SymlinkPolicy::Reject,
                budget: Some(Arc::new(
                    InputBudget::new(InputLimits::default()),
                )),
            },
        ) {
            Ok(_) => true,
            Err(InputError::ContainmentUnsupported) => false,
            Err(error) => panic!("containment probe failed: {error}"),
        };
        omni_test_capabilities::gate(
            "containment",
            available,
            "plugin artifact capture",
        )
    }

    /// Operations that read store checkouts after materializing them must take a
    /// lease, or a concurrent `remote-sources prune` can delete the tree
    /// mid-read. Plain `materialize` is for callers that finish with the
    /// checkout before returning; none of these do. Every contributor fetches
    /// through the shared `materialize_source`/`materialize_flat_remote`, whose
    /// only fetch is `materialize_into`.
    #[test]
    fn runtime_paths_never_materialize_without_a_lease() {
        let runtime = [
            ("generator", include_str!("generator.rs")),
            (
                "shared materializer",
                include_str!(
                    "../../../omni_remote_source_contributors/src/materialize.rs"
                ),
            ),
            (
                "pack contributor",
                include_str!(
                    "../../../omni_remote_source_contributors/src/pack.rs"
                ),
            ),
            (
                "plugin contributor",
                include_str!(
                    "../../../omni_remote_source_contributors/src/plugin.rs"
                ),
            ),
            (
                "projection contributor",
                include_str!(
                    "../../../omni_remote_source_contributors/src/projection.rs"
                ),
            ),
            ("tool", include_str!("tool.rs")),
            ("projection", include_str!("projection.rs")),
            (
                "cli generator",
                include_str!(
                    "../../../omni_cli_core/src/commands/generator.rs"
                ),
            ),
        ];
        for (name, source) in runtime {
            assert!(
                !source.contains(".materialize("),
                "{name} materializes without a lease; use materialize_into and keep the LeaseSet"
            );
            assert!(
                [
                    "materialize_into(",
                    "materialize_source(",
                    "materialize_flat_remote(",
                ]
                .iter()
                .any(|call| source.contains(call)),
                "{name} no longer leases the checkouts it reads"
            );
        }
    }

    fn entry(pin: &str) -> StoreEntry {
        StoreEntry {
            kind: "git".into(),
            remote: "remote".into(),
            pin: pin.into(),
            dir: format!("/store/{pin}").into(),
            size: 7,
            last_used: std::time::UNIX_EPOCH,
        }
    }

    #[test]
    fn a_prune_response_carries_skipped_and_failed_checkouts() {
        let report = PruneReport {
            removed: vec![entry("a")],
            skipped_in_use: vec![entry("b")],
            skipped_referenced: vec![entry("d")],
            failed: vec![PruneFailure {
                entry: entry("c"),
                error: "permission denied".into(),
            }],
            ..Default::default()
        };
        let now = std::time::UNIX_EPOCH + Duration::from_secs(60);
        let response = prune_response(report, true, now);

        assert!(response.deleted);
        assert_eq!(response.checkouts.len(), 1);
        assert_eq!(response.checkouts[0].pin, "a");
        assert_eq!(response.checkouts[0].unused_for_secs, 60);
        assert_eq!(response.skipped_in_use[0].pin, "b");
        assert_eq!(response.failed[0].checkout.pin, "c");
        assert_eq!(response.failed[0].error, "permission denied");

        // Additive on the wire: an older consumer's payload still parses, and
        // the failure keeps its checkout fields flat.
        let json = serde_json::to_value(&response).unwrap();
        assert_eq!(json["failed"][0]["pin"], "c");
        let old = r#"{"checkouts":[],"deleted":false}"#;
        let parsed: RemoteSourcesPruneResponse =
            serde_json::from_str(old).unwrap();
        assert!(
            parsed.skipped_in_use.is_empty()
                && parsed.skipped_referenced.is_empty()
                && parsed.failed.is_empty()
        );
    }

    #[test]
    fn a_prune_request_defaults_unused_to_false() {
        let req: RemoteSourcesPruneRequest = serde_json::from_value(
            serde_json::json!({"all": true, "dry_run": false}),
        )
        .unwrap();
        assert!(!req.unused);
        assert!(req.older_than.is_none() && req.larger_than.is_none());
        assert!(req.include_referenced.is_none());
    }

    #[test]
    fn a_prune_request_deserializes_include_referenced() {
        let omitted: RemoteSourcesPruneRequest =
            serde_json::from_value(serde_json::json!({
                "all": false,
                "older_than": {"secs": 60, "nanos": 0},
                "dry_run": false
            }))
            .unwrap();
        assert!(omitted.include_referenced.is_none());

        let widened: RemoteSourcesPruneRequest =
            serde_json::from_value(serde_json::json!({
                "all": false,
                "older_than": {"secs": 60, "nanos": 0},
                "include_referenced": true,
                "dry_run": false
            }))
            .unwrap();
        assert_eq!(widened.include_referenced, Some(true));
    }

    #[test]
    fn age_and_size_filters_protect_referenced_checkouts_by_default() {
        let only =
            [("git".to_string(), "remote".to_string(), "pin".to_string())];
        let only = Some(only.as_slice());
        let include = |req: &RemoteSourcesPruneRequest| {
            request_filter(req, only).include_referenced
        };

        let age = RemoteSourcesPruneRequest {
            older_than: Some(Duration::from_secs(86_400)),
            ..Default::default()
        };
        assert!(!include(&age), "age alone must protect references");
        assert_eq!(request_filter(&age, only).only, only);

        let size = RemoteSourcesPruneRequest {
            larger_than: Some(ByteSize(1)),
            ..Default::default()
        };
        assert!(!include(&size), "size alone must protect references");

        let both = RemoteSourcesPruneRequest {
            older_than: Some(Duration::from_secs(86_400)),
            larger_than: Some(ByteSize(1)),
            ..Default::default()
        };
        assert!(!include(&both), "age and size must protect references");

        let mut widened = age.clone();
        widened.include_referenced = Some(true);
        assert!(include(&widened), "the flag restores the old selection");

        widened.include_referenced = Some(false);
        assert!(!include(&widened), "an explicit false protects too");

        let reused = RemoteSourcesPruneRequest {
            unused: true,
            ..Default::default()
        };
        assert!(!include(&reused));
    }

    #[test]
    fn empty_selection_resolves_to_all_subsystems() {
        let resolved = SubsystemSelection::default().resolve();
        assert!(resolved.generators);
        assert!(resolved.tools);
        assert!(resolved.projections);
        assert!(resolved.plugins);
    }

    #[test]
    fn a_partial_selection_is_left_untouched() {
        let resolved = SubsystemSelection {
            generators: true,
            ..Default::default()
        }
        .resolve();
        assert!(resolved.generators);
        assert!(!resolved.tools);
        assert!(!resolved.projections);
        assert!(!resolved.plugins);

        let plugins_only = SubsystemSelection {
            plugins: true,
            ..Default::default()
        }
        .resolve();
        assert!(plugins_only.plugins);
        assert!(!plugins_only.generators);
        assert!(!plugins_only.tools);
        assert!(!plugins_only.projections);
    }

    #[test]
    fn older_three_field_selection_payloads_deserialize_without_plugins() {
        let selection: SubsystemSelection =
            serde_json::from_value(serde_json::json!({
                "generators": true,
                "tools": true,
                "projections": true
            }))
            .unwrap();
        assert!(!selection.plugins);
        assert!(
            selection.generators && selection.tools && selection.projections
        );

        let resolved =
            serde_json::from_value::<SubsystemSelection>(serde_json::json!({
                "generators": false,
                "tools": false,
                "projections": false
            }))
            .unwrap()
            .resolve();
        assert!(resolved.plugins);
    }

    #[test]
    fn every_workspace_source_list_has_a_registered_contributor() {
        use omni_remote_source::sys::RemoteSourceSys;
        use system_traits::impls::InMemorySys;

        // Each list on WorkspaceConfiguration must map to a contributor id. If a
        // new source list is added, wire a contributor and extend this guard.
        fn id_of<C: RemoteSourceContributor<InMemorySys>>(c: &C) -> &'static str
        where
            InMemorySys: RemoteSourceSys,
        {
            c.id()
        }

        assert_eq!(
            id_of(&GeneratorRemoteContributor::new(Vec::new())),
            "generator"
        );
        assert_eq!(id_of(&ToolRemoteContributor::new(Vec::new())), "tool");
        assert_eq!(
            id_of(&ProjectionRemoteContributor::new(Vec::new(), ".")),
            "projection"
        );
        assert_eq!(
            id_of(&PluginRemoteContributor::new(
                Vec::new(),
                ".",
                PluginSourceLimits::default()
            )),
            "plugin"
        );
    }

    struct StubContributor {
        id: &'static str,
        refs: Vec<omni_remote_source::RemoteSourceRef>,
    }

    struct FailingContributor;

    #[async_trait::async_trait]
    impl<TSys: RemoteSourceSys> RemoteSourceContributor<TSys>
        for FailingContributor
    {
        fn id(&self) -> &'static str {
            "tool"
        }

        async fn contribute(
            &self,
            _manager: &RemoteSourceManager<TSys>,
            _options: &InstallOptions,
            _leases: &LeaseSet,
        ) -> eyre::Result<Vec<omni_remote_source::RemoteSourceRef>> {
            eyre::bail!("injected later contributor failure")
        }
    }

    #[tokio::test]
    async fn later_contributor_failure_preserves_all_refs_and_lockfile() {
        let dir = tempfile::tempdir().unwrap();
        let manager = temp_manager(dir.path()).await;
        let old = [git_ref("https://example.com/old.git", "main", "p0")];
        for id in ["generator", "tool"] {
            manager
                .update_refs(id, RefUpdate::ReplaceComplete, &old)
                .await
                .unwrap();
        }
        manager.reconcile_pins().await.unwrap();
        let root = dir.path().join(".omni/sources");
        let before: Vec<_> =
            ["refs/generator.json", "refs/tool.json", "lock.json"]
                .iter()
                .map(|name| std::fs::read(root.join(name)).unwrap())
                .collect();
        let contributors: Vec<
            Box<dyn RemoteSourceContributor<system_traits::impls::RealSys>>,
        > = vec![
            Box::new(StubContributor {
                id: "generator",
                refs: vec![git_ref(
                    "https://example.com/new.git",
                    "main",
                    "p1",
                )],
            }),
            Box::new(FailingContributor),
        ];
        assert!(
            run_contributors(
                &manager,
                contributors,
                &InstallOptions::default()
            )
            .await
            .is_err()
        );
        for (name, bytes) in
            ["refs/generator.json", "refs/tool.json", "lock.json"]
                .iter()
                .zip(before)
        {
            assert_eq!(std::fs::read(root.join(name)).unwrap(), bytes);
        }
    }

    #[tokio::test]
    async fn empty_selected_subsystem_releases_refs_without_touching_siblings()
    {
        let dir = tempfile::tempdir().unwrap();
        let manager = temp_manager(dir.path()).await;
        let old = [git_ref("https://example.com/old.git", "main", "p0")];
        for id in ["generator", "tool"] {
            manager
                .update_refs(id, RefUpdate::ReplaceComplete, &old)
                .await
                .unwrap();
        }
        let root = dir.path().join(".omni/sources/refs");
        let tool = std::fs::read(root.join("tool.json")).unwrap();
        run_contributors(
            &manager,
            vec![Box::new(StubContributor {
                id: "generator",
                refs: vec![],
            })],
            &InstallOptions::default(),
        )
        .await
        .unwrap();
        let generator: serde_json::Value = serde_json::from_slice(
            &std::fs::read(root.join("generator.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(generator["sources"], serde_json::json!({}));
        assert_eq!(std::fs::read(root.join("tool.json")).unwrap(), tool);
    }

    #[test]
    fn plugin_capture_limits_are_only_derived_when_capture_can_happen() {
        let low_limits = serde_json::json!({
            "projects": "**",
            "containment": {
                "limits": { "fs": { "read": {
                    "max_tracked_inputs": 1,
                    "max_operations": 1,
                    "max_file_bytes": 512,
                    "max_total_bytes": 1024
                }}}
            },
            "plugins": [
                {"source": "builtin", "name": "@omni/javascript"},
                {"source": "git", "uri": "https://example.com/a.git", "rev": "main", "enabled": false}
            ]
        });
        let workspace: WorkspaceConfiguration =
            serde_json::from_value(low_limits.clone()).unwrap();
        assert!(plugin_source_limits(&workspace).is_ok());

        let mut with_local = low_limits;
        with_local["plugins"] = serde_json::json!([
            {"source": "local", "path": "./plugin"}
        ]);
        let workspace: WorkspaceConfiguration =
            serde_json::from_value(with_local).unwrap();
        let error = plugin_source_limits(&workspace).unwrap_err();
        assert_eq!(
            omni_diagnostic::find(&error).unwrap().code(),
            "plugin_source.limits_too_small"
        );
    }

    #[test]
    fn an_install_request_without_fields_means_all_subsystems() {
        let req: RemoteSourcesInstallRequest =
            serde_json::from_value(serde_json::json!({})).unwrap();
        assert!(!req.update);
        assert!(!req.select.generators);
        let resolved = req.select.resolve();
        assert!(resolved.generators);
        assert!(resolved.tools);
        assert!(resolved.projections);
        assert!(resolved.plugins);
    }

    #[tokio::test]
    async fn empty_plugin_contributor_reports_zero_counts() {
        let dir = tempfile::tempdir().unwrap();
        let manager = temp_manager(dir.path()).await;
        let response = run_contributors(
            &manager,
            vec![Box::new(PluginRemoteContributor::new(
                Vec::new(),
                ".",
                PluginSourceLimits::default(),
            ))],
            &InstallOptions::default(),
        )
        .await
        .unwrap();
        assert_eq!(response.subsystems.len(), 1);
        assert_eq!(response.subsystems[0].subsystem, "plugin");
        assert_eq!(response.subsystems[0].materialized, 0);
        assert_eq!(response.subsystems[0].deduplicated, 0);
    }

    #[tokio::test]
    async fn a_real_plugin_manifest_failure_after_a_sibling_preserves_all_refs()
    {
        let dir = tempfile::tempdir().unwrap();
        let manager = temp_manager(dir.path()).await;
        let old = [git_ref("https://example.com/old.git", "main", "p0")];
        for id in ["generator", "plugin"] {
            manager
                .update_refs(id, RefUpdate::ReplaceComplete, &old)
                .await
                .unwrap();
        }
        let refs_dir = dir.path().join(".omni/sources/refs");
        let before: Vec<_> = ["generator.json", "plugin.json"]
            .iter()
            .map(|name| std::fs::read(refs_dir.join(name)).unwrap())
            .collect();

        let plugin = dir.path().join("plugin");
        std::fs::create_dir_all(&plugin).unwrap();
        std::fs::write(plugin.join("plugin.omni.yaml"), "not: [valid").unwrap();
        let entries: Vec<omni_configurations::PluginSourceConfiguration> =
            serde_json::from_value(serde_json::json!([
                {"source": "local", "path": "./plugin"}
            ]))
            .unwrap();
        let contributors: Vec<
            Box<dyn RemoteSourceContributor<system_traits::impls::RealSys>>,
        > = vec![
            Box::new(StubContributor {
                id: "generator",
                refs: vec![],
            }),
            Box::new(PluginRemoteContributor::new(
                entries,
                dir.path(),
                PluginSourceLimits::default(),
            )),
        ];
        assert!(
            run_contributors(
                &manager,
                contributors,
                &InstallOptions::default()
            )
            .await
            .is_err()
        );
        for (name, bytes) in
            ["generator.json", "plugin.json"].iter().zip(before)
        {
            assert_eq!(std::fs::read(refs_dir.join(name)).unwrap(), bytes);
        }
    }

    #[tokio::test]
    async fn a_missing_local_plugin_source_preserves_old_refs() {
        let dir = tempfile::tempdir().unwrap();
        let manager = temp_manager(dir.path()).await;
        let old = [git_ref("https://example.com/old.git", "main", "p0")];
        manager
            .update_refs("plugin", RefUpdate::ReplaceComplete, &old)
            .await
            .unwrap();
        let path = dir.path().join(".omni/sources/refs/plugin.json");
        let before = std::fs::read(&path).unwrap();
        let entries: Vec<omni_configurations::PluginSourceConfiguration> =
            serde_json::from_value(serde_json::json!([
                {"source": "local", "path": "./missing"}
            ]))
            .unwrap();
        let contributor = PluginRemoteContributor::new(
            entries,
            dir.path(),
            PluginSourceLimits::default(),
        );
        assert!(
            run_contributors(
                &manager,
                vec![Box::new(contributor)],
                &InstallOptions::default()
            )
            .await
            .is_err()
        );
        assert_eq!(std::fs::read(path).unwrap(), before);
    }

    #[tokio::test]
    async fn empty_plugin_contributor_releases_an_old_plugin_set() {
        let dir = tempfile::tempdir().unwrap();
        let manager = temp_manager(dir.path()).await;
        let old = [git_ref("https://example.com/old.git", "main", "p0")];
        manager
            .update_refs("plugin", RefUpdate::ReplaceComplete, &old)
            .await
            .unwrap();
        let plugin_path = dir.path().join(".omni/sources/refs/plugin.json");

        run_contributors(
            &manager,
            vec![Box::new(StubContributor {
                id: "plugin",
                refs: vec![],
            })],
            &InstallOptions::default(),
        )
        .await
        .unwrap();

        let plugin: serde_json::Value =
            serde_json::from_slice(&std::fs::read(plugin_path).unwrap())
                .unwrap();
        assert_eq!(plugin["sources"], serde_json::json!({}));
    }

    #[async_trait::async_trait]
    impl<TSys> RemoteSourceContributor<TSys> for StubContributor
    where
        TSys: RemoteSourceSys,
    {
        fn id(&self) -> &'static str {
            self.id
        }

        async fn contribute(
            &self,
            _manager: &RemoteSourceManager<TSys>,
            _options: &InstallOptions,
            _leases: &LeaseSet,
        ) -> eyre::Result<Vec<omni_remote_source::RemoteSourceRef>> {
            Ok(self.refs.clone())
        }
    }

    fn git_ref(
        uri: &str,
        rev: &str,
        commit: &str,
    ) -> omni_remote_source::RemoteSourceRef {
        omni_remote_source::RemoteSourceRef {
            source: omni_remote_source::RemoteSource::Git {
                uri: url::Url::parse(uri).unwrap(),
                rev: rev.to_string(),
            },
            pin: commit.to_string(),
        }
    }

    async fn temp_manager(
        dir: &std::path::Path,
    ) -> RemoteSourceManager<system_traits::impls::RealSys> {
        let sources_root = dir.join(".omni/sources");
        std::fs::create_dir_all(&sources_root).unwrap();
        RemoteSourceManager::new(
            RemoteSourceConfig::builder()
                .lockfile_path(sources_root.join("lock.json"))
                .store_root_path(sources_root.join("store"))
                .build(),
            system_traits::impls::RealSys,
        )
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn run_contributors_aggregates_counts_and_deduplicates_shared_sources()
     {
        let dir = tempfile::tempdir().unwrap();
        let manager = temp_manager(dir.path()).await;

        let shared = git_ref("https://example.com/shared.git", "main", "c1");
        let only_a = git_ref("https://example.com/a.git", "main", "c2");

        let contributors: Vec<
            Box<dyn RemoteSourceContributor<system_traits::impls::RealSys>>,
        > = vec![
            Box::new(StubContributor {
                id: "generator",
                refs: vec![shared.clone(), only_a],
            }),
            Box::new(StubContributor {
                id: "tool",
                refs: vec![shared],
            }),
        ];

        let response = run_contributors(
            &manager,
            contributors,
            &InstallOptions::default(),
        )
        .await
        .unwrap();

        assert_eq!(response.subsystems.len(), 2);
        assert_eq!(response.subsystems[0].subsystem, "generator");
        assert_eq!(response.subsystems[0].materialized, 2);
        assert_eq!(response.subsystems[0].deduplicated, 0);
        assert_eq!(response.subsystems[1].subsystem, "tool");
        assert_eq!(response.subsystems[1].materialized, 0);
        assert_eq!(response.subsystems[1].deduplicated, 1);

        // Both subsystems' reference sets were persisted.
        let refs_dir = dir.path().join(".omni/sources/refs");
        assert!(refs_dir.join("generator.json").exists());
        assert!(refs_dir.join("tool.json").exists());
    }

    struct LeasingContributor {
        url: url::Url,
    }

    #[async_trait::async_trait]
    impl<TSys> RemoteSourceContributor<TSys> for LeasingContributor
    where
        TSys: RemoteSourceSys,
    {
        fn id(&self) -> &'static str {
            "generator"
        }

        async fn contribute(
            &self,
            manager: &RemoteSourceManager<TSys>,
            _options: &InstallOptions,
            leases: &LeaseSet,
        ) -> eyre::Result<Vec<omni_remote_source::RemoteSourceRef>> {
            let source = omni_remote_source::RemoteSource::Git {
                uri: self.url.clone(),
                rev: "main".into(),
            };
            let materialized =
                manager.materialize_into(&source, leases).await?;
            Ok(vec![omni_remote_source::RemoteSourceRef {
                source,
                pin: materialized.pin,
            }])
        }
    }

    /// Prunes from inside a later contributor, as a concurrent peer could.
    struct PruningContributor {
        seen: std::sync::Arc<std::sync::Mutex<Option<PruneReport>>>,
    }

    #[async_trait::async_trait]
    impl<TSys> RemoteSourceContributor<TSys> for PruningContributor
    where
        TSys: RemoteSourceSys,
    {
        fn id(&self) -> &'static str {
            "tool"
        }

        async fn contribute(
            &self,
            manager: &RemoteSourceManager<TSys>,
            _options: &InstallOptions,
            _leases: &LeaseSet,
        ) -> eyre::Result<Vec<omni_remote_source::RemoteSourceRef>> {
            let all = StorePruneFilter {
                all: true,
                ..Default::default()
            };
            *self.seen.lock().unwrap() =
                Some(manager.prune_store_report(&all, false).await?);
            Ok(vec![])
        }
    }

    fn local_git_repo() -> Option<(tempfile::TempDir, url::Url)> {
        let git = |dir: &std::path::Path, args: &[&str]| {
            std::process::Command::new("git")
                .args(args)
                .current_dir(dir)
                .output()
                .ok()
                .filter(|out| out.status.success())
        };
        let repo = tempfile::tempdir().unwrap();
        git(repo.path(), &["init", "-q", "-b", "main"])?;
        std::fs::write(repo.path().join("gen.omni.yaml"), "name: g\n").unwrap();
        git(repo.path(), &["add", "."])?;
        git(
            repo.path(),
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@example.com",
                "commit",
                "-q",
                "-m",
                "init",
            ],
        )?;
        let url = url::Url::from_directory_path(repo.path()).ok()?;
        Some((repo, url))
    }

    fn local_plugin_git_repo() -> Option<(tempfile::TempDir, url::Url)> {
        let git = |dir: &std::path::Path, args: &[&str]| {
            std::process::Command::new("git")
                .args(args)
                .current_dir(dir)
                .output()
                .ok()
                .filter(|out| out.status.success())
        };
        let repo = tempfile::tempdir().unwrap();
        git(repo.path(), &["init", "-q", "-b", "main"])?;
        for dir in ["one", "two"] {
            std::fs::create_dir_all(repo.path().join(format!("{dir}/dist")))
                .unwrap();
            std::fs::write(
                repo.path().join(format!("{dir}/plugin.omni.yaml")),
                format!(
                    "name: \"@acme/{dir}\"\nversion: \"1.0.0\"\nprotocol: \">=0.1.0\"\nruntime: wasm\nentry: dist/plugin.wasm\nmodules: {{}}\n"
                ),
            )
            .unwrap();
            std::fs::write(
                repo.path().join(format!("{dir}/dist/plugin.wasm")),
                b"module",
            )
            .unwrap();
        }
        git(repo.path(), &["add", "."])?;
        git(
            repo.path(),
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@example.com",
                "commit",
                "-q",
                "-m",
                "init",
            ],
        )?;
        let url = url::Url::from_directory_path(repo.path()).ok()?;
        Some((repo, url))
    }

    #[tokio::test]
    async fn empty_plugin_set_releases_an_old_checkout_to_unused_prune() {
        if !containment_supported() {
            eprintln!("skipping: containment is unsupported");
            return;
        }
        let Some((_repo, url)) = local_plugin_git_repo() else {
            eprintln!("skipping: `git` is not available on PATH");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let manager = temp_manager(dir.path()).await;
        let entries: Vec<omni_configurations::PluginSourceConfiguration> =
            serde_json::from_value(serde_json::json!([
                {"source": "git", "uri": url, "rev": "main", "subdir": "one"}
            ]))
            .unwrap();
        run_contributors(
            &manager,
            vec![Box::new(PluginRemoteContributor::new(
                entries,
                dir.path(),
                PluginSourceLimits::default(),
            ))],
            &InstallOptions::default(),
        )
        .await
        .unwrap();

        run_contributors(
            &manager,
            vec![Box::new(PluginRemoteContributor::new(
                Vec::new(),
                dir.path(),
                PluginSourceLimits::default(),
            ))],
            &InstallOptions::default(),
        )
        .await
        .unwrap();

        let report = manager
            .prune_store_report(
                &omni_remote_source::manager::StorePruneFilter {
                    unused: true,
                    ..Default::default()
                },
                false,
            )
            .await
            .unwrap();
        assert_eq!(report.removed.len(), 1);
        assert!(report.skipped_referenced.is_empty());
    }

    #[tokio::test]
    async fn concurrent_plugin_installs_publish_one_complete_reference_document()
     {
        if !containment_supported() {
            eprintln!("skipping: containment is unsupported");
            return;
        }
        let Some((_repo, url)) = local_plugin_git_repo() else {
            eprintln!("skipping: `git` is not available on PATH");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let manager = temp_manager(dir.path()).await;
        let entries: Vec<omni_configurations::PluginSourceConfiguration> =
            serde_json::from_value(serde_json::json!([
                {"source": "git", "uri": url, "rev": "main", "subdir": "one"}
            ]))
            .unwrap();
        let make = || {
            vec![Box::new(PluginRemoteContributor::new(
                entries.clone(),
                dir.path(),
                PluginSourceLimits::default(),
            ))
                as Box<
                    dyn RemoteSourceContributor<system_traits::impls::RealSys>,
                >]
        };
        let options = InstallOptions::default();
        let (a, b) = tokio::join!(
            run_contributors(&manager, make(), &options),
            run_contributors(&manager, make(), &options)
        );
        a.unwrap();
        b.unwrap();
        assert_eq!(manager.store_entries().await.unwrap().len(), 1);
        let refs: serde_json::Value = serde_json::from_slice(
            &std::fs::read(dir.path().join(".omni/sources/refs/plugin.json"))
                .unwrap(),
        )
        .unwrap();
        let sources = refs["sources"]["git"].as_object().unwrap();
        assert_eq!(sources.len(), 1);
        let selectors = sources.values().next().unwrap().as_object().unwrap();
        assert_eq!(selectors.len(), 1);
    }

    #[tokio::test]
    async fn two_subdirectories_on_one_repo_report_one_materialized_ref() {
        if !containment_supported() {
            eprintln!("skipping: containment is unsupported");
            return;
        }
        let Some((_repo, url)) = local_plugin_git_repo() else {
            eprintln!("skipping: `git` is not available on PATH");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let manager = temp_manager(dir.path()).await;
        let entries: Vec<omni_configurations::PluginSourceConfiguration> =
            serde_json::from_value(serde_json::json!([
                {"source": "git", "uri": url, "rev": "main", "subdir": "one"},
                {"source": "git", "uri": url, "rev": "main", "subdir": "two"}
            ]))
            .unwrap();
        let contributor = PluginRemoteContributor::new(
            entries,
            dir.path(),
            PluginSourceLimits::default(),
        );
        let response = run_contributors(
            &manager,
            vec![Box::new(contributor)],
            &InstallOptions::default(),
        )
        .await
        .unwrap();
        assert_eq!(response.subsystems.len(), 1);
        assert_eq!(response.subsystems[0].subsystem, "plugin");
        assert_eq!(response.subsystems[0].materialized, 1);
        assert_eq!(response.subsystems[0].deduplicated, 0);
    }

    /// An earlier contributor's checkout is neither leased by a finished
    /// `contribute` nor yet referenced: the install must keep it leased until
    /// the references are written, or a concurrent prune deletes it.
    #[tokio::test]
    async fn the_install_keeps_every_checkout_leased_until_references_are_written()
     {
        let Some((_repo, url)) = local_git_repo() else {
            eprintln!("skipping: `git` is not available on PATH");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let manager = temp_manager(dir.path()).await;
        let seen = std::sync::Arc::new(std::sync::Mutex::new(None));

        let contributors: Vec<
            Box<dyn RemoteSourceContributor<system_traits::impls::RealSys>>,
        > = vec![
            Box::new(LeasingContributor { url }),
            Box::new(PruningContributor { seen: seen.clone() }),
        ];
        run_contributors(&manager, contributors, &InstallOptions::default())
            .await
            .unwrap();

        let during =
            seen.lock().unwrap().take().expect("pruned during install");
        assert!(during.removed.is_empty(), "pruned a checkout mid-install");
        assert_eq!(during.skipped_in_use.len(), 1);

        // The reference is written, so the lease is no longer needed.
        let all = StorePruneFilter {
            all: true,
            ..Default::default()
        };
        let after = manager.prune_store_report(&all, false).await.unwrap();
        assert!(
            after.skipped_in_use.is_empty(),
            "the install leaked a lease"
        );
        assert_eq!(after.removed.len(), 1);
    }
}
