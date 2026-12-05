//! P08: run the plugin discovery host from `Context`.
//!
//! Inferred-only (fileless) and explicit `Extend` roots run through one host
//! pass. Inferred contributions compose beneath the explicit layers loaded by
//! `ProjectConfigLoader`. Publication is gated on the final input revalidation;
//! a change discards the provisional records and rejects the pass.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::Path;
use std::sync::{Arc, Mutex};

use omni_configurations::FinalizedProject;
use omni_plugin::WorkspacePath;
use omni_plugin_configurations::PluginHook;
use omni_plugin_host::{
    ActivationDefaults, AssignedRoot, Assignments, Host, HostConfig,
    HostRegistry, InferenceRuntime,
};
use omni_types::OmniPath;

use crate::ContextError;
use crate::project_discovery::{RootIndex, RootKind};

/// One load's captured bootstrap bytes (workspace config and explicit layers).
#[derive(Clone, Default)]
pub struct BootstrapCapture(
    Arc<Mutex<BTreeMap<omni_path_utils::WorkspacePath, Vec<u8>>>>,
);

/// Composition-root wiring for plugin project discovery.
pub struct PluginDiscoveryRuntime {
    pub registry: HostRegistry,
    pub config: HostConfig,
    pub inference: Option<InferenceRuntime>,
    input_root: Option<std::path::PathBuf>,
    input_scopes: BTreeMap<String, Vec<omni_plugin::InputScope>>,
    /// Workspace-selected activation defaults, keyed by effective id.
    pub defaults: BTreeMap<String, ActivationDefaults>,
    /// Workspace-selected apply layers, keyed by effective id.
    pub applied: BTreeMap<String, Vec<omni_configurations::LoadedLayer>>,
    inputs: Option<Arc<crate::input_view_service::InputViewEvidence>>,
}

impl PluginDiscoveryRuntime {
    pub fn new(registry: HostRegistry, config: HostConfig) -> Self {
        Self {
            registry,
            config,
            inference: None,
            input_root: None,
            input_scopes: BTreeMap::new(),
            defaults: BTreeMap::new(),
            applied: BTreeMap::new(),
            inputs: None,
        }
    }

    pub fn with_defaults(
        mut self,
        defaults: BTreeMap<String, ActivationDefaults>,
    ) -> Self {
        self.defaults = defaults;
        self
    }

