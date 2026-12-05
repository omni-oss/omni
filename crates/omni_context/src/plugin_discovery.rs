//! P08.1: run the plugin discovery host from `Context`.
//!
//! The first slice wires *inferred-only* (fileless) roots end to end. Explicit
//! project files still take the ordinary loader path; composing inferred
//! contributions beneath explicit layers needs the `ProjectConfigLoader`
//! layer exposure described in RFC 0024 §13.4 and is intentionally separate.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::Path;
use std::sync::Arc;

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

/// Composition-root wiring for plugin project discovery.
pub struct PluginDiscoveryRuntime {
    pub registry: HostRegistry,
    pub config: HostConfig,
    pub inference: Option<InferenceRuntime>,
    /// Maximum fresh passes after a detected concurrent input change. Default
    /// zero: a detected change rejects the pass.
    pub max_restarts: usize,
    input_root: Option<std::path::PathBuf>,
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
            max_restarts: 0,
            input_root: None,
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
        self.input_root = Some(inputs.root().to_path_buf());
        let mut scopes = BTreeMap::new();
        for registration in self.registry.registrations() {
            let Some(discovery) = &registration.module().discovery else {
                continue;
            };
            let include: Vec<omni_plugin::PathPattern> = discovery
                .inputs
                .include
                .iter()
                .filter_map(|pattern| {
                    omni_plugin::PathPattern::parse(pattern).ok()
                })
                .collect();
            let exclude: Vec<omni_plugin::PathPattern> = discovery
                .inputs
                .exclude
                .iter()
                .filter_map(|pattern| {
                    omni_plugin::PathPattern::parse(pattern).ok()
                })
                .collect();
            scopes.insert(
                registration.effective_id().to_owned(),
                vec![omni_plugin::InputScope { include, exclude }],
            );
        }
        inputs.set_scopes(scopes);
        self.inputs = Some(inputs);
        self
    }

    pub fn with_max_restarts(mut self, max_restarts: usize) -> Self {
        self.max_restarts = max_restarts;
        self
    }

    pub fn with_inference(mut self, inference: InferenceRuntime) -> Self {
        self.inference = Some(inference);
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
        explicit_layers: &BTreeMap<
            omni_path_utils::ProjectRootId,
            Vec<omni_configurations::LoadedLayer>,
        >,
    ) -> Result<Vec<FinalizedProject>, ContextError> {
        let mut attempt = 0usize;
        loop {
            let inputs = match &self.input_root {
                Some(root) => Some(Arc::new(
                    crate::input_view_service::InputViewEvidence::open(root)
                        .map_err(|error| {
                            plugin_error_text(error.to_string())
                        })?,
                )),
                None => self.inputs.clone(),
            };
            match self
                .inferred_projects_once(
                    root_dir,
                    roots,
                    explicit_layers,
                    inputs.as_ref(),
                )
                .await
            {
                Ok(projects) => return Ok(projects),
                Err(error)
                    if error.kind()
                        == crate::ContextErrorKind::InputsChanged
                        && attempt < self.max_restarts =>
                {
                    attempt += 1;
                }
                Err(error) => return Err(error),
            }
        }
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
        if let Some(inputs) = inputs {
            capture_bootstrap(root_dir, roots, inputs)?;
        }
        let mut host = Host::start(
            &self.registry,
            self.config.clone(),
            Arc::new(omni_plugin::NeverCancelled),
        )
        .map_err(plugin_error)?;
        if let Some(inputs) = inputs {
            host = host.with_tracked_inputs(inputs.clone());
        }
        if let Some(inference) = &self.inference {
            let mut inference = inference.clone();
            if let Some(inputs) = inputs {
                inference.inputs = Arc::clone(inputs)
                    as Arc<dyn omni_plugin_host::InferenceInputs>;
            }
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
fn capture_bootstrap(
    root_dir: &Path,
    roots: &RootIndex,
    inputs: &crate::input_view_service::InputViewEvidence,
) -> Result<(), ContextError> {
    let mut paths = Vec::new();
    for name in [
        "workspace.omni.yaml",
        "workspace.omni.yml",
        "workspace.omni.json",
        "workspace.omni.toml",
    ] {
        let path = root_dir.join(name);
        if path.is_file() {
            paths.push(path);
        }
    }
    for candidate in &roots.roots {
        if let Some(file) = &candidate.explicit_file {
            paths.push(file.clone());
        }
    }
    for path in paths {
        let Ok(relative) = path.strip_prefix(root_dir) else {
            continue;
        };
        let relative = relative.to_string_lossy().replace('\\', "/");
        let Ok(workspace) = omni_path_utils::WorkspacePath::parse(&relative)
        else {
            continue;
        };
        if let Ok(bytes) = std::fs::read(&path) {
            inputs
                .view()
                .track_loaded_file(workspace, &bytes)
                .map_err(|error| plugin_error_text(error.to_string()))?;
        }
    }
    Ok(())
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
    use std::sync::Mutex;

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
    }

    #[async_trait]
    impl InferProjectsHandler for Infer {
        async fn infer_projects(
            &self,
            _ctx: &InferenceContext<'_>,
            req: InferProjectsRequest,
        ) -> Result<InferProjectsResponse, ProjectDiscoveryError> {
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
            "tasks: {tasks:?}"
        );
        assert!(
            app.dependencies.as_vec().is_empty(),
            "fileless inferred project is runnable"
        );

        // The production path also sees the inferred project, including after
        // reload (which must preserve the discovery runtime).
        let loaded = context.reload().unwrap().into_loaded().await.unwrap();
        assert!(
            loaded
                .projects()
                .iter()
                .any(|project| project.name == "app"),
            "into_loaded sees the inferred project after reload"
        );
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
                    })),
                    ..ProjectDiscoveryHandlers::default()
                },
            )
            .unwrap();
        let registered = registry.project_discovery().expect("registered");
        let mut host_registry = HostRegistry::new();
        host_registry.register(ActivationRegistration::new(registered));
        let inputs = Arc::new(
            crate::input_view_service::InputViewEvidence::open(tmp.path())
                .expect("input view"),
        );
        let runtime = Arc::new(
            PluginDiscoveryRuntime::new(host_registry, config())
                .with_input_view(inputs)
                .with_max_restarts(0),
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
