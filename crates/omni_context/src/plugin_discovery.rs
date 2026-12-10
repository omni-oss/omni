//! P08: run the plugin discovery host from `Context`.
//!
//! Inferred-only (fileless) and explicit `Extend` roots run through one host
//! pass. Inferred contributions compose beneath the explicit layers loaded by
//! `ProjectConfigLoader`. Publication is gated on the final input revalidation;
//! a change discards the provisional records and rejects the pass.

// Test-only helpers are used by the native-gated test module.
#![cfg_attr(
    all(test, not(feature = "plugin-native-builtins")),
    allow(dead_code)
)]

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::Path;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use omni_capabilities::{CapabilityDomain, CapabilityRules};
use omni_configurations::{
    FieldPath, FinalizedProject, LoadedLayer, OverrideLocation, OverrideTier,
    Workspace, attach_cache_enabled_overrides,
};
use omni_input_view::{InputBudget, InputError, InputLimits};
use omni_plugin::Cancellation as _;
use omni_plugin::{
    CatalogRoot, ExplicitProjectKind, InferenceMode, WorkspacePath,
};
use omni_plugin_configurations::PluginHook;
use omni_plugin_host::{
    ActivationDefaults, ApplySelection, AssignedRoot, Assignments,
    BudgetLedger, ComposedContribution, Host, HostConfig, HostIdentityInputs,
    HostRegistry, InferenceRuntime, PublishToken, SkippedApply, StageError,
    StaticCatalog, apply_files, resolve_budget_config,
};
use omni_types::OmniPath;

use crate::ContextError;
use crate::input_view_service::{InputFailure, TrackedApplyRead};
use crate::project_discovery::{RootIndex, RootKind};

/// What one root composes beyond its activation contributions: the
/// workspace defaults and the apply layers loaded for that root.
#[derive(Debug, Clone, Default)]
pub struct RootComposition {
    pub defaults: BTreeMap<String, ActivationDefaults>,
    pub applied: BTreeMap<String, Vec<LoadedLayer>>,
}

/// Root-keyed composition inputs. A root with no entry composes with no
/// defaults and no apply layers; it never falls back to another root's entry.
pub type RootCompositionMap =
    BTreeMap<omni_plugin::ProjectRootId, RootComposition>;

/// Workspace-derived inputs for one load, rebuilt from the live workspace
/// configuration on every load. The runtime itself stores none of them.
/// Re-runs the classification walk's marker selection and returns the selected
/// marker files relative to the workspace root. Built by the Context, so the
/// runtime never walks or parses ignore files itself.
pub type MarkerReselect = std::sync::Arc<
    dyn Fn() -> std::pin::Pin<
            Box<
                dyn std::future::Future<
                        Output = Result<Vec<String>, ContextError>,
                    > + Send,
            >,
        > + Send
        + Sync,
>;

pub struct WorkspaceLoadInputs {
    /// Enabled registrations configured from `workspace.plugins`: effective
    /// `id` aliases, options and dependency bindings applied, disabled entries
    /// omitted, in workspace order.
    pub registry: HostRegistry,
    /// Base config with the identity inputs recomputed from the workspace.
    pub config: HostConfig,
    /// The input-view limits for this load: the pinned value if the runtime has
    /// one, otherwise the live containment limits.
    pub input_limits: InputLimits,
    /// Declared input scopes keyed by effective id.
    pub scopes: BTreeMap<String, Vec<omni_plugin::InputScope>>,
    /// Declared scope parse failures keyed by effective id.
    pub scope_errors: BTreeMap<String, String>,
    /// Canonical workspace root; apply references resolve inside it.
    pub workspace_root: std::path::PathBuf,
    /// The workspace configuration file that declares the selections.
    pub declaring_file: std::path::PathBuf,
    /// Workspace-selected activation defaults, keyed by effective id.
    pub defaults: BTreeMap<String, ActivationDefaults>,
    /// Workspace-selected apply files, one entry per activation.
    pub selections: Vec<ApplySelection>,
    /// Workspace `plugins` entries that matched no registration; each one is a
    /// `workspace.plugin_unmatched` warning once per load.
    pub unmatched: Vec<String>,
    /// Workspace `fs.read` rules, enforced as deny rules on discovery reads.
    pub capabilities: CapabilityRules<Workspace>,
    /// Re-selection of the declared markers, used to check ignored markers
    /// that were recorded as unselected at classification.
    pub reselect_markers: Option<MarkerReselect>,
}

/// A structured cause attached to a `workspace.plugin_discovery` error.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct DiscoveryCause {
    /// Stable `input_view.*` code of the failed read.
    pub code: String,
    pub activation: Option<String>,
    pub hook: Option<&'static str>,
    pub root: Option<String>,
    pub path: Option<String>,
    pub message: String,
}

impl From<InputFailure> for DiscoveryCause {
    fn from(failure: InputFailure) -> Self {
        Self {
            code: failure.code.to_owned(),
            activation: failure.activation,
            hook: failure.hook.map(|hook| hook.as_str()),
            root: failure.root.map(|root| root.path().as_str().to_owned()),
            path: failure.path,
            message: failure.message,
        }
    }
}

/// The most distinct diagnostics a retained pass keeps. Later distinct items are
/// counted in `DiscoveryDiagnostics::omitted`.
pub const MAX_DISCOVERY_DIAGNOSTICS: usize = 64;

/// What an accepted pass retained for consumers (planner, impact, rendering).
#[derive(Debug, Clone, Default)]
pub struct RetainedDiscovery {
    pub claims: Vec<omni_plugin_host::StoredClaim>,
    pub edges: BTreeMap<
        omni_plugin::ProjectRootId,
        BTreeSet<omni_plugin::ProjectRootId>,
    >,
    /// Marker filenames declared by the enabled registrations. Used to
    /// recognise a shared workspace manifest at an unselected workspace root.
    pub declared_markers: BTreeSet<String>,
    pub diagnostics: DiscoveryDiagnostics,
    pub metrics: omni_plugin_host::HostMetrics,
    pub inspection: Box<crate::plugin_inspection::PluginInspection>,
}

impl RetainedDiscovery {
    /// The dependency relation over `roots`, built from the retained claims and
    /// project edges. Used only for affected/dependent selection.
    pub fn impact_relation(
        &self,
        roots: &BTreeSet<omni_plugin::ProjectRootId>,
    ) -> omni_plugin_host::ImpactRelation {
        omni_plugin_host::ImpactRelation::new(&self.claims, &self.edges, roots)
    }
}

/// Bounded, aggregated diagnostics of one accepted pass.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DiscoveryDiagnostics {
    pub items: Vec<DiscoveryDiagnostic>,
    /// Occurrences dropped after `MAX_DISCOVERY_DIAGNOSTICS` distinct items.
    pub omitted: u64,
}

/// A host notice or cache warning, attributed to its activation, hook and root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveryDiagnostic {
    /// Stable key, e.g. `input_view.denied`.
    pub code: String,
    pub severity: omni_plugin::NoticeSeverity,
    pub message: String,
    pub activation: Option<String>,
    pub hook: Option<String>,
    pub root: Option<omni_plugin::ProjectRootId>,
    pub path: Option<WorkspacePath>,
    /// Exact duplicates (same code, severity, message and attribution) fold here.
    pub count: u32,
}

impl DiscoveryDiagnostics {
    fn collect(
        notices: &[omni_plugin_host::StoredNotice],
        warnings: &[omni_plugin_host::CacheWarning],
    ) -> Self {
        let notices = notices.iter().map(|stored| DiscoveryDiagnostic {
            code: stored.notice.code.clone(),
            severity: stored.notice.severity,
            message: stored.notice.message.clone(),
            activation: Some(stored.activation.clone()),
            hook: Some(stored.stage.clone()),
            root: None,
            path: stored.notice.path.clone(),
            count: 1,
        });
        let warnings = warnings.iter().map(|warning| DiscoveryDiagnostic {
            code: warning.code.to_owned(),
            severity: omni_plugin::NoticeSeverity::Warning,
            message: warning.message.clone(),
            activation: warning.activation.clone(),
            hook: warning.hook.map(str::to_owned),
            root: warning.root.clone(),
            path: None,
            count: 1,
        });
        let mut diagnostics = Self::default();
        for diagnostic in notices.chain(warnings) {
            diagnostics.push(diagnostic);
        }
        diagnostics
    }

    fn push(&mut self, diagnostic: DiscoveryDiagnostic) {
        if let Some(existing) = self.items.iter_mut().find(|existing| {
            existing.code == diagnostic.code
                && existing.severity == diagnostic.severity
                && existing.message == diagnostic.message
                && existing.activation == diagnostic.activation
                && existing.hook == diagnostic.hook
                && existing.root == diagnostic.root
                && existing.path == diagnostic.path
        }) {
            existing.count = existing.count.saturating_add(diagnostic.count);
        } else if self.items.len() < MAX_DISCOVERY_DIAGNOSTICS {
            self.items.push(diagnostic);
        } else {
            self.omitted = self.omitted.saturating_add(diagnostic.count.into());
        }
    }
}

/// The host publication authorized by an accepted pass, held until commit.
struct DiscoveryPublication {
    host: Host,
    token: PublishToken,
}

/// One accepted pass's projects and retained data, not yet published.
///
/// Publication is deferred to `commit`, which the caller invokes only after
/// every later Context validation has succeeded. Dropping an uncommitted value
/// discards its provisional cache records and releases their reserved bytes.
#[must_use = "an uncommitted discovery publishes nothing"]
pub(crate) struct PreparedDiscovery {
    projects: Vec<FinalizedProject>,
    retained: RetainedDiscovery,
    publication: Option<DiscoveryPublication>,
    cancellation: DiscoveryCancellation,
}

/// A committed discovery: its cache records are published and its retained
/// data includes the publication warnings.
#[derive(Debug)]
pub(crate) struct CommittedDiscovery {
    pub(crate) retained: RetainedDiscovery,
}

impl PreparedDiscovery {
    fn unpublished(
        projects: Vec<FinalizedProject>,
        cancellation: DiscoveryCancellation,
    ) -> Self {
        Self {
            projects,
            retained: RetainedDiscovery::default(),
            publication: None,
            cancellation,
        }
    }

    /// The pass's projects, before they are merged into a load's configs.
    pub(crate) fn take_projects(&mut self) -> Vec<FinalizedProject> {
        std::mem::take(&mut self.projects)
    }

    /// Publish the accepted pass's cache records and merge the publication
    /// warnings into the retained diagnostics. A cancelled command publishes
    /// nothing, on every commit path.
    #[allow(clippy::result_large_err)]
    pub(crate) async fn commit(
        mut self,
    ) -> Result<CommittedDiscovery, ContextError> {
        if self.cancellation.is_cancelled() {
            return Err(cancelled_error());
        }
        let Some(DiscoveryPublication { mut host, token }) =
            self.publication.take()
        else {
            return Ok(CommittedDiscovery {
                retained: std::mem::take(&mut self.retained),
            });
        };
        host.publish_inference_cache(token)
            .await
            .map_err(stage_error)?;
        let mut retained = std::mem::take(&mut self.retained);
        let collected = DiscoveryDiagnostics::collect(
            &host.committed().notices,
            host.cache_warnings(),
        );
        for item in collected.items {
            retained.diagnostics.push(item);
        }
        retained.diagnostics.omitted += collected.omitted;
        Ok(CommittedDiscovery { retained })
    }
}

impl Drop for PreparedDiscovery {
    fn drop(&mut self) {
        if let Some(mut publication) = self.publication.take() {
            publication.host.discard_inference_cache();
        }
    }
}

/// One load's captured bootstrap bytes (workspace config and explicit layers).
#[derive(Clone, Default)]
pub struct BootstrapCapture(
    Arc<Mutex<BTreeMap<omni_path_utils::WorkspacePath, Vec<u8>>>>,
);

/// The command's cancellation handle, as seen by the plugin host.
///
/// A pass token is a child of the external command token. Cancelling the pass
/// token (a timeout or a dropped read) never poisons the external token, so the
/// next command on the same runtime gets a fresh pass token.
#[derive(Clone, Default)]
pub struct DiscoveryCancellation {
    local: omni_input_view::Cancellation,
    external: Option<std::sync::Arc<DiscoveryCancellation>>,
}

impl DiscoveryCancellation {
    /// A fresh local token.
    pub fn new() -> Self {
        Self::default()
    }

    /// A fresh pass token that also observes `external`.
    pub fn child_of(external: std::sync::Arc<DiscoveryCancellation>) -> Self {
        Self {
            local: omni_input_view::Cancellation::new(),
            external: Some(external),
        }
    }

    pub fn cancel(&self) {
        self.local.cancel();
    }

    pub fn is_cancelled(&self) -> bool {
        self.local.is_cancelled()
            || self
                .external
                .as_ref()
                .is_some_and(|external| external.is_cancelled())
    }

    /// The shared handle observed by input-view reads and validation.
    pub fn input_handle(&self) -> omni_input_view::Cancellation {
        self.local.clone()
    }
}

#[async_trait]
impl omni_plugin::Cancellation for DiscoveryCancellation {
    fn is_cancelled(&self) -> bool {
        DiscoveryCancellation::is_cancelled(self)
    }

    async fn cancelled(&self) {
        match &self.external {
            Some(external) => {
                tokio::select! {
                    () = self.local.cancelled() => {}
                    () = external.cancelled() => {}
                }
            }
            None => self.local.cancelled().await,
        }
    }
}

/// Options for the composition root.
#[derive(Clone, Default)]
pub struct DiscoveryOptions {
    /// Use the disk inference store under the context cache directory.
    pub enable_inference_cache: bool,
    /// Pin the input-view limits. `None` resolves them from the live containment
    /// configuration on every load.
    pub input_limits: Option<InputLimits>,
    /// An external cancellation handle shared with the caller.
    pub cancellation: Option<Arc<DiscoveryCancellation>>,
}

/// Inference cache bounds used by the composition root.
pub(crate) const INFERENCE_STORE_LIMITS: (usize, u64, u64, u64, usize, u64) =
    (4, 1 << 20, 4 << 20, 64 << 20, 8, 1 << 20);

/// The inference runtime: the disk store at `cache_dir` (layout
/// `<cache_dir>/.inference/v1`) scoped to the canonical root. Inputs are
/// replaced per pass by the captured view.
fn lock_unpoisoned<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

pub(crate) fn inference_store_inner(
    cache_dir: &Path,
    canonical_root: &Path,
) -> InferenceRuntime {
    let (
        max_candidates,
        max_body,
        max_total,
        max_lookup,
        max_records,
        max_bytes,
    ) = INFERENCE_STORE_LIMITS;
    InferenceRuntime {
        cache: Arc::new(omni_cache::inference::DiskInferenceCache::new(
            cache_dir,
        )),
        inputs: Arc::new(omni_plugin_host::UnavailableInferenceInputs),
        scope: omni_cache::inference::CacheScope::from_canonical_root(
            canonical_root,
        ),
        max_candidates,
        max_body_bytes: max_body,
        max_total_bytes: max_total,
        max_command_lookup_bytes: max_lookup,
        max_provisional_records: max_records,
        max_provisional_bytes: max_bytes,
    }
}

/// Composition-root wiring for plugin project discovery.
pub struct PluginDiscoveryRuntime {
    /// Unfiltered adapter registrations, as supplied by the composition root.
    /// Workspace configuration is applied per load, never stored here.
    pub registry: HostRegistry,
    /// Base host config. Its identity is recomputed per load.
    pub config: HostConfig,
    /// Optional external-plugin loader. The runtime is context-neutral.
    external_source: Mutex<
        Option<
            std::sync::Arc<
                dyn omni_plugin_host::ExternalPluginRegistrationSource,
            >,
        >,
    >,
    pub inference: Mutex<Option<InferenceRuntime>>,
    /// Whether `inference` is the disk store, which follows a
    /// cache-dir change on reload. Injected stores are never replaced.
    inference_is_disk_store: bool,
    input_root: Option<std::path::PathBuf>,
    inputs: Option<Arc<crate::input_view_service::InputViewEvidence>>,
    /// Command-scoped host ledger shared by every attempt of every load.
    budget: Arc<Mutex<BudgetLedger>>,
    /// Command-scoped input budget shared by every view this runtime opens.
    /// Sized from the resolved input limits on the first load.
    input_budget: std::sync::OnceLock<Arc<InputBudget>>,
    /// The current pass token. A new one is created per command so a timeout
    /// cannot poison later loads.
    cancellation: std::sync::Mutex<DiscoveryCancellation>,
    /// The caller-supplied external command token.
    external_cancellation: DiscoveryCancellation,
    /// Serializes bounded sections so concurrent loads cannot overwrite each
    /// other's pass token.
    pass_lock: tokio::sync::Mutex<()>,
    /// The external-cancellation watcher for the current section. Aborted when
    /// the section ends so watchers do not accumulate.
    pass_watcher: Mutex<Option<tokio::task::JoinHandle<()>>>,
    /// Input-view limits pinned by the composition root. `None` resolves the
    /// live containment limits on every load.
    input_limits_pin: Option<InputLimits>,
    /// Test-only: the effective ids and options configured by the last load.
    #[cfg(test)]
    configured_for_test:
        Mutex<Vec<(String, BTreeMap<String, serde_json::Value>)>>,
    /// Test-only: the cache dir the store was last bound to.
    #[cfg(test)]
    bound_cache_dir: Mutex<Option<std::path::PathBuf>>,
    /// Pass-time restarts after `InputsChanged`. Zero (the default) rejects
    /// on the first change.
    max_restarts: u32,
    /// Test-only: wraps the pass's inference inputs, e.g. to observe validation.
    #[cfg(test)]
    inference_inputs_wrapper: Option<InferenceInputsWrapper>,
    /// Test-only: one record per attempt, taken after the host stages.
    #[cfg(test)]
    probes: Mutex<Vec<PassProbe>>,
    /// Test-only: runs after composition and before final revalidation.
    #[cfg(test)]
    finalize_checkpoint: Option<Arc<dyn Fn() + Send + Sync>>,
    /// Test-only: runs in Context after validation and before the commit.
    #[cfg(test)]
    commit_checkpoint: Option<Arc<dyn Fn() + Send + Sync>>,
    /// Test-only: the root-keyed compositions of the latest attempt.
    #[cfg(test)]
    compositions_probe: Mutex<Option<RootCompositionMap>>,
    #[cfg(test)]
    composition_override: Option<RootCompositionMap>,
    #[cfg(test)]
    attempt_checkpoint: Option<Arc<dyn Fn(u32) + Send + Sync>>,
    #[cfg(test)]
    chunk_hook: Option<(String, Arc<dyn Fn() + Send + Sync>)>,
}

/// Test-only wrapper around the pass's inference inputs.
#[cfg(test)]
pub(crate) type InferenceInputsWrapper = Arc<
    dyn Fn(
            Arc<dyn omni_plugin_host::InferenceInputs>,
        ) -> Arc<dyn omni_plugin_host::InferenceInputs>
        + Send
        + Sync,
>;

/// What one attempt's host committed, and the input operations charged so far.
#[cfg(test)]
#[derive(Debug, Clone)]
pub(crate) struct PassProbe {
    pub(crate) input_operations: usize,
    /// Host work units charged to the shared ledger so far.
    pub(crate) host_units: u64,
    pub(crate) committed: omni_plugin_host::CommittedGraph,
}

impl PluginDiscoveryRuntime {
    pub fn new(registry: HostRegistry, config: HostConfig) -> Self {
        let budget = Arc::new(Mutex::new(BudgetLedger::new(
            resolve_budget_config(&config),
        )));
        Self {
            registry,
            config,
            external_source: Mutex::new(None),
            inference: Mutex::new(None),
            inference_is_disk_store: false,
            input_root: None,
            inputs: None,
            budget,
            input_budget: std::sync::OnceLock::new(),
            cancellation: Mutex::new(DiscoveryCancellation::default()),
            external_cancellation: DiscoveryCancellation::default(),
            pass_lock: tokio::sync::Mutex::new(()),
            pass_watcher: Mutex::new(None),
            input_limits_pin: None,
            #[cfg(test)]
            configured_for_test: Mutex::new(Vec::new()),
            #[cfg(test)]
            bound_cache_dir: Mutex::new(None),
            max_restarts: 0,
            #[cfg(test)]
            inference_inputs_wrapper: None,
            #[cfg(test)]
            probes: Mutex::new(Vec::new()),
            #[cfg(test)]
            finalize_checkpoint: None,
            #[cfg(test)]
            commit_checkpoint: None,
            #[cfg(test)]
            compositions_probe: Mutex::new(None),
            #[cfg(test)]
            composition_override: None,
            #[cfg(test)]
            attempt_checkpoint: None,
            #[cfg(test)]
            chunk_hook: None,
        }
    }

    /// Attach the external-plugin loader.
    pub fn set_external_source(
        &self,
        source: std::sync::Arc<
            dyn omni_plugin_host::ExternalPluginRegistrationSource,
        >,
    ) {
        *lock_unpoisoned(&self.external_source) = Some(source);
    }

    pub fn has_external_source(&self) -> bool {
        lock_unpoisoned(&self.external_source).is_some()
    }

    pub(crate) fn external_source(
        &self,
    ) -> Option<
        std::sync::Arc<dyn omni_plugin_host::ExternalPluginRegistrationSource>,
    > {
        lock_unpoisoned(&self.external_source).clone()
    }

    /// Pin the input-view limits instead of resolving them from containment.
    pub fn with_input_limits(mut self, limits: InputLimits) -> Self {
        self.input_limits_pin = Some(limits);
        self
    }

    /// Replace the command's cancellation handle. Every pass observes it.
    pub fn with_cancellation(
        mut self,
        cancellation: DiscoveryCancellation,
    ) -> Self {
        self.external_cancellation = cancellation;
        let pass = DiscoveryCancellation::child_of(std::sync::Arc::new(
            self.external_cancellation.clone(),
        ));
        *lock_unpoisoned(&self.cancellation) = pass;
        self
    }

    /// Start one command and return its fresh pass token.
    pub fn begin_command(&self) -> DiscoveryCancellation {
        let pass = DiscoveryCancellation::child_of(std::sync::Arc::new(
            self.external_cancellation.clone(),
        ));
        self.stop_command_watcher();
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let local = pass.input_handle();
            let external = self.external_cancellation.clone();
            let watcher = handle.spawn(async move {
                external.cancelled().await;
                local.cancel();
            });
            *lock_unpoisoned(&self.pass_watcher) = Some(watcher);
        }
        *lock_unpoisoned(&self.cancellation) = pass.clone();
        pass
    }

    /// Stop the current section's external-cancellation watcher.
    pub fn stop_command_watcher(&self) {
        if let Some(watcher) = lock_unpoisoned(&self.pass_watcher).take() {
            watcher.abort();
        }
    }

    pub fn cancellation(&self) -> DiscoveryCancellation {
        lock_unpoisoned(&self.cancellation).clone()
    }

    pub(crate) fn pass_lock(&self) -> &tokio::sync::Mutex<()> {
        &self.pass_lock
    }

    /// The host budget ledger shared by every pass of this runtime.
    pub fn budget(&self) -> Arc<Mutex<BudgetLedger>> {
        Arc::clone(&self.budget)
    }

    /// A fresh command ledger for one inspection load, leaving the runtime's
    /// shared ledger untouched.
    pub fn new_budget(&self) -> Arc<Mutex<BudgetLedger>> {
        Arc::new(Mutex::new(BudgetLedger::new(resolve_budget_config(
            &self.config,
        ))))
    }

    /// The command input budget shared by every pass of this runtime. `None`
    /// until the first load sizes it from the resolved input limits.
    pub fn input_budget(&self) -> Option<Arc<InputBudget>> {
        self.input_budget.get().map(Arc::clone)
    }

    /// The command budget, created on first use from `limits`.
    fn input_budget_for(&self, limits: &InputLimits) -> Arc<InputBudget> {
        Arc::clone(
            self.input_budget
                .get_or_init(|| Arc::new(InputBudget::new(limits.clone()))),
        )
    }

    /// wiring: the pass opens its view on `canonical_root` at load
    /// time. The view is never opened here, so building the runtime cannot fail
    /// on a containment platform that is live-only.
    pub(crate) fn with_discovery_root_inner(
        mut self,
        canonical_root: std::path::PathBuf,
    ) -> Self {
        self.input_root = Some(canonical_root);
        self
    }

    pub fn with_input_view(
        mut self,
        inputs: Arc<crate::input_view_service::InputViewEvidence>,
    ) -> Self {
        self.input_root = Some(
            inputs
                .root()
                .canonicalize()
                .unwrap_or_else(|_| inputs.root().to_path_buf()),
        );
        self.inputs = Some(inputs);
        self
    }

    /// Start one load's bootstrap capture. Captures are scoped to the load,
    /// so a reload after a rename does not keep the deleted path alive.
    pub fn begin_load(&self) -> BootstrapCapture {
        BootstrapCapture::default()
    }

    /// Record bytes read by bootstrap/config loading for this load.
    pub fn capture_loaded_file(
        &self,
        capture: &BootstrapCapture,
        path: &Path,
        bytes: &[u8],
    ) {
        let Some(root) = &self.input_root else {
            return;
        };
        let Ok(relative) = path.strip_prefix(root) else {
            return;
        };
        let relative = relative.to_string_lossy().replace('\\', "/");
        let Ok(path) = omni_path_utils::WorkspacePath::parse(&relative) else {
            return;
        };
        capture
            .0
            .lock()
            .expect("bootstrap capture poisoned")
            .insert(path, bytes.to_vec());
    }

    #[allow(clippy::result_large_err)]
    fn replay_bootstrap(
        &self,
        capture: &BootstrapCapture,
        view: &crate::input_view_service::InputViewEvidence,
    ) -> Result<(), ContextError> {
        for (path, bytes) in
            capture.0.lock().expect("bootstrap capture poisoned").iter()
        {
            view.view().track_loaded_file(path.clone(), bytes).map_err(
                |error| {
                    plugin_error_text(format!(
                        "failed to track bootstrap input `{path}`: {error}"
                    ))
                },
            )?;
        }
        Ok(())
    }

    pub fn with_inference(mut self, inference: InferenceRuntime) -> Self {
        self.inference = Mutex::new(Some(inference));
        self.inference_is_disk_store = false;
        self
    }

    pub(crate) fn with_inference_store_inner(
        mut self,
        inference: InferenceRuntime,
    ) -> Self {
        self.inference = Mutex::new(Some(inference));
        self.inference_is_disk_store = true;
        self
    }

    /// Rebinds the inference store to `cache_dir`. Budgets, limits
    /// and cancellation are unchanged; the store is replaced only when the
    /// runtime already has one. A load calls this with its own context's
    /// cache dir, so runtimes shared by reloaded contexts stay per-context.
    pub(crate) fn rebind_inference_cache_dir(&self, cache_dir: &Path) {
        let Some(canonical_root) = self.input_root.as_deref() else {
            return;
        };
        if !self.inference_is_disk_store {
            return;
        }
        let mut inference = lock_unpoisoned(&self.inference);
        if let Some(current) = inference.as_mut() {
            current.cache = Arc::new(
                omni_cache::inference::DiskInferenceCache::new(cache_dir),
            );
            current.scope =
                omni_cache::inference::CacheScope::from_canonical_root(
                    canonical_root,
                );
            #[cfg(test)]
            {
                *lock_unpoisoned(&self.bound_cache_dir) =
                    Some(cache_dir.to_path_buf());
            }
        }
    }

    /// Test-only: the cache dir the store is bound to.
    #[cfg(test)]
    pub(crate) fn bound_cache_dir_for_test(
        &self,
    ) -> Option<std::path::PathBuf> {
        lock_unpoisoned(&self.bound_cache_dir).clone()
    }

    #[cfg(test)]
    pub(crate) fn inference_cache_for_test(
        &self,
    ) -> Option<Arc<dyn omni_cache::inference::InferenceCache>> {
        lock_unpoisoned(&self.inference)
            .as_ref()
            .map(|inference| Arc::clone(&inference.cache))
    }

    /// Test-only: allow pass-time retries after `InputsChanged`.
    #[cfg(test)]
    pub(crate) fn with_max_restarts_for_test(
        mut self,
        max_restarts: u32,
    ) -> Self {
        self.max_restarts = max_restarts;
        self
    }

    /// Test-only: wrap the pass's inference inputs with `wrap`.
    #[cfg(test)]
    pub(crate) fn with_inference_inputs_wrapper_for_test(
        mut self,
        wrap: InferenceInputsWrapper,
    ) -> Self {
        self.inference_inputs_wrapper = Some(wrap);
        self
    }

    /// Test-only: run `checkpoint` after Context validation and before the
    /// prepared pass commits.
    #[cfg(test)]
    pub(crate) fn with_commit_checkpoint_for_test(
        mut self,
        checkpoint: Arc<dyn Fn() + Send + Sync>,
    ) -> Self {
        self.commit_checkpoint = Some(checkpoint);
        self
    }

    #[cfg(test)]
    pub(crate) fn run_commit_checkpoint_for_test(&self) {
        if let Some(checkpoint) = &self.commit_checkpoint {
            checkpoint();
        }
    }

    /// Test-only: run `checkpoint` after composition and before revalidation.
    #[cfg(test)]
    pub(crate) fn with_finalize_checkpoint_for_test(
        mut self,
        checkpoint: Arc<dyn Fn() + Send + Sync>,
    ) -> Self {
        self.finalize_checkpoint = Some(checkpoint);
        self
    }

    /// Test-only: runs `checkpoint(attempt)` before each attempt opens its view.
    #[cfg(test)]
    pub(crate) fn with_attempt_checkpoint_for_test(
        mut self,
        checkpoint: Arc<dyn Fn(u32) + Send + Sync>,
    ) -> Self {
        self.attempt_checkpoint = Some(checkpoint);
        self
    }

    /// Test-only: runs `hook` after each chunk of a live read of `path` in
    /// every attempt's view.
    #[cfg(test)]
    pub(crate) fn with_chunk_hook_for_test(
        mut self,
        path: &str,
        hook: Arc<dyn Fn() + Send + Sync>,
    ) -> Self {
        self.chunk_hook = Some((path.to_owned(), hook));
        self
    }

    /// Test-only: replaces the root-keyed composition map the pass built.
    #[cfg(test)]
    pub(crate) fn with_composition_override_for_test(
        mut self,
        map: RootCompositionMap,
    ) -> Self {
        self.composition_override = Some(map);
        self
    }

    /// Test-only: the probes recorded by every attempt so far.
    #[cfg(test)]
    pub(crate) fn probes_for_test(&self) -> Vec<PassProbe> {
        self.probes.lock().expect("probes").clone()
    }

    /// Test-only: the effective ids and options of the latest load.
    #[cfg(test)]
    pub(crate) fn configured_for_test(
        &self,
    ) -> Vec<(String, BTreeMap<String, serde_json::Value>)> {
        self.configured_for_test.lock().expect("configured").clone()
    }

    /// Test-only: the root-keyed compositions of the latest attempt.
    #[cfg(test)]
    pub(crate) fn compositions_for_test(&self) -> Option<RootCompositionMap> {
        self.compositions_probe
            .lock()
            .expect("compositions")
            .clone()
    }

    /// Test-only: mark a context root without constructing an input view, so
    /// the containment-unsupported fallback can be exercised on every host.
    #[cfg(test)]
    pub(crate) fn with_input_root_for_test(
        mut self,
        root: std::path::PathBuf,
    ) -> Self {
        self.input_root = Some(root);
        self
    }
}

impl fmt::Debug for PluginDiscoveryRuntime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PluginDiscoveryRuntime")
            .field("activations", &self.registry.enabled_count())
            .field("inference", &lock_unpoisoned(&self.inference).is_some())
            .finish()
    }
}

// Discovery wiring is runtime state, not part of a context's identity. Tests
// that compare contexts intentionally ignore it.
impl PartialEq for PluginDiscoveryRuntime {
    fn eq(&self, _other: &Self) -> bool {
        true
    }
}

impl PluginDiscoveryRuntime {
    /// Run the host for inferred-only roots and return their finalized projects.
    ///
    /// A pass whose captured inputs changed is retried up to `max_restarts`
    /// times. Each attempt gets a fresh view, host and per-attempt state, but
    /// shares the command ledger and input budget, so spent work is not refunded.
    #[allow(clippy::result_large_err, clippy::too_many_arguments)]
    pub(crate) async fn inferred_projects(
        &self,
        root_dir: &Path,
        roots: &RootIndex,
        bootstrap: &BootstrapCapture,
        explicit_layers: &BTreeMap<
            omni_path_utils::ProjectRootId,
            Vec<omni_configurations::LoadedLayer>,
        >,
        workspace: &WorkspaceLoadInputs,
        input_budget: Option<Arc<InputBudget>>,
        host_budget: Option<Arc<Mutex<BudgetLedger>>>,
    ) -> Result<PreparedDiscovery, ContextError> {
        let mut prepared = self
            .inferred_projects_pass(
                root_dir,
                roots,
                bootstrap,
                explicit_layers,
                workspace,
                input_budget,
                host_budget,
            )
            .await?;
        for name in &workspace.unmatched {
            prepared.retained.diagnostics.push(DiscoveryDiagnostic {
                code: "workspace.plugin_unmatched".to_owned(),
                severity: omni_plugin::NoticeSeverity::Warning,
                message: format!(
                    "workspace plugin entry `{name}` matches no registered plugin and was skipped"
                ),
                activation: None,
                hook: None,
                root: None,
                path: None,
                count: 1,
            });
        }
        Ok(prepared)
    }

    #[allow(clippy::result_large_err, clippy::too_many_arguments)]
    async fn inferred_projects_pass(
        &self,
        root_dir: &Path,
        roots: &RootIndex,
        bootstrap: &BootstrapCapture,
        explicit_layers: &BTreeMap<
            omni_path_utils::ProjectRootId,
            Vec<omni_configurations::LoadedLayer>,
        >,
        workspace: &WorkspaceLoadInputs,
        input_budget: Option<Arc<InputBudget>>,
        host_budget: Option<Arc<Mutex<BudgetLedger>>>,
    ) -> Result<PreparedDiscovery, ContextError> {
        if let Some(input_root) = &self.input_root {
            let root = root_dir
                .canonicalize()
                .unwrap_or_else(|_| root_dir.to_path_buf());
            let input_root = input_root
                .canonicalize()
                .unwrap_or_else(|_| input_root.clone());
            if input_root != root {
                return Err(plugin_error_text(format!(
                    "the captured input view is for `{}`, not the context root `{}`",
                    input_root.display(),
                    root.display()
                )));
            }
        }
        if workspace.registry.is_empty() {
            // No enabled plugin: no view, pass or revalidation runs at all.
            return Ok(PreparedDiscovery::unpublished(
                Vec::new(),
                self.cancellation(),
            ));
        }
        let mut attempt = 1;
        let classification_changed = std::sync::atomic::AtomicBool::new(false);
        loop {
            match self
                .inferred_projects_attempt(
                    root_dir,
                    roots,
                    bootstrap,
                    explicit_layers,
                    workspace,
                    attempt,
                    &classification_changed,
                    input_budget.clone(),
                    host_budget.clone(),
                )
                .await
            {
                Err(error)
                    if attempt <= self.max_restarts
                        && !classification_changed
                            .load(std::sync::atomic::Ordering::SeqCst)
                        && error.kind()
                            == crate::ContextErrorKind::InputsChanged =>
                {
                    attempt += 1;
                }
                result => return result,
            }
        }
    }

    #[allow(clippy::result_large_err, clippy::too_many_arguments)]
    async fn inferred_projects_attempt(
        &self,
        root_dir: &Path,
        roots: &RootIndex,
        bootstrap: &BootstrapCapture,
        explicit_layers: &BTreeMap<
            omni_path_utils::ProjectRootId,
            Vec<omni_configurations::LoadedLayer>,
        >,
        workspace: &WorkspaceLoadInputs,
        attempt: u32,
        classification_changed: &std::sync::atomic::AtomicBool,
        input_budget: Option<Arc<InputBudget>>,
        host_budget: Option<Arc<Mutex<BudgetLedger>>>,
    ) -> Result<PreparedDiscovery, ContextError> {
        #[cfg(test)]
        if let Some(checkpoint) = &self.attempt_checkpoint {
            checkpoint(attempt);
        }
        // A fresh view per pass: evidence from a rejected pass (or a previous
        // reload) must not leak into the next one. The declared scopes and the
        // loader-captured bootstrap bytes are re-applied.
        let inputs = match &self.input_root {
            Some(root) => {
                let budget = input_budget.clone().unwrap_or_else(|| {
                    self.input_budget_for(&workspace.input_limits)
                });
                let view =
                    match crate::input_view_service::InputViewEvidence::open_with(
                        root,
                        workspace.input_limits.clone(),
                        Some(budget),
                        self.cancellation().input_handle(),
                        workspace.capabilities.clone(),
                    ) {
                        #[cfg(test)]
                        Ok(view) => match &self.chunk_hook {
                            Some((path, hook)) => view
                                .with_chunk_hook_for_test(path, hook.clone()),
                            None => view,
                        },
                        #[cfg(not(test))]
                        Ok(view) => view,
                        Err(
                            omni_input_view::InputError::ContainmentUnsupported,
                        ) => {
                            // Containment is not verified on this platform
                            // (macOS today). Run the pass live rather than
                            // failing, and do not read or publish inference
                            // records without a captured view.
                            return self
                                .inferred_projects_once(
                                    root_dir,
                                    roots,
                                    explicit_layers,
                                    workspace,
                                    None,
                                    false,
                                    attempt,
                                    classification_changed,
                                    host_budget.clone(),
                                )
                                .await;
                        }
                        Err(error) => {
                            return Err(
                                crate::context::ContextErrorInner::InputView(
                                    error,
                                )
                                .into(),
                            );
                        }
                    };
                view.set_scopes(workspace.scopes.clone());
                self.replay_bootstrap(bootstrap, &view)?;
                let mut observed_dirs = BTreeSet::<String>::new();
                // Marker hits are part of selection; observe them so a
                // deletion/change after discovery rejects the pass.
                let canonical_root = root_dir
                    .canonicalize()
                    .unwrap_or_else(|_| root_dir.to_path_buf());
                let infer_capable: BTreeSet<&str> = workspace
                    .registry
                    .registrations()
                    .iter()
                    .filter(|registration| {
                        registration.handlers().infer_projects.is_some()
                            && registration
                                .module()
                                .hooks
                                .contains(&PluginHook::InferProjects)
                    })
                    .map(|registration| registration.effective_id())
                    .collect();
                let declared_markers: BTreeMap<&str, BTreeSet<&str>> =
                    workspace
                        .registry
                        .registrations()
                        .iter()
                        .filter_map(|registration| {
                            registration.module().discovery.as_ref().map(
                                |discovery| {
                                    (
                                        registration.effective_id(),
                                        discovery
                                            .markers
                                            .iter()
                                            .map(String::as_str)
                                            .collect(),
                                    )
                                },
                            )
                        })
                        .collect();
                for candidate in roots.roots.iter().filter(|candidate| {
                    matches!(
                        candidate.kind,
                        RootKind::InferredOnly | RootKind::Extend
                    ) && candidate.eligible_activations.iter().any(
                        |activation| {
                            infer_capable.contains(activation.as_str())
                        },
                    )
                }) {
                    for hit in candidate.markers.iter().filter(|hit| {
                        infer_capable.contains(hit.activation.as_str())
                            && candidate
                                .eligible_activations
                                .contains(&hit.activation)
                            && declared_markers
                                .get(hit.activation.as_str())
                                .is_some_and(|markers| {
                                    markers.contains(hit.marker.as_str())
                                })
                    }) {
                        // `hit.file` is the concrete marker file; `hit.marker`
                        // is only its declared name.
                        let relative = relative_to_root(
                            &hit.file,
                            root_dir,
                            &canonical_root,
                        )?;
                        let path =
                            omni_path_utils::WorkspacePath::parse(&relative)
                                .map_err(|error| {
                                    plugin_error_text(error.to_string())
                                })?;
                        match view.read_workspace_file_async(&path).await {
                            Ok(omni_input_view::Read::Found(_)) => {}
                            Ok(omni_input_view::Read::Missing) => {
                                // The marker is gone, so the classified roots
                                // are stale: a retry would reuse them.
                                classification_changed.store(
                                    true,
                                    std::sync::atomic::Ordering::SeqCst,
                                );
                                return Err(
                                    crate::context::ContextErrorInner::InputsChanged {
                                        changes: vec![std::path::PathBuf::from(
                                            &relative,
                                        )],
                                        remainder: 0,
                                        attempts: attempt,
                                    }
                                    .into(),
                                );
                            }
                            Err(InputError::Cancelled) => {
                                return Err(cancelled_error());
                            }
                            Err(error) => {
                                return Err(
                                    crate::context::ContextErrorInner::InputView(error)
                                        .into(),
                                );
                            }
                        }
                    }
                }
                for candidate in roots.roots.iter().filter(|candidate| {
                    matches!(
                        candidate.kind,
                        RootKind::InferredOnly | RootKind::Extend
                    )
                }) {
                    let dir = workspace_dir(&candidate.root)?;
                    if observed_dirs.insert(dir.as_str().to_owned()) {
                        // A declared marker that appeared after classification
                        // is baselined as present, so revalidation cannot see
                        // it. The charged listing is compared with what the
                        // classification walk selected or recorded as
                        // unselected, so no ignore rule is re-derived here.
                        let names = view
                            .observe_membership(&dir)
                            .map_err(membership_error)?;
                        let classified = candidate
                            .markers
                            .iter()
                            .map(|hit| {
                                relative_to_root(
                                    &hit.file,
                                    root_dir,
                                    &canonical_root,
                                )
                            })
                            .collect::<Result<BTreeSet<String>, _>>()?;
                        let declared: BTreeSet<&str> = candidate
                            .eligible_activations
                            .iter()
                            .filter_map(|activation| {
                                declared_markers.get(activation.as_str())
                            })
                            .flat_map(|markers| markers.iter().copied())
                            .collect();
                        for name in &names {
                            if !declared.contains(name.as_str()) {
                                continue;
                            }
                            let path = if dir.is_root() {
                                name.clone()
                            } else {
                                format!("{}/{name}", dir.as_str())
                            };
                            if classified.contains(&path)
                                || candidate
                                    .unselected_markers
                                    .contains(name.as_str())
                            {
                                continue;
                            }
                            classification_changed.store(
                                true,
                                std::sync::atomic::Ordering::SeqCst,
                            );
                            return Err(
                                crate::context::ContextErrorInner::InputsChanged {
                                    changes: vec![std::path::PathBuf::from(
                                        &path,
                                    )],
                                    remainder: 0,
                                    attempts: attempt,
                                }
                                .into(),
                            );
                        }
                    }
                    for hit in &candidate.markers {
                        let relative = relative_to_root(
                            &hit.file,
                            root_dir,
                            &canonical_root,
                        )?;
                        let parent = relative
                            .rsplit_once('/')
                            .map_or(".", |(parent, _)| parent);
                        let parent =
                            omni_path_utils::WorkspacePath::parse(parent)
                                .map_err(|error| {
                                    plugin_error_text(error.to_string())
                                })?;
                        if observed_dirs.insert(parent.as_str().to_owned()) {
                            view.observe_membership(&parent)
                                .map_err(membership_error)?;
                        }
                    }
                }
                Some(Arc::new(view))
            }
            None => {
                if let Some(inputs) = &self.inputs {
                    inputs.set_scopes(workspace.scopes.clone());
                }
                self.inputs.clone()
            }
        };
        self.inferred_projects_once(
            root_dir,
            roots,
            explicit_layers,
            workspace,
            inputs.as_ref(),
            true,
            attempt,
            classification_changed,
            host_budget,
        )
        .await
    }

    #[allow(clippy::result_large_err, clippy::too_many_arguments)]
    async fn inferred_projects_once(
        &self,
        root_dir: &Path,
        roots: &RootIndex,
        explicit_layers: &BTreeMap<
            omni_path_utils::ProjectRootId,
            Vec<omni_configurations::LoadedLayer>,
        >,
        workspace: &WorkspaceLoadInputs,
        inputs: Option<&Arc<crate::input_view_service::InputViewEvidence>>,
        allow_inference: bool,
        attempt: u32,
        classification_changed: &std::sync::atomic::AtomicBool,
        host_budget: Option<Arc<Mutex<BudgetLedger>>>,
    ) -> Result<PreparedDiscovery, ContextError> {
        let infer_capable: BTreeSet<String> = workspace
            .registry
            .registrations()
            .iter()
            .filter(|registration| {
                registration.handlers().infer_projects.is_some()
                    && registration
                        .module()
                        .hooks
                        .contains(&PluginHook::InferProjects)
            })
            .map(|registration| registration.effective_id().to_owned())
            .collect();
        let declared_markers: BTreeMap<String, BTreeSet<String>> = workspace
            .registry
            .registrations()
            .iter()
            .filter_map(|registration| {
                registration.module().discovery.as_ref().map(|discovery| {
                    (
                        registration.effective_id().to_owned(),
                        discovery.markers.iter().cloned().collect(),
                    )
                })
            })
            .collect();
        let mut assignments: Assignments = BTreeMap::new();
        let mut explicit_roots = BTreeSet::new();
        for candidate in roots.roots.iter().filter(|candidate| {
            matches!(candidate.kind, RootKind::InferredOnly | RootKind::Extend)
                && !candidate.eligible_activations.is_empty()
        }) {
            if candidate.explicit_file.is_some() {
                explicit_roots.insert(plugin_root(&candidate.root)?);
            }
            for activation in
                candidate.eligible_activations.intersection(&infer_capable)
            {
                let markers = candidate
                    .markers
                    .iter()
                    .filter(|hit| &hit.activation == activation)
                    .filter(|hit| {
                        declared_markers.get(&hit.activation).is_some_and(
                            |markers| markers.contains(&hit.marker),
                        )
                    })
                    .filter_map(|hit| WorkspacePath::parse(&hit.marker).ok())
                    .collect();
                assignments.entry(activation.clone()).or_default().push(
                    AssignedRoot {
                        root: plugin_root(&candidate.root)?,
                        markers,
                    },
                );
            }
        }
        let mut host = Host::start_with_budget(
            &workspace.registry,
            workspace.config.clone(),
            Arc::new(self.cancellation()),
            host_budget.unwrap_or_else(|| Arc::clone(&self.budget)),
        )
        .map_err(host_start_error)?;
        if let Some(inputs) = inputs {
            host = host.with_tracked_inputs(inputs.clone());
            host = host.with_input_attribution(Arc::clone(inputs)
                as Arc<dyn omni_plugin_host::InferenceInputs>);
        }
        let inference = lock_unpoisoned(&self.inference).clone();
        if allow_inference && let Some(inference) = &inference {
            // A cache hit must be validated against captured inputs. Refuse to
            // read or publish records without a view rather than publishing
            // from an ungated pass.
            let Some(inputs) = inputs else {
                return Err(plugin_error_text(
                    "the inference cache requires a captured input view".into(),
                ));
            };
            let mut inference = inference.clone();
            let inference_inputs = Arc::clone(inputs)
                as Arc<dyn omni_plugin_host::InferenceInputs>;
            #[cfg(test)]
            let inference_inputs = match &self.inference_inputs_wrapper {
                Some(wrap) => wrap(inference_inputs),
                None => inference_inputs,
            };
            inference.inputs = inference_inputs;
            host = host.with_inference(inference);
        }
        host.set_explicit_roots(explicit_roots);
        host.run_on_workspace_stage()
            .await
            .map_err(|error| host_stage_error(error, inputs))?;
        host.run_filter_stage(&assignments)
            .await
            .map_err(|error| host_stage_error(error, inputs))?;
        host.run_inference_stage(&assignments)
            .await
            .map_err(|error| host_stage_error(error, inputs))?;
        host.set_catalog(build_resolution_catalog(roots, host.committed()));
        host.run_resolution_stage(&assignments)
            .await
            .map_err(|error| host_stage_error(error, inputs))?;
        #[cfg(test)]
        self.probes.lock().expect("probes").push(PassProbe {
            input_operations: self
                .input_budget()
                .map_or(0, |budget| budget.usage().operations),
            host_units: self.budget.lock().expect("budget").host_used(),
            committed: host.committed().clone(),
        });
        if self.cancellation().is_cancelled() {
            host.discard_inference_cache();
            return Err(cancelled_error());
        }

        let mut compositions = RootCompositionMap::new();
        let mut apply_skips: Vec<(omni_plugin::ProjectRootId, SkippedApply)> =
            Vec::new();
        for candidate in roots.roots.iter().filter(|candidate| {
            matches!(candidate.kind, RootKind::InferredOnly | RootKind::Extend)
        }) {
            let root = plugin_root(&candidate.root)?;
            let base = host.composed_contribution(&root);
            if base.contributions.is_empty() {
                continue;
            }
            let project_dir = root_dir.join(candidate.root.path().as_str());
            let applied = match prepare_root_apply(
                workspace,
                inputs.map(|inputs| inputs.as_ref()),
                &project_dir,
                &base,
            )
            .await
            {
                Ok(applied) => applied,
                Err(error) => {
                    host.discard_inference_cache();
                    return Err(if self.cancellation().is_cancelled() {
                        cancelled_error()
                    } else {
                        error
                    });
                }
            };
            for skipped in applied.skipped {
                apply_skips.push((root.clone(), skipped));
            }
            compositions.insert(
                root,
                RootComposition {
                    defaults: workspace.defaults.clone(),
                    applied: applied.by_activation,
                },
            );
        }
        #[cfg(test)]
        if let Some(override_map) = &self.composition_override {
            compositions = override_map.clone();
        }
        #[cfg(test)]
        {
            *self.compositions_probe.lock().expect("compositions") =
                Some(compositions.clone());
        }

        let mut projects = Vec::new();
        let mut composed_field_provenance = BTreeMap::new();
        for candidate in roots.roots.iter().filter(|candidate| {
            matches!(candidate.kind, RootKind::InferredOnly | RootKind::Extend)
        }) {
            let root = plugin_root(&candidate.root)?;
            // A root composes only with its own entry; a root without one
            // gets no defaults and no apply layers.
            let Some(composition) = compositions.get(&root) else {
                continue;
            };
            let composed = host
                .composed_contribution(&root)
                .with_defaults(composition.defaults.clone())
                .with_applied(composition.applied.clone());
            if composed.contributions.is_empty() {
                continue;
            }
            let composed = match omni_plugin_host::compose_project(
                &composed,
                &OmniPath::new(root_dir.join(candidate.root.path().as_str())),
                explicit_layers
                    .get(&candidate.root)
                    .cloned()
                    .unwrap_or_default(),
            )
            .map_err(|error| error.to_string())
            {
                Ok(composed) => composed,
                Err(message) => {
                    host.discard_inference_cache();
                    return Err(plugin_composition_error(
                        candidate.root.path().as_str(),
                        message,
                    ));
                }
            };
            let overrides = composed.overrides.clone();
            let locations = composed.override_locations.clone();
            let mut project = match composed
                .layer
                .finalize_composed()
                .map_err(|error| error.to_string())
            {
                Ok(project) => project,
                Err(message) => {
                    host.discard_inference_cache();
                    return Err(plugin_composition_error(
                        candidate.root.path().as_str(),
                        message,
                    ));
                }
            };
            attach_cache_enabled_overrides(
                &mut project,
                &overrides,
                &locations,
            );
            let (provenance, provenance_omitted, provenance_paths) =
                field_provenance_for(&overrides, &locations, root_dir);
            if !provenance.is_empty()
                || provenance_omitted > 0
                || provenance_paths > 0
            {
                composed_field_provenance.insert(
                    root,
                    (provenance, provenance_omitted, provenance_paths),
                );
            }
            projects.push(project);
        }
        #[cfg(test)]
        if let Some(checkpoint) = &self.finalize_checkpoint {
            checkpoint();
        }
        if let Err(error) = check_unselected_markers(
            roots,
            workspace,
            attempt,
            classification_changed,
        )
        .await
        {
            // `Host`'s drop discards these records too; the explicit call keeps
            // this branch in the same shape as the revalidation rejection.
            host.discard_inference_cache();
            return Err(error);
        }
        if let Some(inputs) = inputs {
            match inputs
                .view()
                .revalidate(&self.cancellation().input_handle())
            {
                Ok(omni_input_view::Revalidation::Unchanged) => {}
                Ok(omni_input_view::Revalidation::Changed {
                    changes,
                    remainder,
                }) => {
                    host.discard_inference_cache();
                    // Unlisted changes may include a classification change, so
                    // a truncated report is never retried.
                    if remainder > 0
                        || changes.iter().any(|change| {
                            is_classification_change(change, workspace, roots)
                        })
                    {
                        classification_changed
                            .store(true, std::sync::atomic::Ordering::SeqCst);
                    }
                    return Err(
                        crate::context::ContextErrorInner::InputsChanged {
                            changes: changes
                                .into_iter()
                                .map(|change| {
                                    std::path::PathBuf::from(
                                        change.path.as_str(),
                                    )
                                })
                                .collect(),
                            remainder,
                            attempts: attempt,
                        }
                        .into(),
                    );
                }
                Err(InputError::Cancelled) => {
                    host.discard_inference_cache();
                    return Err(cancelled_error());
                }
                Err(error) => {
                    host.discard_inference_cache();
                    return Err(crate::context::ContextErrorInner::InputView(
                        error,
                    )
                    .into());
                }
            }
        }
        if self.cancellation().is_cancelled() {
            host.discard_inference_cache();
            return Err(cancelled_error());
        }
        let token = host.accept_pass();
        let inspection = build_plugin_inspection(
            &host,
            workspace,
            roots,
            &assignments,
            &projects,
            &apply_skips,
            &composed_field_provenance,
            allow_inference,
            inference.is_some(),
            inputs.is_some(),
        );
        let committed = host.committed();
        let retained = RetainedDiscovery {
            claims: committed.claims.clone(),
            edges: committed.edges.clone(),
            declared_markers: workspace
                .registry
                .registrations()
                .iter()
                .filter_map(|registration| {
                    registration.module().discovery.as_ref()
                })
                .flat_map(|discovery| discovery.markers.iter().cloned())
                .collect(),
            diagnostics: DiscoveryDiagnostics::default(),
            metrics: host.metrics(),
            inspection: Box::new(inspection),
        };
        Ok(PreparedDiscovery {
            projects,
            retained,
            publication: Some(DiscoveryPublication { host, token }),
            cancellation: self.cancellation(),
        })
    }
}

#[allow(clippy::result_large_err)]
fn host_start_error(error: omni_plugin_host::HostError) -> ContextError {
    use omni_plugin::NegotiationError as N;
    use omni_plugin_host::HostError as H;

    match error {
        H::Activation(error) => {
            crate::context::ContextErrorInner::PluginBinding {
                message: error.to_string(),
            }
            .into()
        }
        H::Negotiation(error) => {
            let binding = matches!(
                error,
                N::DuplicateActivation { .. }
                    | N::UnknownActivation { .. }
                    | N::UnknownSlot { .. }
                    | N::UnknownProducer { .. }
                    | N::IncompatibleBinding { .. }
                    | N::SkippedProducerStillBound { .. }
                    | N::BindingProducerHasNoDiscovery { .. }
            );
            if binding {
                crate::context::ContextErrorInner::PluginBinding {
                    message: error.to_string(),
                }
                .into()
            } else {
                crate::context::ContextErrorInner::PluginIncompatibleModule {
                    message: error.to_string(),
                }
                .into()
            }
        }
        H::HookSet(error) => {
            crate::context::ContextErrorInner::PluginIncompatibleModule {
                message: error.to_string(),
            }
            .into()
        }
        other => plugin_error_text(other.to_string()),
    }
}

/// Maps a host stage failure, attaching the input failures recorded during
/// the pass as structured causes.
fn host_stage_error(
    error: StageError,
    inputs: Option<&Arc<crate::input_view_service::InputViewEvidence>>,
) -> ContextError {
    match error {
        StageError::Cancelled => cancelled_error(),
        other => {
            let causes = inputs
                .map(|inputs| inputs.take_input_failures().0)
                .unwrap_or_default()
                .into_iter()
                .map(DiscoveryCause::from)
                .collect();
            crate::context::ContextErrorInner::PluginDiscovery {
                message: other.to_string(),
                causes,
            }
            .into()
        }
    }
}

fn stage_error(error: StageError) -> ContextError {
    match error {
        StageError::Cancelled => cancelled_error(),
        other => plugin_error_text(other.to_string()),
    }
}

/// Maps a membership scan failure: a cancelled scan is a cancellation, not an
/// input-view error.
fn membership_error(error: InputError) -> ContextError {
    match error {
        InputError::Cancelled => cancelled_error(),
        error => crate::context::ContextErrorInner::InputView(error).into(),
    }
}

fn cancelled_error() -> ContextError {
    crate::context::ContextErrorInner::PluginDiscoveryCancelled.into()
}

/// A marker that was ignored at classification is a change once the same walk
/// selects it, so a stale root is never accepted. The re-selection is lazy: it
/// runs only when some root recorded an unselected marker.
#[allow(clippy::result_large_err)]
async fn check_unselected_markers(
    roots: &RootIndex,
    workspace: &WorkspaceLoadInputs,
    attempt: u32,
    classification_changed: &std::sync::atomic::AtomicBool,
) -> Result<(), ContextError> {
    if roots
        .roots
        .iter()
        .all(|candidate| candidate.unselected_markers.is_empty())
    {
        return Ok(());
    }
    let Some(reselect) = &workspace.reselect_markers else {
        return Err(plugin_error_text(
            "ignored markers cannot be re-selected without the workspace walk"
                .to_owned(),
        ));
    };
    let selected = reselect().await?;
    for candidate in &roots.roots {
        let dir = workspace_dir(&candidate.root)?;
        for name in &candidate.unselected_markers {
            let path = if dir.is_root() {
                name.clone()
            } else {
                format!("{}/{name}", dir.as_str())
            };
            if selected.contains(&path) {
                classification_changed
                    .store(true, std::sync::atomic::Ordering::SeqCst);
                return Err(crate::context::ContextErrorInner::InputsChanged {
                    changes: vec![std::path::PathBuf::from(&path)],
                    remainder: 0,
                    attempts: attempt,
                }
                .into());
            }
        }
    }
    Ok(())
}

/// The effective workspace directory of a root (`.` for the workspace root).
#[allow(clippy::result_large_err)]
fn workspace_dir(
    root: &omni_path_utils::ProjectRootId,
) -> Result<omni_path_utils::WorkspacePath, ContextError> {
    let path = root.path();
    let text = if path.is_root() { "." } else { path.as_str() };
    omni_path_utils::WorkspacePath::parse(text)
        .map_err(|error| plugin_error_text(error.to_string()))
}

/// A marker or file path relative to the workspace root, with `/` separators.
#[allow(clippy::result_large_err)]
fn relative_to_root(
    file: &Path,
    root_dir: &Path,
    canonical_root: &Path,
) -> Result<String, ContextError> {
    let relative = |path: &Path| path.to_string_lossy().replace('\\', "/");
    if let Ok(path) = file.strip_prefix(root_dir) {
        return Ok(relative(path));
    }
    if let Ok(path) = file.strip_prefix(canonical_root) {
        return Ok(relative(path));
    }
    // The walker may spell the same file in another form (short names, or
    // the verbatim prefix on Windows); compare the resolved path instead.
    if let Ok(resolved) = file.canonicalize()
        && let Ok(path) = resolved.strip_prefix(canonical_root)
    {
        return Ok(relative(path));
    }
    Err(plugin_error_text(format!(
        "`{}` is outside the workspace root `{}`",
        file.display(),
        canonical_root.display()
    )))
}

/// The qualified inferred task names each activation contributed to a root.
fn inferred_tasks(
    base: &ComposedContribution,
) -> BTreeMap<String, BTreeSet<String>> {
    let mut tasks: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for contribution in &base.contributions {
        let entry = tasks.entry(contribution.activation.clone()).or_default();
        if let config_utils::Presence::Value(Some(map)) =
            &contribution.contribution.tasks
        {
            for name in map.keys() {
                if let Ok(qualified) = omni_plugin_host::qualify_task(
                    &contribution.activation,
                    name.as_str(),
                ) {
                    entry.insert(qualified);
                }
            }
        }
    }
    tasks
}

/// Loads one root's workspace-selected apply files through the pass view (or
/// the live filesystem when no view exists), restricted to the activations
/// that contributed to that root.
struct PreparedApply {
    by_activation: BTreeMap<String, Vec<LoadedLayer>>,
    skipped: Vec<SkippedApply>,
}

#[allow(clippy::result_large_err)]
async fn prepare_root_apply(
    workspace: &WorkspaceLoadInputs,
    inputs: Option<&crate::input_view_service::InputViewEvidence>,
    project_dir: &Path,
    base: &ComposedContribution,
) -> Result<PreparedApply, ContextError> {
    let contributing = inferred_tasks(base);
    let selections: Vec<ApplySelection> = workspace
        .selections
        .iter()
        .filter(|selection| contributing.contains_key(&selection.activation))
        .cloned()
        .collect();
    if selections.is_empty() {
        return Ok(PreparedApply {
            by_activation: BTreeMap::new(),
            skipped: Vec::new(),
        });
    }
    let report = match inputs {
        Some(inputs) => {
            apply_files(
                &TrackedApplyRead::new(inputs),
                &workspace.workspace_root,
                project_dir,
                &contributing,
                &selections,
            )
            .await
        }
        None => {
            live_apply_guard(&workspace.capabilities, project_dir)?;
            apply_files(
                &system_traits::impls::RealSys,
                &workspace.workspace_root,
                project_dir,
                &contributing,
                &selections,
            )
            .await
        }
    };
    let report = match report {
        Ok(report) => report,
        Err(error) => {
            if let Some(denied) = denied_input_error(&error) {
                return Err(crate::context::ContextErrorInner::InputView(
                    denied,
                )
                .into());
            }
            return Err(crate::context::ContextErrorInner::PluginApply {
                root: project_dir.display().to_string(),
                message: error.to_string(),
            }
            .into());
        }
    };
    for layers in report.by_activation.values() {
        for layer in layers {
            if let config_utils::Presence::Value(dependencies) =
                &layer.layer().dependencies
            {
                for dependency in dependencies.to_vec_inner() {
                    if dependency.starts_with("@root/") {
                        return Err(
                            crate::context::ContextErrorInner::PluginApply {
                                root: project_dir.display().to_string(),
                                message: format!(
                                    "an applied layer declares the reserved root reference `{dependency}`"
                                ),
                            }
                            .into(),
                        );
                    }
                }
            }
        }
    }
    Ok(PreparedApply {
        by_activation: report.by_activation,
        skipped: report.skipped,
    })
}

/// The workspace denial behind an apply failure, when the failure chain
/// carries one, so the `input_view.denied` code reaches the caller.
fn denied_input_error(
    error: &(dyn std::error::Error + 'static),
) -> Option<InputError> {
    let mut current: Option<&(dyn std::error::Error + 'static)> = Some(error);
    while let Some(source) = current {
        if let Some(io) = source.downcast_ref::<std::io::Error>()
            && let Some(InputError::Denied(reason)) = io
                .get_ref()
                .and_then(|inner| inner.downcast_ref::<InputError>())
        {
            return Some(InputError::Denied(reason.clone()));
        }
        current = source.source();
    }
    None
}

/// Whether a revalidation change can change how roots are classified. A
/// membership change of a classified root directory may be a new or removed
/// manifest or marker, so it counts. Otherwise a project manifest or a declared
/// marker counts when it appears, disappears or changes kind; a content edit of
/// a marker that stays in place does not.
fn is_classification_change(
    change: &omni_input_view::Change,
    workspace: &WorkspaceLoadInputs,
    roots: &RootIndex,
) -> bool {
    if change.kind == omni_input_view::ChangeKind::MembershipChanged {
        return roots.roots.iter().any(|root| {
            let dir = root.root.path();
            if dir.is_root() {
                change.path.is_root()
            } else {
                change.path.as_str() == dir.as_str()
            }
        });
    }
    if !matches!(
        change.kind,
        omni_input_view::ChangeKind::Created
            | omni_input_view::ChangeKind::Deleted
            | omni_input_view::ChangeKind::KindChanged
    ) {
        return false;
    }
    let path = change.path.as_str();
    let name = path.rsplit('/').next().unwrap_or(path);
    if name.starts_with("project.omni.") {
        return true;
    }
    workspace
        .registry
        .registrations()
        .iter()
        .any(|registration| {
            registration
                .module()
                .discovery
                .as_ref()
                .is_some_and(|discovery| {
                    discovery.markers.iter().any(|marker| marker == name)
                })
        })
}

/// Live apply reads (no contained view) cannot enforce the workspace `fs.read`
/// rules, so they are refused when any `fs.read` rule is declared.
#[allow(clippy::result_large_err)]
fn live_apply_guard(
    rules: &CapabilityRules<Workspace>,
    project_dir: &Path,
) -> Result<(), ContextError> {
    if rules
        .iter()
        .all(|capability| capability.rule.domain != CapabilityDomain::FsRead)
    {
        return Ok(());
    }
    Err(crate::context::ContextErrorInner::PluginApply {
        root: project_dir.display().to_string(),
        message: "workspace fs.read rules cannot be enforced without contained reads; apply is unavailable".into(),
    }
    .into())
}

fn plugin_composition_error(root: &str, message: String) -> ContextError {
    crate::context::ContextErrorInner::PluginComposition {
        activation: None,
        root: Some(root.to_owned()),
        message,
    }
    .into()
}

/// Builds one load's workspace inputs from the live workspace configuration.
///
/// Enabled entries that name a registered builtin configure that registration:
/// the effective `id` alias, options and dependency bindings. Disabled entries
/// omit their registration. An entry without a matching registration is
/// skipped (external sources are P09 work). Registrations no entry names keep
/// the caller's configuration. Only enabled entries with `defaults` or `apply`
/// contribute selections, and those need a determinable effective id. An entry
/// that matches no registration is listed in `unmatched` and reported as a
/// `workspace.plugin_unmatched` warning; it never fails the load.
#[allow(clippy::result_large_err)]
#[allow(dead_code)]
pub(crate) fn workspace_load_inputs(
    base: &PluginDiscoveryRuntime,
    workspace: Option<&omni_configurations::WorkspaceConfiguration>,
    workspace_root: &Path,
    declaring_file: &Path,
) -> Result<WorkspaceLoadInputs, ContextError> {
    workspace_load_inputs_with_external(
        base,
        workspace,
        workspace_root,
        declaring_file,
        &[],
    )
}

#[allow(clippy::result_large_err)]
pub(crate) fn workspace_load_inputs_with_external(
    base: &PluginDiscoveryRuntime,
    workspace: Option<&omni_configurations::WorkspaceConfiguration>,
    workspace_root: &Path,
    declaring_file: &Path,
    external: &[omni_plugin_host::ExternalPluginRegistration],
) -> Result<WorkspaceLoadInputs, ContextError> {
    let entries = workspace.map_or(&[][..], |workspace| &workspace.plugins);
    let mut registry = HostRegistry::new();
    let mut matched = BTreeSet::new();
    let mut defaults = BTreeMap::new();
    let mut selections = Vec::new();
    let mut unmatched = Vec::new();
    let mut configured = Vec::new();
    for (entry_index, entry) in entries.iter().enumerate() {
        if let Some(external) = external
            .iter()
            .find(|candidate| candidate.activation_index == entry_index)
        {
            if !entry.is_enabled() {
                continue;
            }
            configured.push(entry);
            let effective = entry
                .effective_id()
                .unwrap_or_else(|| external.registration.effective_id());
            let mut registration =
                external.registration.clone().with_effective_id(effective);
            if let Some(module) =
                entry.base().modules.project_discovery.as_ref()
            {
                registration = registration
                    .with_options(module.options.clone().into_iter().collect())
                    .with_dependency_bindings(
                        module
                            .dependency_bindings
                            .clone()
                            .into_iter()
                            .collect(),
                    );
            }
            registry.register(registration);
            continue;
        }
        let Some(canonical) = entry.canonical_name() else {
            if entry.is_enabled() {
                unmatched.push("an external source".to_owned());
            }
            continue;
        };
        let Some(index) = base
            .registry
            .registrations()
            .iter()
            .position(|registration| registration.manifest().name == canonical)
        else {
            unmatched.push(canonical.to_owned());
            continue;
        };
        matched.insert(index);
        if !entry.is_enabled() {
            continue;
        }
        configured.push(entry);
        let effective = entry.effective_id().unwrap_or(canonical);
        let mut registration = base.registry.registrations()[index]
            .clone()
            .with_effective_id(effective);
        if let Some(module) = entry.base().modules.project_discovery.as_ref() {
            registration = registration
                .with_options(module.options.clone().into_iter().collect())
                .with_dependency_bindings(
                    module.dependency_bindings.clone().into_iter().collect(),
                );
        }
        registry.register(registration);
    }

    for entry in configured {
        let Some(module) = entry.base().modules.project_discovery.as_ref()
        else {
            continue;
        };
        if module.defaults.is_none() && module.apply.is_empty() {
            continue;
        }
        let Some(activation) = entry.effective_id() else {
            return Err(crate::context::ContextErrorInner::PluginComposition {
                activation: None,
                root: None,
                message: "a plugin entry with `defaults` or `apply` needs an explicit `id`"
                    .to_owned(),
            }
            .into());
        };
        if let Some(value) = &module.defaults {
            let parsed = omni_plugin_host::parse_defaults(value).map_err(
                |error| {
                    ContextError::from(
                        crate::context::ContextErrorInner::InvalidPluginDefaults {
                            activation: activation.to_owned(),
                            message: error.message,
                        },
                    )
                },
            )?;
            defaults.insert(activation.to_owned(), parsed);
        }
        if !module.apply.is_empty() {
            selections.push(ApplySelection {
                activation: activation.to_owned(),
                files: module.apply.clone(),
                declaring_file: declaring_file.to_path_buf(),
            });
        }
    }

    let mut config = base.config.clone();
    let mut input_limits = base.input_limits_pin.clone().unwrap_or_default();
    if let Some(workspace) = workspace {
        let fs = workspace.containment.fs_read_limits().map_err(|error| {
            plugin_composition_error(".", error.to_string())
        })?;
        if base.input_limits_pin.is_none() {
            input_limits = InputLimits {
                max_path_bytes: fs.max_path_bytes,
                max_path_depth: fs.max_path_depth,
                max_file_bytes: fs.max_file_bytes,
                max_total_bytes: fs.max_total_bytes,
                max_tracked_inputs: fs.max_tracked_inputs,
                max_dir_entries: fs.max_dir_entries,
                max_total_dir_entries: fs.max_total_dir_entries,
                max_dir_scan_entries: fs.max_dir_scan_entries,
                max_operations: fs.max_operations,
                max_reported_changes: fs.max_reported_changes,
                max_observations_per_path: fs.max_observations_per_path,
            };
        }
        config.identity = HostIdentityInputs {
            permission_profile: Some(permission_profile_encoding(
                &workspace.containment,
                &workspace.capabilities,
            )?),
            input_limits: input_limits_encoding(&input_limits),
        };
    } else {
        config.identity = HostIdentityInputs {
            permission_profile: base.config.identity.permission_profile.clone(),
            input_limits: input_limits_encoding(&input_limits),
        };
    }

    #[cfg(test)]
    {
        *base.configured_for_test.lock().expect("configured") = registry
            .registrations()
            .iter()
            .map(|registration| {
                (
                    registration.effective_id().to_owned(),
                    registration.options().clone(),
                )
            })
            .collect();
    }

    let (scopes, scope_errors) = declared_scopes(&registry);
    Ok(WorkspaceLoadInputs {
        reselect_markers: None,
        unmatched,
        registry,
        config,
        input_limits,
        scopes,
        scope_errors,
        workspace_root: workspace_root.to_path_buf(),
        declaring_file: declaring_file.to_path_buf(),
        defaults,
        selections,
        capabilities: workspace
            .map(|workspace| workspace.capabilities.rules.clone())
            .unwrap_or_default(),
    })
}

/// The permission-profile identity: the workspace containment and capability
/// policy as their canonical JSON, with explicit field names.
#[allow(clippy::result_large_err)]
fn permission_profile_encoding(
    containment: &omni_configurations::ContainmentConfiguration,
    capabilities: &impl serde::Serialize,
) -> Result<String, ContextError> {
    let containment = serde_json::to_string(containment)
        .map_err(|error| plugin_composition_error(".", error.to_string()))?;
    let capabilities = serde_json::to_string(capabilities)
        .map_err(|error| plugin_composition_error(".", error.to_string()))?;
    Ok(format!(
        "containment={containment};capabilities={capabilities}"
    ))
}

/// The input-limits identity: every field, in declaration order, as
/// `name=value`. Equal limits encode equal; any changed field changes the value.
fn input_limits_encoding(limits: &InputLimits) -> String {
    format!(
        "max_path_bytes={};max_path_depth={};max_file_bytes={};max_total_bytes={};max_tracked_inputs={};max_dir_entries={};max_total_dir_entries={};max_dir_scan_entries={};max_operations={};max_reported_changes={};max_observations_per_path={}",
        limits.max_path_bytes,
        limits.max_path_depth,
        limits.max_file_bytes,
        limits.max_total_bytes,
        limits.max_tracked_inputs,
        limits.max_dir_entries,
        limits.max_total_dir_entries,
        limits.max_dir_scan_entries,
        limits.max_operations,
        limits.max_reported_changes,
        limits.max_observations_per_path,
    )
}

/// The declared discovery input scope of each registration, by effective id.
/// A malformed declared scope fails closed.
fn declared_scopes(
    registry: &HostRegistry,
) -> (
    BTreeMap<String, Vec<omni_plugin::InputScope>>,
    BTreeMap<String, String>,
) {
    let mut scopes = BTreeMap::new();
    let mut errors = BTreeMap::new();
    for registration in registry.registrations() {
        let Some(discovery) = &registration.module().discovery else {
            continue;
        };
        let direction_error = |direction: &str, patterns: &[String]| {
            patterns.iter().enumerate().find_map(|(index, pattern)| {
                omni_plugin::PathPattern::parse(pattern)
                    .err()
                    .map(|error| format!("{direction}[{index}]: {error}"))
            })
        };
        let include_error =
            direction_error("include", &discovery.inputs.include);
        let exclude_error =
            direction_error("exclude", &discovery.inputs.exclude);
        let error = match (include_error, exclude_error) {
            (Some(include), Some(exclude)) => {
                Some(format!("{include}; {exclude}"))
            }
            (Some(error), None) | (None, Some(error)) => Some(error),
            (None, None) => None,
        };
        let scope = if error.is_some() {
            // Fail closed: a malformed declared scope denies every read
            // instead of authorizing the patterns that happened to parse.
            omni_plugin::InputScope::default()
        } else {
            let include = discovery
                .inputs
                .include
                .iter()
                .filter_map(|pattern| {
                    omni_plugin::PathPattern::parse(pattern).ok()
                })
                .collect();
            let exclude = discovery
                .inputs
                .exclude
                .iter()
                .filter_map(|pattern| {
                    omni_plugin::PathPattern::parse(pattern).ok()
                })
                .collect();
            omni_plugin::InputScope { include, exclude }
        };
        let id = registration.effective_id().to_owned();
        if let Some(error) = error {
            errors.insert(id.clone(), error);
        }
        scopes.insert(id, vec![scope]);
    }
    (scopes, errors)
}

/// The selected-target view handed to `resolve-dependencies`.
///
/// Declined, aggregate, base, evidence-only and unselected roots are omitted so
/// a catalog member is a target that can become a project. The flag
/// `accepted_by_self` is advisory here: the host has one global catalog.
fn build_resolution_catalog(
    roots: &RootIndex,
    committed: &omni_plugin_host::CommittedGraph,
) -> StaticCatalog {
    let mut rows: BTreeMap<omni_plugin::ProjectRootId, CatalogRoot> =
        BTreeMap::new();
    for candidate in &roots.roots {
        let Ok(root) = plugin_root(&candidate.root) else {
            continue;
        };
        let explicit = candidate
            .explicit_file
            .is_some()
            .then_some(ExplicitProjectKind::Project);
        let inferred_accepted = committed.contributions.contains_key(&root);
        let include = match candidate.kind {
            RootKind::InferredOnly => inferred_accepted,
            RootKind::Extend | RootKind::Replace | RootKind::ExplicitOnly => {
                true
            }
            RootKind::BaseTemplate | RootKind::EvidenceOnly => false,
        };
        if !include {
            continue;
        }
        rows.insert(
            root.clone(),
            CatalogRoot {
                root,
                explicit: explicit.unwrap_or(ExplicitProjectKind::None),
                inference_mode: if candidate.kind == RootKind::Replace {
                    InferenceMode::Replace
                } else {
                    InferenceMode::Extend
                },
                approved_candidate: !candidate.markers.is_empty()
                    || !candidate.eligible_activations.is_empty(),
                accepted_by_self: false,
            },
        );
    }
    for root in committed.contributions.keys() {
        rows.entry(root.clone()).or_insert_with(|| CatalogRoot {
            root: root.clone(),
            explicit: ExplicitProjectKind::None,
            inference_mode: InferenceMode::Extend,
            approved_candidate: true,
            accepted_by_self: false,
        });
    }
    StaticCatalog {
        roots: rows.into_values().collect(),
    }
}

#[allow(clippy::result_large_err)]
fn plugin_root(
    root: &omni_path_utils::ProjectRootId,
) -> Result<omni_plugin::ProjectRootId, ContextError> {
    omni_plugin::ProjectRootId::try_from(root.path().as_str().to_owned())
        .map_err(|error| {
            plugin_error_text(format!(
                "project root `{}` is not representable: {error}",
                root
            ))
        })
}

fn field_path_label(field: &FieldPath) -> String {
    match field {
        FieldPath::Name => "name".into(),
        FieldPath::Description => "description".into(),
        FieldPath::Env => "env".into(),
        FieldPath::Meta(path) => format!("meta.{}", path.join(".")),
        FieldPath::Dependencies => "dependencies".into(),
        FieldPath::ProjectCacheEnabled => "cache.enabled".into(),
        FieldPath::TaskCacheEnabled(task) => {
            format!("tasks.{task}.cache.enabled")
        }
        FieldPath::TaskDependencies(task) => {
            format!("tasks.{task}.dependencies")
        }
        FieldPath::TaskWith(task) => format!("tasks.{task}.with"),
        FieldPath::CacheKey => "cache.key".into(),
        FieldPath::CacheKeyDefaults => "cache.key.defaults".into(),
        FieldPath::CacheOutput => "cache.output".into(),
        FieldPath::OutputLogs => "output_logs".into(),
    }
}

fn override_tier_label(tier: OverrideTier) -> &'static str {
    match tier {
        OverrideTier::Emitted => "emitted",
        OverrideTier::Applied => "applied",
    }
}

fn apply_skip_info(
    workspace_root: &Path,
    skipped: &SkippedApply,
    omitted: &mut crate::plugin_inspection::PluginOmitted,
) -> crate::plugin_inspection::ApplySkipInfo {
    let file = skipped
        .file
        .as_ref()
        .and_then(|file| workspace_relative(workspace_root, file));
    if file.is_none() && skipped.file.is_some() {
        omitted.apply_skip_paths = omitted.apply_skip_paths.saturating_add(1);
    }
    crate::plugin_inspection::ApplySkipInfo {
        activation: skipped.activation.clone(),
        file,
        task: skipped.task.clone(),
        reference: skipped.reference.clone(),
        reason: skipped.reason.as_str().to_owned(),
    }
}

fn workspace_relative(
    root_dir: &Path,
    path: &omni_types::OmniPath,
) -> Option<String> {
    let path = path.path().ok()?;
    omni_plugin::WorkspacePath::from_os_path(root_dir, path)
        .ok()
        .map(|path| path.as_str().to_owned())
}

fn field_provenance_for(
    overrides: &[omni_configurations::FieldOverride],
    locations: &[OverrideLocation],
    root_dir: &Path,
) -> (Vec<crate::plugin_inspection::FieldProvenance>, u64, u64) {
    let mut out = Vec::new();
    let mut omitted = 0u64;
    let mut paths = 0u64;
    for record in overrides {
        if out.len() >= crate::plugin_inspection::MAX_INSPECTION_PROVENANCE {
            omitted = omitted.saturating_add(1);
            continue;
        }
        let mut overridden = Vec::new();
        let mut overridden_omitted = 0u64;
        for contributor in &record.overridden {
            if overridden.len()
                >= crate::plugin_inspection::MAX_INSPECTION_OVERRIDDEN
            {
                overridden_omitted = overridden_omitted.saturating_add(1);
                continue;
            }
            let file = locations
                .iter()
                .find(|location| {
                    location.field == record.field
                        && location.tier == record.tier
                        && &location.contributor == contributor
                })
                .and_then(|location| location.origin.source.file_path())
                .and_then(|path| workspace_relative(root_dir, path));
            if file.is_none()
                && locations.iter().any(|location| {
                    location.field == record.field
                        && location.tier == record.tier
                        && &location.contributor == contributor
                        && location.origin.source.file_path().is_some()
                })
            {
                paths = paths.saturating_add(1);
            }
            overridden.push(
                crate::plugin_inspection::OverriddenContributorInfo {
                    contributor: contributor.as_str().to_owned(),
                    file,
                },
            );
        }
        out.push(crate::plugin_inspection::FieldProvenance {
            field: field_path_label(&record.field),
            tier: override_tier_label(record.tier).to_owned(),
            winner: record.winner.as_str().to_owned(),
            overridden,
            overridden_omitted,
            masked_by_explicit: record.masked_by_explicit,
        });
    }
    (out, omitted, paths)
}

fn declared_claim_kind_label(
    kind: omni_plugin_configurations::ClaimKind,
) -> &'static str {
    match kind {
        omni_plugin_configurations::ClaimKind::PackageIdentity => {
            "package-identity"
        }
        omni_plugin_configurations::ClaimKind::WorkspaceMembership => {
            "workspace-membership"
        }
        omni_plugin_configurations::ClaimKind::PackageDependency => {
            "package-dependency"
        }
    }
}

fn claim_kind_label(claim: &omni_plugin::Claim) -> &'static str {
    match claim {
        omni_plugin::Claim::PackageIdentity { .. } => "package-identity",
        omni_plugin::Claim::WorkspaceMembership { .. } => {
            "workspace-membership"
        }
        omni_plugin::Claim::PackageDependency { .. } => "package-dependency",
    }
}

fn claim_root(claim: &omni_plugin::Claim) -> String {
    match claim {
        omni_plugin::Claim::PackageIdentity { project_root, .. } => {
            project_root.as_str().to_owned()
        }
        omni_plugin::Claim::WorkspaceMembership { member_root, .. } => {
            member_root.as_str().to_owned()
        }
        omni_plugin::Claim::PackageDependency { source_root, .. } => {
            source_root.as_str().to_owned()
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn inference_cache_reason(
    allow_inference: bool,
    scheduled: bool,
    has_cached_hook: bool,
    has_artifact: bool,
    inference_configured: bool,
    inputs_available: bool,
    host_identity: bool,
    scope_error: bool,
) -> Option<&'static str> {
    if !allow_inference {
        Some("inference-not-allowed")
    } else if !scheduled {
        Some("module-not-scheduled")
    } else if !has_cached_hook {
        Some("missing-cached-hook")
    } else if !has_artifact {
        Some("no-artifact-identity")
    } else if !inference_configured {
        Some("inference-cache-disabled")
    } else if !inputs_available {
        Some("inference-inputs-unavailable")
    } else if !host_identity {
        Some("host-identity-unavailable")
    } else if scope_error {
        Some("invalid-input-scopes")
    } else {
        None
    }
}

#[allow(clippy::too_many_arguments)]
fn build_plugin_inspection(
    host: &Host,
    workspace: &WorkspaceLoadInputs,
    roots: &RootIndex,
    assignments: &Assignments,
    projects: &[FinalizedProject],
    apply_skips: &[(omni_plugin::ProjectRootId, SkippedApply)],
    provenance: &BTreeMap<
        omni_plugin::ProjectRootId,
        (Vec<crate::plugin_inspection::FieldProvenance>, u64, u64),
    >,
    allow_inference: bool,
    inference_configured: bool,
    inference_inputs_available: bool,
) -> crate::plugin_inspection::PluginInspection {
    use crate::plugin_inspection as pi;

    let mut omitted = pi::PluginOmitted::default();
    let graph = host.graph();
    let session = host.negotiated();
    let mut project_names = BTreeMap::new();
    for project in projects {
        if let Ok(path) = project.dir.path()
            && let Ok(relative) = omni_plugin::WorkspacePath::from_os_path(
                &workspace.workspace_root,
                path,
            )
        {
            project_names.insert(
                relative.as_str().to_owned(),
                project.config.name.clone(),
            );
        }
    }

    let mut activations = Vec::new();
    let mut retained_activations = BTreeSet::new();
    let mut graph_activations: Vec<_> = graph.activation_list().collect();
    graph_activations.sort_by(|a, b| a.effective_id.cmp(&b.effective_id));
    for activation in graph_activations {
        if activations.len() >= pi::MAX_INSPECTION_ACTIVATIONS {
            omitted.activations = omitted.activations.saturating_add(1);
            continue;
        }
        retained_activations.insert(activation.effective_id.clone());
        let module = &activation.module;
        let artifact = activation.artifact_identity.as_ref().map(|identity| {
            let mut modules: Vec<_> = identity
                .module_digests_hex()
                .map(|(name, digest)| pi::ArtifactModuleInfo { name, digest })
                .collect();
            if modules.len() > pi::MAX_INSPECTION_ARTIFACT_MODULES {
                omitted.artifact_modules =
                    omitted.artifact_modules.saturating_add(
                        (modules.len() - pi::MAX_INSPECTION_ARTIFACT_MODULES)
                            as u64,
                    );
                modules.truncate(pi::MAX_INSPECTION_ARTIFACT_MODULES);
            }
            pi::ArtifactInfo {
                manifest_digest: identity.manifest_digest_hex(),
                modules,
                entry: identity.entry().to_owned(),
            }
        });
        let mut scopes = Vec::new();
        for scope in workspace
            .scopes
            .get(&activation.effective_id)
            .into_iter()
            .flatten()
        {
            if scopes.len() >= pi::MAX_INSPECTION_SCOPES {
                omitted.scopes = omitted.scopes.saturating_add(1);
                continue;
            }
            let mut include = scope.include.clone();
            let mut exclude = scope.exclude.clone();
            if include.len() > pi::MAX_INSPECTION_SCOPE_PATTERNS {
                omitted.scope_patterns = omitted.scope_patterns.saturating_add(
                    (include.len() - pi::MAX_INSPECTION_SCOPE_PATTERNS) as u64,
                );
                include.truncate(pi::MAX_INSPECTION_SCOPE_PATTERNS);
            }
            if exclude.len() > pi::MAX_INSPECTION_SCOPE_PATTERNS {
                omitted.scope_patterns = omitted.scope_patterns.saturating_add(
                    (exclude.len() - pi::MAX_INSPECTION_SCOPE_PATTERNS) as u64,
                );
                exclude.truncate(pi::MAX_INSPECTION_SCOPE_PATTERNS);
            }
            scopes.push(pi::InspectedInputScope {
                include: include
                    .iter()
                    .map(|pattern| pattern.as_str().to_owned())
                    .collect(),
                exclude: exclude
                    .iter()
                    .map(|pattern| pattern.as_str().to_owned())
                    .collect(),
            });
        }
        let mut dependencies = Vec::new();
        for binding in activation.bindings.values() {
            if dependencies.len() >= pi::MAX_INSPECTION_DEPENDENCIES {
                omitted.dependencies = omitted.dependencies.saturating_add(1);
                continue;
            }
            let declared = activation
                .module
                .dependencies
                .get(&binding.slot)
                .map(|dependency| dependency.read.grants())
                .unwrap_or((false, false));
            dependencies.push(pi::DependencySlotInfo {
                slot: binding.slot.clone(),
                declared_plugin: binding.declared_plugin.clone(),
                producer: binding.producer.clone(),
                declared: pi::ReadGrant {
                    claims: declared.0,
                    contributions: declared.1,
                },
                effective: pi::ReadGrant {
                    claims: binding.read_claims,
                    contributions: binding.read_contributions,
                },
            });
        }
        let mut publishes = module
            .package_systems
            .publishes
            .iter()
            .map(|system| system.as_str().to_owned())
            .collect::<Vec<_>>();
        let mut consumes = module
            .package_systems
            .consumes
            .iter()
            .map(|system| system.as_str().to_owned())
            .collect::<Vec<_>>();
        for list in [&mut publishes, &mut consumes] {
            if list.len() > pi::MAX_INSPECTION_PACKAGE_SYSTEMS {
                omitted.package_systems =
                    omitted.package_systems.saturating_add(
                        (list.len() - pi::MAX_INSPECTION_PACKAGE_SYSTEMS)
                            as u64,
                    );
                list.truncate(pi::MAX_INSPECTION_PACKAGE_SYSTEMS);
            }
        }
        let claims = pi::ClaimKindsInfo {
            publishes: activation
                .publishes_claims()
                .iter()
                .map(|kind| declared_claim_kind_label(*kind).to_owned())
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect(),
            consumes: activation
                .consumes_claims()
                .iter()
                .map(|kind| declared_claim_kind_label(*kind).to_owned())
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect(),
        };
        let negotiated_api = session.and_then(|session| {
            session
                .activations
                .iter()
                .find(|candidate| {
                    candidate.activation_id == activation.effective_id
                })
                .and_then(|candidate| {
                    candidate
                        .modules
                        .iter()
                        .find(|module| module.name == "project_discovery")
                        .map(|module| module.api.to_string())
                })
        });
        let has_cached_hook = [
            PluginHook::OnWorkspace,
            PluginHook::FilterCandidates,
            PluginHook::InferProjects,
            PluginHook::ResolveDependencies,
        ]
        .iter()
        .any(|hook| activation.has_hook(*hook));
        let scope_error = workspace.scope_errors.get(&activation.effective_id);
        let reason = inference_cache_reason(
            allow_inference,
            negotiated_api.is_some(),
            has_cached_hook,
            artifact.is_some(),
            inference_configured && workspace.config.identity.cache_enabled(),
            inference_inputs_available,
            omni_plugin_host::host_build_identity_available(),
            scope_error.is_some(),
        );
        activations.push(pi::PluginActivation {
            effective_id: activation.effective_id.clone(),
            canonical_name: activation.canonical_name.clone(),
            version: activation.manifest.version.clone(),
            runtime: match activation.manifest.runtime {
                omni_plugin_configurations::PluginRuntime::Native => {
                    "native".into()
                }
                omni_plugin_configurations::PluginRuntime::Wasm => {
                    "wasm".into()
                }
            },
            artifact,
            negotiated_api,
            required: module.required,
            declared_scopes: scopes,
            declared_scopes_error: scope_error.cloned(),
            declared: pi::ModuleDeclaration {
                package_systems: pi::PackageSystemsInfo {
                    publishes: publishes.clone(),
                    consumes: consumes.clone(),
                },
                claims: claims.clone(),
            },
            effective: pi::ModuleDeclaration {
                package_systems: pi::PackageSystemsInfo {
                    publishes,
                    consumes,
                },
                claims,
            },
            dependencies,
            assigned_root_count: assignments
                .get(&activation.effective_id)
                .map(|roots| {
                    roots
                        .iter()
                        .filter(|assigned| {
                            !host
                                .dispositions()
                                .filter_declined
                                .get(&activation.effective_id)
                                .is_some_and(|declined| {
                                    declined.contains(&assigned.root)
                                })
                        })
                        .count() as u64
                })
                .unwrap_or(0),
            inference_cache: pi::InferenceCacheInfo {
                eligible: reason.is_none(),
                reason: reason.map(str::to_owned),
            },
        });
    }

    let negotiation = session.map(|session| {
        let mut features = session.features.clone();
        if features.len() > pi::MAX_INSPECTION_FEATURES {
            omitted.features = omitted.features.saturating_add(
                (features.len() - pi::MAX_INSPECTION_FEATURES) as u64,
            );
            features.truncate(pi::MAX_INSPECTION_FEATURES);
        }
        let mut skipped_modules = Vec::new();
        for skipped in &session.skipped_optional {
            if skipped_modules.len() >= pi::MAX_INSPECTION_SKIPPED_MODULES {
                omitted.skipped_modules =
                    omitted.skipped_modules.saturating_add(1);
                continue;
            }
            skipped_modules.push(pi::SkippedModuleInfo {
                activation: skipped.activation_id.clone(),
                module: skipped.name.clone(),
                requested: skipped.requested.to_string(),
                reason: match skipped.reason {
                    omni_plugin::SkipReason::NoSupportedApi => {
                        "no-supported-api"
                    }
                    omni_plugin::SkipReason::UnsupportedModuleName => {
                        "unsupported-module-name"
                    }
                    omni_plugin::SkipReason::UnsupportedRequiredFeature => {
                        "unsupported-required-feature"
                    }
                }
                .to_owned(),
            });
        }
        pi::PluginNegotiation {
            envelope: session.envelope.to_string(),
            api: session.api.to_string(),
            features,
            skipped_modules,
        }
    });

    let mut root_rows: BTreeMap<
        String,
        BTreeMap<String, pi::ActivationDisposition>,
    > = BTreeMap::new();
    let mut plugin_involved_roots: BTreeSet<String> = BTreeSet::new();
    for candidate in &roots.roots {
        if candidate.eligible_activations.is_empty() {
            continue;
        }
        let rows = root_rows
            .entry(candidate.root.path().as_str().to_owned())
            .or_default();
        for activation in &candidate.eligible_activations {
            if !retained_activations.contains(activation) {
                continue;
            }
            rows.entry(activation.clone()).or_insert_with(|| {
                pi::ActivationDisposition {
                    activation: activation.clone(),
                    filter: "not-assigned".into(),
                    inference: "not-assigned".into(),
                    cache: pi::CacheOutcome::default(),
                }
            });
        }
    }
    for root in provenance.keys() {
        plugin_involved_roots.insert(root.path().as_str().to_owned());
        root_rows
            .entry(root.path().as_str().to_owned())
            .or_default();
    }
    for (activation, assigned) in assignments {
        if !retained_activations.contains(activation) {
            continue;
        }
        for assigned in assigned {
            plugin_involved_roots
                .insert(assigned.root.path().as_str().to_owned());
            root_rows
                .entry(assigned.root.path().as_str().to_owned())
                .or_default();
            root_rows
                .entry(assigned.root.path().as_str().to_owned())
                .or_default()
                .insert(
                    activation.clone(),
                    pi::ActivationDisposition {
                        activation: activation.clone(),
                        filter: "kept".into(),
                        inference: "not-run".into(),
                        cache: pi::CacheOutcome::default(),
                    },
                );
        }
    }
    let dispositions = host.dispositions();
    for (activation, roots) in &dispositions.filter_declined {
        if !retained_activations.contains(activation) {
            continue;
        }
        for root in roots {
            plugin_involved_roots.insert(root.path().as_str().to_owned());
            root_rows
                .entry(root.path().as_str().to_owned())
                .or_default();
            if let Some(row) = root_rows
                .get_mut(root.path().as_str())
                .and_then(|row| row.get_mut(activation))
            {
                row.filter = "declined".into();
            }
        }
    }
    for (activation, roots) in &dispositions.accepted {
        if !retained_activations.contains(activation) {
            continue;
        }
        for root in roots {
            plugin_involved_roots.insert(root.path().as_str().to_owned());
            root_rows
                .entry(root.path().as_str().to_owned())
                .or_default();
            if let Some(row) =
                root_rows.get_mut(root.path().as_str()).map(|row| {
                    row.entry(activation.clone()).or_insert_with(|| {
                        pi::ActivationDisposition {
                            activation: activation.clone(),
                            filter: "kept".into(),
                            inference: "not-run".into(),
                            cache: pi::CacheOutcome::default(),
                        }
                    })
                })
            {
                row.inference = "accepted".into();
            }
        }
    }
    for (activation, roots) in &dispositions.inference_declined {
        if !retained_activations.contains(activation) {
            continue;
        }
        for root in roots {
            plugin_involved_roots.insert(root.path().as_str().to_owned());
            root_rows
                .entry(root.path().as_str().to_owned())
                .or_default();
            if let Some(row) =
                root_rows.get_mut(root.path().as_str()).map(|row| {
                    row.entry(activation.clone()).or_insert_with(|| {
                        pi::ActivationDisposition {
                            activation: activation.clone(),
                            filter: "kept".into(),
                            inference: "not-run".into(),
                            cache: pi::CacheOutcome::default(),
                        }
                    })
                })
            {
                row.inference = "declined".into();
            }
        }
    }
    for stored in &host.committed().claims {
        if !retained_activations.contains(&stored.activation) {
            continue;
        }
        plugin_involved_roots.insert(stored.root.path().as_str().to_owned());
        root_rows
            .entry(stored.root.path().as_str().to_owned())
            .or_default();
        root_rows.get_mut(stored.root.path().as_str()).map(|row| {
            row.entry(stored.activation.clone()).or_insert_with(|| {
                pi::ActivationDisposition {
                    activation: stored.activation.clone(),
                    filter: "not-assigned".into(),
                    inference: "not-assigned".into(),
                    cache: pi::CacheOutcome::default(),
                }
            })
        });
    }
    for (root, skipped) in apply_skips {
        if !retained_activations.contains(&skipped.activation) {
            continue;
        }
        plugin_involved_roots.insert(root.path().as_str().to_owned());
        root_rows
            .entry(root.path().as_str().to_owned())
            .or_default();
        root_rows.get_mut(root.path().as_str()).map(|row| {
            row.entry(skipped.activation.clone()).or_insert_with(|| {
                pi::ActivationDisposition {
                    activation: skipped.activation.clone(),
                    filter: "not-assigned".into(),
                    inference: "not-assigned".into(),
                    cache: pi::CacheOutcome::default(),
                }
            })
        });
    }
    for ((activation, root), outcomes) in host.inference_outcomes() {
        if !retained_activations.contains(activation) {
            continue;
        }
        plugin_involved_roots.insert(root.path().as_str().to_owned());
        root_rows
            .entry(root.path().as_str().to_owned())
            .or_default();
        if let Some(row) = root_rows
            .get_mut(root.path().as_str())
            .and_then(|row| row.get_mut(activation))
        {
            row.cache = pi::CacheOutcome {
                hits: outcomes.hits,
                misses: outcomes.misses,
            };
        }
    }
    let provenance_roots: BTreeSet<String> = provenance
        .iter()
        .filter(|(_, (records, omitted, paths))| {
            !records.is_empty() || *omitted > 0 || *paths > 0
        })
        .map(|(root, _)| root.path().as_str().to_owned())
        .collect();
    let apply_skip_roots: BTreeSet<String> = apply_skips
        .iter()
        .filter(|(_, skipped)| {
            retained_activations.contains(&skipped.activation)
        })
        .map(|(root, _)| root.path().as_str().to_owned())
        .collect();
    let reportable = |root: &str| {
        root_rows.get(root).is_some_and(|rows| !rows.is_empty())
            || provenance_roots.contains(root)
            || apply_skip_roots.contains(root)
    };
    let mut involved: Vec<String> = plugin_involved_roots
        .iter()
        .filter(|root| reportable(root))
        .cloned()
        .collect();
    involved.sort();
    let mut index_only: Vec<String> = root_rows
        .keys()
        .filter(|root| {
            !plugin_involved_roots.contains(*root) && reportable(root)
        })
        .cloned()
        .collect();
    index_only.sort();
    let reportable_count = involved.len().saturating_add(index_only.len());
    involved.truncate(pi::MAX_INSPECTION_ROOTS);
    let remaining = pi::MAX_INSPECTION_ROOTS.saturating_sub(involved.len());
    let index_kept = index_only.len().min(remaining);
    let mut known_roots = involved;
    known_roots.extend(index_only.into_iter().take(index_kept));
    omitted.roots = omitted.roots.saturating_add(
        (reportable_count.saturating_sub(known_roots.len())) as u64,
    );
    let mut roots_out = Vec::new();
    for root in known_roots {
        let Some(rows) = root_rows.remove(&root) else {
            continue;
        };
        let mut dispositions: Vec<_> = rows.into_values().collect();
        if dispositions.len() > pi::MAX_INSPECTION_DISPOSITIONS {
            omitted.dispositions = omitted.dispositions.saturating_add(
                (dispositions.len() - pi::MAX_INSPECTION_DISPOSITIONS) as u64,
            );
            dispositions.truncate(pi::MAX_INSPECTION_DISPOSITIONS);
        }
        let mut field_provenance = Vec::new();
        let mut skipped_out = Vec::new();
        let mut provenance_paths = 0u64;
        if let Ok(plugin_root) =
            omni_plugin::ProjectRootId::try_from(root.clone())
            && let Some((records, rec_omitted, paths)) =
                provenance.get(&plugin_root)
        {
            field_provenance = records.clone();
            omitted.provenance =
                omitted.provenance.saturating_add(*rec_omitted);
            omitted.overridden = omitted.overridden.saturating_add(
                records.iter().map(|record| record.overridden_omitted).sum(),
            );
            provenance_paths = *paths;
        }
        for (skip_root, skipped) in apply_skips {
            if skip_root.path().as_str() != root
                || !retained_activations.contains(&skipped.activation)
            {
                continue;
            }
            if skipped_out.len() >= pi::MAX_INSPECTION_APPLY_SKIPS {
                omitted.apply_skips = omitted.apply_skips.saturating_add(1);
                continue;
            }
            skipped_out.push(apply_skip_info(
                &workspace.workspace_root,
                skipped,
                &mut omitted,
            ));
        }
        omitted.provenance_paths =
            omitted.provenance_paths.saturating_add(provenance_paths);
        if dispositions.is_empty()
            && field_provenance.is_empty()
            && skipped_out.is_empty()
        {
            continue;
        }
        roots_out.push(pi::PluginRoot {
            root: root.clone(),
            project_name: project_names.get(&root).cloned(),
            dispositions,
            field_provenance,
            apply_skips: skipped_out,
        });
    }

    #[allow(clippy::type_complexity)]
    let mut groups: BTreeMap<
        (String, &'static str),
        (u64, Vec<String>, BTreeSet<String>, u64),
    > = BTreeMap::new();
    for stored in &host.committed().claims {
        if !retained_activations.contains(&stored.activation) {
            continue;
        }
        let entry = groups
            .entry((stored.activation.clone(), claim_kind_label(&stored.claim)))
            .or_default();
        entry.0 = entry.0.saturating_add(1);
        let root = claim_root(&stored.claim);
        if !entry.2.insert(root.clone()) {
            continue;
        }
        if entry.1.len() < pi::MAX_INSPECTION_CLAIM_SAMPLES {
            entry.1.push(root);
        } else {
            entry.3 = entry.3.saturating_add(1);
        }
    }
    let mut claim_groups = Vec::new();
    for ((activation, kind), (count, sample_roots, _, sample_omitted)) in groups
    {
        if claim_groups.len() >= pi::MAX_INSPECTION_CLAIM_GROUPS {
            omitted.claim_groups = omitted.claim_groups.saturating_add(1);
            continue;
        }
        omitted.claim_samples =
            omitted.claim_samples.saturating_add(sample_omitted);
        claim_groups.push(pi::ClaimGroup {
            activation,
            kind: kind.to_owned(),
            count,
            sample_roots,
        });
    }

    let mut effective_limits = BTreeMap::new();
    for (id, value) in workspace.config.limits.iter() {
        effective_limits.insert(id.as_ref().to_owned(), value);
    }
    let input = &workspace.input_limits;

    let mut inspection = pi::PluginInspection {
        negotiation,
        activations,
        roots: roots_out,
        claims: pi::ClaimSummary {
            groups: claim_groups,
            omitted_groups: omitted.claim_groups,
            omitted_samples: omitted.claim_samples,
        },
        limits: pi::PluginLimits {
            effective: effective_limits,
            input: pi::InputLimitsInfo {
                max_path_bytes: input.max_path_bytes,
                max_path_depth: input.max_path_depth,
                max_file_bytes: input.max_file_bytes,
                max_total_bytes: input.max_total_bytes,
                max_tracked_inputs: input.max_tracked_inputs,
                max_dir_entries: input.max_dir_entries,
                max_total_dir_entries: input.max_total_dir_entries,
                max_dir_scan_entries: input.max_dir_scan_entries,
                max_operations: input.max_operations,
                max_reported_changes: input.max_reported_changes,
                max_observations_per_path: input.max_observations_per_path,
            },
        },
        omitted,
    };
    crate::plugin_inspection::apply_caps(&mut inspection);
    inspection
}

pub(crate) fn plugin_error_text(message: String) -> ContextError {
    crate::context::ContextErrorInner::PluginDiscovery {
        message,
        causes: Vec::new(),
    }
    .into()
}

#[cfg(all(test, feature = "plugin-native-builtins"))]
mod tests {
    use std::collections::BTreeMap;

    use async_trait::async_trait;
    use omni_diagnostic::Diagnostic as _;
    use omni_plugin::{
        EnvelopeSupport, FeatureSet, HostSupport, InferProjectsHandler,
        InferProjectsRequest, InferProjectsResponse, InferProjectsResult,
        InferenceContext, InferenceOutcome, ProjectDiscoveryError,
        ProjectDiscoveryHandlers, ResolutionContext,
        ResolveDependenciesHandler, ResolveDependenciesRequest,
        ResolveDependenciesResponse, ResolveDependenciesResult, RootRef,
        StateUpdate,
    };
    use omni_plugin_configurations::PluginManifest;
    use omni_plugin_host::{
        ActivationRegistration, BatchConfig, BudgetConfig, HostConfig,
        HostIdentityInputs, HostRegistry,
    };
    use omni_tracing_subscriber::TracingConfig;
    use semver::Version;
    use serde_json::json;
    use system_traits::impls::RealSys;

    use super::*;

    #[derive(Default)]
    struct Infer {
        mutate: Mutex<Option<std::path::PathBuf>>,
        remove: Mutex<Option<std::path::PathBuf>>,
    }

    #[async_trait]
    impl InferProjectsHandler for Infer {
        async fn infer_projects(
            &self,
            _ctx: &InferenceContext<'_>,
            req: InferProjectsRequest,
        ) -> Result<InferProjectsResponse, ProjectDiscoveryError> {
            if let Some(path) = self.remove.lock().expect("remove lock").take()
            {
                let _ = std::fs::remove_file(path);
            }
            if let Some(path) = self.mutate.lock().expect("mutate lock").take()
            {
                let _ = std::fs::write(
                    path,
                    "projects:\n  - solo/**\n# changed during the pass\n",
                );
            }
            Ok(InferProjectsResponse {
                results: req
                    .roots
                    .iter()
                    .map(|root| InferProjectsResult {
                        root: root.root.clone(),
                        outcome: InferenceOutcome::Accepted {
                            project: Box::new(
                                serde_json::from_value(json!({
                                    "name": root.root.path().as_str(),
                                    "tasks": {
                                        "build": {
                                            "exec": {"kind": "shell", "shell": "echo hi"}
                                        }
                                    }
                                }))
                                .expect("valid contribution"),
                            ),
                        },
                        state: StateUpdate::Keep {},
                        claims: Vec::new(),
                        notices: Vec::new(),
                    })
                    .collect(),
            })
        }
    }

    struct RecordMarkers {
        seen: Mutex<Vec<Vec<String>>>,
    }

    #[async_trait]
    impl InferProjectsHandler for RecordMarkers {
        async fn infer_projects(
            &self,
            _ctx: &InferenceContext<'_>,
            req: InferProjectsRequest,
        ) -> Result<InferProjectsResponse, ProjectDiscoveryError> {
            self.seen.lock().expect("seen lock").push(
                req.roots
                    .iter()
                    .flat_map(|root| {
                        root.markers
                            .iter()
                            .map(|marker| marker.as_str().to_owned())
                    })
                    .collect(),
            );
            Ok(InferProjectsResponse {
                results: req
                    .roots
                    .iter()
                    .map(|root| InferProjectsResult {
                        root: root.root.clone(),
                        outcome: InferenceOutcome::Accepted {
                            project: Box::new(
                                serde_json::from_value(json!({
                                    "name": root.root.path().as_str(),
                                    "tasks": {
                                        "build": {
                                            "exec": {"kind": "shell", "shell": "echo hi"}
                                        }
                                    }
                                }))
                                .expect("valid contribution"),
                            ),
                        },
                        state: StateUpdate::Keep {},
                        claims: Vec::new(),
                        notices: Vec::new(),
                    })
                    .collect(),
            })
        }
    }

    fn config() -> HostConfig {
        let mut limits = omni_plugin::Limits::new();
        for (limit, value) in [
            (omni_plugin::LimitId::MaxPathBytes, 1024),
            (omni_plugin::LimitId::MaxTaskNameBytes, 256),
            (omni_plugin::LimitId::MaxStateBytes, 4096),
            (omni_plugin::LimitId::MaxNoticeBytes, 4096),
            (omni_plugin::LimitId::MaxNoticesPerResponse, 16),
            (omni_plugin::LimitId::MaxClaimsPerRoot, 16),
            (omni_plugin::LimitId::MaxClaimBytes, 8192),
            (omni_plugin::LimitId::MaxClaimsTotal, 128),
            (omni_plugin::LimitId::MaxPackageNameBytes, 256),
            (omni_plugin::LimitId::MaxPackageSystemBytes, 256),
            (omni_plugin::LimitId::MaxVersionBytes, 128),
            (omni_plugin::LimitId::MaxQueriesPerCall, 16),
            (omni_plugin::LimitId::MaxPageSize, 50),
            (omni_plugin::LimitId::MaxPageBytes, 1 << 20),
            (omni_plugin::LimitId::MaxPriorContributionsPerRoot, 8),
            (omni_plugin::LimitId::MaxPriorContributionBytes, 1 << 16),
            (omni_plugin::LimitId::MaxInspectionEntries, 16),
            (omni_plugin::LimitId::MaxInspectionBytes, 4096),
            (omni_plugin::LimitId::MaxIndexEntries, 64),
            (omni_plugin::LimitId::MaxIndexDepth, 8),
            (omni_plugin::LimitId::MaxOutputBytes, 1 << 20),
        ] {
            limits.set(limit, value).unwrap();
        }
        HostConfig {
            support: HostSupport {
                envelopes: vec![EnvelopeSupport {
                    envelope: Version::new(0, 1, 0),
                    discovery_apis: vec![Version::new(0, 1, 0)],
                }],
                feature_sets: vec![FeatureSet(Vec::new())],
                modules: BTreeMap::from([(
                    "project_discovery".into(),
                    vec![Version::new(0, 1, 0)],
                )]),
            },
            limits,
            budgets: BudgetConfig::new(100_000, 100_000, 64, 8),
            batches: BatchConfig {
                max_roots: 8,
                max_bytes: 1 << 20,
                max_concurrency: 2,
            },
            identity: HostIdentityInputs {
                permission_profile: Some("test".into()),
                input_limits: "test".into(),
            },
        }
    }

    fn register(
        host_registry: &mut HostRegistry,
        manifest: PluginManifest,
        handlers: ProjectDiscoveryHandlers,
    ) {
        let mut registry = omni_plugin::ModuleRegistry::new();
        registry
            .register_project_discovery(manifest, handlers)
            .expect("register discovery manifest");
        host_registry.register(ActivationRegistration::new(
            registry.project_discovery().expect("registered"),
        ));
    }

    fn runtime(host_registry: HostRegistry) -> Arc<PluginDiscoveryRuntime> {
        Arc::new(PluginDiscoveryRuntime::new(host_registry, config()))
    }

    fn runtime_with(host_registry: HostRegistry) -> PluginDiscoveryRuntime {
        PluginDiscoveryRuntime::new(host_registry, config())
    }

    #[derive(Default)]
    struct Tree {
        files: Vec<(&'static str, &'static str)>,
    }

    impl Tree {
        fn new() -> Self {
            Self::default()
        }

        fn file(mut self, path: &'static str, contents: &'static str) -> Self {
            self.files.push((path, contents));
            self
        }

        fn workspace(self, yaml: &'static str) -> Self {
            self.file("workspace.omni.yaml", yaml)
        }

        fn write_to(&self, root: &Path) {
            for (path, contents) in &self.files {
                let full = root.join(path);
                if let Some(parent) = full.parent() {
                    std::fs::create_dir_all(parent).unwrap();
                }
                std::fs::write(full, contents).unwrap();
            }
        }
    }

    fn runtime_with_test_inputs(
        root: &Path,
        host_registry: HostRegistry,
    ) -> Option<Arc<PluginDiscoveryRuntime>> {
        let inputs = crate::input_view_service::test_input_evidence(root)?;
        Some(Arc::new(
            runtime_with(host_registry).with_input_view(Arc::new(inputs)),
        ))
    }

    #[tokio::test]
    async fn inferred_fileless_root_flows_through_context() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(
            tmp.path().join("workspace.omni.yaml"),
            "projects:\n  - app/**\n  - solo/**\nplugins:\n  - source: builtin\n    name: \"@omni/javascript\"\n",
        )
        .unwrap();
        std::fs::create_dir_all(tmp.path().join("app")).unwrap();
        std::fs::write(tmp.path().join("app/package.json"), "{}").unwrap();
        std::fs::write(
            tmp.path().join("app/project.omni.yaml"),
            "name: app\ntasks:\n  lint:\n    exec: echo lint\n",
        )
        .unwrap();
        Tree::new()
            .file("solo/package.json", "{}")
            .write_to(tmp.path());

        let manifest: PluginManifest = serde_json::from_value(json!({
            "name": "@omni/javascript",
            "version": "1.0.0",
            "protocol": ">=0.1.0, <0.2.0",
            "runtime": "native",
            "entry": "plugin.js",
            "modules": {
                "project_discovery": {
                    "api": ">=0.1.0, <0.2.0",
                    "hooks": ["infer-projects"],
                    "package_systems": {"publishes": ["npm"]},
                    "discovery": {"markers": ["package.json"]}
                }
            }
        }))
        .unwrap();
        let mut host_registry = HostRegistry::new();
        register(
            &mut host_registry,
            manifest,
            ProjectDiscoveryHandlers {
                infer_projects: Some(Arc::new(Infer::default())),
                ..ProjectDiscoveryHandlers::default()
            },
        );
        let runtime = runtime(host_registry);

        let context = crate::Context::new(
            RealSys,
            "dev",
            tmp.path(),
            false,
            ".omni",
            None,
            &TracingConfig::disabled(),
        )
        .unwrap()
        .with_plugin_discovery_runtime(runtime);
        let projects = context.load_project_configurations().await.unwrap();
        let app = projects
            .iter()
            .find(|project| project.name == "app")
            .expect("inferred app");
        let tasks = app.tasks.as_map();
        assert!(
            tasks.keys().any(|key| key.contains("build")),
            "inferred task composed into the explicit root: {tasks:?}"
        );
        assert!(
            tasks.keys().any(|key| key.contains("lint")),
            "explicit task survives composition: {tasks:?}"
        );
        assert_eq!(app.name, "app", "explicit project name survives");
        assert!(
            app.dependencies.as_vec().is_empty(),
            "explicit root is runnable"
        );

        // The fileless root is still inferred only.
        let solo = projects
            .iter()
            .find(|project| project.name == "solo")
            .expect("inferred solo");
        assert!(
            solo.tasks.as_map().keys().any(|key| key.contains("build")),
            "fileless root keeps its inferred task"
        );

        // The path also sees the inferred project, including after
        // reload (which must preserve the discovery runtime).
        let loaded = context.reload().unwrap().into_loaded().await.unwrap();
        assert!(
            loaded
                .projects()
                .iter()
                .any(|project| project.name == "app"),
            "into_loaded sees the explicit root after reload"
        );
        assert!(
            loaded
                .projects()
                .iter()
                .any(|project| project.name == "solo"
                    && project.tasks.keys().any(|key| key.contains("build"))),
            "into_loaded keeps the fileless inferred root after reload"
        );
    }

    fn manifest(
        name: &str,
        marker: &str,
        package_system: &str,
    ) -> PluginManifest {
        serde_json::from_value(json!({
            "name": name,
            "version": "1.0.0",
            "protocol": ">=0.1.0, <0.2.0",
            "runtime": "native",
            "entry": "plugin.js",
            "modules": {
                "project_discovery": {
                    "api": ">=0.1.0, <0.2.0",
                    "hooks": ["infer-projects"],
                    "package_systems": {"publishes": [package_system]},
                    "discovery": {"markers": [marker]}
                }
            }
        }))
        .unwrap()
    }

    #[tokio::test]
    async fn inferred_task_origins_reach_extracted_cache_info() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(
            tmp.path().join("workspace.omni.yaml"),
            "projects:\n  - web/**\n  - native/**\nplugins:\n  - source: builtin\n    name: \"@omni/javascript\"\n  - source: builtin\n    name: \"@omni/rust\"\n",
        )
        .unwrap();
        for (root, marker) in
            [("web", "package.json"), ("native", "Cargo.toml")]
        {
            std::fs::create_dir_all(tmp.path().join(root)).unwrap();
            std::fs::write(tmp.path().join(root).join(marker), "{}").unwrap();
        }

        let mut host_registry = HostRegistry::new();
        for (name, marker, system) in [
            ("@omni/javascript", "package.json", "npm"),
            ("@omni/rust", "Cargo.toml", "cargo"),
        ] {
            register(
                &mut host_registry,
                manifest(name, marker, system),
                ProjectDiscoveryHandlers {
                    infer_projects: Some(Arc::new(Infer::default())),
                    ..ProjectDiscoveryHandlers::default()
                },
            );
        }
        let runtime = runtime(host_registry);
        let loaded = crate::Context::new(
            RealSys,
            "dev",
            tmp.path(),
            false,
            ".omni",
            None,
            &TracingConfig::disabled(),
        )
        .unwrap()
        .with_plugin_discovery_runtime(runtime)
        .into_loaded()
        .await
        .unwrap();

        let web = loaded
            .get_cache_info("web", "@omni/javascript::build")
            .expect("web build");
        assert_eq!(
            web.origin,
            omni_types::TaskOrigin::Plugin {
                activation: "@omni/javascript".into()
            }
        );
        let native = loaded
            .get_cache_info("native", "@omni/rust::build")
            .expect("native build");
        assert_eq!(
            native.origin,
            omni_types::TaskOrigin::Plugin {
                activation: "@omni/rust".into()
            }
        );
        assert_ne!(web.origin, native.origin);
    }

    #[tokio::test]
    async fn zero_plugin_runtime_matches_the_no_plugin_path() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(
            tmp.path().join("workspace.omni.yaml"),
            "projects:\n  - app/**\n",
        )
        .unwrap();
        std::fs::create_dir_all(tmp.path().join("app")).unwrap();
        std::fs::write(
            tmp.path().join("app/project.omni.yaml"),
            "name: app\ntasks:\n  build:\n    exec: echo hi\n",
        )
        .unwrap();
        let make = || {
            crate::Context::new(
                RealSys,
                "dev",
                tmp.path(),
                false,
                ".omni",
                None,
                &TracingConfig::disabled(),
            )
            .unwrap()
        };
        let plain = make().load_project_configurations().await.unwrap();
        let empty_runtime = runtime(HostRegistry::new());
        let with_empty = make()
            .with_plugin_discovery_runtime(empty_runtime)
            .load_project_configurations()
            .await
            .unwrap();
        assert_eq!(plain, with_empty);
    }

    #[tokio::test]
    async fn eager_markers_skip_activations_excluded_by_the_project() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(
            tmp.path().join("workspace.omni.yaml"),
            "projects:\n  - app/**\nplugins:\n  - source: builtin\n    name: \"@omni/javascript\"\n  - source: builtin\n    name: \"@omni/rust\"\n",
        )
        .unwrap();
        std::fs::create_dir_all(tmp.path().join("app")).unwrap();
        std::fs::write(
            tmp.path().join("app/project.omni.yaml"),
            "name: app\ninference:\n  plugins: [\"@omni/javascript\"]\ntasks:\n  build:\n    exec: echo hi\n",
        )
        .unwrap();
        std::fs::write(tmp.path().join("app/package.json"), "{}").unwrap();
        std::fs::write(
            tmp.path().join("app/Cargo.toml"),
            vec![b'x'; 9 * 1024 * 1024],
        )
        .unwrap();

        let mut host_registry = HostRegistry::new();
        for (name, marker, system) in [
            ("@omni/javascript", "package.json", "npm"),
            ("@omni/rust", "Cargo.toml", "cargo"),
        ] {
            register(
                &mut host_registry,
                manifest(name, marker, system),
                ProjectDiscoveryHandlers {
                    infer_projects: Some(Arc::new(Infer::default())),
                    ..ProjectDiscoveryHandlers::default()
                },
            );
        }
        let Some(runtime) = runtime_with_test_inputs(tmp.path(), host_registry)
        else {
            return;
        };
        let context = crate::Context::new(
            RealSys,
            "dev",
            tmp.path(),
            false,
            ".omni",
            None,
            &TracingConfig::disabled(),
        )
        .unwrap()
        .with_plugin_discovery_runtime(runtime);
        let discovered = context.discover_project_paths().await.unwrap();
        assert!(
            discovered.marker_hits().iter().any(|hit| {
                hit.activation == "@omni/rust" && hit.marker == "Cargo.toml"
            }),
            "excluded Rust activation produced a marker hit"
        );
        context.load_project_configurations().await.unwrap();
    }

    #[tokio::test]
    async fn nonparticipating_roots_do_not_eagerly_read_large_markers() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(
            tmp.path().join("workspace.omni.yaml"),
            "projects:\n  - app/**\nplugins:\n  - source: builtin\n    name: \"@omni/javascript\"\n",
        )
        .unwrap();
        std::fs::create_dir_all(tmp.path().join("app")).unwrap();
        std::fs::write(
            tmp.path().join("app/project.omni.yaml"),
            "name: app\ninference: {mode: replace}\ntasks:\n  build:\n    exec: echo hi\n",
        )
        .unwrap();
        std::fs::write(
            tmp.path().join("app/pnpm-lock.yaml"),
            vec![b'x'; 9 * 1024 * 1024],
        )
        .unwrap();

        let mut host_registry = HostRegistry::new();
        register(
            &mut host_registry,
            manifest("@omni/javascript", "pnpm-lock.yaml", "npm"),
            ProjectDiscoveryHandlers {
                infer_projects: Some(Arc::new(Infer::default())),
                ..ProjectDiscoveryHandlers::default()
            },
        );
        let Some(runtime) = runtime_with_test_inputs(tmp.path(), host_registry)
        else {
            return;
        };
        let context = crate::Context::new(
            RealSys,
            "dev",
            tmp.path(),
            false,
            ".omni",
            None,
            &TracingConfig::disabled(),
        )
        .unwrap()
        .with_plugin_discovery_runtime(runtime);
        context.load_project_configurations().await.unwrap();
    }

    #[tokio::test]
    async fn fileless_root_next_to_an_extendee_keeps_both_projects() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(
            tmp.path().join("workspace.omni.yaml"),
            "projects:\n  - app/**\n  - solo/**\nplugins:\n  - source: builtin\n    name: \"@omni/javascript\"\n",
        )
        .unwrap();
        std::fs::create_dir_all(tmp.path().join("app")).unwrap();
        std::fs::create_dir_all(tmp.path().join("solo")).unwrap();
        std::fs::write(
            tmp.path().join("app/project.omni.yaml"),
            "name: app\nextends:\n  - ../solo/base.yaml\n",
        )
        .unwrap();
        std::fs::write(
            tmp.path().join("solo/base.yaml"),
            "name: solo-base\nbase: true\ntasks:\n  lint:\n    exec: echo lint\n",
        )
        .unwrap();
        std::fs::write(tmp.path().join("solo/package.json"), "{}").unwrap();

        let mut host_registry = HostRegistry::new();
        register(
            &mut host_registry,
            manifest("@omni/javascript", "package.json", "npm"),
            ProjectDiscoveryHandlers {
                infer_projects: Some(Arc::new(Infer::default())),
                ..ProjectDiscoveryHandlers::default()
            },
        );
        let runtime = runtime(host_registry);
        let context = crate::Context::new(
            RealSys,
            "dev",
            tmp.path(),
            false,
            ".omni",
            None,
            &TracingConfig::disabled(),
        )
        .unwrap()
        .with_plugin_discovery_runtime(runtime);

        let projects = context.load_project_configurations().await.unwrap();
        assert!(
            projects.iter().any(|project| project.name == "solo"),
            "fileless project next to the extendee: {projects:?}"
        );
        let loaded = context.reload().unwrap().into_loaded().await.unwrap();
        assert!(
            loaded
                .projects()
                .iter()
                .any(|project| project.name == "solo"),
            "fileless project reaches into_loaded: {}",
            loaded
                .projects()
                .iter()
                .map(|project| project.name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        );
    }

    #[tokio::test]
    async fn a_workspace_config_rename_is_accepted_on_reload() {
        let tmp = tempfile::tempdir().unwrap();
        let yaml = tmp.path().join("workspace.omni.yaml");
        let body = "projects:\n  - solo/**\nplugins:\n  - source: builtin\n    name: \"@omni/javascript\"\n";
        std::fs::write(&yaml, body).unwrap();
        Tree::new()
            .file("solo/package.json", "{}")
            .write_to(tmp.path());

        let mut host_registry = HostRegistry::new();
        register(
            &mut host_registry,
            manifest("@omni/javascript", "package.json", "npm"),
            ProjectDiscoveryHandlers {
                infer_projects: Some(Arc::new(Infer::default())),
                ..ProjectDiscoveryHandlers::default()
            },
        );
        let Some(runtime) = runtime_with_test_inputs(tmp.path(), host_registry)
        else {
            return;
        };
        let context = crate::Context::new(
            RealSys,
            "dev",
            tmp.path(),
            false,
            ".omni",
            None,
            &TracingConfig::disabled(),
        )
        .unwrap()
        .with_plugin_discovery_runtime(runtime);
        context.load_project_configurations().await.unwrap();

        std::fs::rename(&yaml, tmp.path().join("workspace.omni.yml")).unwrap();
        context
            .reload()
            .unwrap()
            .load_project_configurations()
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn a_view_for_another_workspace_is_rejected() {
        let root = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        std::fs::write(
            root.path().join("workspace.omni.yaml"),
            "projects:\n  - app/**\n",
        )
        .unwrap();
        std::fs::create_dir_all(root.path().join("app")).unwrap();
        std::fs::write(
            root.path().join("app/project.omni.yaml"),
            "name: app\ntasks:\n  build:\n    exec: echo hi\n",
        )
        .unwrap();
        let Some(runtime) =
            runtime_with_test_inputs(other.path(), HostRegistry::new())
        else {
            return;
        };
        let error = crate::Context::new(
            RealSys,
            "dev",
            root.path(),
            false,
            ".omni",
            None,
            &TracingConfig::disabled(),
        )
        .unwrap()
        .with_plugin_discovery_runtime(runtime)
        .load_project_configurations()
        .await
        .unwrap_err();
        assert!(
            format!("{error}").contains("captured input view"),
            "{error}"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_view_captured_under_an_alias_of_the_root_is_accepted() {
        let tmp = tempfile::tempdir().unwrap();
        let real = std::fs::canonicalize(tmp.path()).unwrap().join("real");
        std::fs::create_dir_all(real.join("app")).unwrap();
        std::fs::write(
            real.join("workspace.omni.yaml"),
            "projects:\n  - app/**\n",
        )
        .unwrap();
        std::fs::write(
            real.join("app/project.omni.yaml"),
            "name: app\ntasks:\n  build:\n    exec: echo hi\n",
        )
        .unwrap();
        let alias = tmp.path().join("alias");
        std::os::unix::fs::symlink(&real, &alias).unwrap();
        let other = tmp.path().join("other");
        std::fs::create_dir_all(&other).unwrap();

        let aliased = Arc::new(
            runtime_with(HostRegistry::new()).with_input_root_for_test(alias),
        );
        crate::Context::new(
            RealSys,
            "dev",
            &real,
            false,
            ".omni",
            None,
            &TracingConfig::disabled(),
        )
        .unwrap()
        .with_plugin_discovery_runtime(aliased)
        .load_project_configurations()
        .await
        .expect("the same directory under another spelling is accepted");

        let different = Arc::new(
            runtime_with(HostRegistry::new()).with_input_root_for_test(other),
        );
        let error = crate::Context::new(
            RealSys,
            "dev",
            &real,
            false,
            ".omni",
            None,
            &TracingConfig::disabled(),
        )
        .unwrap()
        .with_plugin_discovery_runtime(different)
        .load_project_configurations()
        .await
        .unwrap_err();
        assert!(
            format!("{error}").contains("captured input view"),
            "{error}"
        );
    }

    #[tokio::test]
    async fn a_reload_after_a_real_change_is_accepted() {
        let tmp = tempfile::tempdir().unwrap();
        let config_path = tmp.path().join("workspace.omni.yaml");
        std::fs::write(
            &config_path,
            "projects:\n  - solo/**\nplugins:\n  - source: builtin\n    name: \"@omni/javascript\"\n",
        )
        .unwrap();
        Tree::new()
            .file("solo/package.json", "{}")
            .write_to(tmp.path());

        let mut host_registry = HostRegistry::new();
        register(
            &mut host_registry,
            manifest("@omni/javascript", "package.json", "npm"),
            ProjectDiscoveryHandlers {
                infer_projects: Some(Arc::new(Infer::default())),
                ..ProjectDiscoveryHandlers::default()
            },
        );
        let Some(runtime) = runtime_with_test_inputs(tmp.path(), host_registry)
        else {
            return;
        };
        let context = crate::Context::new(
            RealSys,
            "dev",
            tmp.path(),
            false,
            ".omni",
            None,
            &TracingConfig::disabled(),
        )
        .unwrap()
        .with_plugin_discovery_runtime(runtime);
        context.load_project_configurations().await.unwrap();

        // A genuine edit between passes must be accepted by the next reload,
        // not conflict with the previous pass's captured bytes.
        std::fs::write(
            &config_path,
            "projects:\n  - solo/**\n# edited between passes\nplugins:\n  - source: builtin\n    name: \"@omni/javascript\"\n",
        )
        .unwrap();
        let reloaded = context.reload().unwrap();
        reloaded.load_project_configurations().await.unwrap();
    }

    #[tokio::test]
    async fn containment_unsupported_runs_live_without_inference() {
        let tmp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(tmp.path()).unwrap();
        let runtime = runtime_with(HostRegistry::new())
            .with_input_root_for_test(root)
            .with_inference(InferenceRuntime {
                cache: Arc::new(
                    omni_cache::inference::MemoryInferenceCache::default(),
                ),
                inputs: Arc::new(omni_plugin_host::UnavailableInferenceInputs),
                scope: omni_cache::inference::CacheScope::from_canonical_root(
                    tmp.path(),
                ),
                max_candidates: 4,
                max_body_bytes: 1 << 20,
                max_total_bytes: 4 << 20,
                max_command_lookup_bytes: 64 << 20,
                max_provisional_records: 8,
                max_provisional_bytes: 1 << 20,
            });
        let roots = RootIndex {
            roots: Vec::new(),
            unindexed_explicit_files: Vec::new(),
        };
        let _unsupported =
            crate::input_view_service::TestContainmentUnsupported::new();
        let bootstrap = runtime.begin_load();
        let result = runtime
            .inferred_projects(
                tmp.path(),
                &roots,
                &bootstrap,
                &BTreeMap::new(),
                &workspace_load_inputs(
                    &runtime,
                    Some(&named_javascript_workspace()),
                    Path::new("."),
                    Path::new("."),
                )
                .unwrap(),
                None,
                None,
            )
            .await;
        assert!(
            result.is_ok(),
            "an unsupported containment platform must run live: {:?}",
            result.as_ref().err()
        );
    }

    #[tokio::test]
    async fn undeclared_marker_hits_are_not_assigned_to_handlers() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("solo")).unwrap();
        let declared = tmp.path().join("solo/package.json");
        let undeclared = tmp.path().join("solo/other.json");
        std::fs::write(&declared, "{}").unwrap();
        std::fs::write(&undeclared, "{}").unwrap();

        let recorder = Arc::new(RecordMarkers {
            seen: Mutex::new(Vec::new()),
        });
        let mut host_registry = HostRegistry::new();
        register(
            &mut host_registry,
            manifest("@omni/javascript", "package.json", "npm"),
            ProjectDiscoveryHandlers {
                infer_projects: Some(recorder.clone()),
                ..ProjectDiscoveryHandlers::default()
            },
        );
        let Some(runtime) = runtime_with_test_inputs(tmp.path(), host_registry)
        else {
            return;
        };
        let root = omni_path_utils::ProjectRootId::new(
            omni_path_utils::WorkspacePath::parse("solo").unwrap(),
        );
        let roots = RootIndex {
            roots: vec![crate::project_discovery::RootCandidate {
                root,
                root_dir: tmp.path().join("solo"),
                explicit_file: None,
                markers: vec![
                    crate::project_discovery::MarkerHit {
                        activation: "@omni/javascript".into(),
                        marker: "package.json".into(),
                        kind: omni_plugin_configurations::MarkerKind::Project,
                        file: declared,
                    },
                    crate::project_discovery::MarkerHit {
                        activation: "@omni/javascript".into(),
                        marker: "other.json".into(),
                        kind: omni_plugin_configurations::MarkerKind::Project,
                        file: undeclared,
                    },
                ],
                kind: RootKind::InferredOnly,
                eligible_activations: BTreeSet::from([
                    "@omni/javascript".to_owned()
                ]),
                unselected_markers: BTreeSet::new(),
            }],
            unindexed_explicit_files: Vec::new(),
        };
        let bootstrap = runtime.begin_load();
        let projects = runtime
            .inferred_projects(
                tmp.path(),
                &roots,
                &bootstrap,
                &BTreeMap::new(),
                &workspace_load_inputs(
                    &runtime,
                    Some(&named_javascript_workspace()),
                    Path::new("."),
                    Path::new("."),
                )
                .unwrap(),
                None,
                None,
            )
            .await
            .unwrap();
        assert_eq!(projects.projects.len(), 1);
        assert_eq!(
            recorder.seen.lock().expect("seen").as_slice(),
            &[vec!["package.json".to_owned()]]
        );
    }

    #[tokio::test]
    async fn marker_removed_between_discovery_and_capture_is_rejected() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("solo")).unwrap();
        let marker = tmp.path().join("solo/package.json");
        std::fs::write(&marker, "{}").unwrap();

        let mut host_registry = HostRegistry::new();
        register(
            &mut host_registry,
            manifest("@omni/javascript", "package.json", "npm"),
            ProjectDiscoveryHandlers {
                infer_projects: Some(Arc::new(Infer::default())),
                ..ProjectDiscoveryHandlers::default()
            },
        );
        let Some(runtime) = runtime_with_test_inputs(tmp.path(), host_registry)
        else {
            return;
        };
        let root = omni_path_utils::ProjectRootId::new(
            omni_path_utils::WorkspacePath::parse("solo").unwrap(),
        );
        let roots = RootIndex {
            roots: vec![crate::project_discovery::RootCandidate {
                root,
                root_dir: tmp.path().join("solo"),
                explicit_file: None,
                markers: vec![crate::project_discovery::MarkerHit {
                    activation: "@omni/javascript".into(),
                    marker: "package.json".into(),
                    kind: omni_plugin_configurations::MarkerKind::Project,
                    file: marker.clone(),
                }],
                kind: RootKind::InferredOnly,
                eligible_activations: BTreeSet::from([
                    "@omni/javascript".to_owned()
                ]),
                unselected_markers: BTreeSet::new(),
            }],
            unindexed_explicit_files: Vec::new(),
        };
        std::fs::remove_file(&marker).unwrap();
        let bootstrap = runtime.begin_load();
        let error = runtime
            .inferred_projects(
                tmp.path(),
                &roots,
                &bootstrap,
                &BTreeMap::new(),
                &workspace_load_inputs(
                    &runtime,
                    Some(&named_javascript_workspace()),
                    Path::new("."),
                    Path::new("."),
                )
                .unwrap(),
                None,
                None,
            )
            .await
            .err()
            .expect("the pass is rejected");
        assert_eq!(error.kind(), crate::ContextErrorKind::InputsChanged);
    }

    #[tokio::test]
    async fn removed_marker_file_rejects_the_pass() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(
            tmp.path().join("workspace.omni.yaml"),
            "projects:\n  - solo/**\nplugins:\n  - source: builtin\n    name: \"@omni/javascript\"\n",
        )
        .unwrap();
        std::fs::create_dir_all(tmp.path().join("solo")).unwrap();
        let marker = tmp.path().join("solo/package.json");
        std::fs::write(&marker, "{}").unwrap();

        let mut host_registry = HostRegistry::new();
        register(
            &mut host_registry,
            manifest("@omni/javascript", "package.json", "npm"),
            ProjectDiscoveryHandlers {
                infer_projects: Some(Arc::new(Infer {
                    mutate: Mutex::new(None),
                    remove: Mutex::new(Some(marker)),
                })),
                ..ProjectDiscoveryHandlers::default()
            },
        );
        let Some(runtime) = runtime_with_test_inputs(tmp.path(), host_registry)
        else {
            return;
        };
        let context = crate::Context::new(
            RealSys,
            "dev",
            tmp.path(),
            false,
            ".omni",
            None,
            &TracingConfig::disabled(),
        )
        .unwrap()
        .with_plugin_discovery_runtime(runtime);
        assert!(context.load_project_configurations().await.is_err());
    }

    #[tokio::test]
    async fn changed_marker_file_rejects_the_pass() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(
            tmp.path().join("workspace.omni.yaml"),
            "projects:\n  - solo/**\nplugins:\n  - source: builtin\n    name: \"@omni/javascript\"\n",
        )
        .unwrap();
        std::fs::create_dir_all(tmp.path().join("solo")).unwrap();
        let marker = tmp.path().join("solo/package.json");
        std::fs::write(&marker, "{}").unwrap();

        let mut host_registry = HostRegistry::new();
        register(
            &mut host_registry,
            manifest("@omni/javascript", "package.json", "npm"),
            ProjectDiscoveryHandlers {
                infer_projects: Some(Arc::new(Infer {
                    mutate: Mutex::new(Some(marker)),
                    remove: Mutex::new(None),
                })),
                ..ProjectDiscoveryHandlers::default()
            },
        );
        let Some(runtime) = runtime_with_test_inputs(tmp.path(), host_registry)
        else {
            return;
        };
        let context = crate::Context::new(
            RealSys,
            "dev",
            tmp.path(),
            false,
            ".omni",
            None,
            &TracingConfig::disabled(),
        )
        .unwrap()
        .with_plugin_discovery_runtime(runtime);
        let error = context.load_project_configurations().await.unwrap_err();
        assert_eq!(error.kind(), crate::ContextErrorKind::InputsChanged);
    }

    #[tokio::test]
    async fn changed_workspace_config_rejects_the_pass_by_default() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(
            tmp.path().join("workspace.omni.yaml"),
            "projects:\n  - solo/**\nplugins:\n  - source: builtin\n    name: \"@omni/javascript\"\n",
        )
        .unwrap();
        Tree::new()
            .file("solo/package.json", "{}")
            .write_to(tmp.path());

        let manifest: PluginManifest = serde_json::from_value(json!({
            "name": "@omni/javascript",
            "version": "1.0.0",
            "protocol": ">=0.1.0, <0.2.0",
            "runtime": "native",
            "entry": "plugin.js",
            "modules": {
                "project_discovery": {
                    "api": ">=0.1.0, <0.2.0",
                    "hooks": ["infer-projects"],
                    "package_systems": {"publishes": ["npm"]},
                    "discovery": {"markers": ["package.json"]}
                }
            }
        }))
        .unwrap();
        let mut host_registry = HostRegistry::new();
        register(
            &mut host_registry,
            manifest,
            ProjectDiscoveryHandlers {
                infer_projects: Some(Arc::new(Infer {
                    mutate: Mutex::new(Some(
                        tmp.path().join("workspace.omni.yaml"),
                    )),
                    remove: Mutex::new(None),
                })),
                ..ProjectDiscoveryHandlers::default()
            },
        );
        let Some(runtime) = runtime_with_test_inputs(tmp.path(), host_registry)
        else {
            return;
        };
        let context = crate::Context::new(
            RealSys,
            "dev",
            tmp.path(),
            false,
            ".omni",
            None,
            &TracingConfig::disabled(),
        )
        .unwrap()
        .with_plugin_discovery_runtime(runtime);
        let error = context.load_project_configurations().await.unwrap_err();
        assert_eq!(error.kind(), crate::ContextErrorKind::InputsChanged);
    }

    struct CountingMutate {
        marker: std::path::PathBuf,
        mutate_calls: usize,
        calls: std::sync::atomic::AtomicUsize,
    }

    #[async_trait]
    impl InferProjectsHandler for CountingMutate {
        async fn infer_projects(
            &self,
            _ctx: &InferenceContext<'_>,
            req: InferProjectsRequest,
        ) -> Result<InferProjectsResponse, ProjectDiscoveryError> {
            let call =
                self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if call < self.mutate_calls {
                std::fs::write(&self.marker, format!("{{\"call\": {call}}}"))
                    .unwrap();
            }
            Ok(InferProjectsResponse {
                results: req
                    .roots
                    .iter()
                    .map(|root| InferProjectsResult {
                        root: root.root.clone(),
                        outcome: InferenceOutcome::Accepted {
                            project: Box::new(
                                serde_json::from_value(json!({
                                    "name": root.root.path().as_str(),
                                    "tasks": {
                                        "build": {
                                            "exec": {"kind": "shell", "shell": "echo hi"}
                                        }
                                    }
                                }))
                                .expect("valid contribution"),
                            ),
                        },
                        state: StateUpdate::Keep {},
                        claims: Vec::new(),
                        notices: Vec::new(),
                    })
                    .collect(),
            })
        }
    }

    struct CancelOnInfer {
        cancellation: DiscoveryCancellation,
    }

    #[async_trait]
    impl InferProjectsHandler for CancelOnInfer {
        async fn infer_projects(
            &self,
            _ctx: &InferenceContext<'_>,
            req: InferProjectsRequest,
        ) -> Result<InferProjectsResponse, ProjectDiscoveryError> {
            self.cancellation.cancel();
            Ok(InferProjectsResponse {
                results: req
                    .roots
                    .iter()
                    .map(|root| InferProjectsResult {
                        root: root.root.clone(),
                        outcome: InferenceOutcome::Accepted {
                            project: Box::new(
                                serde_json::from_value(json!({
                                    "name": root.root.path().as_str(),
                                    "tasks": {
                                        "build": {
                                            "exec": {"kind": "shell", "shell": "echo hi"}
                                        }
                                    }
                                }))
                                .expect("valid contribution"),
                            ),
                        },
                        state: StateUpdate::Keep {},
                        claims: Vec::new(),
                        notices: Vec::new(),
                    })
                    .collect(),
            })
        }
    }

    /// A `solo` workspace with one javascript marker; returns the marker path.
    fn solo_workspace(root: &Path) -> std::path::PathBuf {
        Tree::new()
            .workspace(
                "projects:\n  - solo/**\nplugins:\n  - source: builtin\n    name: \"@omni/javascript\"\n",
            )
            .file("solo/package.json", "{}")
            .write_to(root);
        root.join("solo/package.json")
    }

    fn solo_roots(marker: &Path) -> RootIndex {
        RootIndex {
            roots: vec![crate::project_discovery::RootCandidate {
                root: omni_path_utils::ProjectRootId::new(
                    omni_path_utils::WorkspacePath::parse("solo").unwrap(),
                ),
                root_dir: marker.parent().unwrap().to_path_buf(),
                explicit_file: None,
                markers: vec![crate::project_discovery::MarkerHit {
                    activation: "@omni/javascript".into(),
                    marker: "package.json".into(),
                    kind: omni_plugin_configurations::MarkerKind::Project,
                    file: marker.to_path_buf(),
                }],
                kind: RootKind::InferredOnly,
                eligible_activations: BTreeSet::from([
                    "@omni/javascript".to_owned()
                ]),
                unselected_markers: BTreeSet::new(),
            }],
            unindexed_explicit_files: Vec::new(),
        }
    }

    /// The javascript registration with an artifact identity, so inference
    /// records are cacheable (caching needs a captured artifact).
    fn cached_javascript_registry(
        handler: Arc<dyn InferProjectsHandler>,
    ) -> HostRegistry {
        cached_javascript_registry_with(handler, b"module")
    }

    fn cached_javascript_registry_with(
        handler: Arc<dyn InferProjectsHandler>,
        module: &[u8],
    ) -> HostRegistry {
        let mut registry = omni_plugin::ModuleRegistry::new();
        registry
            .register_project_discovery(
                manifest("@omni/javascript", "package.json", "npm"),
                ProjectDiscoveryHandlers {
                    infer_projects: Some(handler),
                    ..ProjectDiscoveryHandlers::default()
                },
            )
            .expect("register discovery manifest");
        let mut host_registry = HostRegistry::new();
        host_registry.register(
            ActivationRegistration::new(
                registry.project_discovery().expect("registered"),
            )
            .with_artifact_identity(
                omni_plugin_host::ArtifactIdentity::from_captured(
                    b"manifest",
                    [("plugin.js".to_owned(), module.to_vec())],
                    "plugin.js",
                ),
            ),
        );
        host_registry
    }

    fn evolving_registry(
        handler: Arc<dyn InferProjectsHandler>,
    ) -> HostRegistry {
        let manifest: PluginManifest = serde_json::from_value(json!({
            "name": "@omni/javascript",
            "version": "1.0.0",
            "protocol": ">=0.1.0, <0.2.0",
            "runtime": "native",
            "entry": "plugin.js",
            "modules": {
                "project_discovery": {
                    "api": ">=0.1.0, <0.2.0",
                    "hooks": ["infer-projects"],
                    "package_systems": {"publishes": ["npm"]},
                    "claims": {"publishes": ["package-identity"]},
                    "discovery": {"markers": ["package.json"]}
                }
            }
        }))
        .unwrap();
        let mut host_registry = HostRegistry::new();
        register(
            &mut host_registry,
            manifest,
            ProjectDiscoveryHandlers {
                infer_projects: Some(handler),
                ..ProjectDiscoveryHandlers::default()
            },
        );
        host_registry
    }

    fn javascript_registry(
        handler: Arc<dyn InferProjectsHandler>,
    ) -> HostRegistry {
        let mut host_registry = HostRegistry::new();
        register(
            &mut host_registry,
            manifest("@omni/javascript", "package.json", "npm"),
            ProjectDiscoveryHandlers {
                infer_projects: Some(handler),
                ..ProjectDiscoveryHandlers::default()
            },
        );
        host_registry
    }

    fn solo_context(
        root: &Path,
        runtime: Arc<PluginDiscoveryRuntime>,
    ) -> crate::Context<RealSys> {
        crate::Context::new(
            RealSys,
            "dev",
            root,
            false,
            ".omni",
            None,
            &TracingConfig::disabled(),
        )
        .unwrap()
        .with_plugin_discovery_runtime(runtime)
    }

    const APPLY_V1: &str = "tasks:\n  build:\n    description: applied\n";
    const APPLY_EDITED: &str = "tasks:\n  build:\n    description: edited\n";

    /// A javascript workspace whose workspace config applies one file to the
    /// inferred `build` task. Returns the apply file's path.
    fn apply_workspace(root: &Path) -> std::path::PathBuf {
        std::fs::write(
            root.join("workspace.omni.yaml"),
            "projects:\n  - solo/**\nplugins:\n  - source: builtin\n    name: \"@omni/javascript\"\n    modules:\n      project_discovery:\n        apply:\n          - ./configs/js.omni.yaml\n",
        )
        .unwrap();
        std::fs::create_dir_all(root.join("configs")).unwrap();
        let apply = root.join("configs/js.omni.yaml");
        std::fs::write(&apply, APPLY_V1).unwrap();
        Tree::new().file("solo/package.json", "{}").write_to(root);
        apply
    }

    fn checkpoint(
        action: impl Fn() + Send + Sync + 'static,
    ) -> Arc<dyn Fn() + Send + Sync> {
        Arc::new(action)
    }

    #[tokio::test]
    async fn apply_file_edit_after_the_read_rejects_the_pass() {
        let tmp = tempfile::tempdir().unwrap();
        let apply = apply_workspace(tmp.path());
        let Some(inputs) =
            crate::input_view_service::test_input_evidence(tmp.path())
        else {
            return;
        };
        let runtime =
            Arc::new(
                PluginDiscoveryRuntime::new(
                    javascript_registry(Arc::new(Infer::default())),
                    config(),
                )
                .with_input_view(Arc::new(inputs))
                .with_finalize_checkpoint_for_test(checkpoint(move || {
                    std::fs::write(&apply, APPLY_EDITED).unwrap();
                })),
            );
        let context = solo_context(tmp.path(), runtime);
        let error = context.load_project_configurations().await.unwrap_err();
        assert_eq!(error.kind(), crate::ContextErrorKind::InputsChanged);
    }

    #[tokio::test]
    async fn a_manifest_appearing_under_a_classified_root_is_not_retried() {
        let tmp = tempfile::tempdir().unwrap();
        solo_workspace(tmp.path());
        let Some(inputs) =
            crate::input_view_service::test_input_evidence(tmp.path())
        else {
            return;
        };
        let manifest = tmp.path().join("solo/project.omni.yaml");
        let runtime =
            Arc::new(
                PluginDiscoveryRuntime::new(
                    javascript_registry(Arc::new(Infer::default())),
                    config(),
                )
                .with_input_view(Arc::new(inputs))
                .with_max_restarts_for_test(1)
                .with_finalize_checkpoint_for_test(checkpoint(move || {
                    if !manifest.exists() {
                        std::fs::write(
                            &manifest,
                            "name: authored\ninference:\n  mode: replace\n",
                        )
                        .unwrap();
                    }
                })),
            );
        let context = solo_context(tmp.path(), runtime);
        let error = context.load_project_configurations().await.unwrap_err();
        assert_eq!(error.kind(), crate::ContextErrorKind::InputsChanged);
        assert!(
            format!("{error}").contains("after 1 attempt"),
            "a classification change is rejected on the first attempt: {error}"
        );

        let projects = context
            .reload()
            .unwrap()
            .load_project_configurations()
            .await
            .expect("reload classifies the new manifest");
        assert!(
            projects.iter().any(|project| project.name == "authored"),
            "the reloaded set includes the authored project"
        );
    }

    #[tokio::test]
    async fn marker_removed_mid_pass_is_not_retried_with_stale_roots() {
        let tmp = tempfile::tempdir().unwrap();
        let marker = solo_workspace(tmp.path());
        let Some(inputs) =
            crate::input_view_service::test_input_evidence(tmp.path())
        else {
            return;
        };
        let attempts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = attempts.clone();
        let runtime = Arc::new(
            PluginDiscoveryRuntime::new(
                javascript_registry(Arc::new(Infer::default())),
                config(),
            )
            .with_input_view(Arc::new(inputs))
            .with_max_restarts_for_test(2)
            .with_attempt_checkpoint_for_test(Arc::new(
                move |attempt| {
                    counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    if attempt == 1 {
                        std::fs::remove_file(&marker).unwrap();
                    }
                },
            )),
        );
        let error = solo_context(tmp.path(), runtime)
            .load_project_configurations()
            .await
            .unwrap_err();
        assert_eq!(error.kind(), crate::ContextErrorKind::InputsChanged);
        assert_eq!(
            attempts.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "a classification change is not retried with the stale roots"
        );
    }

    #[tokio::test]
    async fn apply_file_edit_during_the_pass_recovers_with_one_restart() {
        let tmp = tempfile::tempdir().unwrap();
        let apply = apply_workspace(tmp.path());
        let Some(inputs) =
            crate::input_view_service::test_input_evidence(tmp.path())
        else {
            return;
        };
        let calls = std::sync::atomic::AtomicUsize::new(0);
        let runtime =
            Arc::new(
                PluginDiscoveryRuntime::new(
                    javascript_registry(Arc::new(Infer::default())),
                    config(),
                )
                .with_input_view(Arc::new(inputs))
                .with_max_restarts_for_test(1)
                .with_finalize_checkpoint_for_test(checkpoint(move || {
                    if calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
                        == 0
                    {
                        std::fs::write(&apply, APPLY_EDITED).unwrap();
                    }
                })),
            );
        let context = solo_context(tmp.path(), runtime.clone());
        let projects = context.load_project_configurations().await.unwrap();
        assert!(projects.iter().any(|project| project.name == "solo"));
        assert_eq!(runtime.budget().lock().unwrap().attempts(), 2);
        let compositions = runtime
            .compositions_for_test()
            .expect("the latest attempt recorded its compositions");
        let root =
            omni_plugin::ProjectRootId::try_from("solo".to_owned()).unwrap();
        let composition = compositions.get(&root).expect("exact root entry");
        assert_eq!(
            composition.applied.get("@omni/javascript").map(Vec::len),
            Some(1),
            "the retried attempt replays the apply file it read"
        );
        assert_eq!(compositions.len(), 1, "no entry for another root");
    }

    #[tokio::test]
    async fn a_classification_change_in_the_truncated_remainder_is_not_retried()
    {
        let tmp = tempfile::tempdir().unwrap();
        let marker = solo_workspace(tmp.path());
        let Some(inputs) =
            crate::input_view_service::test_input_evidence(tmp.path())
        else {
            return;
        };
        let attempts = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let seen = attempts.clone();
        let runtime = Arc::new(
            PluginDiscoveryRuntime::new(
                javascript_registry(Arc::new(Infer::default())),
                config(),
            )
            .with_input_view(Arc::new(inputs))
            .with_input_limits(InputLimits {
                max_reported_changes: 0,
                ..InputLimits::default()
            })
            .with_max_restarts_for_test(1)
            .with_attempt_checkpoint_for_test(Arc::new(move |attempt| {
                seen.fetch_max(attempt, std::sync::atomic::Ordering::SeqCst);
            }))
            .with_finalize_checkpoint_for_test(checkpoint(
                move || {
                    let _ = std::fs::remove_file(&marker);
                },
            )),
        );
        let context = solo_context(tmp.path(), runtime);
        let error = context.load_project_configurations().await.unwrap_err();
        assert_eq!(error.kind(), crate::ContextErrorKind::InputsChanged);
        assert_eq!(
            attempts.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "a truncated classification change is not retried"
        );
    }

    #[tokio::test]
    async fn membership_created_during_finalization_rejects_the_pass() {
        let tmp = tempfile::tempdir().unwrap();
        solo_workspace(tmp.path());
        let Some(inputs) =
            crate::input_view_service::test_input_evidence(tmp.path())
        else {
            return;
        };
        let created = tmp.path().join("solo/created.txt");
        let runtime =
            Arc::new(
                PluginDiscoveryRuntime::new(
                    javascript_registry(Arc::new(Infer::default())),
                    config(),
                )
                .with_input_view(Arc::new(inputs))
                .with_finalize_checkpoint_for_test(checkpoint(move || {
                    std::fs::write(&created, "new").unwrap();
                })),
            );
        let context = solo_context(tmp.path(), runtime);
        let error = context.load_project_configurations().await.unwrap_err();
        assert_eq!(error.kind(), crate::ContextErrorKind::InputsChanged);
    }

    #[tokio::test]
    async fn membership_deleted_during_finalization_rejects_the_pass() {
        let tmp = tempfile::tempdir().unwrap();
        solo_workspace(tmp.path());
        let extra = tmp.path().join("solo/extra.txt");
        std::fs::write(&extra, "old").unwrap();
        let Some(inputs) =
            crate::input_view_service::test_input_evidence(tmp.path())
        else {
            return;
        };
        let runtime =
            Arc::new(
                PluginDiscoveryRuntime::new(
                    javascript_registry(Arc::new(Infer::default())),
                    config(),
                )
                .with_input_view(Arc::new(inputs))
                .with_finalize_checkpoint_for_test(checkpoint(move || {
                    std::fs::remove_file(&extra).unwrap();
                })),
            );
        let context = solo_context(tmp.path(), runtime);
        let error = context.load_project_configurations().await.unwrap_err();
        assert_eq!(error.kind(), crate::ContextErrorKind::InputsChanged);
    }

    #[test]
    fn marker_paths_map_to_workspace_relative_through_an_alias_root() {
        let tmp = tempfile::tempdir().unwrap();
        let canonical = std::fs::canonicalize(tmp.path()).unwrap();
        std::fs::create_dir_all(canonical.join("solo")).unwrap();
        let file = canonical.join("solo/package.json");
        std::fs::write(&file, "{}").unwrap();
        let alias = Path::new("/no/such/alias/root");
        assert_eq!(
            relative_to_root(&file, alias, &canonical).unwrap(),
            "solo/package.json"
        );
        let outside = tempfile::tempdir().unwrap();
        let stray = outside.path().join("package.json");
        std::fs::write(&stray, "{}").unwrap();
        assert!(relative_to_root(&stray, alias, &canonical).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn a_differently_spelled_marker_path_resolves_to_the_same_file() {
        let tmp = tempfile::tempdir().unwrap();
        let canonical = std::fs::canonicalize(tmp.path()).unwrap();
        Tree::new()
            .file("solo/package.json", "{}")
            .write_to(&canonical);
        let link_dir = tempfile::tempdir().unwrap();
        let link = link_dir.path().join("ws");
        std::os::unix::fs::symlink(&canonical, &link).unwrap();
        let spelled = link.join("solo/package.json");
        assert_eq!(
            relative_to_root(&spelled, Path::new("/no/such/root"), &canonical)
                .unwrap(),
            "solo/package.json"
        );
    }

    #[test]
    fn live_apply_refuses_declared_fs_read_rules() {
        let read: CapabilityRules<Workspace> = serde_json::from_str(
            r#"[{"access":"deny","domain":"fs.read","patterns":["@workspace/secret/**"]}]"#,
        )
        .unwrap();
        let write: CapabilityRules<Workspace> = serde_json::from_str(
            r#"[{"access":"deny","domain":"fs.write","patterns":["@workspace/secret/**"]}]"#,
        )
        .unwrap();
        assert!(
            live_apply_guard(&CapabilityRules::default(), Path::new("solo"))
                .is_ok()
        );
        assert!(live_apply_guard(&write, Path::new("solo")).is_ok());
        let error = live_apply_guard(&read, Path::new("solo")).unwrap_err();
        assert_eq!(error.kind(), crate::ContextErrorKind::PluginApply);
    }

    #[test]
    fn a_cancelled_membership_scan_reports_cancellation() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("solo")).unwrap();
        let cancellation = omni_input_view::Cancellation::new();
        cancellation.cancel();
        let inputs =
            match crate::input_view_service::InputViewEvidence::open_with(
                tmp.path(),
                InputLimits::default(),
                None,
                cancellation,
                CapabilityRules::default(),
            ) {
                Ok(inputs) => inputs,
                Err(InputError::ContainmentUnsupported) => return,
                Err(error) => panic!("open: {error}"),
            };
        let dir = omni_path_utils::WorkspacePath::parse("solo").unwrap();
        let input_error = inputs
            .observe_membership(&dir)
            .expect_err("a cancelled scan fails");
        assert!(matches!(input_error, InputError::Cancelled));
        assert_eq!(
            membership_error(input_error).kind(),
            crate::ContextErrorKind::PluginDiscoveryCancelled
        );
        assert_eq!(
            membership_error(InputError::ContainmentUnsupported).kind(),
            crate::ContextErrorKind::InputView
        );
    }

    #[tokio::test]
    async fn a_denied_tracked_read_reports_its_cause_in_the_rendered_details() {
        use omni_diagnostic::Diagnostic as _;
        let tmp = tempfile::tempdir().unwrap();
        solo_workspace(tmp.path());
        std::fs::write(tmp.path().join("solo/secret.txt"), "s").unwrap();
        std::fs::write(
            tmp.path().join("workspace.omni.yaml"),
            "projects:\n  - solo/**\nplugins:\n  - source: builtin\n    name: \"@omni/javascript\"\ncapabilities:\n  rules:\n    - access: deny\n      domain: fs.read\n      patterns: [\"@workspace/solo/secret.txt\"]\n",
        )
        .unwrap();
        if crate::input_view_service::test_input_evidence(tmp.path()).is_none()
        {
            return;
        }
        let handler = Arc::new(ReadThenInfer {
            inner: Infer::default(),
            path: "@project/secret.txt",
        });
        let context = crate::Context::new(
            RealSys,
            "dev",
            tmp.path(),
            false,
            ".omni",
            None,
            &TracingConfig::disabled(),
        )
        .unwrap()
        .with_plugin_discovery(
            cached_scoped_registry(handler).registrations().to_vec(),
            config(),
            DiscoveryOptions::default(),
        )
        .unwrap();
        let error = context
            .load_project_configurations()
            .await
            .expect_err("the denied read fails the pass");
        let details = error
            .0
            .details()
            .unwrap_or_else(|| panic!("no details: {error:?} {error}"));
        let cause = &details["causes"][0];
        assert_eq!(cause["code"], "input_view.denied");
        assert!(
            cause["message"]
                .as_str()
                .is_some_and(|message| message.contains("denied by policy")),
            "the workspace policy is the cause: {cause}"
        );
        assert_eq!(cause["path"], "solo/secret.txt");
        assert_eq!(cause["activation"], "@omni/javascript");
        assert_eq!(cause["hook"], "infer-projects");
        assert_eq!(cause["root"], "solo");
    }

    #[tokio::test]
    async fn the_same_workspace_read_succeeds_without_the_deny_rule() {
        let tmp = tempfile::tempdir().unwrap();
        solo_workspace(tmp.path());
        std::fs::write(tmp.path().join("solo/secret.txt"), "s").unwrap();
        std::fs::write(
            tmp.path().join("workspace.omni.yaml"),
            "projects:\n  - solo/**\nplugins:\n  - source: builtin\n    name: \"@omni/javascript\"\n",
        )
        .unwrap();
        if crate::input_view_service::test_input_evidence(tmp.path()).is_none()
        {
            return;
        }
        let handler = Arc::new(ReadThenInfer {
            inner: Infer::default(),
            path: "@project/secret.txt",
        });
        let context = crate::Context::new(
            RealSys,
            "dev",
            tmp.path(),
            false,
            ".omni",
            None,
            &TracingConfig::disabled(),
        )
        .unwrap()
        .with_plugin_discovery(
            cached_scoped_registry(handler).registrations().to_vec(),
            config(),
            DiscoveryOptions::default(),
        )
        .unwrap();
        let projects = context
            .load_project_configurations()
            .await
            .expect("the same read is allowed without the deny rule");
        assert!(projects.iter().any(|project| project.name == "solo"));
    }

    #[test]
    fn an_empty_plugins_list_disables_unnamed_registrations() {
        let runtime =
            javascript_runtime(javascript_registry(Arc::new(Infer::default())));
        let workspace = workspace("[]");
        let inputs = workspace_load_inputs(
            &runtime,
            Some(&workspace),
            Path::new("/ws"),
            Path::new("/ws/workspace.omni.yaml"),
        )
        .unwrap();
        assert!(
            inputs.registry.registrations().is_empty(),
            "rule 3: nothing is enabled unless a workspace entry names it"
        );
        assert!(inputs.unmatched.is_empty());
    }

    #[test]
    fn the_load_futures_are_send() {
        fn assert_send<T: Send>(_: &T) {}
        let tmp = tempfile::tempdir().unwrap();
        solo_workspace(tmp.path());
        let context = discovery_context_for_test(tmp.path(), true);
        assert_send(&context.load_project_configurations());
        assert_send(&context.clone().into_loaded());
    }

    fn named_javascript_workspace()
    -> omni_configurations::WorkspaceConfiguration {
        workspace(r#"[{"source":"builtin","name":"@omni/javascript"}]"#)
    }

    fn workspace(plugins: &str) -> omni_configurations::WorkspaceConfiguration {
        serde_json::from_str(&format!(
            r#"{{"projects":[],"plugins":{plugins}}}"#
        ))
        .unwrap()
    }

    fn javascript_registry_for_test(
        handler: Arc<dyn InferProjectsHandler>,
    ) -> HostRegistry {
        javascript_registry(handler)
    }

    fn javascript_runtime(
        registry: HostRegistry,
    ) -> Arc<PluginDiscoveryRuntime> {
        runtime(registry)
    }

    #[test]
    fn workspace_inputs_carry_defaults_and_apply_by_effective_id() {
        let runtime =
            javascript_runtime(javascript_registry(Arc::new(Infer::default())));
        let workspace = workspace(
            r#"[{"id":"frontend","source":"builtin","name":"@omni/javascript","modules":{"project_discovery":{"apply":["./a.omni.yaml"],"defaults":{"tasks":{"cache":{"enabled":true}}}}}}]"#,
        );
        let inputs = workspace_load_inputs(
            &runtime,
            Some(&workspace),
            Path::new("/ws"),
            Path::new("/ws/workspace.omni.yaml"),
        )
        .unwrap();
        assert!(inputs.defaults.contains_key("frontend"));
        assert_eq!(inputs.selections.len(), 1);
        assert_eq!(inputs.selections[0].activation, "frontend");
        assert_eq!(
            inputs.selections[0].declaring_file,
            Path::new("/ws/workspace.omni.yaml")
        );
    }

    #[test]
    fn disabled_entries_contribute_no_defaults_or_apply() {
        let runtime =
            javascript_runtime(javascript_registry(Arc::new(Infer::default())));
        let workspace = workspace(
            r#"[{"id":"frontend","enabled":false,"source":"builtin","name":"@omni/javascript","modules":{"project_discovery":{"apply":["./a.omni.yaml"]}}}]"#,
        );
        let inputs = workspace_load_inputs(
            &runtime,
            Some(&workspace),
            Path::new("/ws"),
            Path::new("/ws/workspace.omni.yaml"),
        )
        .unwrap();
        assert!(inputs.defaults.is_empty());
        assert!(inputs.selections.is_empty());
        assert_eq!(
            inputs.registry.enabled_count(),
            0,
            "disabled entry omits its registration"
        );
    }

    #[test]
    fn malformed_defaults_are_typed_with_their_activation() {
        let runtime =
            javascript_runtime(javascript_registry(Arc::new(Infer::default())));
        let workspace = workspace(
            r#"[{"id":"frontend","source":"builtin","name":"@omni/javascript","modules":{"project_discovery":{"defaults":{"bogus":true}}}}]"#,
        );
        let Err(error) = workspace_load_inputs(
            &runtime,
            Some(&workspace),
            Path::new("/ws"),
            Path::new("/ws/workspace.omni.yaml"),
        ) else {
            panic!("malformed defaults must be rejected");
        };
        assert_eq!(
            error.kind(),
            crate::ContextErrorKind::InvalidPluginDefaults
        );
        assert!(format!("{error}").contains("frontend"), "{error}");
    }

    #[test]
    fn malformed_defaults_on_an_unmatched_entry_do_not_fail_the_load() {
        let runtime =
            javascript_runtime(javascript_registry(Arc::new(Infer::default())));
        let workspace = workspace(
            r#"[{"id":"ghost","source":"builtin","name":"@omni/missing","modules":{"project_discovery":{"defaults":{"bogus":true}}}}]"#,
        );
        let inputs = workspace_load_inputs(
            &runtime,
            Some(&workspace),
            Path::new("/ws"),
            Path::new("/ws/workspace.omni.yaml"),
        )
        .expect("an unmatched entry is skipped before its defaults are parsed");
        assert_eq!(inputs.unmatched, vec!["@omni/missing".to_owned()]);
        assert!(inputs.defaults.is_empty());
    }

    #[test]
    fn enabled_aliases_of_one_builtin_each_configure_a_registration() {
        let runtime =
            javascript_runtime(javascript_registry(Arc::new(Infer::default())));
        let workspace = workspace(
            r#"[{"id":"frontend","source":"builtin","name":"@omni/javascript"},{"id":"backend","source":"builtin","name":"@omni/javascript"}]"#,
        );
        let inputs = workspace_load_inputs(
            &runtime,
            Some(&workspace),
            Path::new("/ws"),
            Path::new("/ws/workspace.omni.yaml"),
        )
        .unwrap();
        let ids: Vec<String> = inputs
            .registry
            .registrations()
            .iter()
            .map(|registration| registration.effective_id().to_owned())
            .collect();
        assert_eq!(ids, ["frontend", "backend"]);
        assert!(inputs.unmatched.is_empty());
    }

    #[test]
    fn a_disabled_only_builtin_is_not_configured_as_unconfigured() {
        let runtime =
            javascript_runtime(javascript_registry(Arc::new(Infer::default())));
        let workspace = workspace(
            r#"[{"id":"frontend","source":"builtin","name":"@omni/javascript","enabled":false}]"#,
        );
        let inputs = workspace_load_inputs(
            &runtime,
            Some(&workspace),
            Path::new("/ws"),
            Path::new("/ws/workspace.omni.yaml"),
        )
        .unwrap();
        assert!(inputs.registry.registrations().is_empty());
        assert!(inputs.unmatched.is_empty());
    }

    #[test]
    fn apply_on_an_external_entry_without_an_id_is_listed_as_unmatched() {
        let runtime =
            javascript_runtime(javascript_registry(Arc::new(Infer::default())));
        let workspace = workspace(
            r#"[{"source":"local","path":"./plugin","modules":{"project_discovery":{"apply":["./a.omni.yaml"]}}}]"#,
        );
        let inputs = workspace_load_inputs(
            &runtime,
            Some(&workspace),
            Path::new("/ws"),
            Path::new("/ws/workspace.omni.yaml"),
        )
        .expect("an external entry is skipped before its apply is read");
        assert_eq!(inputs.unmatched, vec!["an external source".to_owned()]);
        assert!(inputs.selections.is_empty());
    }

    /// Accepts `build` for every root and adds `test` for `solo/child` only.
    struct PerRootTasks;

    #[async_trait]
    impl InferProjectsHandler for PerRootTasks {
        async fn infer_projects(
            &self,
            _ctx: &InferenceContext<'_>,
            req: InferProjectsRequest,
        ) -> Result<InferProjectsResponse, ProjectDiscoveryError> {
            Ok(InferProjectsResponse {
                results: req
                    .roots
                    .iter()
                    .map(|root| {
                        let mut tasks = json!({
                            "build": {"exec": {"kind": "shell", "shell": "echo build"}}
                        });
                        if root.root.path().as_str() == "solo/child" {
                            tasks["test"] = json!({
                                "exec": {"kind": "shell", "shell": "echo test"}
                            });
                        }
                        InferProjectsResult {
                            root: root.root.clone(),
                            outcome: InferenceOutcome::Accepted {
                                project: Box::new(
                                    serde_json::from_value(json!({
                                        "name": root.root.path().as_str(),
                                        "tasks": tasks,
                                    }))
                                    .expect("valid contribution"),
                                ),
                            },
                            state: StateUpdate::Keep {},
                            claims: Vec::new(),
                            notices: Vec::new(),
                        }
                    })
                    .collect(),
            })
        }
    }

    /// Reads a file outside the declared (empty) input scope.
    struct DeniedRead;

    #[async_trait]
    impl InferProjectsHandler for DeniedRead {
        async fn infer_projects(
            &self,
            ctx: &InferenceContext<'_>,
            req: InferProjectsRequest,
        ) -> Result<InferProjectsResponse, ProjectDiscoveryError> {
            ctx.inputs
                .read(omni_plugin::ReadRequest {
                    root: req.roots[0].root.clone(),
                    path: omni_plugin::InputPath::parse(
                        "@workspace/solo/package.json",
                    )
                    .expect("valid input path"),
                })
                .await?;
            Ok(InferProjectsResponse {
                results: Vec::new(),
            })
        }
    }

    /// Reads its own marker through the pass view, then delegates to `Infer`.
    /// The read makes the marker's bytes part of the inference evidence.
    struct ReadMarkerThenInfer {
        inner: Infer,
        calls: Arc<std::sync::atomic::AtomicUsize>,
    }

    #[async_trait]
    impl InferProjectsHandler for ReadMarkerThenInfer {
        async fn infer_projects(
            &self,
            ctx: &InferenceContext<'_>,
            req: InferProjectsRequest,
        ) -> Result<InferProjectsResponse, ProjectDiscoveryError> {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            ctx.inputs
                .read(omni_plugin::ReadRequest {
                    root: req.roots[0].root.clone(),
                    path: omni_plugin::InputPath::parse(
                        "@project/package.json",
                    )
                    .expect("valid input path"),
                })
                .await?;
            self.inner.infer_projects(ctx, req).await
        }
    }

    /// Reads `path` through the plugin's tracked inputs, then infers normally.
    struct ReadThenInfer {
        inner: Infer,
        path: &'static str,
    }

    #[async_trait]
    impl InferProjectsHandler for ReadThenInfer {
        async fn infer_projects(
            &self,
            ctx: &InferenceContext<'_>,
            req: InferProjectsRequest,
        ) -> Result<InferProjectsResponse, ProjectDiscoveryError> {
            ctx.inputs
                .read(omni_plugin::ReadRequest {
                    root: req.roots[0].root.clone(),
                    path: omni_plugin::InputPath::parse(self.path)
                        .expect("valid input path"),
                })
                .await?;
            self.inner.infer_projects(ctx, req).await
        }
    }

    /// The cached javascript registration, with a manifest that declares the
    /// whole workspace as its input scope so plugin reads are authorized.
    fn cached_scoped_registry(
        handler: Arc<dyn InferProjectsHandler>,
    ) -> HostRegistry {
        let manifest: PluginManifest = serde_json::from_value(json!({
            "name": "@omni/javascript",
            "version": "1.0.0",
            "protocol": ">=0.1.0, <0.2.0",
            "runtime": "native",
            "entry": "plugin.js",
            "modules": {
                "project_discovery": {
                    "api": ">=0.1.0, <0.2.0",
                    "hooks": ["infer-projects"],
                    "package_systems": {"publishes": ["npm"]},
                    "claims": {"publishes": ["package-identity"]},
                    "discovery": {
                        "markers": ["package.json"],
                        "inputs": {"include": ["@project/**"]}
                    }
                }
            }
        }))
        .unwrap();
        let mut registry = omni_plugin::ModuleRegistry::new();
        registry
            .register_project_discovery(
                manifest,
                ProjectDiscoveryHandlers {
                    infer_projects: Some(handler),
                    ..ProjectDiscoveryHandlers::default()
                },
            )
            .expect("register discovery manifest");
        let mut host_registry = HostRegistry::new();
        host_registry.register(
            ActivationRegistration::new(
                registry.project_discovery().expect("registered"),
            )
            .with_artifact_identity(
                omni_plugin_host::ArtifactIdentity::from_captured(
                    b"manifest",
                    [("plugin.js".to_owned(), b"module".to_vec())],
                    "plugin.js",
                ),
            ),
        );
        host_registry
    }

    /// Runs `action` once, right after the cache-hit validation says
    /// `Unchanged`, then reports that result unchanged.
    struct MutateAfterValidation {
        inner: Arc<dyn omni_plugin_host::InferenceInputs>,
        action: Arc<dyn Fn() + Send + Sync>,
        fired: std::sync::atomic::AtomicBool,
    }

    #[async_trait]
    impl omni_plugin_host::InferenceInputs for MutateAfterValidation {
        fn begin_invocation(
            &self,
            activation: &str,
            hook: omni_plugin_host::CachedHook,
            root: Option<&omni_plugin::ProjectRootId>,
        ) {
            self.inner.begin_invocation(activation, hook, root);
        }

        fn begin_batch(
            &self,
            activation: &str,
            hook: omni_plugin_host::CachedHook,
            roots: &[omni_plugin::ProjectRootId],
        ) {
            self.inner.begin_batch(activation, hook, roots);
        }

        fn evidence_for(
            &self,
            activation: &str,
            hook: omni_plugin_host::CachedHook,
            root: Option<&omni_plugin::ProjectRootId>,
        ) -> omni_plugin_host::EvidenceRecord {
            self.inner.evidence_for(activation, hook, root)
        }

        fn is_available(&self) -> bool {
            self.inner.is_available()
        }

        async fn validate_evidence(
            &self,
            activation: &str,
            hook: omni_plugin_host::CachedHook,
            root: Option<&omni_plugin::ProjectRootId>,
            evidence: &omni_plugin_host::EvidenceRecord,
        ) -> Result<
            omni_plugin_host::EvidenceValidation,
            omni_plugin_host::InputValidationError,
        > {
            let result = self
                .inner
                .validate_evidence(activation, hook, root, evidence)
                .await;
            if matches!(
                result,
                Ok(omni_plugin_host::EvidenceValidation::Unchanged)
            ) && !self.fired.swap(true, std::sync::atomic::Ordering::SeqCst)
            {
                (self.action)();
            }
            result
        }

        async fn track_validated(
            &self,
            activation: &str,
            hook: omni_plugin_host::CachedHook,
            root: Option<&omni_plugin::ProjectRootId>,
            evidence: &omni_plugin_host::EvidenceRecord,
        ) -> Result<(), omni_plugin_host::InputValidationError> {
            self.inner
                .track_validated(activation, hook, root, evidence)
                .await
        }
    }

    /// The serialized task `task` of `project`. Inferred tasks are keyed by
    /// their qualified name, `<activation>::<task>`.
    fn task_json(
        projects: &[omni_configurations::ProjectConfiguration],
        project: &str,
        task: &str,
    ) -> Option<serde_json::Value> {
        let project = projects
            .iter()
            .find(|candidate| candidate.name == project)?;
        let value = serde_json::to_value(&project.tasks).ok()?;
        value
            .as_object()?
            .iter()
            .find(|(key, _)| {
                key.as_str() == task || key.ends_with(&format!("::{task}"))
            })
            .map(|(_, task)| task.clone())
    }

    fn task_description(
        projects: &[omni_configurations::ProjectConfiguration],
        project: &str,
        task: &str,
    ) -> Option<String> {
        task_json(projects, project, task)?
            .get("description")?
            .as_str()
            .map(str::to_owned)
    }

    /// One cold pass publishes; the second pass hits the cache and `action`
    /// runs after the hit validates. The second pass must reject, not publish.
    /// Returns `None` without running anything when containment is unsupported.
    async fn cache_hit_mutation_rejects(
        root: &Path,
        action: impl Fn() + Send + Sync + 'static,
    ) -> Option<crate::ContextError> {
        let cache = Arc::new(CountingCache::default());
        let inputs = crate::input_view_service::test_input_evidence(root)?;
        let runtime = Arc::new(
            PluginDiscoveryRuntime::new(
                cached_javascript_registry(Arc::new(Infer::default())),
                config(),
            )
            .with_input_view(Arc::new(inputs))
            .with_inference(cached_runtime(root, cache.clone())),
        );
        solo_context(root, runtime)
            .load_project_configurations()
            .await
            .unwrap();
        let published =
            cache.publishes.load(std::sync::atomic::Ordering::SeqCst);
        let hits = cache.hits.load(std::sync::atomic::Ordering::SeqCst);
        let action = Arc::new(action);
        let runtime = Arc::new(
            PluginDiscoveryRuntime::new(
                cached_javascript_registry(Arc::new(Infer::default())),
                config(),
            )
            .with_input_view(Arc::new(
                crate::input_view_service::test_input_evidence(root)
                    .expect("containment supported for the first pass"),
            ))
            .with_inference(cached_runtime(root, cache.clone()))
            .with_inference_inputs_wrapper_for_test(Arc::new(move |inner| {
                Arc::new(MutateAfterValidation {
                    inner,
                    action: action.clone(),
                    fired: std::sync::atomic::AtomicBool::new(false),
                })
            })),
        );
        let error = solo_context(root, runtime)
            .load_project_configurations()
            .await
            .unwrap_err();
        assert!(
            cache.hits.load(std::sync::atomic::Ordering::SeqCst) > hits,
            "the second pass reached cache-hit validation"
        );
        assert_eq!(
            cache.publishes.load(std::sync::atomic::Ordering::SeqCst),
            published,
            "a rejected pass publishes nothing"
        );
        Some(error)
    }

    #[tokio::test]
    async fn marker_deleted_after_cache_validation_rejects_the_pass() {
        let tmp = tempfile::tempdir().unwrap();
        solo_workspace(tmp.path());
        let marker = tmp.path().join("solo/package.json");
        let Some(error) = cache_hit_mutation_rejects(tmp.path(), move || {
            std::fs::remove_file(&marker).unwrap();
        })
        .await
        else {
            return;
        };
        assert_eq!(error.kind(), crate::ContextErrorKind::InputsChanged);
    }

    #[tokio::test]
    async fn membership_created_after_cache_validation_rejects_the_pass() {
        let tmp = tempfile::tempdir().unwrap();
        solo_workspace(tmp.path());
        let created = tmp.path().join("solo/created.txt");
        let Some(error) = cache_hit_mutation_rejects(tmp.path(), move || {
            std::fs::write(&created, "new").unwrap();
        })
        .await
        else {
            return;
        };
        assert_eq!(error.kind(), crate::ContextErrorKind::InputsChanged);
    }

    #[tokio::test]
    async fn membership_deleted_after_cache_validation_rejects_the_pass() {
        let tmp = tempfile::tempdir().unwrap();
        solo_workspace(tmp.path());
        let extra = tmp.path().join("solo/extra.txt");
        std::fs::write(&extra, "old").unwrap();
        let Some(error) = cache_hit_mutation_rejects(tmp.path(), move || {
            std::fs::remove_file(&extra).unwrap();
        })
        .await
        else {
            return;
        };
        assert_eq!(error.kind(), crate::ContextErrorKind::InputsChanged);
    }

    #[tokio::test]
    async fn per_root_tasks_and_apply_stay_at_their_own_root() {
        let tmp = tempfile::tempdir().unwrap();
        solo_workspace(tmp.path());
        std::fs::create_dir_all(tmp.path().join("solo/child")).unwrap();
        std::fs::write(tmp.path().join("solo/child/package.json"), "{}")
            .unwrap();
        std::fs::create_dir_all(tmp.path().join("configs")).unwrap();
        std::fs::write(
            tmp.path().join("configs/js.omni.yaml"),
            "tasks:\n  test:\n    description: applied\n",
        )
        .unwrap();
        std::fs::write(
            tmp.path().join("workspace.omni.yaml"),
            "projects:\n  - solo/**\nplugins:\n  - source: builtin\n    name: \"@omni/javascript\"\n    modules:\n      project_discovery:\n        apply:\n          - ./configs/js.omni.yaml\n",
        )
        .unwrap();
        let Some(runtime) = runtime_with_test_inputs(
            tmp.path(),
            javascript_registry_for_test(Arc::new(PerRootTasks)),
        ) else {
            return;
        };
        let context = solo_context(tmp.path(), runtime.clone());
        let projects = context.load_project_configurations().await.unwrap();
        assert_eq!(
            task_description(&projects, "solo/child", "test").as_deref(),
            Some("applied"),
            "the child root receives the apply patch for its own task"
        );
        assert!(
            task_json(&projects, "solo", "test").is_none(),
            "the parent root never receives the child's task or its patch"
        );
        let compositions = runtime
            .compositions_for_test()
            .expect("compositions recorded");
        let parent =
            omni_plugin::ProjectRootId::try_from("solo".to_owned()).unwrap();
        let child =
            omni_plugin::ProjectRootId::try_from("solo/child".to_owned())
                .unwrap();
        assert!(compositions.contains_key(&parent));
        assert!(compositions.contains_key(&child));
    }

    #[tokio::test]
    async fn explicit_layer_mutation_exhausts_retries_and_reload_recovers() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(
            tmp.path().join("workspace.omni.yaml"),
            "projects:\n  - app/**\n  - solo/**\nplugins:\n  - source: builtin\n    name: \"@omni/javascript\"\n",
        )
        .unwrap();
        std::fs::create_dir_all(tmp.path().join("app")).unwrap();
        std::fs::create_dir_all(tmp.path().join("solo")).unwrap();
        std::fs::write(
            tmp.path().join("app/project.omni.yaml"),
            "name: app\nextends:\n  - ../solo/base.yaml\n",
        )
        .unwrap();
        let base = tmp.path().join("solo/base.yaml");
        std::fs::write(
            &base,
            "name: solo-base\nbase: true\ntasks:\n  lint:\n    exec: echo lint\n",
        )
        .unwrap();
        std::fs::write(tmp.path().join("solo/package.json"), "{}").unwrap();
        let active = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let switch = active.clone();
        let Some(inputs) =
            crate::input_view_service::test_input_evidence(tmp.path())
        else {
            return;
        };
        let runtime = Arc::new(
            PluginDiscoveryRuntime::new(
                javascript_registry(Arc::new(Infer::default())),
                config(),
            )
            .with_input_view(Arc::new(inputs))
            .with_max_restarts_for_test(1)
            .with_finalize_checkpoint_for_test(checkpoint(move || {
                if switch.load(std::sync::atomic::Ordering::SeqCst) {
                    std::fs::write(
                        &base,
                        "name: solo-base\nbase: true\ntasks:\n  lint:\n    exec: echo changed\n",
                    )
                    .unwrap();
                }
            })),
        );
        let context = solo_context(tmp.path(), runtime);
        let error = context.load_project_configurations().await.unwrap_err();
        assert_eq!(error.kind(), crate::ContextErrorKind::InputsChanged);
        assert!(format!("{error}").contains("after 2 attempt(s)"), "{error}");

        active.store(false, std::sync::atomic::Ordering::SeqCst);
        let reloaded = context.reload().unwrap();
        let projects = reloaded.load_project_configurations().await.unwrap();
        assert!(projects.iter().any(|project| project.name == "app"));
    }

    #[tokio::test]
    async fn a_stale_cached_record_misses_and_reruns_the_handler() {
        let tmp = tempfile::tempdir().unwrap();
        let marker = solo_workspace(tmp.path());
        let cache = Arc::new(CountingCache::default());
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let handler = || {
            Arc::new(ReadMarkerThenInfer {
                inner: Infer::default(),
                calls: calls.clone(),
            })
        };
        let Some(inputs) =
            crate::input_view_service::test_input_evidence(tmp.path())
        else {
            return;
        };
        let runtime = Arc::new(
            PluginDiscoveryRuntime::new(
                cached_scoped_registry(handler()),
                config(),
            )
            .with_input_view(Arc::new(inputs))
            .with_inference(cached_runtime(tmp.path(), cache.clone())),
        );
        solo_context(tmp.path(), runtime)
            .load_project_configurations()
            .await
            .unwrap();
        let cold_misses =
            cache.publishes.load(std::sync::atomic::Ordering::SeqCst);
        assert!(cold_misses > 0, "the cold pass publishes a record");

        std::fs::write(&marker, "{\"changed\": true}").unwrap();
        let runtime = Arc::new(
            PluginDiscoveryRuntime::new(
                cached_scoped_registry(handler()),
                config(),
            )
            .with_input_view(Arc::new(
                crate::input_view_service::test_input_evidence(tmp.path())
                    .expect("containment supported"),
            ))
            .with_inference(cached_runtime(tmp.path(), cache.clone())),
        );
        solo_context(tmp.path(), runtime)
            .load_project_configurations()
            .await
            .unwrap();
        assert_eq!(
            calls.load(std::sync::atomic::Ordering::SeqCst),
            2,
            "the stale record is a miss and the handler reruns"
        );
    }

    #[tokio::test]
    async fn a_denied_plugin_read_is_a_structured_cause() {
        let tmp = tempfile::tempdir().unwrap();
        solo_workspace(tmp.path());
        let Some(runtime) = runtime_with_test_inputs(
            tmp.path(),
            javascript_registry_for_test(Arc::new(DeniedRead)),
        ) else {
            return;
        };
        let error = solo_context(tmp.path(), runtime)
            .load_project_configurations()
            .await
            .unwrap_err();
        let crate::context::ContextErrorInner::PluginDiscovery {
            causes, ..
        } = &error.0
        else {
            panic!("expected a typed plugin discovery error: {error}");
        };
        let denied = causes
            .iter()
            .find(|cause| cause.code == "input_view.denied")
            .unwrap_or_else(|| panic!("a denied cause: {causes:?}"));
        assert_eq!(
            denied.path.as_deref(),
            Some("@workspace/solo/package.json")
        );
        assert_eq!(denied.activation.as_deref(), Some("@omni/javascript"));
    }

    #[tokio::test]
    async fn disabling_a_plugin_in_the_workspace_takes_effect_on_reload() {
        let tmp = tempfile::tempdir().unwrap();
        let config_path = tmp.path().join("workspace.omni.yaml");
        std::fs::write(
            &config_path,
            "projects:\n  - solo/**\nplugins:\n  - source: builtin\n    name: \"@omni/javascript\"\n",
        )
        .unwrap();
        Tree::new()
            .file("solo/package.json", "{}")
            .write_to(tmp.path());
        let Some(runtime) = runtime_with_test_inputs(
            tmp.path(),
            javascript_registry_for_test(Arc::new(Infer::default())),
        ) else {
            return;
        };
        let context = solo_context(tmp.path(), runtime.clone());
        let projects = context.load_project_configurations().await.unwrap();
        assert!(projects.iter().any(|project| project.name == "solo"));

        std::fs::write(
            &config_path,
            "projects:\n  - solo/**\nplugins:\n  - source: builtin\n    name: \"@omni/javascript\"\n    enabled: false\n",
        )
        .unwrap();
        let reloaded = context.reload().unwrap();
        let projects = reloaded.load_project_configurations().await.unwrap();
        assert!(!projects.iter().any(|project| project.name == "solo"));
    }

    #[tokio::test]
    async fn an_apply_selection_edit_takes_effect_on_reload() {
        let tmp = tempfile::tempdir().unwrap();
        let config_path = tmp.path().join("workspace.omni.yaml");
        let workspace = |file: &str| {
            format!(
                "projects:\n  - solo/**\nplugins:\n  - source: builtin\n    name: \"@omni/javascript\"\n    modules:\n      project_discovery:\n        apply:\n          - ./configs/{file}\n"
            )
        };
        std::fs::write(&config_path, workspace("first.omni.yaml")).unwrap();
        std::fs::create_dir_all(tmp.path().join("configs")).unwrap();
        std::fs::write(
            tmp.path().join("configs/first.omni.yaml"),
            "tasks:\n  build:\n    description: first\n",
        )
        .unwrap();
        std::fs::write(
            tmp.path().join("configs/second.omni.yaml"),
            "tasks:\n  build:\n    description: second\n",
        )
        .unwrap();
        Tree::new()
            .file("solo/package.json", "{}")
            .write_to(tmp.path());
        let Some(runtime) = runtime_with_test_inputs(
            tmp.path(),
            javascript_registry_for_test(Arc::new(Infer::default())),
        ) else {
            return;
        };
        let context = solo_context(tmp.path(), runtime);
        let projects = context.load_project_configurations().await.unwrap();
        assert_eq!(
            task_description(&projects, "solo", "build").as_deref(),
            Some("first")
        );

        std::fs::write(&config_path, workspace("second.omni.yaml")).unwrap();
        let reloaded = context.reload().unwrap();
        let projects = reloaded.load_project_configurations().await.unwrap();
        assert_eq!(
            task_description(&projects, "solo", "build").as_deref(),
            Some("second"),
            "the reloaded workspace selects the edited apply file"
        );
    }

    #[tokio::test]
    async fn a_dependency_binding_edit_takes_effect_on_reload() {
        let tmp = tempfile::tempdir().unwrap();
        let config_path = tmp.path().join("workspace.omni.yaml");
        std::fs::write(
            &config_path,
            "projects:\n  - solo/**\nplugins:\n  - source: builtin\n    name: \"@omni/javascript\"\n",
        )
        .unwrap();
        Tree::new()
            .file("solo/package.json", "{}")
            .write_to(tmp.path());
        let Some(runtime) = runtime_with_test_inputs(
            tmp.path(),
            javascript_registry_for_test(Arc::new(Infer::default())),
        ) else {
            return;
        };
        let context = solo_context(tmp.path(), runtime);
        context.load_project_configurations().await.unwrap();

        std::fs::write(
            &config_path,
            "projects:\n  - solo/**\nplugins:\n  - source: builtin\n    name: \"@omni/javascript\"\n    modules:\n      project_discovery:\n        dependency_bindings:\n          javascript: \"@omni/javascript\"\n",
        )
        .unwrap();
        let reloaded = context.reload().unwrap();
        let error = reloaded.load_project_configurations().await.unwrap_err();
        assert_eq!(error.kind(), crate::ContextErrorKind::PluginBinding);
        assert!(
            format!("{error}").contains("undeclared dependency slot"),
            "the reloaded binding reached graph construction: {error}"
        );
    }

    #[test]
    fn tightening_containment_moves_the_host_identity() {
        let runtime =
            javascript_runtime(javascript_registry(Arc::new(Infer::default())));
        let load = |max_file_bytes: u64| {
            let workspace: omni_configurations::WorkspaceConfiguration =
                serde_json::from_str(&format!(
                    r#"{{"projects":[],"plugins":[],"containment":{{"limits":{{"fs":{{"read":{{"max_file_bytes":{max_file_bytes}}}}}}}}}}}"#
                ))
                .unwrap();
            workspace_load_inputs(
                &runtime,
                Some(&workspace),
                Path::new("/ws"),
                Path::new("/ws/workspace.omni.yaml"),
            )
            .unwrap()
            .config
            .identity
        };
        let loose = load(1 << 20);
        let tight = load(1024);
        assert_ne!(loose, tight, "a tighter input limit changes the identity");
    }

    /// Accepts `build` and `lint` for every root with no description.
    struct BuildAndLint;

    #[async_trait]
    impl InferProjectsHandler for BuildAndLint {
        async fn infer_projects(
            &self,
            _ctx: &InferenceContext<'_>,
            req: InferProjectsRequest,
        ) -> Result<InferProjectsResponse, ProjectDiscoveryError> {
            Ok(InferProjectsResponse {
                results: req
                    .roots
                    .iter()
                    .map(|root| InferProjectsResult {
                        root: root.root.clone(),
                        outcome: InferenceOutcome::Accepted {
                            project: Box::new(
                                serde_json::from_value(json!({
                                    "name": root.root.path().as_str(),
                                    "tasks": {
                                        "build": {"exec": {"kind": "shell", "shell": "echo build"}},
                                        "lint": {"exec": {"kind": "shell", "shell": "echo lint"}}
                                    }
                                }))
                                .expect("valid contribution"),
                            ),
                        },
                        state: StateUpdate::Keep {},
                        claims: Vec::new(),
                        notices: Vec::new(),
                    })
                    .collect(),
            })
        }
    }

    #[tokio::test]
    async fn composition_order_covers_defaults_apply_and_authored_operations() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("configs")).unwrap();
        std::fs::write(
            tmp.path().join("configs/js.omni.yaml"),
            "tasks:\n  build:\n    description: applied\n    dependencies:\n      append:\n        - lint\n",
        )
        .unwrap();
        std::fs::write(
            tmp.path().join("workspace.omni.yaml"),
            "projects:\n  - app/**\n  - solo/**\nplugins:\n  - source: builtin\n    name: \"@omni/javascript\"\n    modules:\n      project_discovery:\n        defaults:\n          tasks:\n            cache:\n              enabled: true\n        apply:\n          - ./configs/js.omni.yaml\n",
        )
        .unwrap();
        Tree::new()
            .file("solo/package.json", "{}")
            .write_to(tmp.path());
        std::fs::create_dir_all(tmp.path().join("app")).unwrap();
        std::fs::write(tmp.path().join("app/package.json"), "{}").unwrap();
        std::fs::write(
            tmp.path().join("app/project.omni.yaml"),
            "name: app\ntasks:\n  \"@omni/javascript::build\":\n    description: explicit\n    dependencies:\n      replace: []\n    cache:\n      enabled: false\n",
        )
        .unwrap();
        let Some(runtime) = runtime_with_test_inputs(
            tmp.path(),
            javascript_registry_for_test(Arc::new(BuildAndLint)),
        ) else {
            return;
        };
        let context = solo_context(tmp.path(), runtime);
        let projects = context.load_project_configurations().await.unwrap();
        let finalized = context.finalized_projects_for_parity().await.unwrap();
        let cache_enabled = |project: &str| {
            let finalized = finalized
                .iter()
                .find(|candidate| candidate.config.name == project)
                .expect("finalized project");
            let value = serde_json::to_value(&finalized.task_cache).unwrap();
            value
                .as_object()
                .unwrap()
                .iter()
                .find(|(key, _)| key.ends_with("::build"))
                .map(|(_, cache)| cache["enabled"].clone())
                .expect("build cache")
        };

        let solo = task_json(&projects, "solo", "build").expect("solo build");
        assert_eq!(solo["description"], "applied", "apply overrides inferred");
        assert_eq!(
            solo["dependencies"]["append"],
            json!(["@omni/javascript::lint"]),
            "the apply append survives composition"
        );
        assert_eq!(
            cache_enabled("solo"),
            json!(true),
            "the defaults baseline reaches the task"
        );

        let app = task_json(&projects, "app", "build").expect("app build");
        assert_eq!(app["description"], "explicit", "explicit overrides apply");
        assert_eq!(
            app["dependencies"]["replace"],
            json!([]),
            "the explicit replace survives and drops the apply append"
        );
        assert_eq!(
            cache_enabled("app"),
            json!(false),
            "the explicit cache layer overrides the defaults baseline"
        );
    }

    #[tokio::test]
    async fn reload_observes_an_edited_id_alias_and_options() {
        let tmp = tempfile::tempdir().unwrap();
        let config_path = tmp.path().join("workspace.omni.yaml");
        std::fs::write(
            &config_path,
            "projects:\n  - solo/**\nplugins:\n  - source: builtin\n    name: \"@omni/javascript\"\n    id: frontend\n    modules:\n      project_discovery:\n        options:\n          mode: strict\n",
        )
        .unwrap();
        Tree::new()
            .file("solo/package.json", "{}")
            .write_to(tmp.path());
        let Some(runtime) = runtime_with_test_inputs(
            tmp.path(),
            javascript_registry_for_test(Arc::new(Infer::default())),
        ) else {
            return;
        };
        let context = solo_context(tmp.path(), runtime.clone());
        context.load_project_configurations().await.unwrap();
        assert_eq!(
            runtime.configured_for_test(),
            vec![(
                "frontend".to_owned(),
                BTreeMap::from([("mode".to_owned(), json!("strict"))])
            )]
        );

        std::fs::write(
            &config_path,
            "projects:\n  - solo/**\nplugins:\n  - source: builtin\n    name: \"@omni/javascript\"\n    id: web\n    modules:\n      project_discovery:\n        options:\n          mode: lax\n",
        )
        .unwrap();
        let reloaded = context.reload().unwrap();
        reloaded.load_project_configurations().await.unwrap();
        assert_eq!(
            runtime.configured_for_test(),
            vec![(
                "web".to_owned(),
                BTreeMap::from([("mode".to_owned(), json!("lax"))])
            )],
            "the reload applies the edited alias and options"
        );
    }

    #[tokio::test]
    async fn containment_limits_reach_the_input_view() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(
            tmp.path().join("workspace.omni.yaml"),
            "projects:\n  - solo/**\nplugins:\n  - source: builtin\n    name: \"@omni/javascript\"\ncontainment:\n  limits:\n    fs:\n      read:\n        max_file_bytes: 1\n",
        )
        .unwrap();
        Tree::new()
            .file("solo/package.json", "{}")
            .write_to(tmp.path());
        let Some(runtime) = runtime_with_test_inputs(
            tmp.path(),
            javascript_registry_for_test(Arc::new(Infer::default())),
        ) else {
            return;
        };
        let error = solo_context(tmp.path(), runtime)
            .load_project_configurations()
            .await
            .unwrap_err();
        assert!(
            input_view_code(&error),
            "the configured one-byte file limit rejects the marker: {error}"
        );
    }

    #[tokio::test]
    async fn a_pinned_input_limit_overrides_the_containment_limits() {
        let tmp = tempfile::tempdir().unwrap();
        solo_workspace(tmp.path());
        let Some(inputs) =
            crate::input_view_service::test_input_evidence(tmp.path())
        else {
            return;
        };
        let runtime = Arc::new(
            PluginDiscoveryRuntime::new(
                javascript_registry(Arc::new(Infer::default())),
                config(),
            )
            .with_input_view(Arc::new(inputs))
            .with_input_limits(InputLimits {
                max_file_bytes: 1,
                ..InputLimits::default()
            }),
        );
        let error = solo_context(tmp.path(), runtime)
            .load_project_configurations()
            .await
            .unwrap_err();
        assert!(input_view_code(&error), "{error}");
    }

    #[test]
    fn identity_is_deterministic_and_limit_sensitive() {
        let runtime =
            javascript_runtime(javascript_registry(Arc::new(Infer::default())));
        let identity = |max_file_bytes: u64| {
            let workspace: omni_configurations::WorkspaceConfiguration =
                serde_json::from_str(&format!(
                    r#"{{"projects":[],"plugins":[],"containment":{{"limits":{{"fs":{{"read":{{"max_file_bytes":{max_file_bytes}}}}}}}}}}}"#
                ))
                .unwrap();
            workspace_load_inputs(
                &runtime,
                Some(&workspace),
                Path::new("/ws"),
                Path::new("/ws/workspace.omni.yaml"),
            )
            .unwrap()
            .config
            .identity
        };
        let first = identity(1024);
        assert_eq!(first, identity(1024), "equal inputs hash equal");
        assert_ne!(
            first,
            identity(2048),
            "a changed limit changes the identity"
        );
        assert!(
            first.input_limits.starts_with(
                "max_path_bytes=4096;max_path_depth=64;max_file_bytes=1024;"
            ),
            "explicit field encoding: {}",
            first.input_limits
        );
        assert!(
            first
                .permission_profile
                .as_deref()
                .is_some_and(|profile| profile.starts_with("containment={")),
            "explicit permission profile encoding"
        );
    }

    #[tokio::test]
    async fn pass_time_change_recovers_with_one_restart() {
        let tmp = tempfile::tempdir().unwrap();
        let marker = solo_workspace(tmp.path());
        let handler = Arc::new(CountingMutate {
            marker,
            mutate_calls: 1,
            calls: std::sync::atomic::AtomicUsize::new(0),
        });
        let Some(inputs) =
            crate::input_view_service::test_input_evidence(tmp.path())
        else {
            return;
        };
        let runtime = Arc::new(
            PluginDiscoveryRuntime::new(
                javascript_registry(handler.clone()),
                config(),
            )
            .with_input_view(Arc::new(inputs))
            .with_max_restarts_for_test(1),
        );
        let context = solo_context(tmp.path(), runtime.clone());
        let projects = context.load_project_configurations().await.unwrap();
        assert!(projects.iter().any(|project| project.name == "solo"));
        assert_eq!(
            handler.calls.load(std::sync::atomic::Ordering::SeqCst),
            2,
            "the mutated attempt is retried once"
        );
        assert_eq!(runtime.budget().lock().unwrap().attempts(), 2);
    }

    #[tokio::test]
    async fn restarts_exhaust_when_every_attempt_mutates() {
        let tmp = tempfile::tempdir().unwrap();
        let marker = solo_workspace(tmp.path());
        let handler = Arc::new(CountingMutate {
            marker,
            mutate_calls: usize::MAX,
            calls: std::sync::atomic::AtomicUsize::new(0),
        });
        let Some(inputs) =
            crate::input_view_service::test_input_evidence(tmp.path())
        else {
            return;
        };
        let runtime = Arc::new(
            PluginDiscoveryRuntime::new(
                javascript_registry(handler.clone()),
                config(),
            )
            .with_input_view(Arc::new(inputs))
            .with_max_restarts_for_test(2),
        );
        let context = solo_context(tmp.path(), runtime);
        let error = context.load_project_configurations().await.unwrap_err();
        assert_eq!(error.kind(), crate::ContextErrorKind::InputsChanged);
        assert!(format!("{error}").contains("after 3 attempt(s)"), "{error}");
        assert_eq!(handler.calls.load(std::sync::atomic::Ordering::SeqCst), 3);
    }

    #[tokio::test]
    async fn zero_restarts_reject_a_change_on_the_first_attempt() {
        let tmp = tempfile::tempdir().unwrap();
        let marker = solo_workspace(tmp.path());
        let handler = Arc::new(CountingMutate {
            marker,
            mutate_calls: 1,
            calls: std::sync::atomic::AtomicUsize::new(0),
        });
        let Some(inputs) =
            crate::input_view_service::test_input_evidence(tmp.path())
        else {
            return;
        };
        let runtime = Arc::new(
            PluginDiscoveryRuntime::new(
                javascript_registry(handler.clone()),
                config(),
            )
            .with_input_view(Arc::new(inputs)),
        );
        let context = solo_context(tmp.path(), runtime);
        let error = context.load_project_configurations().await.unwrap_err();
        assert_eq!(error.kind(), crate::ContextErrorKind::InputsChanged);
        assert!(format!("{error}").contains("after 1 attempt(s)"), "{error}");
        assert_eq!(handler.calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn marker_missing_before_observation_is_not_retried_then_reload_recovers()
     {
        let tmp = tempfile::tempdir().unwrap();
        let marker = solo_workspace(tmp.path());
        let Some(inputs) =
            crate::input_view_service::test_input_evidence(tmp.path())
        else {
            return;
        };
        let removed = std::sync::atomic::AtomicBool::new(false);
        let runtime = Arc::new(
            PluginDiscoveryRuntime::new(
                javascript_registry(Arc::new(Infer::default())),
                config(),
            )
            .with_input_view(Arc::new(inputs))
            .with_max_restarts_for_test(1)
            .with_attempt_checkpoint_for_test(Arc::new(
                move |_| {
                    if !removed.swap(true, std::sync::atomic::Ordering::SeqCst)
                    {
                        std::fs::remove_file(&marker).unwrap();
                    }
                },
            )),
        );
        let context = solo_context(tmp.path(), runtime);
        let error = context.load_project_configurations().await.unwrap_err();
        assert_eq!(error.kind(), crate::ContextErrorKind::InputsChanged);

        std::fs::write(tmp.path().join("solo/package.json"), "{}").unwrap();
        context
            .reload()
            .unwrap()
            .load_project_configurations()
            .await
            .expect("reload recovers once the marker is back");
    }

    #[tokio::test]
    async fn input_view_code_survives_marker_observation() {
        let tmp = tempfile::tempdir().unwrap();
        let marker = solo_workspace(tmp.path());
        let Some(inputs) =
            crate::input_view_service::test_input_evidence(tmp.path())
        else {
            return;
        };
        let runtime = Arc::new(
            PluginDiscoveryRuntime::new(
                javascript_registry(Arc::new(Infer::default())),
                config(),
            )
            .with_input_view(Arc::new(inputs))
            .with_attempt_checkpoint_for_test(Arc::new(
                move |_| {
                    std::fs::remove_file(&marker).unwrap();
                    std::fs::create_dir_all(&marker).unwrap();
                },
            )),
        );
        let context = solo_context(tmp.path(), runtime);
        let error = context.load_project_configurations().await.unwrap_err();
        assert!(input_view_code(&error), "{error}");
    }

    fn input_view_code(error: &ContextError) -> bool {
        omni_diagnostic::find_in_error(error).is_some_and(|diagnostic| {
            diagnostic.code().starts_with("input_view.")
        })
    }

    fn override_runtime(
        root: &Path,
        map: RootCompositionMap,
    ) -> Option<Arc<PluginDiscoveryRuntime>> {
        let inputs = crate::input_view_service::test_input_evidence(root)?;
        Some(Arc::new(
            PluginDiscoveryRuntime::new(
                javascript_registry(Arc::new(Infer::default())),
                config(),
            )
            .with_input_view(Arc::new(inputs))
            .with_composition_override_for_test(map),
        ))
    }

    fn two_roots(root: &Path) {
        solo_workspace(root);
        std::fs::create_dir_all(root.join("solo/child")).unwrap();
        std::fs::write(root.join("solo/child/package.json"), "{}").unwrap();
    }

    fn composition(enabled: bool) -> RootComposition {
        RootComposition {
            defaults: BTreeMap::from([(
                "@omni/javascript".to_owned(),
                ActivationDefaults {
                    enabled: Some(enabled),
                    files: None,
                    env: None,
                },
            )]),
            applied: BTreeMap::new(),
        }
    }

    #[tokio::test]
    async fn injected_per_root_compositions_stay_with_their_root() {
        let tmp = tempfile::tempdir().unwrap();
        two_roots(tmp.path());
        let solo =
            omni_plugin::ProjectRootId::try_from("solo".to_owned()).unwrap();
        let child =
            omni_plugin::ProjectRootId::try_from("solo/child".to_owned())
                .unwrap();
        let map = RootCompositionMap::from([
            (solo.clone(), composition(true)),
            (child.clone(), composition(false)),
        ]);
        let Some(runtime) = override_runtime(tmp.path(), map.clone()) else {
            return;
        };
        let projects = solo_context(tmp.path(), runtime.clone())
            .load_project_configurations()
            .await
            .unwrap();
        let probed = runtime.compositions_for_test().expect("probed");
        assert_eq!(
            probed.keys().collect::<Vec<_>>(),
            map.keys().collect::<Vec<_>>(),
            "the pass used exactly the injected roots"
        );
        assert_eq!(
            probed[&solo].defaults, map[&solo].defaults,
            "solo keeps its own defaults"
        );
        assert_eq!(
            probed[&child].defaults, map[&child].defaults,
            "child keeps its own defaults"
        );
        assert!(
            probed[&child].applied.is_empty() && map[&child].applied.is_empty(),
            "child keeps its own (empty) apply layers"
        );
        assert!(projects.iter().any(|project| project.name == "solo"));
        assert!(projects.iter().any(|project| project.name == "solo/child"));
    }

    #[tokio::test]
    async fn unmatched_workspace_entry_warns_once_and_the_load_succeeds() {
        let tmp = tempfile::tempdir().unwrap();
        solo_workspace(tmp.path());
        std::fs::write(
            tmp.path().join("workspace.omni.yaml"),
            "projects:\n  - solo/**\nplugins:\n  - source: builtin\n    name: \"@omni/javascript\"\n  - source: builtin\n    name: \"@omni/missing\"\n",
        )
        .unwrap();
        let Some(runtime) = runtime_with_test_inputs(
            tmp.path(),
            javascript_registry_for_test(Arc::new(Infer::default())),
        ) else {
            return;
        };
        let loaded = solo_context(tmp.path(), runtime)
            .into_loaded()
            .await
            .expect("an unmatched entry does not fail the load");
        let diagnostics = loaded.discovery_diagnostics().expect("runtime");
        let unmatched: Vec<_> = diagnostics
            .items
            .iter()
            .filter(|item| item.code == "workspace.plugin_unmatched")
            .collect();
        assert_eq!(unmatched.len(), 1, "one warning: {diagnostics:?}");
        assert!(unmatched[0].message.contains("@omni/missing"));
        assert_eq!(unmatched[0].severity, omni_plugin::NoticeSeverity::Warning);
    }

    #[tokio::test]
    async fn zero_plugin_pass_records_no_attempt_or_probe() {
        let tmp = tempfile::tempdir().unwrap();
        solo_workspace(tmp.path());
        let attempts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = attempts.clone();
        let runtime = Arc::new(
            runtime_with(HostRegistry::new())
                .with_input_root_for_test(
                    std::fs::canonicalize(tmp.path()).unwrap(),
                )
                .with_attempt_checkpoint_for_test(Arc::new(move |_| {
                    counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                })),
        );
        solo_context(tmp.path(), runtime.clone())
            .load_project_configurations()
            .await
            .unwrap();
        assert_eq!(
            attempts.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "no attempt, so no view was opened and no pass ran"
        );
        assert!(runtime.probes_for_test().is_empty());
    }

    #[tokio::test]
    async fn root_without_a_composition_entry_gets_no_layers() {
        let tmp = tempfile::tempdir().unwrap();
        two_roots(tmp.path());
        let solo =
            omni_plugin::ProjectRootId::try_from("solo".to_owned()).unwrap();
        let map = RootCompositionMap::from([(solo.clone(), composition(true))]);
        let Some(runtime) = override_runtime(tmp.path(), map.clone()) else {
            return;
        };
        let projects = solo_context(tmp.path(), runtime.clone())
            .load_project_configurations()
            .await
            .unwrap();
        let probed = runtime.compositions_for_test().expect("probed");
        assert_eq!(
            probed.keys().collect::<Vec<_>>(),
            map.keys().collect::<Vec<_>>(),
            "the pass used exactly the injected roots"
        );
        assert_eq!(
            probed[&solo].defaults, map[&solo].defaults,
            "solo keeps its own defaults"
        );
        assert!(projects.iter().any(|project| project.name == "solo"));
        assert!(
            projects.iter().all(|project| project.name != "solo/child"),
            "the child has no entry, so it composes with nothing"
        );
    }

    /// Cancels the command at the commit checkpoint. The checkpoint first
    /// asserts that the accepted pass still holds provisional bytes, so the
    /// cancel really lands after a record was staged. The runtime's budget is
    /// filled into `slot` once the runtime exists.
    fn cancel_at_commit_checkpoint(
        cancellation: &DiscoveryCancellation,
        slot: Arc<Mutex<Option<Arc<Mutex<BudgetLedger>>>>>,
    ) -> Arc<dyn Fn() + Send + Sync> {
        let trigger = cancellation.clone();
        Arc::new(move || {
            let budget = slot.lock().unwrap().clone().expect("budget slot");
            assert!(
                budget.lock().unwrap().retained_bytes() > 0,
                "a record is staged before the cancel"
            );
            trigger.cancel();
        })
    }

    #[tokio::test]
    async fn cancellation_after_prepare_before_commit_publishes_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        solo_workspace(tmp.path());
        let Some(inputs) =
            crate::input_view_service::test_input_evidence(tmp.path())
        else {
            return;
        };
        let cancellation = DiscoveryCancellation::default();
        let cache = Arc::new(CountingCache::default());
        let slot = Arc::new(Mutex::new(None));
        let runtime = Arc::new(
            PluginDiscoveryRuntime::new(
                cached_javascript_registry(Arc::new(Infer::default())),
                config(),
            )
            .with_input_view(Arc::new(inputs))
            .with_cancellation(cancellation.clone())
            .with_commit_checkpoint_for_test(cancel_at_commit_checkpoint(
                &cancellation,
                slot.clone(),
            ))
            .with_inference(cached_runtime(tmp.path(), cache.clone())),
        );
        *slot.lock().unwrap() = Some(runtime.budget());
        let retained_before = runtime.budget().lock().unwrap().retained_bytes();
        let Err(error) = solo_context(tmp.path(), runtime.clone())
            .into_loaded()
            .await
        else {
            panic!("a cancel before the commit cancels the load");
        };
        assert_eq!(
            error.kind(),
            crate::ContextErrorKind::PluginDiscoveryCancelled
        );
        assert_eq!(
            runtime.budget().lock().unwrap().retained_bytes(),
            retained_before,
            "a cancelled pass releases its staged bytes"
        );
        assert_eq!(
            cache.publishes.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "a cancelled commit publishes nothing"
        );
    }

    #[tokio::test]
    async fn cancellation_before_commit_on_the_config_list_path_publishes_nothing()
     {
        let tmp = tempfile::tempdir().unwrap();
        solo_workspace(tmp.path());
        let Some(inputs) =
            crate::input_view_service::test_input_evidence(tmp.path())
        else {
            return;
        };
        let cancellation = DiscoveryCancellation::default();
        let cache = Arc::new(CountingCache::default());
        let slot = Arc::new(Mutex::new(None));
        let runtime = Arc::new(
            PluginDiscoveryRuntime::new(
                cached_javascript_registry(Arc::new(Infer::default())),
                config(),
            )
            .with_input_view(Arc::new(inputs))
            .with_cancellation(cancellation.clone())
            .with_commit_checkpoint_for_test(cancel_at_commit_checkpoint(
                &cancellation,
                slot.clone(),
            ))
            .with_inference(cached_runtime(tmp.path(), cache.clone())),
        );
        *slot.lock().unwrap() = Some(runtime.budget());
        let error = solo_context(tmp.path(), runtime)
            .load_project_config_entries()
            .await
            .expect_err("a cancel before the commit cancels the load");
        assert_eq!(
            error.kind(),
            crate::ContextErrorKind::PluginDiscoveryCancelled
        );
        assert_eq!(
            cache.publishes.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "a cancelled commit publishes nothing"
        );
    }

    #[tokio::test]
    async fn cancellation_mid_chunked_marker_read_publishes_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let marker = solo_workspace(tmp.path());
        let mut large = "{}".to_owned();
        large.push_str(&" ".repeat(200 * 1024));
        std::fs::write(&marker, large).unwrap();
        if crate::input_view_service::test_input_evidence(tmp.path()).is_none()
        {
            return;
        }
        let cancellation = DiscoveryCancellation::default();
        let trigger = cancellation.clone();
        let fired = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let fired_in_hook = fired.clone();
        let cache = Arc::new(CountingCache::default());
        let runtime = Arc::new(
            PluginDiscoveryRuntime::new(
                javascript_registry(Arc::new(Infer::default())),
                config(),
            )
            .with_input_root_for_test(tmp.path().to_path_buf())
            .with_chunk_hook_for_test(
                "solo/package.json",
                Arc::new(move || {
                    fired_in_hook
                        .store(true, std::sync::atomic::Ordering::SeqCst);
                    trigger.cancel();
                }),
            )
            .with_cancellation(cancellation)
            .with_inference(cached_runtime(tmp.path(), cache.clone())),
        );
        let result = solo_context(tmp.path(), runtime)
            .load_project_configurations()
            .await;
        let Err(error) = result else {
            panic!(
                "the load must be cancelled; chunk hook fired: {}",
                fired.load(std::sync::atomic::Ordering::SeqCst)
            );
        };
        assert!(
            fired.load(std::sync::atomic::Ordering::SeqCst),
            "the chunk hook never fired, so the cancel path was not exercised; load error: {error:?}"
        );
        assert_eq!(
            error.kind(),
            crate::ContextErrorKind::PluginDiscoveryCancelled,
            "load error: {error:?} ({error})"
        );
        assert_eq!(
            cache.publishes.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "a cancelled pass publishes nothing"
        );
    }

    #[tokio::test]
    async fn command_ledger_and_input_budget_are_shared_across_passes() {
        let tmp = tempfile::tempdir().unwrap();
        let marker = solo_workspace(tmp.path());
        let handler = Arc::new(Infer::default());
        let Some(runtime) =
            runtime_with_test_inputs(tmp.path(), javascript_registry(handler))
        else {
            return;
        };
        let roots = solo_roots(&marker);
        let bootstrap = runtime.begin_load();
        runtime
            .inferred_projects(
                tmp.path(),
                &roots,
                &bootstrap,
                &BTreeMap::new(),
                &workspace_load_inputs(
                    &runtime,
                    Some(&named_javascript_workspace()),
                    Path::new("."),
                    Path::new("."),
                )
                .unwrap(),
                None,
                None,
            )
            .await
            .unwrap()
            .commit()
            .await
            .unwrap();
        let first_ops = runtime.input_budget().unwrap().usage().operations;
        let first_attempts = runtime.budget().lock().unwrap().attempts();
        runtime
            .inferred_projects(
                tmp.path(),
                &roots,
                &bootstrap,
                &BTreeMap::new(),
                &workspace_load_inputs(
                    &runtime,
                    Some(&named_javascript_workspace()),
                    Path::new("."),
                    Path::new("."),
                )
                .unwrap(),
                None,
                None,
            )
            .await
            .unwrap()
            .commit()
            .await
            .unwrap();
        assert_eq!(first_attempts, 1);
        assert_eq!(runtime.budget().lock().unwrap().attempts(), 2);
        assert!(runtime.input_budget().unwrap().usage().operations > first_ops);
    }

    #[tokio::test]
    async fn cancellation_before_the_pass_publishes_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        solo_workspace(tmp.path());
        let Some(inputs) =
            crate::input_view_service::test_input_evidence(tmp.path())
        else {
            return;
        };
        let cancellation = DiscoveryCancellation::new();
        cancellation.cancel();
        let runtime = Arc::new(
            PluginDiscoveryRuntime::new(
                javascript_registry(Arc::new(Infer::default())),
                config(),
            )
            .with_input_view(Arc::new(inputs))
            .with_cancellation(cancellation),
        );
        let context = solo_context(tmp.path(), runtime);
        let error = context.load_project_configurations().await.unwrap_err();
        assert_eq!(
            error.kind(),
            crate::ContextErrorKind::PluginDiscoveryCancelled
        );
    }

    #[tokio::test]
    async fn cancellation_during_inference_rejects_the_pass() {
        let tmp = tempfile::tempdir().unwrap();
        solo_workspace(tmp.path());
        let cancellation = DiscoveryCancellation::default();
        let Some(inputs) =
            crate::input_view_service::test_input_evidence(tmp.path())
        else {
            return;
        };
        let runtime = Arc::new(
            PluginDiscoveryRuntime::new(
                javascript_registry(Arc::new(CancelOnInfer {
                    cancellation: cancellation.clone(),
                })),
                config(),
            )
            .with_input_view(Arc::new(inputs))
            .with_cancellation(cancellation),
        );
        let context = solo_context(tmp.path(), runtime);
        let error = context.load_project_configurations().await.unwrap_err();
        assert_eq!(
            error.kind(),
            crate::ContextErrorKind::PluginDiscoveryCancelled
        );
    }

    #[derive(Default)]
    struct CountingCache {
        inner: omni_cache::inference::MemoryInferenceCache,
        lookups: std::sync::atomic::AtomicUsize,
        hits: std::sync::atomic::AtomicUsize,
        publishes: std::sync::atomic::AtomicUsize,
        fail_publish: std::sync::atomic::AtomicBool,
        cancel_on_publish:
            std::sync::Mutex<Option<omni_input_view::Cancellation>>,
    }

    #[async_trait]
    impl omni_cache::inference::InferenceCache for CountingCache {
        async fn lookup(
            &self,
            request: omni_cache::inference::LookupRequest<'_>,
        ) -> Result<
            Vec<omni_cache::inference::CacheCandidate>,
            omni_cache::inference::CacheIoError,
        > {
            self.lookups
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let candidates = self.inner.lookup(request).await?;
            if !candidates.is_empty() {
                self.hits.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
            Ok(candidates)
        }

        async fn publish(
            &self,
            request: omni_cache::inference::PublishRequest<'_>,
        ) -> Result<(), omni_cache::inference::CacheIoError> {
            self.publishes
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if let Some(cancel) =
                self.cancel_on_publish.lock().unwrap().as_ref()
            {
                cancel.cancel();
            }
            if self.fail_publish.load(std::sync::atomic::Ordering::SeqCst) {
                return Err(
                    omni_cache::inference::CacheIoError::InvalidRequest(
                        "publish refused by the test cache".into(),
                    ),
                );
            }
            self.inner.publish(request).await
        }

        async fn prune(
            &self,
            scope: Option<&omni_cache::inference::CacheScope>,
        ) -> Result<
            omni_cache::inference::PruneReport,
            omni_cache::inference::CacheIoError,
        > {
            self.inner.prune(scope).await
        }

        async fn touch(
            &self,
            scope: &omni_cache::inference::CacheScope,
        ) -> Result<(), omni_cache::inference::CacheIoError> {
            self.inner.touch(scope).await
        }
    }

    /// Cancels the command on the first validation of a cache hit, then
    /// delegates, so the cancellation is observed inside validation.
    struct CancelOnValidation {
        inner: Arc<dyn omni_plugin_host::InferenceInputs>,
        cancellation: DiscoveryCancellation,
        fired: std::sync::atomic::AtomicBool,
    }

    #[async_trait]
    impl omni_plugin_host::InferenceInputs for CancelOnValidation {
        fn begin_invocation(
            &self,
            activation: &str,
            hook: omni_plugin_host::CachedHook,
            root: Option<&omni_plugin::ProjectRootId>,
        ) {
            self.inner.begin_invocation(activation, hook, root);
        }

        fn begin_batch(
            &self,
            activation: &str,
            hook: omni_plugin_host::CachedHook,
            roots: &[omni_plugin::ProjectRootId],
        ) {
            self.inner.begin_batch(activation, hook, roots);
        }

        fn evidence_for(
            &self,
            activation: &str,
            hook: omni_plugin_host::CachedHook,
            root: Option<&omni_plugin::ProjectRootId>,
        ) -> omni_plugin_host::EvidenceRecord {
            self.inner.evidence_for(activation, hook, root)
        }

        fn is_available(&self) -> bool {
            self.inner.is_available()
        }

        async fn validate_evidence(
            &self,
            activation: &str,
            hook: omni_plugin_host::CachedHook,
            root: Option<&omni_plugin::ProjectRootId>,
            evidence: &omni_plugin_host::EvidenceRecord,
        ) -> Result<
            omni_plugin_host::EvidenceValidation,
            omni_plugin_host::InputValidationError,
        > {
            if !self.fired.swap(true, std::sync::atomic::Ordering::SeqCst) {
                self.cancellation.cancel();
            }
            self.inner
                .validate_evidence(activation, hook, root, evidence)
                .await
        }

        async fn track_validated(
            &self,
            activation: &str,
            hook: omni_plugin_host::CachedHook,
            root: Option<&omni_plugin::ProjectRootId>,
            evidence: &omni_plugin_host::EvidenceRecord,
        ) -> Result<(), omni_plugin_host::InputValidationError> {
            self.inner
                .track_validated(activation, hook, root, evidence)
                .await
        }
    }

    fn cached_runtime(
        root: &Path,
        cache: Arc<CountingCache>,
    ) -> InferenceRuntime {
        InferenceRuntime {
            cache,
            inputs: Arc::new(omni_plugin_host::UnavailableInferenceInputs),
            scope: omni_cache::inference::CacheScope::from_canonical_root(
                &std::fs::canonicalize(root).unwrap(),
            ),
            max_candidates: 4,
            max_body_bytes: 1 << 20,
            max_total_bytes: 4 << 20,
            max_command_lookup_bytes: 64 << 20,
            max_provisional_records: 8,
            max_provisional_bytes: 1 << 20,
        }
    }

    fn accepted_project(
        root: &omni_plugin::ProjectRootId,
        shell: &str,
    ) -> InferProjectsResult {
        InferProjectsResult {
            root: root.clone(),
            outcome: InferenceOutcome::Accepted {
                project: Box::new(
                    serde_json::from_value(json!({
                        "name": root.path().as_str(),
                        "tasks": {
                            "build": {
                                "exec": {"kind": "shell", "shell": shell}
                            }
                        }
                    }))
                    .expect("valid contribution"),
                ),
            },
            state: StateUpdate::Keep {},
            claims: Vec::new(),
            notices: Vec::new(),
        }
    }

    /// Attempt `n` (0-based) rewrites the marker once and records a notice,
    /// claim and state under its own attempt name.
    struct Evolving {
        marker: std::path::PathBuf,
        calls: std::sync::atomic::AtomicUsize,
    }

    #[async_trait]
    impl InferProjectsHandler for Evolving {
        async fn infer_projects(
            &self,
            _ctx: &InferenceContext<'_>,
            req: InferProjectsRequest,
        ) -> Result<InferProjectsResponse, ProjectDiscoveryError> {
            let call =
                self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if call == 0 {
                std::fs::write(&self.marker, "call-1").unwrap();
            }
            let content = std::fs::read_to_string(&self.marker).unwrap();
            let name = format!("attempt-{call}");
            let state = if call == 0 { "e30=" } else { "Y2FsbC0x" };
            Ok(InferProjectsResponse {
                results: req
                    .roots
                    .iter()
                    .map(|root| {
                        let mut result = accepted_project(
                            &root.root,
                            &format!("echo {content}"),
                        );
                        result.state = serde_json::from_value(json!({
                            "replace": {"version": 1, "bytes": state}
                        }))
                        .unwrap_or_default();
                        result.claims = vec![
                            serde_json::from_value(json!({
                                "type": "package-identity",
                                "package_system": "npm",
                                "name": name,
                                "project_root": "solo",
                            }))
                            .expect("valid claim"),
                        ];
                        result.notices = vec![
                            serde_json::from_value(json!({
                                "code": "discovery_test",
                                "severity": "info",
                                "message": name,
                            }))
                            .expect("valid notice"),
                        ];
                        result
                    })
                    .collect(),
            })
        }
    }

    struct WorkspaceEdit {
        path: std::path::PathBuf,
        content: String,
        done: std::sync::atomic::AtomicBool,
    }

    #[async_trait]
    impl InferProjectsHandler for WorkspaceEdit {
        async fn infer_projects(
            &self,
            _ctx: &InferenceContext<'_>,
            req: InferProjectsRequest,
        ) -> Result<InferProjectsResponse, ProjectDiscoveryError> {
            if !self.done.swap(true, std::sync::atomic::Ordering::SeqCst) {
                std::fs::write(&self.path, &self.content).unwrap();
            }
            Ok(InferProjectsResponse {
                results: req
                    .roots
                    .iter()
                    .map(|root| accepted_project(&root.root, "echo hi"))
                    .collect(),
            })
        }
    }

    #[tokio::test]
    async fn restart_applies_the_new_bytes_with_one_notice_and_fresh_state() {
        let tmp = tempfile::tempdir().unwrap();
        let marker = solo_workspace(tmp.path());
        let Some(inputs) =
            crate::input_view_service::test_input_evidence(tmp.path())
        else {
            return;
        };
        let runtime = Arc::new(
            PluginDiscoveryRuntime::new(
                evolving_registry(Arc::new(Evolving {
                    marker,
                    calls: std::sync::atomic::AtomicUsize::new(0),
                })),
                config(),
            )
            .with_input_view(Arc::new(inputs))
            .with_max_restarts_for_test(1),
        );
        let loaded = solo_context(tmp.path(), runtime.clone())
            .into_loaded()
            .await
            .unwrap();
        let solo = loaded
            .projects()
            .iter()
            .find(|project| project.name == "solo")
            .expect("solo project");
        assert!(
            format!("{:?}", solo.tasks).contains("echo call-1"),
            "the final attempt composes the new bytes: {:?}",
            solo.tasks
        );

        let retained = loaded.retained_discovery().expect("plugin runtime");
        assert_eq!(retained.claims.len(), 1, "exactly one claim survives");
        assert!(format!("{:?}", retained.claims[0]).contains("attempt-1"));
        let diagnostics = loaded.discovery_diagnostics().expect("runtime");
        assert_eq!(diagnostics.items.len(), 1, "exactly one notice survives");
        assert_eq!(diagnostics.items[0].message, "attempt-1");
        assert_eq!(diagnostics.items[0].count, 1);

        let probes = runtime.probes_for_test();
        assert_eq!(probes.len(), 2, "one probe per attempt");
        let last = &probes[1].committed;
        assert!(!format!("{last:?}").contains("attempt-0"), "fresh state");
        let states: Vec<_> = last
            .state
            .roots
            .values()
            .flat_map(|roots| roots.values())
            .collect();
        assert!(!states.is_empty());
        assert!(states.iter().all(|state| state.bytes == b"call-1"));

        assert!(probes[0].input_operations > 0, "attempt 1 charged reads");
        assert!(
            probes[1].input_operations > probes[0].input_operations,
            "attempt 2 adds its reads to the command budget"
        );
        assert!(probes[0].host_units > 0, "attempt 1 charged host work");
        assert!(
            probes[1].host_units > probes[0].host_units,
            "attempt 2 adds its work to the shared host ledger"
        );
    }

    #[tokio::test]
    async fn restart_attempt_two_has_only_the_remaining_host_work() {
        async fn spend(
            host_units: u64,
        ) -> Option<(Result<(), ContextError>, Arc<PluginDiscoveryRuntime>)>
        {
            let tmp = tempfile::tempdir().unwrap();
            let marker = solo_workspace(tmp.path());
            let inputs =
                crate::input_view_service::test_input_evidence(tmp.path())?;
            let mut limited = config();
            limited.budgets.host_units = host_units;
            let runtime = Arc::new(
                PluginDiscoveryRuntime::new(
                    evolving_registry(Arc::new(Evolving {
                        marker,
                        calls: std::sync::atomic::AtomicUsize::new(0),
                    })),
                    limited,
                )
                .with_input_view(Arc::new(inputs))
                .with_max_restarts_for_test(1),
            );
            let context = solo_context(tmp.path(), runtime.clone());
            let result = context.load_project_configurations().await;
            Some((result.map(|_| ()), runtime))
        }
        let Some((unlimited, runtime)) = spend(u64::MAX / 4).await else {
            return;
        };
        unlimited.unwrap();
        let probes = runtime.probes_for_test();
        let first = probes[0].host_units;
        let second = probes[1].host_units - first;
        assert!(second > 0);

        // Attempt 1 fits; attempt 2 needs more than the remainder.
        let budget = first + second / 2;
        let Some((limited, runtime)) = spend(budget).await else {
            return;
        };
        let error = limited.unwrap_err();
        assert_ne!(error.kind(), crate::ContextErrorKind::InputsChanged);
        // Only attempt 1 reached its probe; attempt 2 was rejected by the ledger.
        let probes = runtime.probes_for_test();
        assert_eq!(probes.len(), 1, "attempt 2 was rejected before its probe");
        let used = runtime.budget().lock().unwrap().host_used();
        assert!(used <= budget, "no overspend: used {used} of {budget}");
        assert_eq!(
            used, first,
            "the rejected charge is atomic: no partial spend"
        );
    }

    #[tokio::test]
    async fn cancellation_during_cache_hit_validation_publishes_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        solo_workspace(tmp.path());
        let cache = Arc::new(CountingCache::default());
        let Some(inputs) =
            crate::input_view_service::test_input_evidence(tmp.path())
        else {
            return;
        };
        let runtime = Arc::new(
            PluginDiscoveryRuntime::new(
                cached_javascript_registry(Arc::new(Infer::default())),
                config(),
            )
            .with_input_view(Arc::new(inputs))
            .with_inference(cached_runtime(tmp.path(), cache.clone())),
        );
        let context = solo_context(tmp.path(), runtime.clone());
        context.load_project_configurations().await.unwrap();
        let published =
            cache.publishes.load(std::sync::atomic::Ordering::SeqCst);
        assert!(published > 0, "the first pass publishes a record to hit");

        let cancellation = DiscoveryCancellation::default();
        let trigger = cancellation.clone();
        let runtime = Arc::new(
            PluginDiscoveryRuntime::new(
                cached_javascript_registry(Arc::new(Infer::default())),
                config(),
            )
            .with_input_view(Arc::new(
                crate::input_view_service::test_input_evidence(tmp.path())
                    .expect("containment supported"),
            ))
            .with_inference(cached_runtime(tmp.path(), cache.clone()))
            .with_cancellation(cancellation)
            .with_inference_inputs_wrapper_for_test(Arc::new(move |inner| {
                Arc::new(CancelOnValidation {
                    inner,
                    cancellation: trigger.clone(),
                    fired: std::sync::atomic::AtomicBool::new(false),
                })
            })),
        );
        let context = solo_context(tmp.path(), runtime);
        let hits = cache.hits.load(std::sync::atomic::Ordering::SeqCst);
        let error = context.load_project_configurations().await.unwrap_err();
        assert_eq!(
            error.kind(),
            crate::ContextErrorKind::PluginDiscoveryCancelled
        );
        assert!(cache.hits.load(std::sync::atomic::Ordering::SeqCst) > hits);
        assert_eq!(
            cache.publishes.load(std::sync::atomic::Ordering::SeqCst),
            published,
            "a cancelled pass publishes nothing"
        );
    }

    #[tokio::test]
    async fn cancellation_during_finalization_publishes_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        solo_workspace(tmp.path());
        let cache = Arc::new(CountingCache::default());
        let Some(inputs) =
            crate::input_view_service::test_input_evidence(tmp.path())
        else {
            return;
        };
        let cancellation = DiscoveryCancellation::default();
        let hook = cancellation.clone();
        let runtime = Arc::new(
            PluginDiscoveryRuntime::new(
                cached_javascript_registry(Arc::new(Infer::default())),
                config(),
            )
            .with_input_view(Arc::new(inputs))
            .with_inference(cached_runtime(tmp.path(), cache.clone()))
            .with_cancellation(cancellation)
            .with_finalize_checkpoint_for_test(Arc::new(move || hook.cancel())),
        );
        let context = solo_context(tmp.path(), runtime);
        let error = context.load_project_configurations().await.unwrap_err();
        assert_eq!(
            error.kind(),
            crate::ContextErrorKind::PluginDiscoveryCancelled
        );
        assert!(cache.lookups.load(std::sync::atomic::Ordering::SeqCst) > 0);
        assert_eq!(
            cache.publishes.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "a pass cancelled at finalization publishes nothing"
        );
    }

    #[tokio::test]
    async fn workspace_edit_exhausts_retries_and_reload_succeeds() {
        let tmp = tempfile::tempdir().unwrap();
        solo_workspace(tmp.path());
        let workspace = tmp.path().join("workspace.omni.yaml");
        let original = std::fs::read_to_string(&workspace).unwrap();
        let Some(inputs) =
            crate::input_view_service::test_input_evidence(tmp.path())
        else {
            return;
        };
        let runtime = Arc::new(
            PluginDiscoveryRuntime::new(
                javascript_registry(Arc::new(WorkspaceEdit {
                    path: workspace.clone(),
                    content: format!("{original}# edited during the pass\n"),
                    done: std::sync::atomic::AtomicBool::new(false),
                })),
                config(),
            )
            .with_input_view(Arc::new(inputs))
            .with_max_restarts_for_test(1),
        );
        let context = solo_context(tmp.path(), runtime);
        let error = context.load_project_configurations().await.unwrap_err();
        assert_eq!(error.kind(), crate::ContextErrorKind::InputsChanged);
        assert!(format!("{error}").contains("after 2 attempt(s)"), "{error}");

        let reloaded = context.reload().unwrap();
        reloaded
            .load_project_configurations()
            .await
            .expect("reload re-reads the edited workspace and succeeds");
    }

    /// Infers `app` and `lib`; `app` also publishes a workspace dependency claim.
    struct GraphInfer;

    #[async_trait]
    impl InferProjectsHandler for GraphInfer {
        async fn infer_projects(
            &self,
            _ctx: &InferenceContext<'_>,
            req: InferProjectsRequest,
        ) -> Result<InferProjectsResponse, ProjectDiscoveryError> {
            Ok(InferProjectsResponse {
                results: req
                    .roots
                    .iter()
                    .map(|root| {
                        let mut result = accepted_project(&root.root, "echo hi");
                        if root.root.path().as_str() == "app" {
                            result.claims = vec![
                                serde_json::from_value(json!({
                                    "type": "package-dependency",
                                    "package_system": "npm",
                                    "source_root": "app",
                                    "dependency_name": "lib",
                                    "requested": {"package_name": "lib"},
                                    "resolution": {"kind": "workspace", "project_root": "lib"}
                                }))
                                .expect("valid claim"),
                            ];
                        } else if root
                            .root
                            .path()
                            .as_str()
                            .starts_with("packages/")
                        {
                            result.claims = vec![
                                serde_json::from_value(json!({
                                    "type": "workspace-membership",
                                    "package_system": "npm",
                                    "workspace_root": ".",
                                    "member_root": root.root.path().as_str()
                                }))
                                .expect("valid claim"),
                            ];
                        }
                        result
                    })
                    .collect(),
            })
        }
    }

    /// Declares `app -> lib` as a project edge only when `lib` is a selected
    /// catalog target.
    struct GraphResolve;

    #[async_trait]
    impl ResolveDependenciesHandler for GraphResolve {
        async fn resolve_dependencies(
            &self,
            ctx: &ResolutionContext<'_>,
            req: ResolveDependenciesRequest,
        ) -> Result<ResolveDependenciesResponse, ProjectDiscoveryError>
        {
            let catalog = ctx
                .catalog
                .catalog(omni_plugin::CatalogQueryRequest {
                    page: omni_plugin::Page {
                        limit: 50,
                        cursor: None,
                    },
                })
                .await?
                .items;
            let has_lib =
                catalog.iter().any(|root| root.root.as_str() == "lib");
            Ok(ResolveDependenciesResponse {
                results: req
                    .roots
                    .iter()
                    .map(|root| ResolveDependenciesResult {
                        root: root.root.clone(),
                        dependencies: if root.root.path().as_str() == "app"
                            && has_lib
                        {
                            vec![RootRef {
                                project_root: WorkspacePath::parse("lib")
                                    .expect("valid path"),
                            }]
                        } else {
                            Vec::new()
                        },
                        state: StateUpdate::Keep {},
                        notices: Vec::new(),
                    })
                    .collect(),
            })
        }
    }

    fn graph_registry() -> HostRegistry {
        let manifest: PluginManifest = serde_json::from_value(json!({
            "name": "@omni/javascript",
            "version": "1.0.0",
            "protocol": ">=0.1.0, <0.2.0",
            "runtime": "native",
            "entry": "plugin.js",
            "modules": {
                "project_discovery": {
                    "api": ">=0.1.0, <0.2.0",
                    "hooks": ["infer-projects", "resolve-dependencies"],
                    "package_systems": {"publishes": ["npm"]},
                    "claims": {"publishes": ["package-dependency", "workspace-membership"]},
                    "discovery": {"markers": ["package.json"]}
                }
            }
        }))
        .unwrap();
        let mut host_registry = HostRegistry::new();
        register(
            &mut host_registry,
            manifest,
            ProjectDiscoveryHandlers {
                infer_projects: Some(Arc::new(GraphInfer)),
                resolve_dependencies: Some(Arc::new(GraphResolve)),
                ..ProjectDiscoveryHandlers::default()
            },
        );
        host_registry
    }

    fn graph_workspace(root: &Path) {
        std::fs::write(
            root.join("workspace.omni.yaml"),
            "projects:\n  - app/**\n  - lib/**\nplugins:\n  - source: builtin\n    name: \"@omni/javascript\"\n",
        )
        .unwrap();
        for dir in ["app", "lib"] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
            std::fs::write(root.join(dir).join("package.json"), "{}").unwrap();
        }
    }

    fn root_id(path: &str) -> omni_plugin::ProjectRootId {
        omni_plugin::ProjectRootId::try_from(path.to_owned()).unwrap()
    }

    fn root_candidate(
        path: &str,
        kind: RootKind,
    ) -> crate::project_discovery::RootCandidate {
        crate::project_discovery::RootCandidate {
            root: omni_path_utils::ProjectRootId::new(
                omni_path_utils::WorkspacePath::parse(path).unwrap(),
            ),
            root_dir: std::path::PathBuf::from(path),
            explicit_file: None,
            markers: Vec::new(),
            kind,
            eligible_activations: BTreeSet::new(),
            unselected_markers: BTreeSet::new(),
        }
    }

    #[test]
    fn resolution_catalog_omits_declined_inferred_roots() {
        let roots = RootIndex {
            roots: vec![
                root_candidate("accepted", RootKind::InferredOnly),
                root_candidate("declined", RootKind::InferredOnly),
            ],
            unindexed_explicit_files: Vec::new(),
        };
        let mut committed = omni_plugin_host::CommittedGraph::default();
        committed
            .contributions
            .insert(root_id("accepted"), BTreeMap::new());
        let catalog = build_resolution_catalog(&roots, &committed);
        let names: BTreeSet<String> = catalog
            .roots
            .iter()
            .map(|root| root.root.as_str().to_owned())
            .collect();
        assert!(names.contains("accepted"));
        assert!(!names.contains("declined"));
    }

    #[tokio::test]
    async fn retained_claims_and_edges_match_the_accepted_pass_and_drive_impact()
     {
        let tmp = tempfile::tempdir().unwrap();
        graph_workspace(tmp.path());
        let Some(inputs) =
            crate::input_view_service::test_input_evidence(tmp.path())
        else {
            return;
        };
        let runtime = Arc::new(
            PluginDiscoveryRuntime::new(graph_registry(), config())
                .with_input_view(Arc::new(inputs)),
        );
        let loaded = solo_context(tmp.path(), runtime.clone())
            .into_loaded()
            .await
            .unwrap();
        let retained = loaded.retained_discovery().expect("plugin runtime");
        let probes = runtime.probes_for_test();
        let committed = &probes.last().expect("one pass").committed;
        assert_eq!(retained.claims, committed.claims);
        assert_eq!(retained.edges, committed.edges);
        assert_eq!(retained.claims.len(), 1, "the workspace claim is retained");
        let (app, lib) = (root_id("app"), root_id("lib"));
        assert!(retained.edges[&app].contains(&lib), "app -> lib edge");
        let app_project = loaded
            .projects()
            .iter()
            .find(|project| project.name == "app")
            .expect("app project");
        assert_eq!(
            app_project.dependencies,
            vec!["lib".to_owned()],
            "the root edge is resolved to the final project name"
        );

        let roots = BTreeSet::from([app.clone(), lib.clone()]);
        let relation = retained.impact_relation(&roots);
        let impacted = relation
            .impacted(&omni_plugin_host::ImpactQuery {
                changed: BTreeSet::from([lib.clone()]),
                selected: roots,
                ..Default::default()
            })
            .unwrap();
        assert!(impacted.contains(&app), "a dependent of lib is impacted");
    }

    #[tokio::test]
    async fn impact_selects_a_dependent_of_an_excluded_tail_with_no_root_candidate()
     {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(
            tmp.path().join("workspace.omni.yaml"),
            "projects:\n  - app/**\nplugins:\n  - source: builtin\n    name: \"@omni/javascript\"\n",
        )
        .unwrap();
        for dir in ["app", "packages/core/src"] {
            std::fs::create_dir_all(tmp.path().join(dir)).unwrap();
        }
        std::fs::write(tmp.path().join("app/package.json"), "{}").unwrap();
        std::fs::write(
            tmp.path().join("packages/core/src/lib.rs"),
            "fn x() {}\n",
        )
        .unwrap();
        let Some(inputs) =
            crate::input_view_service::test_input_evidence(tmp.path())
        else {
            return;
        };
        let runtime = Arc::new(
            PluginDiscoveryRuntime::new(graph_registry(), config())
                .with_input_view(Arc::new(inputs)),
        );
        let loaded = solo_context(tmp.path(), runtime)
            .into_loaded()
            .await
            .unwrap();
        let impacted = loaded
            .impacted_projects(&[std::path::PathBuf::from(
                "packages/core/src/lib.rs",
            )])
            .unwrap()
            .expect("plugin evidence");
        assert!(
            impacted.contains("app"),
            "app is reached through the excluded middle: {impacted:?}"
        );
    }

    #[tokio::test]
    async fn impact_selects_selected_members_on_a_shared_workspace_change() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(
            tmp.path().join("workspace.omni.yaml"),
            "projects:\n  - packages/*\nplugins:\n  - source: builtin\n    name: \"@omni/javascript\"\n",
        )
        .unwrap();
        for dir in ["packages/app", "packages/lib"] {
            std::fs::create_dir_all(tmp.path().join(dir)).unwrap();
            std::fs::write(tmp.path().join(dir).join("package.json"), "{}")
                .unwrap();
        }
        std::fs::write(tmp.path().join("package.json"), "{}").unwrap();
        let Some(inputs) =
            crate::input_view_service::test_input_evidence(tmp.path())
        else {
            return;
        };
        let runtime = Arc::new(
            PluginDiscoveryRuntime::new(graph_registry(), config())
                .with_input_view(Arc::new(inputs)),
        );
        let loaded = solo_context(tmp.path(), runtime)
            .into_loaded()
            .await
            .unwrap();
        let impacted = loaded
            .impacted_projects(&[std::path::PathBuf::from("package.json")])
            .unwrap()
            .expect("plugin evidence");
        assert!(impacted.contains("packages/app"), "{impacted:?}");
        assert!(impacted.contains("packages/lib"), "{impacted:?}");
    }

    struct ExcludedClaimInfer;

    #[async_trait]
    impl InferProjectsHandler for ExcludedClaimInfer {
        async fn infer_projects(
            &self,
            _ctx: &InferenceContext<'_>,
            req: InferProjectsRequest,
        ) -> Result<InferProjectsResponse, ProjectDiscoveryError> {
            Ok(InferProjectsResponse {
                results: req
                    .roots
                    .iter()
                    .map(|root| {
                        let mut result = accepted_project(&root.root, "echo hi");
                        if root.root.path().as_str() == "app" {
                            result.claims = vec![
                                serde_json::from_value(json!({
                                    "type": "package-dependency",
                                    "package_system": "npm",
                                    "source_root": "app",
                                    "dependency_name": "excluded",
                                    "requested": {"package_name": "excluded"},
                                    "resolution": {"kind": "workspace", "project_root": "excluded"}
                                }))
                                .expect("valid claim"),
                            ];
                        }
                        result
                    })
                    .collect(),
            })
        }
    }

    fn excluded_claim_registry() -> HostRegistry {
        let manifest: PluginManifest = serde_json::from_value(json!({
            "name": "@omni/javascript",
            "version": "1.0.0",
            "protocol": ">=0.1.0, <0.2.0",
            "runtime": "native",
            "entry": "plugin.js",
            "modules": {
                "project_discovery": {
                    "api": ">=0.1.0, <0.2.0",
                    "hooks": ["infer-projects", "resolve-dependencies"],
                    "package_systems": {"publishes": ["npm"]},
                    "claims": {"publishes": ["package-dependency"]},
                    "discovery": {"markers": ["package.json"]}
                }
            }
        }))
        .unwrap();
        let mut host_registry = HostRegistry::new();
        register(
            &mut host_registry,
            manifest,
            ProjectDiscoveryHandlers {
                infer_projects: Some(Arc::new(ExcludedClaimInfer)),
                resolve_dependencies: Some(Arc::new(GraphResolve)),
                ..ProjectDiscoveryHandlers::default()
            },
        );
        host_registry
    }

    #[tokio::test]
    async fn impact_classifies_a_workspace_root_project() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(
            tmp.path().join("workspace.omni.yaml"),
            "projects:\n  - \"**\"\nplugins:\n  - source: builtin\n    name: \"@omni/javascript\"\n",
        )
        .unwrap();
        std::fs::create_dir_all(tmp.path().join("src")).unwrap();
        std::fs::write(tmp.path().join("src/a.rs"), "fn a() {}\n").unwrap();
        std::fs::write(tmp.path().join("package.json"), "{}").unwrap();
        std::fs::write(
            tmp.path().join("project.omni.yaml"),
            "name: root-project\n",
        )
        .unwrap();
        let Some(inputs) =
            crate::input_view_service::test_input_evidence(tmp.path())
        else {
            return;
        };
        let runtime = Arc::new(
            PluginDiscoveryRuntime::new(graph_registry(), config())
                .with_input_view(Arc::new(inputs)),
        );
        let loaded = solo_context(tmp.path(), runtime)
            .into_loaded()
            .await
            .unwrap();
        let impacted = loaded
            .impacted_projects(&[std::path::PathBuf::from("src/a.rs")])
            .unwrap()
            .expect("plugin evidence");
        assert!(
            impacted.contains("root-project"),
            "the workspace-root project is classified: {impacted:?}"
        );
    }

    #[tokio::test]
    async fn impact_does_not_select_an_unrelated_standalone_project() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(
            tmp.path().join("workspace.omni.yaml"),
            "projects:\n  - app/**\n  - lib/**\n  - standalone/**\nplugins:\n  - source: builtin\n    name: \"@omni/javascript\"\n",
        )
        .unwrap();
        for dir in ["app", "lib", "standalone"] {
            std::fs::create_dir_all(tmp.path().join(dir)).unwrap();
            std::fs::write(tmp.path().join(dir).join("package.json"), "{}")
                .unwrap();
        }
        let Some(inputs) =
            crate::input_view_service::test_input_evidence(tmp.path())
        else {
            return;
        };
        let runtime = Arc::new(
            PluginDiscoveryRuntime::new(excluded_claim_registry(), config())
                .with_input_view(Arc::new(inputs)),
        );
        let loaded = solo_context(tmp.path(), runtime)
            .into_loaded()
            .await
            .unwrap();
        let impacted = loaded
            .impacted_projects(&[std::path::PathBuf::from("lib/package.json")])
            .unwrap()
            .expect("plugin evidence");
        assert!(impacted.contains("app"), "{impacted:?}");
        assert!(
            !impacted.contains("standalone"),
            "unrelated project is not selected: {impacted:?}"
        );
    }

    #[tokio::test]
    async fn root_edges_resolve_a_renamed_target() {
        let tmp = tempfile::tempdir().unwrap();
        graph_workspace(tmp.path());
        std::fs::write(
            tmp.path().join("lib/project.omni.yaml"),
            "name: library\n",
        )
        .unwrap();
        let Some(inputs) =
            crate::input_view_service::test_input_evidence(tmp.path())
        else {
            return;
        };
        let runtime = Arc::new(
            PluginDiscoveryRuntime::new(graph_registry(), config())
                .with_input_view(Arc::new(inputs)),
        );
        let loaded = solo_context(tmp.path(), runtime)
            .into_loaded()
            .await
            .unwrap();
        let app = loaded
            .projects()
            .iter()
            .find(|project| project.name == "app")
            .expect("app");
        assert_eq!(app.dependencies, vec!["library".to_owned()]);
    }

    struct CycleResolve;

    #[async_trait]
    impl ResolveDependenciesHandler for CycleResolve {
        async fn resolve_dependencies(
            &self,
            _ctx: &ResolutionContext<'_>,
            req: ResolveDependenciesRequest,
        ) -> Result<ResolveDependenciesResponse, ProjectDiscoveryError>
        {
            Ok(ResolveDependenciesResponse {
                results: req
                    .roots
                    .iter()
                    .map(|root| {
                        let target = if root.root.path().as_str() == "app" {
                            "lib"
                        } else {
                            "app"
                        };
                        ResolveDependenciesResult {
                            root: root.root.clone(),
                            dependencies: vec![RootRef {
                                project_root: WorkspacePath::parse(target)
                                    .expect("path"),
                            }],
                            state: StateUpdate::Keep {},
                            notices: Vec::new(),
                        }
                    })
                    .collect(),
            })
        }
    }

    fn cycle_registry() -> HostRegistry {
        let manifest: PluginManifest = serde_json::from_value(json!({
            "name": "@omni/javascript",
            "version": "1.0.0",
            "protocol": ">=0.1.0, <0.2.0",
            "runtime": "native",
            "entry": "plugin.js",
            "modules": {
                "project_discovery": {
                    "api": ">=0.1.0, <0.2.0",
                    "hooks": ["infer-projects", "resolve-dependencies"],
                    "package_systems": {"publishes": ["npm"]},
                    "claims": {"publishes": ["package-dependency", "workspace-membership"]},
                    "discovery": {"markers": ["package.json"]}
                }
            }
        }))
        .unwrap();
        let mut host_registry = HostRegistry::new();
        register(
            &mut host_registry,
            manifest,
            ProjectDiscoveryHandlers {
                infer_projects: Some(Arc::new(GraphInfer)),
                resolve_dependencies: Some(Arc::new(CycleResolve)),
                ..ProjectDiscoveryHandlers::default()
            },
        );
        host_registry
    }

    struct ExplicitTargetResolve;

    #[async_trait]
    impl ResolveDependenciesHandler for ExplicitTargetResolve {
        async fn resolve_dependencies(
            &self,
            ctx: &ResolutionContext<'_>,
            req: ResolveDependenciesRequest,
        ) -> Result<ResolveDependenciesResponse, ProjectDiscoveryError>
        {
            let catalog = ctx
                .catalog
                .catalog(omni_plugin::CatalogQueryRequest {
                    page: omni_plugin::Page {
                        limit: 50,
                        cursor: None,
                    },
                })
                .await?
                .items;
            let has_target = catalog
                .iter()
                .any(|root| root.root.as_str() == "tools/explicit");
            Ok(ResolveDependenciesResponse {
                results: req
                    .roots
                    .iter()
                    .map(|root| ResolveDependenciesResult {
                        root: root.root.clone(),
                        dependencies: if root.root.path().as_str() == "app"
                            && has_target
                        {
                            vec![RootRef {
                                project_root: WorkspacePath::parse(
                                    "tools/explicit",
                                )
                                .expect("path"),
                            }]
                        } else {
                            Vec::new()
                        },
                        state: StateUpdate::Keep {},
                        notices: Vec::new(),
                    })
                    .collect(),
            })
        }
    }

    fn explicit_target_registry() -> HostRegistry {
        let manifest: PluginManifest = serde_json::from_value(json!({
            "name": "@omni/javascript",
            "version": "1.0.0",
            "protocol": ">=0.1.0, <0.2.0",
            "runtime": "native",
            "entry": "plugin.js",
            "modules": {
                "project_discovery": {
                    "api": ">=0.1.0, <0.2.0",
                    "hooks": ["infer-projects", "resolve-dependencies"],
                    "package_systems": {"publishes": ["npm"]},
                    "claims": {"publishes": ["package-dependency", "workspace-membership"]},
                    "discovery": {"markers": ["package.json"]}
                }
            }
        }))
        .unwrap();
        let mut host_registry = HostRegistry::new();
        register(
            &mut host_registry,
            manifest,
            ProjectDiscoveryHandlers {
                infer_projects: Some(Arc::new(GraphInfer)),
                resolve_dependencies: Some(Arc::new(ExplicitTargetResolve)),
                ..ProjectDiscoveryHandlers::default()
            },
        );
        host_registry
    }

    #[tokio::test]
    async fn an_explicit_only_project_is_a_valid_edge_target() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(
            tmp.path().join("workspace.omni.yaml"),
            "projects:\n  - app/**\n  - tools/explicit/**\nplugins:\n  - source: builtin\n    name: \"@omni/javascript\"\n",
        )
        .unwrap();
        std::fs::create_dir_all(tmp.path().join("app")).unwrap();
        std::fs::create_dir_all(tmp.path().join("tools/explicit")).unwrap();
        std::fs::write(tmp.path().join("app/package.json"), "{}").unwrap();
        std::fs::write(
            tmp.path().join("tools/explicit/project.omni.yaml"),
            "name: explicit-project\n",
        )
        .unwrap();
        let Some(inputs) =
            crate::input_view_service::test_input_evidence(tmp.path())
        else {
            return;
        };
        let runtime = Arc::new(
            PluginDiscoveryRuntime::new(explicit_target_registry(), config())
                .with_input_view(Arc::new(inputs)),
        );
        let loaded = solo_context(tmp.path(), runtime)
            .into_loaded()
            .await
            .unwrap();
        let app = loaded
            .projects()
            .iter()
            .find(|project| project.name == "app")
            .expect("app");
        assert_eq!(app.dependencies, vec!["explicit-project".to_owned()]);
    }

    #[tokio::test]
    async fn an_included_project_cycle_is_a_load_error() {
        let tmp = tempfile::tempdir().unwrap();
        graph_workspace(tmp.path());
        let Some(inputs) =
            crate::input_view_service::test_input_evidence(tmp.path())
        else {
            return;
        };
        let runtime = Arc::new(
            PluginDiscoveryRuntime::new(cycle_registry(), config())
                .with_input_view(Arc::new(inputs)),
        );
        let loaded = solo_context(tmp.path(), runtime)
            .into_loaded()
            .await
            .expect("discovery composes the cycle");
        let error = loaded.get_project_graph().expect_err(
            "the included cycle is rejected by project-graph validation",
        );
        assert!(
            format!("{error}").to_lowercase().contains("cycle"),
            "{error}"
        );
    }

    #[tokio::test]
    async fn a_zero_plugin_project_named_root_is_still_accepted() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(
            tmp.path().join("workspace.omni.yaml"),
            "projects:\n  - a/**\n  - b/**\n",
        )
        .unwrap();
        std::fs::create_dir_all(tmp.path().join("a")).unwrap();
        std::fs::create_dir_all(tmp.path().join("b")).unwrap();
        std::fs::write(
            tmp.path().join("a/project.omni.yaml"),
            "name: \"@root/x\"\n",
        )
        .unwrap();
        std::fs::write(
            tmp.path().join("b/project.omni.yaml"),
            "name: b\ndependencies: [\"@root/x\"]\n",
        )
        .unwrap();
        let loaded = crate::Context::new(
            RealSys,
            "dev",
            tmp.path(),
            false,
            ".omni",
            None,
            &TracingConfig::disabled(),
        )
        .unwrap()
        .into_loaded()
        .await
        .expect("zero-plugin authored root name remains accepted");
        assert!(loaded.projects().iter().any(|project| project.name == "b"));
    }

    #[tokio::test]
    async fn a_plugin_pass_rejects_an_authored_root_name() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(
            tmp.path().join("workspace.omni.yaml"),
            "projects:\n  - a/**\nplugins:\n  - source: builtin\n    name: \"@omni/javascript\"\n",
        )
        .unwrap();
        std::fs::create_dir_all(tmp.path().join("a")).unwrap();
        std::fs::write(tmp.path().join("a/package.json"), "{}").unwrap();
        std::fs::write(
            tmp.path().join("a/project.omni.yaml"),
            "name: \"@root/x\"\n",
        )
        .unwrap();
        let Some(inputs) =
            crate::input_view_service::test_input_evidence(tmp.path())
        else {
            return;
        };
        let runtime = Arc::new(
            PluginDiscoveryRuntime::new(graph_registry(), config())
                .with_input_view(Arc::new(inputs)),
        );
        let error = solo_context(tmp.path(), runtime)
            .into_loaded()
            .await
            .expect_err("authored @root/ name is reserved on a plugin pass");
        assert!(format!("{error}").contains("reserved"), "{error}");
    }

    #[tokio::test]
    async fn a_plugin_pass_rejects_a_root_reference_in_an_applied_layer() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(
            tmp.path().join("workspace.omni.yaml"),
            "projects:\n  - app/**\nplugins:\n  - source: builtin\n    name: \"@omni/javascript\"\n    modules:\n      project_discovery:\n        apply:\n          - ./configs/apply.omni.yaml\n",
        )
        .unwrap();
        std::fs::create_dir_all(tmp.path().join("app")).unwrap();
        std::fs::create_dir_all(tmp.path().join("configs")).unwrap();
        std::fs::write(tmp.path().join("app/package.json"), "{}").unwrap();
        std::fs::write(
            tmp.path().join("configs/apply.omni.yaml"),
            "dependencies: [\"@root/anything\"]\n",
        )
        .unwrap();
        let Some(inputs) =
            crate::input_view_service::test_input_evidence(tmp.path())
        else {
            return;
        };
        let runtime = Arc::new(
            PluginDiscoveryRuntime::new(graph_registry(), config())
                .with_input_view(Arc::new(inputs)),
        );
        let error = solo_context(tmp.path(), runtime)
            .into_loaded()
            .await
            .expect_err("applied @root/ reference is reserved");
        assert!(format!("{error}").contains("reserved"), "{error}");
    }

    #[tokio::test]
    async fn a_plugin_pass_rejects_an_authored_explicit_root_dependency() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(
            tmp.path().join("workspace.omni.yaml"),
            "projects:\n  - app/**\nplugins:\n  - source: builtin\n    name: \"@omni/javascript\"\n",
        )
        .unwrap();
        std::fs::create_dir_all(tmp.path().join("app")).unwrap();
        std::fs::write(tmp.path().join("app/package.json"), "{}").unwrap();
        std::fs::write(
            tmp.path().join("app/project.omni.yaml"),
            "name: app\ndependencies: [\"@root/lib\"]\n",
        )
        .unwrap();
        let Some(inputs) =
            crate::input_view_service::test_input_evidence(tmp.path())
        else {
            return;
        };
        let runtime = Arc::new(
            PluginDiscoveryRuntime::new(graph_registry(), config())
                .with_input_view(Arc::new(inputs)),
        );
        let error = solo_context(tmp.path(), runtime)
            .into_loaded()
            .await
            .expect_err("authored explicit @root/ dependency is reserved");
        assert!(format!("{error}").contains("reserved"), "{error}");
    }

    #[tokio::test]
    async fn an_explicit_replace_clears_the_inferred_dependency() {
        let tmp = tempfile::tempdir().unwrap();
        graph_workspace(tmp.path());
        std::fs::write(
            tmp.path().join("app/project.omni.yaml"),
            "name: app\ndependencies: {replace: []}\n",
        )
        .unwrap();
        let Some(inputs) =
            crate::input_view_service::test_input_evidence(tmp.path())
        else {
            return;
        };
        let runtime = Arc::new(
            PluginDiscoveryRuntime::new(graph_registry(), config())
                .with_input_view(Arc::new(inputs)),
        );
        let loaded = solo_context(tmp.path(), runtime)
            .into_loaded()
            .await
            .unwrap();
        let app = loaded
            .projects()
            .iter()
            .find(|project| project.name == "app")
            .expect("app");
        assert!(
            app.dependencies.is_empty(),
            "explicit replace clears the inferred edge: {:?}",
            app.dependencies
        );
    }

    #[cfg(feature = "plugin-wasm-rt")]
    #[tokio::test]
    async fn an_enabled_external_entry_without_a_loader_is_an_error() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(
            tmp.path().join("workspace.omni.yaml"),
            "projects:\n  - solo/**\nplugins:\n  - source: local\n    path: ./ext\n",
        )
        .unwrap();
        std::fs::create_dir_all(tmp.path().join("solo")).unwrap();
        std::fs::write(tmp.path().join("solo/package.json"), "{}").unwrap();
        let error = crate::Context::new(
            RealSys,
            "dev",
            tmp.path(),
            false,
            ".omni",
            None,
            &TracingConfig::disabled(),
        )
        .unwrap()
        .with_builtin_plugin_discovery()
        .unwrap()
        .into_loaded()
        .await
        .unwrap_err();
        assert_eq!(error.code(), "plugin_runtime.loader_unavailable");
    }

    #[cfg(not(feature = "plugin-wasm-rt"))]
    #[tokio::test]
    async fn an_enabled_external_entry_without_the_feature_is_an_error() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(
            tmp.path().join("workspace.omni.yaml"),
            "projects:\n  - solo/**\nplugins:\n  - source: local\n    path: ./ext\n",
        )
        .unwrap();
        std::fs::create_dir_all(tmp.path().join("solo")).unwrap();
        std::fs::write(tmp.path().join("solo/package.json"), "{}").unwrap();
        let error = crate::Context::new(
            RealSys,
            "dev",
            tmp.path(),
            false,
            ".omni",
            None,
            &TracingConfig::disabled(),
        )
        .unwrap()
        .with_builtin_plugin_discovery()
        .unwrap_err();
        assert_eq!(error.code(), "plugin_configuration.unsupported_feature");
    }

    #[cfg(feature = "plugin-native-builtins")]
    #[tokio::test]
    async fn reload_keeps_the_builtin_runtime_and_budgets() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(
            tmp.path().join("workspace.omni.yaml"),
            "projects:\n  - solo/**\nplugins:\n  - source: builtin\n    name: \"@omni/javascript\"\n",
        )
        .unwrap();
        std::fs::create_dir_all(tmp.path().join("solo")).unwrap();
        std::fs::write(tmp.path().join("solo/package.json"), "{}").unwrap();
        let context = crate::Context::new(
            RealSys,
            "dev",
            tmp.path(),
            false,
            ".omni",
            None,
            &TracingConfig::disabled(),
        )
        .unwrap()
        .with_builtin_plugin_discovery()
        .unwrap();
        assert!(context.plugin_discovery_for_test().is_some());
        let reloaded = context.reload().unwrap();
        assert!(reloaded.plugin_discovery_for_test().is_some());
    }

    #[cfg(not(feature = "plugin-native-builtins"))]
    #[tokio::test]
    async fn an_enabled_builtin_without_the_feature_is_an_error() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(
            tmp.path().join("workspace.omni.yaml"),
            "projects: []\nplugins:\n  - source: builtin\n    name: \"@omni/javascript\"\n",
        )
        .unwrap();
        let error = crate::Context::new(
            RealSys,
            "dev",
            tmp.path(),
            false,
            ".omni",
            None,
            &TracingConfig::disabled(),
        )
        .unwrap()
        .with_builtin_plugin_discovery()
        .unwrap_err();
        assert!(
            format!("{error}").contains("plugin-native-builtins"),
            "{error}"
        );
    }

    #[tokio::test]
    async fn zero_plugin_runtime_retains_zero_metrics_and_matches_the_baseline()
    {
        let tmp = tempfile::tempdir().unwrap();
        solo_workspace(tmp.path());
        let names = |loaded: &crate::LoadedContext<RealSys>| {
            loaded
                .projects()
                .iter()
                .map(|project| project.name.clone())
                .collect::<Vec<_>>()
        };
        let baseline = |root: &Path| {
            crate::Context::new(
                RealSys,
                "dev",
                root,
                false,
                ".omni",
                None,
                &TracingConfig::disabled(),
            )
            .unwrap()
            .into_loaded()
        };
        let runtime = runtime(HostRegistry::new());

        let plain = baseline(tmp.path()).await.unwrap();
        assert!(plain.retained_discovery().is_none());
        let zero = solo_context(tmp.path(), runtime.clone())
            .into_loaded()
            .await
            .unwrap();
        let retained = zero.retained_discovery().expect("zero-plugin runtime");
        assert_eq!(retained.metrics, omni_plugin_host::HostMetrics::default());
        assert!(retained.claims.is_empty());
        assert!(retained.edges.is_empty());
        assert!(
            zero.impacted_projects(&[std::path::PathBuf::from(
                "solo/package.json"
            )])
            .unwrap()
            .is_none(),
            "a zero-plugin runtime keeps the pre-plugin impact behavior"
        );
        assert!(
            retained
                .diagnostics
                .items
                .iter()
                .all(|item| item.code == "workspace.plugin_unmatched"),
            "only the unmatched-entry warning: {:?}",
            retained.diagnostics.items
        );
        assert_eq!(names(&zero), names(&plain));

        std::fs::create_dir_all(tmp.path().join("solo/child")).unwrap();
        std::fs::write(tmp.path().join("solo/child/package.json"), "{}")
            .unwrap();
        let plain = baseline(tmp.path()).await.unwrap();
        let zero = solo_context(tmp.path(), runtime.clone())
            .into_loaded()
            .await
            .unwrap();
        assert_eq!(names(&zero), names(&plain), "mutated inputs match too");
        assert_eq!(
            zero.retained_discovery()
                .expect("zero-plugin runtime")
                .metrics,
            omni_plugin_host::HostMetrics::default()
        );
        assert!(runtime.probes_for_test().is_empty(), "still no pass ran");
    }

    #[tokio::test]
    async fn cold_and_warm_passes_count_inference_lookups_and_dispatches() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(
            tmp.path().join("workspace.omni.yaml"),
            "projects:\n  - solo/**\nplugins:\n  - source: builtin\n    name: \"@omni/javascript\"\n    id: js-a\n  - source: builtin\n    name: \"@omni/javascript\"\n    id: js-b\n",
        )
        .unwrap();
        std::fs::create_dir_all(tmp.path().join("solo")).unwrap();
        std::fs::write(tmp.path().join("solo/package.json"), "{}").unwrap();
        std::fs::write(
            tmp.path().join("solo/project.omni.yaml"),
            "name: solo\ntasks:\n  build:\n    exec: \"true\"\n",
        )
        .unwrap();
        let cache = Arc::new(CountingCache::default());
        let Some(inputs) =
            crate::input_view_service::test_input_evidence(tmp.path())
        else {
            return;
        };
        let runtime = Arc::new(
            PluginDiscoveryRuntime::new(
                cached_javascript_registry(Arc::new(Infer::default())),
                config(),
            )
            .with_input_view(Arc::new(inputs))
            .with_inference(cached_runtime(tmp.path(), cache.clone())),
        );
        let cold = solo_context(tmp.path(), runtime)
            .into_loaded()
            .await
            .unwrap();
        let cold_retained = cold.retained_discovery().expect("plugin runtime");
        let cold = cold_retained.metrics;
        assert_eq!(cold.inference_hits, 0, "nothing is cached yet");
        assert!(cold.inference_misses > 0, "the cold lookup misses");
        assert!(cold.dispatches > 0, "the cold pass runs the handler");
        let cold_misses: std::collections::BTreeSet<_> = cold_retained
            .inspection
            .roots
            .iter()
            .flat_map(|root| &root.dispositions)
            .filter(|row| row.cache.misses > 0 && row.cache.hits == 0)
            .map(|row| row.activation.clone())
            .collect();
        assert_eq!(cold_misses.len(), 2, "each activation misses on the root");

        let runtime = Arc::new(
            PluginDiscoveryRuntime::new(
                cached_javascript_registry(Arc::new(Infer::default())),
                config(),
            )
            .with_input_view(Arc::new(
                crate::input_view_service::test_input_evidence(tmp.path())
                    .expect("containment supported"),
            ))
            .with_inference(cached_runtime(tmp.path(), cache.clone())),
        );
        let warm = solo_context(tmp.path(), runtime)
            .into_loaded()
            .await
            .unwrap();
        let warm_retained = warm.retained_discovery().expect("plugin runtime");
        let warm = warm_retained.metrics;
        assert!(warm.inference_lookups > 0);
        assert!(warm.inference_hits > 0, "the warm lookup hits");
        assert_eq!(warm.dispatches, 0, "a warm hit runs no plugin work");
        let warm_hits: std::collections::BTreeSet<_> = warm_retained
            .inspection
            .roots
            .iter()
            .flat_map(|root| &root.dispositions)
            .filter(|row| row.cache.hits > 0)
            .map(|row| row.activation.clone())
            .collect();
        assert_eq!(warm_hits.len(), 2, "each activation hits on the root");
    }

    #[tokio::test]
    async fn publish_failure_warning_carries_activation_hook_and_root() {
        let tmp = tempfile::tempdir().unwrap();
        solo_workspace(tmp.path());
        let cache = Arc::new(CountingCache::default());
        cache
            .fail_publish
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let Some(inputs) =
            crate::input_view_service::test_input_evidence(tmp.path())
        else {
            return;
        };
        let runtime = Arc::new(
            PluginDiscoveryRuntime::new(
                cached_javascript_registry(Arc::new(Infer::default())),
                config(),
            )
            .with_input_view(Arc::new(inputs))
            .with_inference(cached_runtime(tmp.path(), cache.clone())),
        );
        let loaded = solo_context(tmp.path(), runtime)
            .into_loaded()
            .await
            .expect("publication is best-effort");
        assert!(cache.publishes.load(std::sync::atomic::Ordering::SeqCst) > 0);
        let diagnostics = loaded.discovery_diagnostics().expect("runtime");
        let warning = diagnostics
            .items
            .iter()
            .find(|item| {
                item.code == "plugin_host.inference_cache_write_failed"
            })
            .expect("the failed publish is a retained warning");
        assert_eq!(warning.severity, omni_plugin::NoticeSeverity::Warning);
        assert_eq!(warning.activation.as_deref(), Some("@omni/javascript"));
        assert_eq!(warning.hook.as_deref(), Some("infer-projects"));
        assert_eq!(warning.root, Some(root_id("solo")));
    }

    #[test]
    fn duplicate_diagnostics_aggregate_and_distinct_codes_stay_distinct() {
        let notice = |code: &str, message: &str, path: Option<&str>| {
            let mut value = json!({
                "code": code,
                "severity": "warning",
                "message": message,
            });
            if let Some(path) = path {
                value["path"] = json!(path);
            }
            omni_plugin_host::StoredNotice {
                activation: "@omni/javascript".into(),
                stage: "infer-projects".into(),
                notice: serde_json::from_value(value).expect("valid notice"),
            }
        };
        let warning = omni_plugin_host::CacheWarning {
            code: "plugin_host.inference_cache_lookup_failed",
            message: "lookup failed".into(),
            activation: None,
            hook: None,
            root: None,
        };
        let diagnostics = DiscoveryDiagnostics::collect(
            &[
                notice("discovery_test", "same", None),
                notice("discovery_test", "same", None),
                notice("discovery_test", "same", Some("solo/package.json")),
                notice("other_code", "same", None),
            ],
            &[warning.clone(), warning],
        );
        let counts: Vec<(&str, u32)> = diagnostics
            .items
            .iter()
            .map(|item| (item.code.as_str(), item.count))
            .collect();
        assert_eq!(
            counts,
            vec![
                ("discovery_test", 2),
                ("discovery_test", 1),
                ("other_code", 1),
                ("plugin_host.inference_cache_lookup_failed", 2),
            ],
            "exact duplicates fold; a different path or code stays distinct"
        );
        assert_eq!(diagnostics.omitted, 0);

        let many: Vec<_> = (0..MAX_DISCOVERY_DIAGNOSTICS + 3)
            .map(|index| notice("discovery_test", &format!("m{index}"), None))
            .collect();
        let bounded = DiscoveryDiagnostics::collect(&many, &[]);
        assert_eq!(bounded.items.len(), MAX_DISCOVERY_DIAGNOSTICS);
        assert_eq!(bounded.omitted, 3, "overflow is bounded and counted");
    }

    /// Toggles a pass that names both roots `dup`, which composes but fails
    /// `ExtractedDataValidator` (duplicate project names), and a pass-scoped
    /// notice on the same pass.
    #[derive(Default)]
    struct Toggle {
        dangling: std::sync::atomic::AtomicBool,
        /// Adds a project dependency on a root that is not in the workspace.
        edge: std::sync::atomic::AtomicBool,
        /// Emits the same warning twice for each root.
        repeat: std::sync::atomic::AtomicBool,
        /// Adds a plugin own dependency on a task that does not exist.
        own: std::sync::atomic::AtomicBool,
    }

    #[async_trait]
    impl InferProjectsHandler for Toggle {
        async fn infer_projects(
            &self,
            _ctx: &InferenceContext<'_>,
            req: InferProjectsRequest,
        ) -> Result<InferProjectsResponse, ProjectDiscoveryError> {
            let dangling =
                self.dangling.load(std::sync::atomic::Ordering::SeqCst);
            let edge = self.edge.load(std::sync::atomic::Ordering::SeqCst);
            let repeat = self.repeat.load(std::sync::atomic::Ordering::SeqCst);
            let own = self.own.load(std::sync::atomic::Ordering::SeqCst);
            Ok(InferProjectsResponse {
                results: req
                    .roots
                    .iter()
                    .map(|root| {
                        let mut name = root.root.path().as_str().to_owned();
                        let mut notices = Vec::new();
                        if repeat {
                            for _ in 0..2 {
                                notices.push(
                                    serde_json::from_value(json!({
                                        "code": "repeat_warning",
                                        "severity": "warning",
                                        "message": "same warning",
                                    }))
                                    .expect("valid notice"),
                                );
                            }
                        }
                        if own {
                            notices.push(
                                serde_json::from_value(json!({
                                    "code": "pass_notice",
                                    "severity": "info",
                                    "message": "pass-notice",
                                }))
                                .expect("valid notice"),
                            );
                        }
                        if dangling {
                            name = "dup".to_owned();
                            notices.push(
                                serde_json::from_value(json!({
                                    "code": "pass_notice",
                                    "severity": "info",
                                    "message": "pass-notice",
                                }))
                                .expect("valid notice"),
                            );
                        }
                        let dependencies = json!([]);
                        let mut build = json!({
                            "exec": {"kind": "shell", "shell": "echo hi"}
                        });
                        if edge {
                            build["dependencies"] = json!([{"kind": "project_root", "project_root": "ghost", "task": "x"}]);
                        }
                        if own {
                            build["dependencies"] = json!([{"kind": "own", "task": "missing"}]);
                        }
                        let project = serde_json::from_value(json!({
                            "name": name,
                            "dependencies": dependencies,
                            "tasks": {"build": build},
                        }))
                        .expect("valid contribution");
                        InferProjectsResult {
                            root: root.root.clone(),
                            outcome: InferenceOutcome::Accepted {
                                project: Box::new(project),
                            },
                            state: StateUpdate::Keep {},
                            claims: Vec::new(),
                            notices,
                        }
                    })
                    .collect(),
            })
        }
    }

    /// `solo` and `app`, each with a `package.json` marker.
    fn two_root_workspace(root: &Path) -> std::path::PathBuf {
        let marker = solo_workspace(root);
        std::fs::write(
            root.join("workspace.omni.yaml"),
            "projects:\n  - solo/**\n  - app/**\nplugins:\n  - source: builtin\n    name: \"@omni/javascript\"\n",
        )
        .unwrap();
        std::fs::create_dir_all(root.join("app")).unwrap();
        std::fs::write(root.join("app/package.json"), "{}").unwrap();
        marker
    }

    fn toggled_runtime(
        root: &Path,
        cache: Arc<CountingCache>,
        toggle: Arc<Toggle>,
        module: &[u8],
    ) -> Option<Arc<PluginDiscoveryRuntime>> {
        let inputs = crate::input_view_service::test_input_evidence(root)?;
        Some(Arc::new(
            PluginDiscoveryRuntime::new(
                cached_javascript_registry_with(toggle, module),
                config(),
            )
            .with_input_view(Arc::new(inputs))
            .with_inference(cached_runtime(root, cache)),
        ))
    }

    #[tokio::test]
    async fn duplicate_names_reject_after_the_pass_without_publishing() {
        let tmp = tempfile::tempdir().unwrap();
        two_root_workspace(tmp.path());
        let cache = Arc::new(CountingCache::default());
        let toggle = Arc::new(Toggle::default());
        toggle
            .dangling
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let Some(runtime) = toggled_runtime(
            tmp.path(),
            cache.clone(),
            toggle.clone(),
            b"module",
        ) else {
            return;
        };
        let error = solo_context(tmp.path(), runtime.clone())
            .into_loaded()
            .await
            .map(|_| ())
            .expect_err("duplicate project names fail validation");
        assert!(
            format!("{error}").contains("dup"),
            "rejected by the Context validator: {error}"
        );
        assert_eq!(
            cache.publishes.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "a rejected pass writes no .inference records"
        );
        assert_eq!(
            runtime.budget().lock().unwrap().retained_bytes(),
            0,
            "provisional bytes are released after accept_pass"
        );

        toggle
            .dangling
            .store(false, std::sync::atomic::Ordering::SeqCst);
        let loaded = solo_context(tmp.path(), runtime.clone())
            .into_loaded()
            .await
            .expect("a valid reload succeeds");
        let diagnostics = loaded.discovery_diagnostics().expect("runtime");
        assert!(
            diagnostics
                .items
                .iter()
                .all(|item| item.code != "pass_notice"),
            "the rejected pass leaks no notice: {diagnostics:?}"
        );
        assert!(
            cache.publishes.load(std::sync::atomic::Ordering::SeqCst) > 0,
            "the accepted reload publishes"
        );
        assert_eq!(runtime.budget().lock().unwrap().retained_bytes(), 0);
    }

    #[tokio::test]
    async fn rejected_validation_publishes_nothing_and_later_reload_hits() {
        let tmp = tempfile::tempdir().unwrap();
        two_root_workspace(tmp.path());
        let cache = Arc::new(CountingCache::default());
        let toggle = Arc::new(Toggle::default());
        let Some(runtime) = toggled_runtime(
            tmp.path(),
            cache.clone(),
            toggle.clone(),
            b"module",
        ) else {
            return;
        };
        let Some(edited) = toggled_runtime(
            tmp.path(),
            cache.clone(),
            toggle.clone(),
            b"edited module",
        ) else {
            return;
        };

        solo_context(tmp.path(), runtime.clone())
            .into_loaded()
            .await
            .expect("the first pass is accepted");
        let published =
            cache.publishes.load(std::sync::atomic::Ordering::SeqCst);
        assert!(
            published > 0,
            "the accepted pass publishes after validation"
        );

        toggle
            .dangling
            .store(true, std::sync::atomic::Ordering::SeqCst);
        solo_context(tmp.path(), edited)
            .into_loaded()
            .await
            .map(|_| ())
            .expect_err("the duplicate-name pass fails validation");
        assert_eq!(
            cache.publishes.load(std::sync::atomic::Ordering::SeqCst),
            published,
            "a pass rejected by validation publishes nothing"
        );

        toggle
            .dangling
            .store(false, std::sync::atomic::Ordering::SeqCst);
        let hits = cache.hits.load(std::sync::atomic::Ordering::SeqCst);
        let loaded = solo_context(tmp.path(), runtime.clone())
            .into_loaded()
            .await
            .expect("a later reload succeeds");
        assert!(
            cache.hits.load(std::sync::atomic::Ordering::SeqCst) > hits,
            "the earlier accepted entries are still usable"
        );
        let diagnostics = loaded.discovery_diagnostics().expect("runtime");
        assert!(
            diagnostics
                .items
                .iter()
                .all(|item| item.code != "pass_notice"),
            "no notice from the rejected pass: {diagnostics:?}"
        );
    }

    /// Mutates the marker on every call, so every attempt is rejected.
    struct MutateEveryCall {
        marker: std::path::PathBuf,
        calls: std::sync::atomic::AtomicUsize,
    }

    #[async_trait]
    impl InferProjectsHandler for MutateEveryCall {
        async fn infer_projects(
            &self,
            _ctx: &InferenceContext<'_>,
            req: InferProjectsRequest,
        ) -> Result<InferProjectsResponse, ProjectDiscoveryError> {
            let call =
                self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            std::fs::write(&self.marker, format!("{{\"call\": {call}}}"))
                .unwrap();
            Ok(InferProjectsResponse {
                results: req
                    .roots
                    .iter()
                    .map(|root| {
                        let mut result =
                            accepted_project(&root.root, "echo hi");
                        result.notices = vec![
                            serde_json::from_value(json!({
                                "code": "exhausted_notice",
                                "severity": "info",
                                "message": format!("exhausted-{call}"),
                            }))
                            .expect("valid notice"),
                        ];
                        result
                    })
                    .collect(),
            })
        }
    }

    #[tokio::test]
    async fn restart_exhaustion_publishes_nothing_and_leaks_no_notice() {
        let tmp = tempfile::tempdir().unwrap();
        let marker = solo_workspace(tmp.path());
        let cache = Arc::new(CountingCache::default());
        let Some(inputs) =
            crate::input_view_service::test_input_evidence(tmp.path())
        else {
            return;
        };
        let runtime = Arc::new(
            PluginDiscoveryRuntime::new(
                cached_javascript_registry(Arc::new(MutateEveryCall {
                    marker,
                    calls: std::sync::atomic::AtomicUsize::new(0),
                })),
                config(),
            )
            .with_input_view(Arc::new(inputs))
            .with_inference(cached_runtime(tmp.path(), cache.clone()))
            .with_max_restarts_for_test(1),
        );
        let error = solo_context(tmp.path(), runtime.clone())
            .load_project_configurations()
            .await
            .expect_err("every attempt mutates");
        assert_eq!(error.kind(), crate::ContextErrorKind::InputsChanged);
        assert_eq!(
            cache.publishes.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "an exhausted restart publishes nothing"
        );
        assert_eq!(runtime.budget().lock().unwrap().retained_bytes(), 0);

        let Some(inputs) =
            crate::input_view_service::test_input_evidence(tmp.path())
        else {
            return;
        };
        let fresh = Arc::new(
            PluginDiscoveryRuntime::new(
                cached_javascript_registry(Arc::new(Infer::default())),
                config(),
            )
            .with_input_view(Arc::new(inputs))
            .with_inference(cached_runtime(tmp.path(), cache.clone())),
        );
        let loaded = solo_context(tmp.path(), fresh)
            .into_loaded()
            .await
            .expect("a later load succeeds");
        let diagnostics = loaded.discovery_diagnostics().expect("runtime");
        assert!(
            diagnostics.items.is_empty(),
            "no notice from the exhausted attempts: {diagnostics:?}"
        );
    }

    #[tokio::test]
    async fn publish_failures_stay_one_warning_per_root() {
        let tmp = tempfile::tempdir().unwrap();
        solo_workspace(tmp.path());
        std::fs::write(
            tmp.path().join("workspace.omni.yaml"),
            "projects:\n  - solo/**\n  - app/**\nplugins:\n  - source: builtin\n    name: \"@omni/javascript\"\n",
        )
        .unwrap();
        std::fs::create_dir_all(tmp.path().join("app")).unwrap();
        std::fs::write(tmp.path().join("app/package.json"), "{}").unwrap();
        let cache = Arc::new(CountingCache::default());
        cache
            .fail_publish
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let Some(inputs) =
            crate::input_view_service::test_input_evidence(tmp.path())
        else {
            return;
        };
        let runtime = Arc::new(
            PluginDiscoveryRuntime::new(
                cached_javascript_registry(Arc::new(Infer::default())),
                config(),
            )
            .with_input_view(Arc::new(inputs))
            .with_inference(cached_runtime(tmp.path(), cache.clone())),
        );
        let loaded = solo_context(tmp.path(), runtime.clone())
            .into_loaded()
            .await
            .expect("publication is best-effort");
        let publishes =
            cache.publishes.load(std::sync::atomic::Ordering::SeqCst);
        assert_eq!(publishes, 2, "one failing publish per root");
        let diagnostics = loaded.discovery_diagnostics().expect("runtime");
        let writes: Vec<_> = diagnostics
            .items
            .iter()
            .filter(|item| {
                item.code == "plugin_host.inference_cache_write_failed"
            })
            .collect();
        assert_eq!(writes.len(), 2, "one warning per root: {diagnostics:?}");
        assert!(writes.iter().all(|item| item.count == 1));
        assert_ne!(writes[0].root, writes[1].root);

        cache
            .fail_publish
            .store(false, std::sync::atomic::Ordering::SeqCst);
        let hits = cache.hits.load(std::sync::atomic::Ordering::SeqCst);
        solo_context(tmp.path(), runtime)
            .into_loaded()
            .await
            .expect("a reload succeeds");
        assert_eq!(
            cache.hits.load(std::sync::atomic::Ordering::SeqCst),
            hits,
            "the failed publishes left no record to hit"
        );
    }

    #[tokio::test]
    async fn read_only_loads_write_no_inference_records() {
        let tmp = tempfile::tempdir().unwrap();
        solo_workspace(tmp.path());
        let cache = Arc::new(CountingCache::default());
        let Some(runtime) = toggled_runtime(
            tmp.path(),
            cache.clone(),
            Arc::new(Toggle::default()),
            b"module",
        ) else {
            return;
        };
        solo_context(tmp.path(), runtime.clone())
            .into_loaded_for_cache_prune(false)
            .await
            .expect("definitions-only prune load");
        solo_context(tmp.path(), runtime.clone())
            .into_loaded_for_cache_prune(true)
            .await
            .expect("read-only prune load");
        assert_eq!(
            cache.publishes.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "cache prune never publishes"
        );
        assert_eq!(runtime.budget().lock().unwrap().retained_bytes(), 0);

        solo_context(tmp.path(), runtime)
            .into_loaded()
            .await
            .expect("a normal load");
        assert!(cache.publishes.load(std::sync::atomic::Ordering::SeqCst) > 0);
    }

    #[tokio::test]
    async fn dangling_task_edge_fails_after_the_pass_and_publishes_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        solo_workspace(tmp.path());
        let cache = Arc::new(CountingCache::default());
        let toggle = Arc::new(Toggle::default());
        toggle.edge.store(true, std::sync::atomic::Ordering::SeqCst);
        let Some(runtime) = toggled_runtime(
            tmp.path(),
            cache.clone(),
            toggle.clone(),
            b"module",
        ) else {
            return;
        };
        let error = solo_context(tmp.path(), runtime.clone())
            .into_loaded()
            .await
            .map(|_| ())
            .expect_err("a task edge to a missing root fails the load");
        assert!(format!("{error}").contains("ghost"), "{error}");
        assert_eq!(
            cache.publishes.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "a dangling edge publishes nothing"
        );
        assert_eq!(runtime.budget().lock().unwrap().retained_bytes(), 0);

        toggle
            .edge
            .store(false, std::sync::atomic::Ordering::SeqCst);
        solo_context(tmp.path(), runtime)
            .into_loaded()
            .await
            .expect("a valid reload succeeds");
        assert!(cache.publishes.load(std::sync::atomic::Ordering::SeqCst) > 0);
    }

    #[tokio::test]
    async fn dangling_alias_fails_the_load_and_publishes_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        two_root_workspace(tmp.path());
        std::fs::write(
            tmp.path().join("app/project.omni.yaml"),
            "name: app\ntasks:\n  compile:\n    alias: gone\n",
        )
        .unwrap();
        let cache = Arc::new(CountingCache::default());
        let Some(runtime) = toggled_runtime(
            tmp.path(),
            cache.clone(),
            Arc::new(Toggle::default()),
            b"module",
        ) else {
            return;
        };
        let error = solo_context(tmp.path(), runtime)
            .into_loaded()
            .await
            .map(|_| ())
            .expect_err("a dangling alias fails the load");
        assert!(format!("{error}").contains("gone"), "{error}");
        assert_eq!(
            cache.publishes.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "a dangling alias publishes nothing"
        );
    }

    #[tokio::test]
    async fn repeated_accepted_warnings_fold_into_one_item_with_count_two() {
        let tmp = tempfile::tempdir().unwrap();
        solo_workspace(tmp.path());
        let toggle = Arc::new(Toggle::default());
        toggle
            .repeat
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let Some(runtime) = toggled_runtime(
            tmp.path(),
            Arc::new(CountingCache::default()),
            toggle,
            b"module",
        ) else {
            return;
        };
        let loaded = solo_context(tmp.path(), runtime)
            .into_loaded()
            .await
            .expect("warnings do not reject the pass");
        let diagnostics = loaded.discovery_diagnostics().expect("runtime");
        let folded: Vec<_> = diagnostics
            .items
            .iter()
            .filter(|item| item.code == "repeat_warning")
            .collect();
        assert_eq!(folded.len(), 1, "identical warnings fold: {diagnostics:?}");
        assert_eq!(folded[0].count, 2);
        assert_eq!(folded[0].activation.as_deref(), Some("@omni/javascript"));
    }

    #[tokio::test]
    async fn dangling_plugin_own_dependency_fails_validation_and_publishes_nothing()
     {
        let tmp = tempfile::tempdir().unwrap();
        solo_workspace(tmp.path());
        let cache = Arc::new(CountingCache::default());
        let toggle = Arc::new(Toggle::default());
        toggle.own.store(true, std::sync::atomic::Ordering::SeqCst);
        let Some(runtime) = toggled_runtime(
            tmp.path(),
            cache.clone(),
            toggle.clone(),
            b"module",
        ) else {
            return;
        };
        let error = solo_context(tmp.path(), runtime.clone())
            .into_loaded()
            .await
            .map(|_| ())
            .expect_err("a dangling plugin own dependency fails validation");
        assert!(format!("{error}").contains("missing"), "{error}");
        assert_eq!(
            cache.publishes.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "no .inference records"
        );
        assert_eq!(
            runtime.budget().lock().unwrap().retained_bytes(),
            0,
            "no provisional bytes"
        );

        toggle.own.store(false, std::sync::atomic::Ordering::SeqCst);
        let loaded = solo_context(tmp.path(), runtime)
            .into_loaded()
            .await
            .expect("a valid reload succeeds");
        let diagnostics = loaded.discovery_diagnostics().expect("runtime");
        assert!(
            diagnostics
                .items
                .iter()
                .all(|item| item.code != "pass_notice"),
            "no notices from the rejected pass: {diagnostics:?}"
        );
    }

    #[tokio::test]
    async fn a_marker_missing_from_the_classification_rejects_the_pass() {
        let tmp = tempfile::tempdir().unwrap();
        let marker = solo_workspace(tmp.path());
        let Some(inputs) =
            crate::input_view_service::test_input_evidence(tmp.path())
        else {
            return;
        };
        let runtime = Arc::new(
            PluginDiscoveryRuntime::new(
                cached_javascript_registry(Arc::new(Infer::default())),
                config(),
            )
            .with_input_view(Arc::new(inputs)),
        );
        let mut roots = solo_roots(&marker);
        roots.roots[0].markers.clear();
        let bootstrap = runtime.begin_load();
        let Err(error) = runtime
            .inferred_projects(
                tmp.path(),
                &roots,
                &bootstrap,
                &BTreeMap::new(),
                &workspace_load_inputs(
                    &runtime,
                    Some(&named_javascript_workspace()),
                    Path::new("."),
                    Path::new("."),
                )
                .unwrap(),
                None,
                None,
            )
            .await
        else {
            panic!("a declared marker the classification missed rejects");
        };
        assert_eq!(error.kind(), crate::ContextErrorKind::InputsChanged);
    }

    #[tokio::test]
    async fn prepared_drop_releases_provisional_bytes_after_accept() {
        let tmp = tempfile::tempdir().unwrap();
        let marker = solo_workspace(tmp.path());
        let cache = Arc::new(CountingCache::default());
        let handler = Arc::new(Infer::default());
        let Some(inputs) =
            crate::input_view_service::test_input_evidence(tmp.path())
        else {
            return;
        };
        let runtime = Arc::new(
            PluginDiscoveryRuntime::new(
                cached_javascript_registry(handler),
                config(),
            )
            .with_input_view(Arc::new(inputs))
            .with_inference(cached_runtime(tmp.path(), cache.clone())),
        );
        let roots = solo_roots(&marker);
        let bootstrap = runtime.begin_load();
        let prepared = runtime
            .inferred_projects(
                tmp.path(),
                &roots,
                &bootstrap,
                &BTreeMap::new(),
                &workspace_load_inputs(
                    &runtime,
                    Some(&named_javascript_workspace()),
                    Path::new("."),
                    Path::new("."),
                )
                .unwrap(),
                None,
                None,
            )
            .await
            .unwrap();
        assert!(
            runtime.budget().lock().unwrap().retained_bytes() > 0,
            "the accepted pass holds its provisional bytes before release"
        );
        drop(prepared);
        assert_eq!(runtime.budget().lock().unwrap().retained_bytes(), 0);
        assert_eq!(
            cache.publishes.load(std::sync::atomic::Ordering::SeqCst),
            0
        );
    }

    fn discovery_registrations_for_test(
        handler: Arc<dyn InferProjectsHandler>,
    ) -> Vec<ActivationRegistration> {
        cached_javascript_registry(handler).registrations().to_vec()
    }

    fn discovery_context_for_test(
        root: &Path,
        enable_inference_cache: bool,
    ) -> crate::Context<RealSys> {
        crate::Context::new(
            RealSys,
            "dev",
            root,
            false,
            ".omni",
            None,
            &TracingConfig::disabled(),
        )
        .unwrap()
        .with_plugin_discovery(
            discovery_registrations_for_test(Arc::new(Infer::default())),
            config(),
            DiscoveryOptions {
                enable_inference_cache,
                ..DiscoveryOptions::default()
            },
        )
        .unwrap()
    }

    fn contains_inference_dir(dir: &Path) -> bool {
        std::fs::read_dir(dir).is_ok_and(|entries| {
            entries.flatten().any(|entry| {
                entry.file_name() == ".inference"
                    || (entry.path().is_dir()
                        && contains_inference_dir(&entry.path()))
            })
        })
    }

    #[tokio::test]
    async fn a_reloaded_context_loads_into_its_own_cache_dir() {
        let tmp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(tmp.path()).unwrap();
        solo_workspace(&root);
        let original = discovery_context_for_test(&root, true);
        let original_dir = original.cache_dir();
        let runtime = original.plugin_discovery_for_test().unwrap().clone();
        std::fs::write(root.join("worktree.omni.yaml"), "cache: {dir: shared}")
            .unwrap();
        let changed = original.reload().unwrap();
        let changed_dir = changed.cache_dir();
        assert_ne!(original_dir, changed_dir);

        original.load_project_configurations().await.unwrap();
        assert_eq!(runtime.bound_cache_dir_for_test(), Some(original_dir));
        changed.load_project_configurations().await.unwrap();
        assert_eq!(runtime.bound_cache_dir_for_test(), Some(changed_dir));
    }

    #[test]
    fn rebinding_the_inference_store_swaps_the_cache_and_keeps_the_runtime() {
        let tmp = tempfile::tempdir().unwrap();
        let runtime = runtime_with(HostRegistry::new())
            .with_discovery_root_inner(tmp.path().to_path_buf())
            .with_inference_store_inner(inference_store_inner(
                &tmp.path().join("first"),
                tmp.path(),
            ));
        let before = runtime.inference_cache_for_test().unwrap();
        runtime.rebind_inference_cache_dir(&tmp.path().join("second"));
        let after = runtime.inference_cache_for_test().unwrap();
        assert!(
            !Arc::ptr_eq(&before, &after),
            "the store follows the new dir"
        );

        let injected = omni_cache::inference::MemoryInferenceCache::default();
        let injected_runtime = runtime_with(HostRegistry::new())
            .with_discovery_root_inner(tmp.path().to_path_buf())
            .with_inference(InferenceRuntime {
                cache: Arc::new(injected),
                ..inference_store_inner(&tmp.path().join("first"), tmp.path())
            });
        let kept = injected_runtime.inference_cache_for_test().unwrap();
        injected_runtime.rebind_inference_cache_dir(&tmp.path().join("second"));
        assert!(
            Arc::ptr_eq(
                &kept,
                &injected_runtime.inference_cache_for_test().unwrap()
            ),
            "an injected store is never replaced on reload"
        );

        let unbound = runtime_with(HostRegistry::new());
        unbound.rebind_inference_cache_dir(&tmp.path().join("third"));
        assert!(unbound.inference_cache_for_test().is_none());
    }

    #[tokio::test]
    async fn discovery_zero_plugin_runtime_matches_the_baseline() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(
            tmp.path().join("workspace.omni.yaml"),
            "projects:\n  - app/**\n",
        )
        .unwrap();
        std::fs::create_dir_all(tmp.path().join("app")).unwrap();
        std::fs::write(
            tmp.path().join("app/project.omni.yaml"),
            "name: app\ntasks:\n  build:\n    exec: echo hi\n",
        )
        .unwrap();
        let plain = |root: &Path| {
            crate::Context::new(
                RealSys,
                "dev",
                root,
                false,
                ".omni",
                None,
                &TracingConfig::disabled(),
            )
            .unwrap()
        };
        let baseline = plain(tmp.path()).load_project_configurations().await;
        let production = discovery_context_empty_for_test(tmp.path(), true)
            .load_project_configurations()
            .await;
        assert_eq!(baseline.unwrap(), production.unwrap());

        std::fs::create_dir_all(tmp.path().join("api")).unwrap();
        std::fs::write(
            tmp.path().join("api/project.omni.yaml"),
            "name: api\ntasks:\n  test:\n    exec: echo test\n",
        )
        .unwrap();
        std::fs::write(
            tmp.path().join("workspace.omni.yaml"),
            "projects:\n  - app/**\n  - api/**\n",
        )
        .unwrap();
        let baseline = plain(tmp.path()).load_project_configurations().await;
        let discovery_context =
            discovery_context_empty_for_test(tmp.path(), true);
        let loaded = discovery_context
            .clone()
            .into_loaded()
            .await
            .expect("attached load");
        assert_eq!(
            baseline.unwrap(),
            discovery_context
                .load_project_configurations()
                .await
                .unwrap(),
            "mutated inputs match the baseline"
        );
        let metrics =
            loaded.retained_discovery().expect("retained data").metrics;
        assert_eq!(metrics, omni_plugin_host::HostMetrics::default());
        assert!(
            !contains_inference_dir(tmp.path()),
            "a zero-plugin attached runtime writes no .inference records"
        );
    }

    fn discovery_context_empty_for_test(
        root: &Path,
        enable_inference_cache: bool,
    ) -> crate::Context<RealSys> {
        crate::Context::new(
            RealSys,
            "dev",
            root,
            false,
            ".omni",
            None,
            &TracingConfig::disabled(),
        )
        .unwrap()
        .with_plugin_discovery(
            Vec::new(),
            config(),
            DiscoveryOptions {
                enable_inference_cache,
                ..DiscoveryOptions::default()
            },
        )
        .unwrap()
    }

    fn solo_cache_enabled(finalized: &[FinalizedProject]) -> serde_json::Value {
        let project = finalized
            .iter()
            .find(|candidate| candidate.config.name == "solo")
            .expect("solo");
        let value = serde_json::to_value(&project.task_cache).unwrap();
        value
            .as_object()
            .unwrap()
            .iter()
            .find(|(key, _)| key.ends_with("::build"))
            .map(|(_, cache)| cache["enabled"].clone())
            .expect("build cache")
    }

    #[tokio::test]
    async fn discovery_reload_applies_workspace_edits_and_keeps_the_runtime() {
        let tmp = tempfile::tempdir().unwrap();
        let config_path = tmp.path().join("workspace.omni.yaml");
        std::fs::write(
            &config_path,
            "projects:\n  - solo/**\nplugins:\n  - source: builtin\n    name: \"@omni/javascript\"\n    id: frontend\n    modules:\n      project_discovery:\n        options:\n          mode: strict\n",
        )
        .unwrap();
        Tree::new()
            .file("solo/package.json", "{}")
            .write_to(tmp.path());
        let context = discovery_context_for_test(tmp.path(), false);
        let runtime = context.plugin_discovery_for_test().unwrap().clone();
        context.load_project_configurations().await.unwrap();
        assert_eq!(
            runtime.configured_for_test(),
            vec![(
                "frontend".to_owned(),
                BTreeMap::from([("mode".to_owned(), json!("strict"))])
            )]
        );

        std::fs::write(
            &config_path,
            "projects:\n  - solo/**\nplugins:\n  - source: builtin\n    name: \"@omni/javascript\"\n    id: web\n    modules:\n      project_discovery:\n        options:\n          mode: lax\n",
        )
        .unwrap();
        let reloaded = context.reload().unwrap();
        reloaded.load_project_configurations().await.unwrap();
        assert_eq!(
            runtime.configured_for_test(),
            vec![(
                "web".to_owned(),
                BTreeMap::from([("mode".to_owned(), json!("lax"))])
            )],
            "the reload applies the edited alias and options"
        );
        let after = reloaded.plugin_discovery_for_test().unwrap();
        assert!(Arc::ptr_eq(&runtime, after), "the runtime is shared");

        std::fs::write(
            &config_path,
            "projects:\n  - solo/**\nplugins:\n  - source: builtin\n    name: \"@omni/javascript\"\n    enabled: false\n",
        )
        .unwrap();
        let disabled = reloaded.reload().unwrap();
        disabled.load_project_configurations().await.unwrap();
        assert_eq!(
            runtime.configured_for_test(),
            Vec::new(),
            "a disabled entry omits its registration on reload"
        );
        let last = disabled.plugin_discovery_for_test().unwrap();
        assert!(Arc::ptr_eq(&runtime.budget(), &last.budget()));
        assert!(Arc::ptr_eq(
            &runtime.input_budget().unwrap(),
            &last.input_budget().unwrap()
        ));
        runtime.cancellation().cancel();
        assert!(
            last.cancellation().is_cancelled(),
            "the reloaded runtime observes the same cancellation handle"
        );
    }

    #[tokio::test]
    async fn discovery_defaults_edit_reaches_the_next_reload() {
        let tmp = tempfile::tempdir().unwrap();
        let config_path = tmp.path().join("workspace.omni.yaml");
        let with_defaults = |enabled: bool| {
            format!(
                "projects:\n  - solo/**\nplugins:\n  - source: builtin\n    name: \"@omni/javascript\"\n    modules:\n      project_discovery:\n        defaults:\n          tasks:\n            cache:\n              enabled: {enabled}\n"
            )
        };
        std::fs::write(&config_path, with_defaults(true)).unwrap();
        Tree::new()
            .file("solo/package.json", "{}")
            .write_to(tmp.path());
        let context = discovery_context_for_test(tmp.path(), false);
        let first = context.finalized_projects_for_parity().await.unwrap();
        assert_eq!(solo_cache_enabled(&first), json!(true));

        std::fs::write(&config_path, with_defaults(false)).unwrap();
        let reloaded = context.reload().unwrap();
        let second = reloaded.finalized_projects_for_parity().await.unwrap();
        assert_eq!(
            solo_cache_enabled(&second),
            json!(false),
            "the defaults edit is used by the next load"
        );
    }

    #[tokio::test]
    async fn discovery_apply_edit_reaches_the_next_reload() {
        let tmp = tempfile::tempdir().unwrap();
        let config_path = tmp.path().join("workspace.omni.yaml");
        let apply_path = tmp.path().join("configs/js.omni.yaml");
        std::fs::create_dir_all(tmp.path().join("configs")).unwrap();
        std::fs::write(
            &config_path,
            "projects:\n  - solo/**\nplugins:\n  - source: builtin\n    name: \"@omni/javascript\"\n    modules:\n      project_discovery:\n        apply:\n          - ./configs/js.omni.yaml\n",
        )
        .unwrap();
        std::fs::write(
            &apply_path,
            "tasks:\n  build:\n    description: first\n",
        )
        .unwrap();
        Tree::new()
            .file("solo/package.json", "{}")
            .write_to(tmp.path());
        let context = discovery_context_for_test(tmp.path(), false);
        let first = context.load_project_configurations().await.unwrap();
        assert_eq!(
            task_description(&first, "solo", "build").as_deref(),
            Some("first")
        );

        std::fs::write(
            &apply_path,
            "tasks:\n  build:\n    description: second\n",
        )
        .unwrap();
        let reloaded = context.reload().unwrap();
        let second = reloaded.load_project_configurations().await.unwrap();
        assert_eq!(
            task_description(&second, "solo", "build").as_deref(),
            Some("second"),
            "the edited apply value is used by the next load"
        );
    }

    #[tokio::test]
    async fn discovery_tightened_containment_misses_the_old_scope() {
        let tmp = tempfile::tempdir().unwrap();
        let config_path = tmp.path().join("workspace.omni.yaml");
        let with_limit = |bytes: u64| {
            format!(
                "projects:\n  - solo/**\nplugins:\n  - source: builtin\n    name: \"@omni/javascript\"\ncontainment:\n  limits:\n    fs:\n      read:\n        max_file_bytes: {bytes}\n"
            )
        };
        std::fs::write(&config_path, with_limit(4096)).unwrap();
        Tree::new()
            .file("solo/package.json", "{}")
            .write_to(tmp.path());
        if crate::input_view_service::test_input_evidence(tmp.path()).is_none()
        {
            return;
        }
        let context = discovery_context_for_test(tmp.path(), true);
        let cold = context.clone().into_loaded().await.unwrap();
        let cold = cold.retained_discovery().unwrap().metrics;
        assert!(cold.dispatches > 0, "the cold load dispatches");

        let warm = context.clone().into_loaded().await.unwrap();
        let warm = warm.retained_discovery().unwrap().metrics;
        assert!(warm.inference_hits > 0, "the same identity hits");
        assert_eq!(warm.dispatches, 0);

        std::fs::write(&config_path, with_limit(2048)).unwrap();
        let reloaded = context.reload().unwrap();
        let tightened = reloaded.into_loaded().await.unwrap();
        let tightened = tightened.retained_discovery().unwrap().metrics;
        assert_eq!(
            tightened.inference_hits, 0,
            "a tighter ceiling moves identity, so the old record is not reused"
        );
        assert!(tightened.dispatches > 0, "the handler reruns");
    }

    #[tokio::test]
    async fn discovery_dependency_binding_edit_reaches_graph_on_reload() {
        let tmp = tempfile::tempdir().unwrap();
        let config_path = tmp.path().join("workspace.omni.yaml");
        std::fs::write(
            &config_path,
            "projects:\n  - solo/**\nplugins:\n  - source: builtin\n    name: \"@omni/javascript\"\n",
        )
        .unwrap();
        Tree::new()
            .file("solo/package.json", "{}")
            .write_to(tmp.path());
        let context = discovery_context_for_test(tmp.path(), false);
        context.load_project_configurations().await.unwrap();

        std::fs::write(
            &config_path,
            "projects:\n  - solo/**\nplugins:\n  - source: builtin\n    name: \"@omni/javascript\"\n    modules:\n      project_discovery:\n        dependency_bindings:\n          javascript: \"@omni/javascript\"\n",
        )
        .unwrap();
        let reloaded = context.reload().unwrap();
        let error = reloaded.load_project_configurations().await.unwrap_err();
        assert_eq!(error.kind(), crate::ContextErrorKind::PluginBinding);
        assert!(
            format!("{error}").contains("undeclared dependency slot"),
            "the reloaded binding reached graph construction: {error}"
        );
    }

    #[tokio::test]
    async fn discovery_capability_tightening_misses_the_old_scope() {
        let tmp = tempfile::tempdir().unwrap();
        let config_path = tmp.path().join("workspace.omni.yaml");
        let plain = "projects:\n  - solo/**\nplugins:\n  - source: builtin\n    name: \"@omni/javascript\"\n";
        let tightened = format!(
            "{plain}capabilities:\n  rules:\n    - access: deny\n      domain: fs.read\n      patterns: [\"@workspace/secret/**\"]\n"
        );
        std::fs::write(&config_path, plain).unwrap();
        Tree::new()
            .file("solo/package.json", "{}")
            .write_to(tmp.path());
        if crate::input_view_service::test_input_evidence(tmp.path()).is_none()
        {
            return;
        }
        let context = discovery_context_for_test(tmp.path(), true);
        let cold = context.clone().into_loaded().await.unwrap();
        assert_eq!(cold.retained_discovery().unwrap().metrics.dispatches, 1);
        let warm = context.clone().into_loaded().await.unwrap();
        assert!(warm.retained_discovery().unwrap().metrics.inference_hits > 0);

        std::fs::write(&config_path, tightened).unwrap();
        let reloaded = context.reload().unwrap();
        let after = reloaded.into_loaded().await.unwrap();
        let metrics = after.retained_discovery().unwrap().metrics;
        assert_eq!(metrics.inference_hits, 0, "the old scope is not reused");
        assert_eq!(metrics.dispatches, 1, "the handler reruns once");
    }

    #[tokio::test]
    async fn discovery_builds_and_runs_live_when_containment_is_unsupported() {
        let _unsupported =
            crate::input_view_service::TestContainmentUnsupported::new();
        let tmp = tempfile::tempdir().unwrap();
        solo_workspace(tmp.path());
        let context = discovery_context_for_test(tmp.path(), true);
        let loaded = context.into_loaded().await.unwrap();
        let metrics = loaded.retained_discovery().unwrap().metrics;
        assert!(metrics.dispatches > 0, "the pass runs live");
        assert_eq!(metrics.inference_lookups, 0, "no inference without a view");
        assert!(
            !contains_inference_dir(tmp.path()),
            "no inference records are written without a view"
        );
    }

    #[tokio::test]
    async fn a_live_apply_file_reaches_the_finalized_project() {
        let _unsupported =
            crate::input_view_service::TestContainmentUnsupported::new();
        let tmp = tempfile::tempdir().unwrap();
        apply_workspace(tmp.path());
        let context = discovery_context_for_test(tmp.path(), false);
        let projects = context.load_project_configurations().await.unwrap();
        assert_eq!(
            task_description(&projects, "solo", "build").as_deref(),
            Some("applied"),
            "the live apply read the selected file into the finalized project"
        );
    }

    #[tokio::test]
    async fn a_denied_apply_file_keeps_the_input_view_code() {
        use omni_diagnostic::Diagnostic as _;
        let tmp = tempfile::tempdir().unwrap();
        apply_workspace(tmp.path());
        std::fs::write(
            tmp.path().join("workspace.omni.yaml"),
            "projects:\n  - solo/**\nplugins:\n  - source: builtin\n    name: \"@omni/javascript\"\n    modules:\n      project_discovery:\n        apply:\n          - ./configs/js.omni.yaml\ncapabilities:\n  rules:\n    - access: deny\n      domain: fs.read\n      patterns: [\"@workspace/configs/js.omni.yaml\"]\n",
        )
        .unwrap();
        let Some(runtime) = runtime_with_test_inputs(
            tmp.path(),
            javascript_registry_for_test(Arc::new(Infer::default())),
        ) else {
            return;
        };
        let error = solo_context(tmp.path(), runtime)
            .load_project_configurations()
            .await
            .expect_err("the denied apply read fails the load");
        assert_eq!(error.0.code(), "input_view.denied", "{error}");
    }

    #[tokio::test]
    async fn an_ignored_marker_beside_an_apply_file_does_not_fail_an_unchanged_load()
     {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(
            tmp.path().join("workspace.omni.yaml"),
            "projects:\n  - solo/**\nplugins:\n  - source: builtin\n    name: \"@omni/javascript\"\n    modules:\n      project_discovery:\n        apply:\n          - ./solo/js.omni.yaml\n",
        )
        .unwrap();
        std::fs::write(tmp.path().join(".omniignore"), "package-lock.json\n")
            .unwrap();
        Tree::new()
            .file("solo/package.json", "{}")
            .write_to(tmp.path());
        std::fs::write(tmp.path().join("solo/package-lock.json"), "{}")
            .unwrap();
        std::fs::write(
            tmp.path().join("solo/js.omni.yaml"),
            "tasks:\n  build:\n    description: applied\n",
        )
        .unwrap();
        let manifest: PluginManifest = serde_json::from_value(json!({
            "name": "@omni/javascript",
            "version": "1.0.0",
            "protocol": ">=0.1.0, <0.2.0",
            "runtime": "native",
            "entry": "plugin.js",
            "modules": {
                "project_discovery": {
                    "api": ">=0.1.0, <0.2.0",
                    "hooks": ["infer-projects"],
                    "package_systems": {"publishes": ["npm"]},
                    "discovery": {
                        "markers": ["package.json", "package-lock.json"]
                    }
                }
            }
        }))
        .unwrap();
        let mut host_registry = HostRegistry::new();
        register(
            &mut host_registry,
            manifest,
            ProjectDiscoveryHandlers {
                infer_projects: Some(Arc::new(Infer::default())),
                ..ProjectDiscoveryHandlers::default()
            },
        );
        let Some(runtime) = runtime_with_test_inputs(tmp.path(), host_registry)
        else {
            return;
        };
        let projects = solo_context(tmp.path(), runtime)
            .load_project_configurations()
            .await
            .expect(
                "an ignored lockfile beside the apply file is not a change",
            );
        assert_eq!(
            task_description(&projects, "solo", "build").as_deref(),
            Some("applied")
        );
    }

    #[tokio::test]
    async fn repeated_unmatched_entries_are_deduplicated_and_capped() {
        let tmp = tempfile::tempdir().unwrap();
        solo_workspace(tmp.path());
        let mut plugins = String::from(
            "plugins:\n  - source: builtin\n    name: \"@omni/javascript\"\n",
        );
        for index in 0..70 {
            plugins.push_str(&format!(
                "  - source: builtin\n    name: \"@omni/missing-{index}\"\n"
            ));
        }
        std::fs::write(
            tmp.path().join("workspace.omni.yaml"),
            format!("projects:\n  - solo/**\n{plugins}"),
        )
        .unwrap();
        let Some(runtime) = runtime_with_test_inputs(
            tmp.path(),
            javascript_registry_for_test(Arc::new(Infer::default())),
        ) else {
            return;
        };
        let loaded = solo_context(tmp.path(), runtime)
            .into_loaded()
            .await
            .expect("unmatched entries do not fail the load");
        let diagnostics = loaded.discovery_diagnostics().expect("runtime");
        assert!(
            diagnostics.items.len() <= MAX_DISCOVERY_DIAGNOSTICS,
            "the cap bounds the retained warnings: {}",
            diagnostics.items.len()
        );
        assert!(diagnostics.omitted > 0, "the dropped warnings are counted");
        assert!(
            diagnostics
                .items
                .iter()
                .any(|item| item.code == "workspace.plugin_unmatched"),
            "{diagnostics:?}"
        );
    }

    #[tokio::test]
    async fn a_cancel_raised_during_publication_stops_the_remaining_records() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(
            tmp.path().join("workspace.omni.yaml"),
            "projects:\n  - solo/**\n  - other/**\nplugins:\n  - source: builtin\n    name: \"@omni/javascript\"\n",
        )
        .unwrap();
        for dir in ["solo", "other"] {
            std::fs::create_dir_all(tmp.path().join(dir)).unwrap();
            std::fs::write(tmp.path().join(dir).join("package.json"), "{}")
                .unwrap();
        }
        let Some(inputs) =
            crate::input_view_service::test_input_evidence(tmp.path())
        else {
            return;
        };
        let cancellation = DiscoveryCancellation::default();
        let cache = Arc::new(CountingCache::default());
        *cache.cancel_on_publish.lock().unwrap() =
            Some(cancellation.input_handle());
        let runtime = Arc::new(
            PluginDiscoveryRuntime::new(
                cached_javascript_registry(Arc::new(Infer::default())),
                config(),
            )
            .with_input_view(Arc::new(inputs))
            .with_cancellation(cancellation)
            .with_inference(cached_runtime(tmp.path(), cache.clone())),
        );
        let Err(error) = solo_context(tmp.path(), runtime).into_loaded().await
        else {
            panic!("a cancel during publication cancels the load");
        };
        assert_eq!(
            error.kind(),
            crate::ContextErrorKind::PluginDiscoveryCancelled
        );
        assert_eq!(
            cache.publishes.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "the record in flight is written and the rest are not"
        );
    }

    fn root_index_at(rel: &str, marker: &Path) -> RootIndex {
        RootIndex {
            roots: vec![crate::project_discovery::RootCandidate {
                root: omni_path_utils::ProjectRootId::new(
                    omni_path_utils::WorkspacePath::parse(rel).unwrap(),
                ),
                root_dir: marker.parent().unwrap().to_path_buf(),
                explicit_file: None,
                markers: vec![crate::project_discovery::MarkerHit {
                    activation: "@omni/javascript".into(),
                    marker: "package.json".into(),
                    kind: omni_plugin_configurations::MarkerKind::Project,
                    file: marker.to_path_buf(),
                }],
                kind: RootKind::InferredOnly,
                eligible_activations: BTreeSet::from([
                    "@omni/javascript".to_owned()
                ]),
                unselected_markers: BTreeSet::new(),
            }],
            unindexed_explicit_files: Vec::new(),
        }
    }

    /// A javascript registration whose declared markers include a lockfile.
    fn lockfile_registry(
        handler: Arc<dyn InferProjectsHandler>,
    ) -> HostRegistry {
        let manifest: PluginManifest = serde_json::from_value(json!({
            "name": "@omni/javascript",
            "version": "1.0.0",
            "protocol": ">=0.1.0, <0.2.0",
            "runtime": "native",
            "entry": "plugin.js",
            "modules": {"project_discovery": {
                "api": ">=0.1.0, <0.2.0",
                "hooks": ["infer-projects"],
                "package_systems": {"publishes": ["npm"]},
                "discovery": {"markers": ["package.json", "package-lock.json"]}
            }}
        }))
        .unwrap();
        let mut host_registry = HostRegistry::new();
        register(
            &mut host_registry,
            manifest,
            ProjectDiscoveryHandlers {
                infer_projects: Some(handler),
                ..ProjectDiscoveryHandlers::default()
            },
        );
        host_registry
    }

    #[tokio::test]
    async fn a_malformed_ignore_line_leaves_a_neighbouring_marker_selected() {
        let tmp = tempfile::tempdir().unwrap();
        solo_workspace(tmp.path());
        std::fs::write(tmp.path().join("solo/package-lock.json"), "{}")
            .unwrap();
        std::fs::write(tmp.path().join(".omniignore"), "[z-a]\n").unwrap();
        let Some(inputs) =
            crate::input_view_service::test_input_evidence(tmp.path())
        else {
            return;
        };
        let runtime = Arc::new(
            PluginDiscoveryRuntime::new(
                lockfile_registry(Arc::new(Infer::default())),
                config(),
            )
            .with_input_view(Arc::new(inputs)),
        );
        let context = solo_context(tmp.path(), runtime.clone());
        let paths = context.discover_project_paths().await.unwrap();
        assert!(
            paths
                .marker_hits()
                .iter()
                .any(|hit| hit.file.ends_with("solo/package-lock.json")),
            "the walk skips the malformed line and selects the lockfile"
        );
        for _ in 0..2 {
            solo_context(tmp.path(), runtime.clone())
                .load_project_configurations()
                .await
                .expect(
                    "the unchanged workspace loads with the lockfile selected",
                );
        }
    }

    // macOS file systems reject non-UTF-8 names, so the on-disk setup cannot run there.
    #[cfg(all(unix, not(target_os = "macos")))]
    #[tokio::test]
    async fn a_non_utf8_project_directory_is_a_typed_error_on_every_load() {
        use std::os::unix::ffi::OsStrExt;
        let tmp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(tmp.path()).unwrap();
        std::fs::write(
            root.join("workspace.omni.yaml"),
            "projects:\n  - \"**\"\nplugins:\n  - source: builtin\n    name: \"@omni/javascript\"\n",
        )
        .unwrap();
        Tree::new().file("solo/package.json", "{}").write_to(&root);
        std::fs::write(root.join("solo/package-lock.json"), "{}").unwrap();
        std::fs::create_dir_all(root.join(".git")).unwrap();
        std::fs::write(root.join(".gitignore"), "package-lock.json\n").unwrap();
        let non_utf8 = root.join(std::ffi::OsStr::from_bytes(b"bad\xff"));
        std::fs::create_dir_all(&non_utf8).unwrap();
        std::fs::write(non_utf8.join("package.json"), "{}").unwrap();
        let runtime = Arc::new(PluginDiscoveryRuntime::new(
            lockfile_registry(Arc::new(Infer::default())),
            config(),
        ));
        let context = crate::Context::new(
            RealSys,
            "dev",
            &root,
            false,
            ".omni",
            None,
            &TracingConfig::disabled(),
        )
        .unwrap()
        .with_plugin_discovery_runtime(runtime);
        for _ in 0..2 {
            let error = context
                .load_project_configurations()
                .await
                .expect_err("a project marker in a non-UTF-8 directory is not representable");
            assert_eq!(
                error.kind(),
                crate::ContextErrorKind::ProjectRootNotRepresentable,
                "{error}"
            );
        }
    }

    #[tokio::test]
    async fn a_custom_walk_reselects_with_its_own_selection_policy() {
        let tmp = tempfile::tempdir().unwrap();
        solo_workspace(tmp.path());
        std::fs::write(tmp.path().join("solo/package-lock.json"), "{}")
            .unwrap();
        let walker = dir_walker::impls::IgnoreRealDirWalker::new_with_config(
            dir_walker::impls::IgnoreRealDirWalkerConfig::builder()
                .standard_filters(true)
                .custom_ignore_filenames(vec![
                    crate::constants::OMNI_IGNORE.to_string(),
                ])
                .filter_entry(|entry| {
                    !entry.path().ends_with("solo/package-lock.json")
                })
                .build(),
        );
        let runtime = Arc::new(PluginDiscoveryRuntime::new(
            lockfile_registry(Arc::new(Infer::default())),
            config(),
        ));
        solo_context(tmp.path(), runtime)
            .into_loaded_with_walker(&walker)
            .await
            .expect("the walker that excludes the lockfile is consistent on both walks");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_backslash_directory_does_not_match_a_real_marker_path() {
        let tmp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(tmp.path()).unwrap();
        std::fs::write(
            root.join("workspace.omni.yaml"),
            "projects:\n  - \"**\"\nplugins:\n  - source: builtin\n    name: \"@omni/javascript\"\n",
        )
        .unwrap();
        std::fs::create_dir_all(root.join("solo/sub")).unwrap();
        std::fs::write(root.join("solo/sub/package.json"), "{}").unwrap();
        std::fs::write(root.join("solo/sub/package-lock.json"), "{}").unwrap();
        std::fs::create_dir_all(root.join(".git")).unwrap();
        std::fs::write(root.join(".gitignore"), "solo/sub/package-lock.json\n")
            .unwrap();
        let literal = root.join("solo\\sub");
        std::fs::create_dir_all(&literal).unwrap();
        std::fs::write(literal.join("package-lock.json"), "{}").unwrap();
        let runtime = Arc::new(PluginDiscoveryRuntime::new(
            lockfile_registry(Arc::new(Infer::default())),
            config(),
        ));
        crate::Context::new(
            RealSys,
            "dev",
            &root,
            false,
            ".omni",
            None,
            &TracingConfig::disabled(),
        )
        .unwrap()
        .with_plugin_discovery_runtime(runtime)
        .load_project_configurations()
        .await
        .expect(
            "a literal backslash directory is not the real solo/sub marker",
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_non_utf8_marker_hit_never_matches_a_declared_marker_path() {
        use std::os::unix::ffi::OsStrExt;
        let root = Path::new("/ws");
        let hit = |file: &str| crate::project_discovery::MarkerHit {
            activation: "@omni/javascript".into(),
            marker: "package-lock.json".into(),
            kind: omni_plugin_configurations::MarkerKind::Evidence,
            file: std::path::PathBuf::from(file),
        };
        let non_utf8 = std::ffi::OsStr::from_bytes(b"bad\xff");
        let non_utf8_hit = crate::project_discovery::MarkerHit {
            file: root.join(non_utf8).join("package-lock.json"),
            ..hit("/ws/solo/package-lock.json")
        };
        let paths = crate::context::selected_marker_paths(
            root,
            &[hit("/ws/solo/package-lock.json"), non_utf8_hit],
        )
        .expect("a non-UTF-8 evidence hit is skipped, not an error");
        assert_eq!(paths, vec!["solo/package-lock.json".to_owned()]);
    }

    #[cfg(unix)]
    #[test]
    fn a_non_utf8_project_marker_hit_fails_the_reselect() {
        use std::os::unix::ffi::OsStrExt;
        let root = Path::new("/ws");
        let project_hit = crate::project_discovery::MarkerHit {
            activation: "@omni/javascript".into(),
            marker: "package.json".into(),
            kind: omni_plugin_configurations::MarkerKind::Project,
            file: root
                .join(std::ffi::OsStr::from_bytes(b"bad\xff"))
                .join("package.json"),
        };
        let error = crate::context::selected_marker_paths(root, &[project_hit])
            .expect_err("a non-UTF-8 project marker fails the reselect");
        assert_eq!(
            error.kind(),
            crate::ContextErrorKind::ProjectRootNotRepresentable
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_marker_linked_into_the_cache_stays_unselected_on_the_first_load()
    {
        let tmp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(tmp.path()).unwrap();
        solo_workspace(&root);
        std::fs::create_dir_all(root.join("cache")).unwrap();
        std::fs::write(root.join("cache/lock.json"), "{}").unwrap();
        std::os::unix::fs::symlink(
            root.join("cache/lock.json"),
            root.join("solo/package-lock.json"),
        )
        .unwrap();
        let runtime = Arc::new(PluginDiscoveryRuntime::new(
            lockfile_registry(Arc::new(Infer::default())),
            config(),
        ));
        let context = crate::Context::new_with_cache_dir(
            RealSys,
            "dev",
            &root,
            false,
            ".omni",
            None,
            &TracingConfig::disabled(),
            Some(root.join("cache")),
        )
        .unwrap()
        .with_plugin_discovery_runtime(runtime);
        let paths = context.discover_project_paths().await.unwrap();
        assert!(
            paths
                .marker_hits()
                .iter()
                .all(|hit| !hit.file.ends_with("package-lock.json")),
            "a marker whose target is in the cache is not selected"
        );
        context
            .load_project_configurations()
            .await
            .expect("the unchanged workspace loads on the first try");
    }

    #[tokio::test]
    async fn a_marker_ignored_at_classification_that_becomes_selected_rejects_the_pass()
     {
        let tmp = tempfile::tempdir().unwrap();
        solo_workspace(tmp.path());
        std::fs::write(tmp.path().join("solo/package-lock.json"), "{}")
            .unwrap();
        std::fs::create_dir_all(tmp.path().join(".git")).unwrap();
        std::fs::write(tmp.path().join(".gitignore"), "package-lock.json\n")
            .unwrap();
        let Some(inputs) =
            crate::input_view_service::test_input_evidence(tmp.path())
        else {
            return;
        };
        let gitignore = tmp.path().join(".gitignore");
        let attempts = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let seen = attempts.clone();
        let runtime = Arc::new(
            PluginDiscoveryRuntime::new(
                lockfile_registry(Arc::new(Infer::default())),
                config(),
            )
            .with_input_view(Arc::new(inputs))
            .with_attempt_checkpoint_for_test(Arc::new(
                move |attempt| {
                    seen.fetch_max(
                        attempt,
                        std::sync::atomic::Ordering::SeqCst,
                    );
                    if attempt == 1 {
                        let _ = std::fs::remove_file(&gitignore);
                    }
                },
            )),
        );
        let error = solo_context(tmp.path(), runtime.clone())
            .load_project_configurations()
            .await
            .expect_err("the un-ignored lockfile now selects");
        assert_eq!(error.kind(), crate::ContextErrorKind::InputsChanged);
        assert_eq!(attempts.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(
            runtime.budget().lock().unwrap().retained_bytes(),
            0,
            "the rejected pass releases its provisional records"
        );
        solo_context(tmp.path(), runtime)
            .load_project_configurations()
            .await
            .expect("the reload classifies the lockfile and succeeds");
    }

    #[tokio::test]
    async fn a_marker_ignored_by_git_exclude_causes_no_persistent_change() {
        marker_ignored_by_an_ignore_source_loads(|tmp| {
            std::fs::create_dir_all(tmp.join(".git/info")).unwrap();
            std::fs::write(
                tmp.join(".git/info/exclude"),
                "package-lock.json\n",
            )
            .unwrap();
        })
        .await;
    }

    #[tokio::test]
    async fn a_marker_ignored_by_a_parent_gitignore_causes_no_persistent_change()
     {
        marker_ignored_by_an_ignore_source_loads(|tmp| {
            std::fs::create_dir_all(tmp.join(".git")).unwrap();
            std::fs::write(tmp.join(".gitignore"), "package-lock.json\n")
                .unwrap();
        })
        .await;
    }

    /// The declared lockfile is ignored by the classification walk, so it is
    /// recorded as unselected. An unchanged workspace must load on every try.
    async fn marker_ignored_by_an_ignore_source_loads(
        setup: impl FnOnce(&Path),
    ) {
        let tmp = tempfile::tempdir().unwrap();
        solo_workspace(tmp.path());
        std::fs::write(tmp.path().join("solo/package-lock.json"), "{}")
            .unwrap();
        setup(tmp.path());
        let Some(inputs) =
            crate::input_view_service::test_input_evidence(tmp.path())
        else {
            return;
        };
        let runtime = Arc::new(
            PluginDiscoveryRuntime::new(
                lockfile_registry(Arc::new(Infer::default())),
                config(),
            )
            .with_input_view(Arc::new(inputs)),
        );
        for _ in 0..2 {
            solo_context(tmp.path(), runtime.clone())
                .load_project_configurations()
                .await
                .expect("an ignored declared marker is not a change");
        }
    }

    #[tokio::test]
    async fn a_non_ignored_marker_added_after_classification_is_a_change_and_a_reload_recovers()
     {
        let tmp = tempfile::tempdir().unwrap();
        solo_workspace(tmp.path());
        let Some(inputs) =
            crate::input_view_service::test_input_evidence(tmp.path())
        else {
            return;
        };
        let lockfile = tmp.path().join("solo/package-lock.json");
        let runtime = Arc::new(
            PluginDiscoveryRuntime::new(
                lockfile_registry(Arc::new(Infer::default())),
                config(),
            )
            .with_input_view(Arc::new(inputs))
            .with_attempt_checkpoint_for_test(Arc::new(
                move |_| {
                    let _ = std::fs::write(&lockfile, "{}");
                },
            )),
        );
        let context = solo_context(tmp.path(), runtime.clone());
        let error = context
            .load_project_configurations()
            .await
            .expect_err("the lockfile is a declared, non-ignored marker");
        assert_eq!(error.kind(), crate::ContextErrorKind::InputsChanged);
        solo_context(tmp.path(), runtime)
            .load_project_configurations()
            .await
            .expect("the reload classifies the lockfile and succeeds");
    }

    #[tokio::test]
    async fn a_fetched_source_root_sees_its_new_marker() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join(".omni/sources/acme/app");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("package.json"), "{}").unwrap();
        std::fs::write(tmp.path().join(".gitignore"), ".omni/\n").unwrap();
        let Some(inputs) =
            crate::input_view_service::test_input_evidence(tmp.path())
        else {
            return;
        };
        let lockfile = root.join("package-lock.json");
        let runtime = Arc::new(
            PluginDiscoveryRuntime::new(
                lockfile_registry(Arc::new(Infer::default())),
                config(),
            )
            .with_input_view(Arc::new(inputs))
            .with_attempt_checkpoint_for_test(Arc::new(
                move |_| {
                    let _ = std::fs::write(&lockfile, "{}");
                },
            )),
        );
        let roots =
            root_index_at(".omni/sources/acme/app", &root.join("package.json"));
        let bootstrap = runtime.begin_load();
        let Err(error) = runtime
            .inferred_projects(
                tmp.path(),
                &roots,
                &bootstrap,
                &BTreeMap::new(),
                &workspace_load_inputs(
                    &runtime,
                    Some(&named_javascript_workspace()),
                    Path::new("."),
                    Path::new("."),
                )
                .unwrap(),
                None,
                None,
            )
            .await
        else {
            panic!("the fetched-source root's new marker is a change");
        };
        assert_eq!(error.kind(), crate::ContextErrorKind::InputsChanged);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn symlinked_root_shares_one_canonical_inference_scope() {
        let tmp = tempfile::tempdir().unwrap();
        let real = tmp.path().join("real");
        std::fs::create_dir_all(&real).unwrap();
        solo_workspace(&real);
        let link = tmp.path().join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();

        if crate::input_view_service::test_input_evidence(&real).is_none() {
            return;
        }
        let through_link = discovery_context_for_test(&link, true);
        let cold = through_link.into_loaded().await.unwrap();
        assert!(cold.retained_discovery().unwrap().metrics.dispatches > 0);

        let warm = discovery_context_for_test(&real, true)
            .into_loaded()
            .await
            .unwrap();
        let metrics = warm.retained_discovery().unwrap().metrics;
        assert!(
            metrics.inference_hits > 0,
            "the canonical root reuses the record written through the link"
        );
        assert_eq!(metrics.dispatches, 0);
    }

    #[tokio::test]
    async fn input_budget_is_sized_from_the_pinned_limits_on_first_load() {
        let tmp = tempfile::tempdir().unwrap();
        let marker = solo_workspace(tmp.path());
        let supported =
            crate::input_view_service::test_input_evidence(tmp.path())
                .is_some();
        let runtime = Arc::new(
            PluginDiscoveryRuntime::new(
                javascript_registry(Arc::new(Infer::default())),
                config(),
            )
            .with_input_root_for_test(
                std::fs::canonicalize(tmp.path()).unwrap(),
            )
            .with_input_limits(InputLimits {
                max_operations: 8,
                ..InputLimits::default()
            }),
        );
        assert!(runtime.input_budget().is_none(), "unsized before a load");
        let roots = solo_roots(&marker);
        let bootstrap = runtime.begin_load();
        runtime
            .inferred_projects(
                tmp.path(),
                &roots,
                &bootstrap,
                &BTreeMap::new(),
                &workspace_load_inputs(
                    &runtime,
                    Some(&named_javascript_workspace()),
                    Path::new("."),
                    Path::new("."),
                )
                .unwrap(),
                None,
                None,
            )
            .await
            .unwrap()
            .commit()
            .await
            .unwrap();
        // Without containment the pass runs live and charges no view budget.
        if supported {
            assert_eq!(
                runtime.input_budget().unwrap().usage().operations,
                4,
                "a solo pass costs four view operations"
            );
            assert_eq!(
                runtime.input_budget().unwrap().limits().max_operations,
                8,
                "the command budget uses the resolved limits, not the defaults"
            );
        }
    }

    #[tokio::test]
    async fn command_budget_caps_the_total_operations() {
        let tmp = tempfile::tempdir().unwrap();
        let marker = solo_workspace(tmp.path());
        if crate::input_view_service::test_input_evidence(tmp.path()).is_none()
        {
            return;
        }
        let runtime = Arc::new(
            PluginDiscoveryRuntime::new(
                javascript_registry(Arc::new(Infer::default())),
                config(),
            )
            .with_input_root_for_test(
                std::fs::canonicalize(tmp.path()).unwrap(),
            )
            .with_input_limits(InputLimits {
                max_operations: 2,
                ..InputLimits::default()
            }),
        );
        let roots = solo_roots(&marker);
        let bootstrap = runtime.begin_load();
        let result = runtime
            .inferred_projects(
                tmp.path(),
                &roots,
                &bootstrap,
                &BTreeMap::new(),
                &workspace_load_inputs(
                    &runtime,
                    Some(&named_javascript_workspace()),
                    Path::new("."),
                    Path::new("."),
                )
                .unwrap(),
                None,
                None,
            )
            .await;
        assert!(result.is_err(), "the workspace operation cap rejects");
        let used = runtime.input_budget().unwrap().usage().operations;
        assert!(used <= 2, "the command total stays within the cap: {used}");
    }
}

#[cfg(test)]
mod inspection_tests {
    use std::sync::Arc;

    use omni_configurations::{
        ContributorId, DeclarationSource, FieldOverride, FieldPath, Origin,
        OverrideLocation, OverrideTier,
    };
    use omni_types::OmniPath;

    use omni_plugin::ModuleRegistry;

    use super::{
        declared_claim_kind_label, declared_scopes, field_provenance_for,
    };

    struct NoopInfer;

    #[async_trait::async_trait]
    impl omni_plugin::InferProjectsHandler for NoopInfer {
        async fn infer_projects(
            &self,
            _ctx: &omni_plugin::InferenceContext<'_>,
            _req: omni_plugin::InferProjectsRequest,
        ) -> Result<
            omni_plugin::InferProjectsResponse,
            omni_plugin::ProjectDiscoveryError,
        > {
            unreachable!("the scope test never dispatches a hook")
        }
    }

    fn record(overridden: Vec<ContributorId>) -> FieldOverride {
        FieldOverride {
            root: OmniPath::new("app"),
            field: FieldPath::TaskCacheEnabled("app#build".into()),
            tier: OverrideTier::Emitted,
            winner: ContributorId::new("winner"),
            overridden,
            masked_by_explicit: false,
        }
    }

    fn location(
        field: FieldPath,
        tier: OverrideTier,
        contributor: &str,
        path: &str,
    ) -> OverrideLocation {
        OverrideLocation {
            field,
            tier,
            contributor: ContributorId::new(contributor),
            origin: Arc::new(Origin::new(
                DeclarationSource::file(OmniPath::new(path)),
                OmniPath::new("."),
            )),
        }
    }

    #[test]
    fn outside_root_override_file_is_omitted_and_counted() {
        let field = FieldPath::TaskCacheEnabled("app#build".into());
        let (records, omitted, paths) = field_provenance_for(
            &[record(vec![ContributorId::new("a")])],
            &[location(
                field,
                OverrideTier::Emitted,
                "a",
                "/outside/project.omni.yaml",
            )],
            std::path::Path::new("/ws"),
        );
        assert_eq!(omitted, 0);
        assert_eq!(paths, 1);
        assert_eq!(records[0].overridden[0].file, None);
        assert_eq!(records[0].field, "tasks.app#build.cache.enabled");
    }

    #[test]
    fn provenance_records_are_capped_and_counted() {
        let records: Vec<_> = (0..70)
            .map(|index| {
                let mut record = record(vec![]);
                record.field =
                    FieldPath::TaskCacheEnabled(format!("app#t{index}"));
                record
            })
            .collect();
        let (out, omitted, paths) =
            field_provenance_for(&records, &[], std::path::Path::new("/ws"));
        assert_eq!(out.len(), 64);
        assert_eq!(omitted, 6);
        assert_eq!(paths, 0);
    }

    #[test]
    fn overridden_contributors_are_capped_and_counted() {
        let overridden = (0..20)
            .map(|index| ContributorId::new(format!("c{index}")))
            .collect();
        let (records, omitted, paths) = field_provenance_for(
            &[record(overridden)],
            &[],
            std::path::Path::new("/ws"),
        );
        assert_eq!(omitted, 0);
        assert_eq!(paths, 0);
        assert_eq!(records[0].overridden.len(), 16);
        assert_eq!(records[0].overridden_omitted, 4);
    }

    #[test]
    fn invalid_declared_scope_fails_closed() {
        let manifest: omni_plugin_configurations::PluginManifest =
            serde_json::from_value(serde_json::json!({
                "name": "@test/invalid-scope",
                "version": "1.0.0",
                "protocol": ">=0.1.0, <0.2.0",
                "runtime": "native",
                "entry": "plugin.js",
                "modules": {
                    "project_discovery": {
                        "api": ">=0.1.0, <0.2.0",
                        "hooks": ["infer-projects"],
                        "discovery": {"inputs": {"include": ["@project/["]}}
                    }
                }
            }))
            .unwrap();
        let mut modules = ModuleRegistry::new();
        let handlers = omni_plugin::ProjectDiscoveryHandlers {
            infer_projects: Some(std::sync::Arc::new(NoopInfer)),
            ..Default::default()
        };
        modules
            .register_project_discovery(manifest, handlers)
            .unwrap();
        let mut registry = omni_plugin_host::HostRegistry::new();
        registry.register(omni_plugin_host::ActivationRegistration::new(
            modules.project_discovery().unwrap(),
        ));
        let (scopes, errors) = declared_scopes(&registry);
        assert!(errors.contains_key("@test/invalid-scope"));
        let scope = &scopes["@test/invalid-scope"][0];
        assert!(scope.include.is_empty());
        assert!(scope.exclude.is_empty());
    }

    #[test]
    fn unscheduled_discovery_module_is_ineligible_before_cache_checks() {
        use super::inference_cache_reason;
        assert_eq!(
            inference_cache_reason(
                true, false, true, true, true, true, true, false
            ),
            Some("module-not-scheduled")
        );
        assert_eq!(
            inference_cache_reason(
                false, false, true, true, true, true, true, false
            ),
            Some("inference-not-allowed")
        );
        assert_eq!(
            inference_cache_reason(
                true, true, true, true, true, true, true, false
            ),
            None
        );
    }

    #[test]
    fn apply_skip_paths_are_relativized_or_counted() {
        use super::apply_skip_info;
        use omni_plugin_host::{ApplySkipReason, SkippedApply};
        use omni_types::OmniPath;
        let mut omitted = crate::plugin_inspection::PluginOmitted::default();
        let inside = apply_skip_info(
            std::path::Path::new("/ws"),
            &SkippedApply {
                activation: "p".into(),
                file: Some(OmniPath::new("packages/app/apply.omni.yaml")),
                task: "build".into(),
                reference: None,
                reason: ApplySkipReason::TaskNotInferred,
            },
            &mut omitted,
        );
        assert_eq!(
            inside.file.as_deref(),
            Some("packages/app/apply.omni.yaml")
        );
        assert_eq!(omitted.apply_skip_paths, 0);
        let absolute_inside = apply_skip_info(
            std::path::Path::new("/ws"),
            &SkippedApply {
                activation: "p".into(),
                file: Some(OmniPath::new("/ws/packages/app/abs.omni.yaml")),
                task: "build".into(),
                reference: None,
                reason: ApplySkipReason::TaskNotInferred,
            },
            &mut omitted,
        );
        assert_eq!(
            absolute_inside.file.as_deref(),
            Some("packages/app/abs.omni.yaml")
        );
        let outside = apply_skip_info(
            std::path::Path::new("/ws"),
            &SkippedApply {
                activation: "p".into(),
                file: Some(OmniPath::new("/outside/apply.omni.yaml")),
                task: "build".into(),
                reference: None,
                reason: ApplySkipReason::TaskNotInferred,
            },
            &mut omitted,
        );
        assert!(outside.file.is_none());
        assert_eq!(omitted.apply_skip_paths, 1);
    }

    #[test]
    fn every_collection_cap_truncates_and_counts() {
        use crate::plugin_inspection::{
            ActivationDisposition, ApplySkipInfo, ArtifactInfo,
            ArtifactModuleInfo, CacheOutcome, ClaimGroup, ClaimSummary,
            DependencySlotInfo, FieldProvenance, InferenceCacheInfo,
            ModuleDeclaration, OverriddenContributorInfo, PackageSystemsInfo,
            PluginActivation, PluginInspection, PluginLimits,
            PluginNegotiation, PluginRoot, ReadGrant, SkippedModuleInfo,
        };
        let mut inspection = PluginInspection::default();
        inspection.limits = PluginLimits::default();
        inspection.negotiation = Some(PluginNegotiation {
            envelope: "0.1.0".into(),
            api: "0.1.0".into(),
            features: (0..70).map(|i| format!("f{i}")).collect(),
            skipped_modules: (0..70)
                .map(|i| SkippedModuleInfo {
                    activation: "a".into(),
                    module: format!("m{i}"),
                    requested: "1".into(),
                    reason: "x".into(),
                })
                .collect(),
        });
        for index in 0..130 {
            let scope = crate::plugin_inspection::InspectedInputScope {
                include: (0..40)
                    .map(|i| format!("@project/p{i}.json"))
                    .collect(),
                exclude: (0..40)
                    .map(|i| format!("@project/e{i}.json"))
                    .collect(),
            };
            inspection.activations.push(PluginActivation {
                effective_id: format!("a{index}"),
                artifact: Some(ArtifactInfo {
                    manifest_digest: "d".into(),
                    modules: (0..40)
                        .map(|i| ArtifactModuleInfo {
                            name: format!("m{i}"),
                            digest: "d".into(),
                        })
                        .collect(),
                    entry: "e".into(),
                }),
                declared_scopes: (0..10).map(|_| scope.clone()).collect(),
                declared: ModuleDeclaration {
                    package_systems: PackageSystemsInfo {
                        publishes: (0..40).map(|i| format!("p{i}")).collect(),
                        consumes: (0..40).map(|i| format!("c{i}")).collect(),
                    },
                    claims: Default::default(),
                },
                dependencies: (0..40)
                    .map(|i| DependencySlotInfo {
                        slot: format!("s{i}"),
                        declared_plugin: "p".into(),
                        producer: "q".into(),
                        declared: ReadGrant::default(),
                        effective: ReadGrant::default(),
                    })
                    .collect(),
                inference_cache: InferenceCacheInfo::default(),
                ..PluginActivation::default()
            });
        }
        for index in 0..260 {
            let root = PluginRoot {
                root: format!("r{index}"),
                project_name: None,
                dispositions: (0..130)
                    .map(|_| ActivationDisposition {
                        activation: "a".into(),
                        filter: "kept".into(),
                        inference: "accepted".into(),
                        cache: CacheOutcome::default(),
                    })
                    .collect(),
                field_provenance: (0..65)
                    .map(|_| FieldProvenance {
                        field: "f".into(),
                        tier: "emitted".into(),
                        winner: "a".into(),
                        overridden: (0..18)
                            .map(|_| OverriddenContributorInfo {
                                contributor: "c".into(),
                                file: None,
                            })
                            .collect(),
                        overridden_omitted: 0,
                        masked_by_explicit: false,
                    })
                    .collect(),
                apply_skips: (0..65)
                    .map(|_| ApplySkipInfo {
                        activation: "a".into(),
                        file: None,
                        task: "t".into(),
                        reference: None,
                        reason: "x".into(),
                    })
                    .collect(),
            };
            inspection.roots.push(root);
        }
        inspection.claims = ClaimSummary {
            groups: (0..65)
                .map(|_| ClaimGroup {
                    activation: "a".into(),
                    kind: "k".into(),
                    count: 1,
                    sample_roots: (0..9).map(|i| format!("r{i}")).collect(),
                })
                .collect(),
            omitted_groups: 0,
            omitted_samples: 0,
        };

        crate::plugin_inspection::apply_caps(&mut inspection);
        let omitted = &inspection.omitted;
        assert_eq!(inspection.activations.len(), 128);
        assert_eq!(omitted.activations, 2);
        assert_eq!(inspection.negotiation.as_ref().unwrap().features.len(), 64);
        assert_eq!(
            inspection
                .negotiation
                .as_ref()
                .unwrap()
                .skipped_modules
                .len(),
            64
        );
        assert_eq!(omitted.features, 6);
        assert_eq!(omitted.skipped_modules, 6);
        assert_eq!(
            inspection.activations[0]
                .artifact
                .as_ref()
                .unwrap()
                .modules
                .len(),
            32
        );
        assert_eq!(inspection.activations[0].dependencies.len(), 32);
        assert_eq!(inspection.activations[0].declared_scopes.len(), 8);
        assert_eq!(
            inspection.activations[0].declared_scopes[0].include.len(),
            32
        );
        assert_eq!(
            inspection.activations[0]
                .declared
                .package_systems
                .publishes
                .len(),
            32
        );
        assert_eq!(inspection.roots.len(), 256);
        assert_eq!(omitted.roots, 4);
        assert_eq!(inspection.roots[0].dispositions.len(), 128);
        assert_eq!(inspection.roots[0].field_provenance.len(), 64);
        assert_eq!(
            inspection.roots[0].field_provenance[0].overridden.len(),
            16
        );
        assert_eq!(
            inspection.roots[0].field_provenance[0].overridden_omitted,
            2
        );
        let overridden_sum: u64 = inspection
            .roots
            .iter()
            .flat_map(|root| &root.field_provenance)
            .map(|record| record.overridden_omitted)
            .sum();
        assert_eq!(omitted.overridden, overridden_sum);
        assert_eq!(inspection.roots[0].apply_skips.len(), 64);
        assert_eq!(omitted.dispositions, 512);
        assert_eq!(omitted.provenance, 256);
        assert_eq!(omitted.overridden, 32768);
        assert_eq!(omitted.apply_skips, 256);
        assert_eq!(omitted.artifact_modules, 1024);
        assert_eq!(omitted.dependencies, 1024);
        assert_eq!(omitted.scopes, 256);
        assert_eq!(omitted.scope_patterns, 16384);
        assert_eq!(omitted.package_systems, 2048);
        assert_eq!(inspection.claims.groups.len(), 64);
        assert_eq!(omitted.claim_groups, 1);
        assert_eq!(inspection.claims.omitted_groups, omitted.claim_groups);
        assert_eq!(inspection.claims.omitted_samples, omitted.claim_samples);
        assert_eq!(inspection.claims.groups[0].sample_roots.len(), 8);
        assert_eq!(omitted.claim_samples, 64);
    }

    #[test]
    fn declared_claim_kinds_use_the_wire_spelling() {
        assert_eq!(
            declared_claim_kind_label(
                omni_plugin_configurations::ClaimKind::PackageIdentity
            ),
            "package-identity"
        );
        assert_eq!(
            declared_claim_kind_label(
                omni_plugin_configurations::ClaimKind::WorkspaceMembership
            ),
            "workspace-membership"
        );
        assert_eq!(
            declared_claim_kind_label(
                omni_plugin_configurations::ClaimKind::PackageDependency
            ),
            "package-dependency"
        );
    }

    use crate::plugin_discovery::DiscoveryOptions;
    use omni_diagnostic::Diagnostic as _;
    use omni_plugin_host::HostConfig;
    use omni_tracing_subscriber::TracingConfig;
    use system_traits::impls::RealSys;

    struct SlowSource {
        dropped: std::sync::Arc<std::sync::atomic::AtomicBool>,
    }

    #[async_trait::async_trait]
    impl omni_plugin_host::ExternalPluginRegistrationSource for SlowSource {
        async fn registrations(
            &self,
            _workspace: &omni_configurations::WorkspaceConfiguration,
            _workspace_root: &std::path::Path,
            _sources_dir: &std::path::Path,
            _lockfile_path: &std::path::Path,
            _cancellation: &dyn omni_plugin::Cancellation,
            _deadline: std::time::Instant,
        ) -> Result<
            Vec<omni_plugin_host::ExternalPluginRegistration>,
            omni_plugin_host::ExternalPluginLoadError,
        > {
            struct Guard(std::sync::Arc<std::sync::atomic::AtomicBool>);
            impl Drop for Guard {
                fn drop(&mut self) {
                    self.0.store(true, std::sync::atomic::Ordering::SeqCst);
                }
            }
            let _guard = Guard(self.dropped.clone());
            tokio::time::sleep(std::time::Duration::from_secs(10)).await;
            Ok(Vec::new())
        }
    }

    struct FailOnceSource {
        first: std::sync::atomic::AtomicBool,
    }

    #[async_trait::async_trait]
    impl omni_plugin_host::ExternalPluginRegistrationSource for FailOnceSource {
        async fn registrations(
            &self,
            _workspace: &omni_configurations::WorkspaceConfiguration,
            _workspace_root: &std::path::Path,
            _sources_dir: &std::path::Path,
            _lockfile_path: &std::path::Path,
            _cancellation: &dyn omni_plugin::Cancellation,
            _deadline: std::time::Instant,
        ) -> Result<
            Vec<omni_plugin_host::ExternalPluginRegistration>,
            omni_plugin_host::ExternalPluginLoadError,
        > {
            if self.first.swap(false, std::sync::atomic::Ordering::SeqCst) {
                tokio::time::sleep(std::time::Duration::from_secs(10)).await;
            }
            Ok(Vec::new())
        }
    }

    fn command_context(
        root: &std::path::Path,
        config: HostConfig,
    ) -> crate::Context<RealSys> {
        std::fs::write(
            root.join("workspace.omni.yaml"),
            "projects:\n  - solo/**\nplugins:\n  - source: local\n    path: ./ext\n",
        )
        .unwrap();
        std::fs::create_dir_all(root.join("solo")).unwrap();
        std::fs::write(root.join("solo/package.json"), "{}").unwrap();
        crate::Context::new(
            RealSys,
            "dev",
            root,
            false,
            ".omni",
            None,
            &TracingConfig::disabled(),
        )
        .unwrap()
        .with_plugin_discovery(
            std::iter::empty(),
            config,
            DiscoveryOptions {
                enable_inference_cache: false,
                ..Default::default()
            },
        )
        .unwrap()
    }

    fn short_command_deadline() -> HostConfig {
        let mut config = omni_plugin_host::discovery_host_config();
        config
            .limits
            .set(omni_plugin::LimitId::InferenceCommandDeadline, 200)
            .unwrap();
        config
    }

    #[tokio::test]
    async fn command_deadline_cancels_pass() {
        let tmp = tempfile::tempdir().unwrap();
        let dropped =
            std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let context = command_context(tmp.path(), short_command_deadline())
            .with_external_plugin_registration_source(std::sync::Arc::new(
                SlowSource {
                    dropped: dropped.clone(),
                },
            ))
            .unwrap();
        let started = std::time::Instant::now();
        let error = context.into_loaded().await.unwrap_err();
        assert!(started.elapsed() < std::time::Duration::from_secs(3));
        assert_eq!(
            error.code(),
            "workspace.plugin_discovery_cancelled",
            "{error}"
        );
        assert!(
            dropped.load(std::sync::atomic::Ordering::SeqCst),
            "the slow loader future was not dropped"
        );
    }

    #[tokio::test]
    async fn slow_loader_is_cancelled() {
        let tmp = tempfile::tempdir().unwrap();
        let dropped =
            std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let context = command_context(tmp.path(), short_command_deadline())
            .with_external_plugin_registration_source(std::sync::Arc::new(
                SlowSource {
                    dropped: dropped.clone(),
                },
            ))
            .unwrap();
        let error = context.into_loaded().await.unwrap_err();
        assert_eq!(
            error.code(),
            "workspace.plugin_discovery_cancelled",
            "{error}"
        );
        assert!(dropped.load(std::sync::atomic::Ordering::SeqCst));
    }

    #[tokio::test]
    async fn clean_call_after_command_failure() {
        let tmp = tempfile::tempdir().unwrap();
        let failed = command_context(tmp.path(), short_command_deadline())
            .with_external_plugin_registration_source(std::sync::Arc::new(
                FailOnceSource {
                    first: std::sync::atomic::AtomicBool::new(true),
                },
            ))
            .unwrap();
        let retry = failed.clone();
        let _ = failed.into_loaded().await.unwrap_err();

        // The same context/runtime gets a fresh pass token after the timeout.
        let loaded = retry
            .into_loaded()
            .await
            .expect("same context recovers after a command timeout");
        let _ = loaded;
    }
}