    pub fn with_applied(
        mut self,
        applied: BTreeMap<String, Vec<omni_configurations::LoadedLayer>>,
    ) -> Self {
        self.applied = applied;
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
        let mut scopes = BTreeMap::new();
        for registration in self.registry.registrations() {
            let Some(discovery) = &registration.module().discovery else {
                continue;
            };
            let include: Result<Vec<_>, _> = discovery
                .inputs
                .include
                .iter()
                .map(|pattern| omni_plugin::PathPattern::parse(pattern))
                .collect();
            let exclude: Result<Vec<_>, _> = discovery
                .inputs
                .exclude
                .iter()
                .map(|pattern| omni_plugin::PathPattern::parse(pattern))
                .collect();
            let scope = match (include, exclude) {
                (Ok(include), Ok(exclude)) => {
                    omni_plugin::InputScope { include, exclude }
                }
                // A malformed declared scope fails closed.
                _ => omni_plugin::InputScope {
                    include: Vec::new(),
                    exclude: Vec::new(),
                },
            };
            scopes.insert(registration.effective_id().to_owned(), vec![scope]);
        }
        inputs.set_scopes(scopes.clone());
        self.input_scopes = scopes;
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
        self.inference = Some(inference);
        self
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
            .field("inference", &self.inference.is_some())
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
    #[allow(clippy::result_large_err)]
    pub(crate) async fn inferred_projects(
        &self,
        root_dir: &Path,
        roots: &RootIndex,
        bootstrap: &BootstrapCapture,
        explicit_layers: &BTreeMap<
            omni_path_utils::ProjectRootId,
            Vec<omni_configurations::LoadedLayer>,
        >,
    ) -> Result<Vec<FinalizedProject>, ContextError> {
        if let Some(input_root) = &self.input_root {
            let root = root_dir
                .canonicalize()
                .unwrap_or_else(|_| root_dir.to_path_buf());
            if *input_root != root {
                return Err(plugin_error_text(format!(
                    "the captured input view is for `{}`, not the context root `{}`",
                    input_root.display(),
                    root.display()
                )));
            }
        }
        // A fresh view per pass: evidence from a rejected pass (or a previous
        // reload) must not leak into the next one. The declared scopes and the
        // loader-captured bootstrap bytes are re-applied.
        let inputs = match &self.input_root {
            Some(root) => {
                let view =
                    match crate::input_view_service::InputViewEvidence::open(
                        root,
                    ) {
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
                                    None,
                                    false,
                                )
                                .await;
                        }
                        Err(error) => {
                            return Err(plugin_error_text(error.to_string()));
                        }
                    };
                view.set_scopes(self.input_scopes.clone());
                self.replay_bootstrap(bootstrap, &view)?;
                // Marker hits are part of selection; observe them so a
                // deletion/change after discovery rejects the pass.
                let cancellation = omni_input_view::Cancellation::new();
                let canonical_root = root_dir
                    .canonicalize()
                    .unwrap_or_else(|_| root_dir.to_path_buf());
                let infer_capable: BTreeSet<&str> = self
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
                let declared_markers: BTreeMap<&str, BTreeSet<&str>> = self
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
                        let relative = hit
                            .file
                            .strip_prefix(root_dir)
                            .or_else(|_| hit.file.strip_prefix(&canonical_root))
                            .map(|path| path.to_path_buf())
                            .unwrap_or_else(|_| hit.file.clone());
                        let relative =
                            relative.to_string_lossy().replace('\\', "/");
                        let path =
                            omni_path_utils::WorkspacePath::parse(&relative)
                                .map_err(|error| {
                                    plugin_error_text(error.to_string())
                                })?;
                        match view.view().read(&path, &cancellation) {
                            Ok(omni_input_view::Read::Found(_)) => {}
                            Ok(omni_input_view::Read::Missing) => {
                                return Err(plugin_error_text(format!(
                                    "selected marker `{relative}` disappeared during discovery"
                                )));
                            }
                            Err(error) => {
                                return Err(plugin_error_text(format!(
                                    "failed to observe marker `{relative}`: {error}"
                                )));
                            }
                        }
                    }
                }
                Some(Arc::new(view))
            }
            None => self.inputs.clone(),
        };
        self.inferred_projects_once(
            root_dir,
            roots,
            explicit_layers,
            inputs.as_ref(),
            true,
        )
        .await
    }

    #[allow(clippy::result_large_err)]
    async fn inferred_projects_once(
        &self,
        root_dir: &Path,
        roots: &RootIndex,
        explicit_layers: &BTreeMap<
            omni_path_utils::ProjectRootId,
            Vec<omni_configurations::LoadedLayer>,
        >,
        inputs: Option<&Arc<crate::input_view_service::InputViewEvidence>>,
        allow_inference: bool,
    ) -> Result<Vec<FinalizedProject>, ContextError> {
        let infer_capable: BTreeSet<String> = self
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
        let declared_markers: BTreeMap<String, BTreeSet<String>> = self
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
        let mut host = Host::start(
            &self.registry,
            self.config.clone(),
            Arc::new(omni_plugin::NeverCancelled),
        )
        .map_err(plugin_error)?;
        if let Some(inputs) = inputs {
            host = host.with_tracked_inputs(inputs.clone());
            host = host.with_input_attribution(Arc::clone(inputs)
                as Arc<dyn omni_plugin_host::InferenceInputs>);
        }
        if allow_inference && let Some(inference) = &self.inference {
            // A cache hit must be validated against captured inputs. Refuse to
            // read or publish records without a view rather than publishing
            // from an ungated pass.
            let Some(inputs) = inputs else {
                return Err(plugin_error_text(
                    "the inference cache requires a captured input view".into(),
                ));
            };
            let mut inference = inference.clone();
            inference.inputs = Arc::clone(inputs)
                as Arc<dyn omni_plugin_host::InferenceInputs>;
            host = host.with_inference(inference);
        }
        host.set_explicit_roots(explicit_roots);
        host.run_on_workspace_stage().await.map_err(plugin_error)?;
        host.run_filter_stage(&assignments)
            .await
            .map_err(plugin_error)?;
        host.run_inference_stage(&assignments)
            .await
            .map_err(plugin_error)?;
        host.run_resolution_stage(&assignments)
            .await
            .map_err(plugin_error)?;

        let mut projects = Vec::new();
        for candidate in roots.roots.iter().filter(|candidate| {
            matches!(candidate.kind, RootKind::InferredOnly | RootKind::Extend)
        }) {
            let composed = host
                .composed_contribution(&plugin_root(&candidate.root)?)
                .with_defaults(self.defaults.clone())
                .with_applied(self.applied.clone());
            if composed.contributions.is_empty() {
                continue;
            }
            let project = match omni_plugin_host::compose_project(
                &composed,
                &OmniPath::new(root_dir.join(candidate.root.path().as_str())),
                explicit_layers
                    .get(&candidate.root)
                    .cloned()
                    .unwrap_or_default(),
            )
            .map_err(|error| error.to_string())
            .and_then(|composed| {
                composed
                    .layer
                    .finalize_composed()
                    .map_err(|error| error.to_string())
            }) {
                Ok(project) => project,
                Err(message) => {
                    host.discard_inference_cache();
                    return Err(plugin_error_text(message));
                }
            };
            projects.push(project);
        }
        if let Some(inputs) = inputs {
            match inputs
                .view()
                .revalidate(&omni_input_view::Cancellation::new())
            {
                Ok(omni_input_view::Revalidation::Unchanged) => {}
                Ok(omni_input_view::Revalidation::Changed {
                    changes,
                    remainder,
                }) => {
                    host.discard_inference_cache();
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
                        }
                        .into(),
                    );
                }
                Err(error) => {
                    host.discard_inference_cache();
                    return Err(plugin_error_text(error.to_string()));
                }
            }
        }
        let token = host.accept_pass();
        host.publish_inference_cache(token)
            .await
            .map_err(plugin_error)?;
        Ok(projects)
    }
}

#[allow(clippy::result_large_err)]
fn plugin_error(error: impl std::fmt::Display) -> ContextError {
    plugin_error_text(error.to_string())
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

fn plugin_error_text(message: String) -> ContextError {
    crate::context::ContextErrorInner::PluginDiscovery(message).into()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use async_trait::async_trait;
    use omni_plugin::{
        EnvelopeSupport, FeatureSet, HostSupport, InferProjectsHandler,
        InferProjectsRequest, InferProjectsResponse, InferProjectsResult,
        InferenceContext, InferenceOutcome, ProjectDiscoveryError,
        ProjectDiscoveryHandlers, StateUpdate,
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
        std::fs::create_dir_all(tmp.path().join("solo")).unwrap();
        std::fs::write(tmp.path().join("solo/package.json"), "{}").unwrap();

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
        let mut registry = omni_plugin::ModuleRegistry::new();
        registry
            .register_project_discovery(
                manifest,
                ProjectDiscoveryHandlers {
                    infer_projects: Some(Arc::new(Infer::default())),
                    ..ProjectDiscoveryHandlers::default()
                },
            )
            .unwrap();
        let registered = registry.project_discovery().expect("registered");
        let mut host_registry = HostRegistry::new();
        host_registry.register(ActivationRegistration::new(registered));
        let runtime =
            Arc::new(PluginDiscoveryRuntime::new(host_registry, config()));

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
        .with_plugin_discovery(runtime);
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

        // The production path also sees the inferred project, including after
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
            let mut registry = omni_plugin::ModuleRegistry::new();
            registry
                .register_project_discovery(
                    manifest(name, marker, system),
                    ProjectDiscoveryHandlers {
                        infer_projects: Some(Arc::new(Infer::default())),
                        ..ProjectDiscoveryHandlers::default()
                    },
                )
                .unwrap();
            host_registry.register(ActivationRegistration::new(
                registry.project_discovery().expect("registered"),
            ));
        }
        let runtime =
            Arc::new(PluginDiscoveryRuntime::new(host_registry, config()));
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
        .with_plugin_discovery(runtime)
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
        let empty_runtime = Arc::new(PluginDiscoveryRuntime::new(
            HostRegistry::new(),
            config(),
        ));
        let with_empty = make()
            .with_plugin_discovery(empty_runtime)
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
            let mut registry = omni_plugin::ModuleRegistry::new();
            registry
                .register_project_discovery(
                    manifest(name, marker, system),
                    ProjectDiscoveryHandlers {
                        infer_projects: Some(Arc::new(Infer::default())),
                        ..ProjectDiscoveryHandlers::default()
                    },
                )
                .unwrap();
            host_registry.register(ActivationRegistration::new(
                registry.project_discovery().expect("registered"),
            ));
        }
        let Some(inputs) =
            crate::input_view_service::test_input_evidence(tmp.path())
        else {
            return;
        };
        let inputs = Arc::new(inputs);
        let runtime = Arc::new(
            PluginDiscoveryRuntime::new(host_registry, config())
                .with_input_view(inputs),
        );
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
        .with_plugin_discovery(runtime);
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

        let mut registry = omni_plugin::ModuleRegistry::new();
        registry
            .register_project_discovery(
                manifest("@omni/javascript", "pnpm-lock.yaml", "npm"),
                ProjectDiscoveryHandlers {
                    infer_projects: Some(Arc::new(Infer::default())),
                    ..ProjectDiscoveryHandlers::default()
                },
            )
            .unwrap();
        let mut host_registry = HostRegistry::new();
        host_registry.register(ActivationRegistration::new(
            registry.project_discovery().expect("registered"),
        ));
        let Some(inputs) =
            crate::input_view_service::test_input_evidence(tmp.path())
        else {
            return;
        };
        let inputs = Arc::new(inputs);
        let runtime = Arc::new(
            PluginDiscoveryRuntime::new(host_registry, config())
                .with_input_view(inputs),
        );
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
        .with_plugin_discovery(runtime);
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

        let mut registry = omni_plugin::ModuleRegistry::new();
        registry
            .register_project_discovery(
                manifest("@omni/javascript", "package.json", "npm"),
                ProjectDiscoveryHandlers {
                    infer_projects: Some(Arc::new(Infer::default())),
                    ..ProjectDiscoveryHandlers::default()
                },
            )
            .unwrap();
        let mut host_registry = HostRegistry::new();
        host_registry.register(ActivationRegistration::new(
            registry.project_discovery().expect("registered"),
        ));
        let runtime =
            Arc::new(PluginDiscoveryRuntime::new(host_registry, config()));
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
        .with_plugin_discovery(runtime);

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
        std::fs::create_dir_all(tmp.path().join("solo")).unwrap();
        std::fs::write(tmp.path().join("solo/package.json"), "{}").unwrap();

        let mut registry = omni_plugin::ModuleRegistry::new();
        registry
            .register_project_discovery(
                manifest("@omni/javascript", "package.json", "npm"),
                ProjectDiscoveryHandlers {
                    infer_projects: Some(Arc::new(Infer::default())),
                    ..ProjectDiscoveryHandlers::default()
                },
            )
            .unwrap();
        let mut host_registry = HostRegistry::new();
        host_registry.register(ActivationRegistration::new(
            registry.project_discovery().expect("registered"),
        ));
        let Some(inputs) =
            crate::input_view_service::test_input_evidence(tmp.path())
        else {
            return;
        };
        let inputs = Arc::new(inputs);
        let runtime = Arc::new(
            PluginDiscoveryRuntime::new(host_registry, config())
                .with_input_view(inputs),
        );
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
        .with_plugin_discovery(runtime);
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
        let Some(inputs) =
            crate::input_view_service::test_input_evidence(other.path())
        else {
            return;
        };
        let inputs = Arc::new(inputs);
        let runtime = Arc::new(
            PluginDiscoveryRuntime::new(HostRegistry::new(), config())
                .with_input_view(inputs),
        );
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
        .with_plugin_discovery(runtime)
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
        std::fs::create_dir_all(tmp.path().join("solo")).unwrap();
        std::fs::write(tmp.path().join("solo/package.json"), "{}").unwrap();

        let mut registry = omni_plugin::ModuleRegistry::new();
        registry
            .register_project_discovery(
                manifest("@omni/javascript", "package.json", "npm"),
                ProjectDiscoveryHandlers {
                    infer_projects: Some(Arc::new(Infer::default())),
                    ..ProjectDiscoveryHandlers::default()
                },
            )
            .unwrap();
        let mut host_registry = HostRegistry::new();
        host_registry.register(ActivationRegistration::new(
            registry.project_discovery().expect("registered"),
        ));
        let Some(inputs) =
            crate::input_view_service::test_input_evidence(tmp.path())
        else {
            return;
        };
        let inputs = Arc::new(inputs);
        let runtime = Arc::new(
            PluginDiscoveryRuntime::new(host_registry, config())
                .with_input_view(inputs),
        );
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
        .with_plugin_discovery(runtime);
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
        let runtime =
            PluginDiscoveryRuntime::new(HostRegistry::new(), config())
                .with_input_root_for_test(root)
                .with_inference(InferenceRuntime {
                    cache: Arc::new(
                        omni_cache::inference::MemoryInferenceCache::default(),
                    ),
                    inputs: Arc::new(
                        omni_plugin_host::UnavailableInferenceInputs,
                    ),
                    scope:
                        omni_cache::inference::CacheScope::from_canonical_root(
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
            .inferred_projects(tmp.path(), &roots, &bootstrap, &BTreeMap::new())
            .await;
        assert!(
            result.is_ok(),
            "an unsupported containment platform must run live: {result:?}"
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

        let mut registry = omni_plugin::ModuleRegistry::new();
        let recorder = Arc::new(RecordMarkers {
            seen: Mutex::new(Vec::new()),
        });
        registry
            .register_project_discovery(
                manifest("@omni/javascript", "package.json", "npm"),
                ProjectDiscoveryHandlers {
                    infer_projects: Some(recorder.clone()),
                    ..ProjectDiscoveryHandlers::default()
                },
            )
            .unwrap();
        let mut host_registry = HostRegistry::new();
        host_registry.register(ActivationRegistration::new(
            registry.project_discovery().expect("registered"),
        ));
        let Some(inputs) =
            crate::input_view_service::test_input_evidence(tmp.path())
        else {
            return;
        };
        let inputs = Arc::new(inputs);
        let runtime = Arc::new(
            PluginDiscoveryRuntime::new(host_registry, config())
                .with_input_view(inputs),
        );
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
            }],
            unindexed_explicit_files: Vec::new(),
        };
        let bootstrap = runtime.begin_load();
        let projects = runtime
            .inferred_projects(tmp.path(), &roots, &bootstrap, &BTreeMap::new())
            .await
            .unwrap();
        assert_eq!(projects.len(), 1);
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

        let mut registry = omni_plugin::ModuleRegistry::new();
        registry
            .register_project_discovery(
                manifest("@omni/javascript", "package.json", "npm"),
                ProjectDiscoveryHandlers {
                    infer_projects: Some(Arc::new(Infer::default())),
                    ..ProjectDiscoveryHandlers::default()
                },
            )
            .unwrap();
        let mut host_registry = HostRegistry::new();
        host_registry.register(ActivationRegistration::new(
            registry.project_discovery().expect("registered"),
        ));
        let Some(inputs) =
            crate::input_view_service::test_input_evidence(tmp.path())
        else {
            return;
        };
        let inputs = Arc::new(inputs);
        let runtime = Arc::new(
            PluginDiscoveryRuntime::new(host_registry, config())
                .with_input_view(inputs),
        );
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
            }],
            unindexed_explicit_files: Vec::new(),
        };
        std::fs::remove_file(&marker).unwrap();
        let bootstrap = runtime.begin_load();
        let error = runtime
            .inferred_projects(tmp.path(), &roots, &bootstrap, &BTreeMap::new())
            .await
            .unwrap_err();
        assert!(
            format!("{error}").contains("disappeared during discovery"),
            "{error}"
        );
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

        let mut registry = omni_plugin::ModuleRegistry::new();
        registry
            .register_project_discovery(
                manifest("@omni/javascript", "package.json", "npm"),
                ProjectDiscoveryHandlers {
                    infer_projects: Some(Arc::new(Infer {
                        mutate: Mutex::new(None),
                        remove: Mutex::new(Some(marker)),
                    })),
                    ..ProjectDiscoveryHandlers::default()
                },
            )
            .unwrap();
        let mut host_registry = HostRegistry::new();
        host_registry.register(ActivationRegistration::new(
            registry.project_discovery().expect("registered"),
        ));
        let Some(inputs) =
            crate::input_view_service::test_input_evidence(tmp.path())
        else {
            return;
        };
        let inputs = Arc::new(inputs);
        let runtime = Arc::new(
            PluginDiscoveryRuntime::new(host_registry, config())
                .with_input_view(inputs),
        );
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
        .with_plugin_discovery(runtime);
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

        let mut registry = omni_plugin::ModuleRegistry::new();
        registry
            .register_project_discovery(
                manifest("@omni/javascript", "package.json", "npm"),
                ProjectDiscoveryHandlers {
                    infer_projects: Some(Arc::new(Infer {
                        mutate: Mutex::new(Some(marker)),
                        remove: Mutex::new(None),
                    })),
                    ..ProjectDiscoveryHandlers::default()
                },
            )
            .unwrap();
        let registered = registry.project_discovery().expect("registered");
        let mut host_registry = HostRegistry::new();
        host_registry.register(ActivationRegistration::new(registered));
        let Some(inputs) =
            crate::input_view_service::test_input_evidence(tmp.path())
        else {
            return;
        };
        let inputs = Arc::new(inputs);
        let runtime = Arc::new(
            PluginDiscoveryRuntime::new(host_registry, config())
                .with_input_view(inputs),
        );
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
        .with_plugin_discovery(runtime);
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
        std::fs::create_dir_all(tmp.path().join("solo")).unwrap();
        std::fs::write(tmp.path().join("solo/package.json"), "{}").unwrap();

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
        let mut registry = omni_plugin::ModuleRegistry::new();
        registry
            .register_project_discovery(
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
            )
            .unwrap();
        let registered = registry.project_discovery().expect("registered");
        let mut host_registry = HostRegistry::new();
        host_registry.register(ActivationRegistration::new(registered));
        let Some(inputs) =
            crate::input_view_service::test_input_evidence(tmp.path())
        else {
            return;
        };
        let inputs = Arc::new(inputs);
        let runtime = Arc::new(
            PluginDiscoveryRuntime::new(host_registry, config())
                .with_input_view(inputs),
        );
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
        .with_plugin_discovery(runtime);
        let error = context.load_project_configurations().await.unwrap_err();
        assert_eq!(error.kind(), crate::ContextErrorKind::InputsChanged);
    }
}
