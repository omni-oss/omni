//! RFC 0024 P08.1 production e2e: the production composition root
//! (`Context::with_production_plugin_discovery`) with a mock inference plugin.
//!
//! The mock infers one `build` task per root that runs a counting shell
//! command. Two workspaces are compared:
//!
//! - cache-enabled (workspace `defaults` turn the task cache on): the second
//!   load reuses the inference record (`dispatches == 0`), the second run is a
//!   task-cache hit (the counter stays at one), and the task digests are equal;
//! - uncached control (no defaults): the second run executes again (the counter
//!   grows) with an equal digest.

use std::{collections::BTreeMap, path::Path};

use async_trait::async_trait;
use omni_context::{Context, plugin_discovery::ProductionDiscoveryOptions};
use omni_hasher::impls::DefaultHash;
use omni_messages::NoopSubscriber;
use omni_plugin::{
    EnvelopeSupport, FeatureSet, HostSupport, InferProjectsHandler,
    InferProjectsRequest, InferProjectsResponse, InferProjectsResult,
    InferenceContext, InferenceOutcome, ProjectDiscoveryError,
    ProjectDiscoveryHandlers, StateUpdate,
};
use omni_plugin_configurations::PluginManifest;
use omni_plugin_host::{
    ActivationRegistration, ArtifactIdentity, BatchConfig, BudgetConfig,
    HostConfig, HostIdentityInputs,
};
use omni_task_executor::{
    Call, ExecutionConfigBuilder, Force, OnFailure, TaskExecutionResult,
    TaskExecutor,
};
use omni_tracing_subscriber::TracingConfig;
use semver::Version;
use serde_json::json;
use system_traits::impls::RealSys;

struct CountingBuild {
    counter: std::path::PathBuf,
}

#[async_trait]
impl InferProjectsHandler for CountingBuild {
    async fn infer_projects(
        &self,
        _ctx: &InferenceContext<'_>,
        req: InferProjectsRequest,
    ) -> Result<InferProjectsResponse, ProjectDiscoveryError> {
        let shell =
            format!("sh -c \"echo run >> '{}'\"", self.counter.display());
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
                })
                .collect(),
        })
    }
}

fn manifest() -> PluginManifest {
    serde_json::from_value(json!({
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
    .expect("manifest")
}

fn registrations(counter: &Path) -> Vec<ActivationRegistration> {
    let mut registry = omni_plugin::ModuleRegistry::new();
    registry
        .register_project_discovery(
            manifest(),
            ProjectDiscoveryHandlers {
                infer_projects: Some(std::sync::Arc::new(CountingBuild {
                    counter: counter.to_path_buf(),
                })),
                ..ProjectDiscoveryHandlers::default()
            },
        )
        .expect("register discovery manifest");
    vec![
        ActivationRegistration::new(
            registry.project_discovery().expect("registered"),
        )
        .with_artifact_identity(ArtifactIdentity::from_captured(
            b"manifest",
            [("plugin.js".to_owned(), b"module".to_vec())],
            "plugin.js",
        )),
    ]
}

fn host_config() -> HostConfig {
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
        limits.set(limit, value).expect("limit");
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
            permission_profile: Some("e2e".into()),
            input_limits: "e2e".into(),
        },
    }
}

fn write_workspace(root: &Path, cache_enabled: bool) {
    let defaults = if cache_enabled {
        "    modules:\n      project_discovery:\n        defaults:\n          tasks:\n            cache:\n              enabled: true\n"
    } else {
        ""
    };
    std::fs::write(
        root.join("workspace.omni.yaml"),
        format!(
            "projects:\n  - solo/**\nplugins:\n  - source: builtin\n    name: \"@omni/javascript\"\n{defaults}"
        ),
    )
    .expect("workspace");
    std::fs::create_dir_all(root.join("solo")).expect("solo");
    std::fs::write(root.join("solo/package.json"), "{}").expect("marker");
}

fn context(root: &Path, counter: &Path, cache: bool) -> Context<RealSys> {
    Context::new(
        RealSys,
        "dev",
        root,
        false,
        ".omni",
        None,
        &TracingConfig::disabled(),
    )
    .expect("context")
    .with_production_plugin_discovery(
        registrations(counter),
        host_config(),
        ProductionDiscoveryOptions {
            enable_inference_cache: cache,
            ..ProductionDiscoveryOptions::default()
        },
    )
    .expect("production discovery")
}

async fn run_build_results(
    loaded: &omni_context::LoadedContext<RealSys>,
) -> Vec<TaskExecutionResult> {
    let config = ExecutionConfigBuilder::default()
        .on_failure(OnFailure::Continue)
        .max_concurrency(1usize)
        .force(Force::None)
        .call(Call::exact_tasks(["@omni/javascript::build"]))
        .build()
        .expect("config");
    TaskExecutor::new(config, loaded, NoopSubscriber)
        .run()
        .await
        .expect("run")
}

async fn run_build(
    loaded: &omni_context::LoadedContext<RealSys>,
) -> BTreeMap<String, DefaultHash> {
    run_build_results(loaded)
        .await
        .into_iter()
        .filter_map(|result| {
            let hash = result.hash()?;
            Some((result.task().project_name().to_string(), hash))
        })
        .collect()
}

fn runs(counter: &Path) -> usize {
    std::fs::read_to_string(counter).map_or(0, |text| text.lines().count())
}

#[tokio::test]
async fn cache_enabled_inferred_task_runs_once_across_cold_and_warm() {
    assert!(
        omni_plugin_host::identity::host_build_identity_available(),
        "the test binary must supply a build identity, or inference is bypassed"
    );
    let tmp = tempfile::tempdir().expect("tempdir");
    let counter = tmp.path().join("runs.txt");
    write_workspace(tmp.path(), true);
    let contained =
        omni_context::input_view_service::InputViewEvidence::open(tmp.path())
            .is_ok();
    let ctx = context(tmp.path(), &counter, true);

    let cold = ctx.clone().into_loaded().await.expect("cold load");
    let cold_metrics = cold.retained_discovery().expect("retained").metrics;
    assert!(cold_metrics.dispatches > 0, "the cold load dispatches");
    let cold_results = run_build_results(&cold).await;
    let cold_digests: BTreeMap<String, DefaultHash> = cold_results
        .iter()
        .filter_map(|result| {
            let hash = result.hash()?;
            Some((result.task().project_name().to_string(), hash))
        })
        .collect();
    assert!(!cold_digests.is_empty(), "the task ran");
    let [cold_result] = cold_results.as_slice() else {
        panic!("one cold result: {cold_results:?}");
    };
    assert!(
        matches!(
            cold_result,
            TaskExecutionResult::Completed {
                exit_code: 0,
                cache_hit: false,
                ..
            }
        ),
        "the cold result is a completed task run, not a cache hit: {cold_result:?}"
    );

    let warm = ctx.into_loaded().await.expect("warm load");
    let warm_metrics = warm.retained_discovery().expect("retained").metrics;
    let warm_results = run_build_results(&warm).await;
    let warm_digests: BTreeMap<String, DefaultHash> = warm_results
        .iter()
        .filter_map(|result| {
            let hash = result.hash()?;
            Some((result.task().project_name().to_string(), hash))
        })
        .collect();
    assert_eq!(cold_digests, warm_digests, "equal task digests");
    let [warm_result] = warm_results.as_slice() else {
        panic!("one warm result: {warm_results:?}");
    };
    assert!(
        matches!(
            warm_result,
            TaskExecutionResult::Completed {
                exit_code: 0,
                cache_hit: true,
                ..
            }
        ),
        "the warm result is a completed task-cache hit: {warm_result:?}"
    );
    if contained {
        assert_eq!(runs(&counter), 1, "the cold run executes once");
        assert!(warm_metrics.inference_hits > 0, "the warm load hits");
        assert_eq!(
            warm_metrics.dispatches, 0,
            "the warm load does not dispatch"
        );
        assert_eq!(runs(&counter), 1, "the warm run is a task-cache hit");
    } else {
        // Without contained reads production discovery runs live and writes
        // no inference records, so the warm load dispatches again. The live
        // pass infers the same task, and task-cache eligibility does not depend
        // on the inference cache, so the warm run is still a task-cache hit.
        assert_eq!(runs(&counter), 1, "the live warm run hits the task cache");
        assert_eq!(warm_metrics.inference_hits, 0, "no hits without a view");
        assert!(warm_metrics.dispatches > 0, "the warm load runs live");
    }
}

#[tokio::test]
async fn default_uncached_inferred_task_runs_again_with_the_same_digest() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let counter = tmp.path().join("runs.txt");
    write_workspace(tmp.path(), false);
    let ctx = context(tmp.path(), &counter, true);

    let first = ctx.clone().into_loaded().await.expect("first load");
    let first_digests = run_build(&first).await;
    let second = ctx.into_loaded().await.expect("second load");
    let second_digests = run_build(&second).await;
    assert_eq!(runs(&counter), 2, "the uncached task runs again");
    assert_eq!(first_digests, second_digests, "equal task digests");
}

#[tokio::test]
async fn defaults_reach_the_task_cache_without_changing_the_key() {
    let cached_dir = tempfile::tempdir().expect("tempdir");
    let uncached_dir = tempfile::tempdir().expect("tempdir");
    let cached_counter = cached_dir.path().join("runs.txt");
    let uncached_counter = uncached_dir.path().join("runs.txt");
    write_workspace(cached_dir.path(), true);
    write_workspace(uncached_dir.path(), false);

    let cached = context(cached_dir.path(), &cached_counter, true)
        .into_loaded()
        .await
        .expect("cached load");
    let uncached = context(uncached_dir.path(), &uncached_counter, true)
        .into_loaded()
        .await
        .expect("uncached load");
    let cached_info = cached
        .get_cache_info("solo", "@omni/javascript::build")
        .expect("cached build");
    let uncached_info = uncached
        .get_cache_info("solo", "@omni/javascript::build")
        .expect("uncached build");
    assert!(
        cached_info.meta.cache_enabled,
        "the defaults reach CacheInfo"
    );
    assert!(!uncached_info.meta.cache_enabled, "the control is uncached");
    let cached_meta = serde_json::to_value(&cached_info.meta).expect("meta");
    let uncached_meta =
        serde_json::to_value(&uncached_info.meta).expect("meta");
    let differing: Vec<&String> = cached_meta
        .as_object()
        .expect("object")
        .iter()
        .filter(|(key, value)| uncached_meta.get(key.as_str()) != Some(value))
        .map(|(key, _)| key)
        .collect();
    assert_eq!(
        differing,
        vec!["cache_enabled", "cache_enabled_source"],
        "only the enablement fields differ between defaults on and off"
    );
    // Uncached tasks report a zero result digest (batch_executor.rs:618-623), so this
    // assert_ne! only shows the zero-digest branch for uncached tasks. It is not key
    // evidence; the key_* equality assertions below are the key evidence.
    assert_ne!(
        run_build(&cached).await,
        run_build(&uncached).await,
        "the defaults-on task digest differs from the defaults-off digest"
    );
    assert_eq!(
        cached_info.meta.key_env_keys, uncached_info.meta.key_env_keys,
        "enablement does not enter the env key"
    );
    assert_eq!(
        cached_info.meta.key_input_files, uncached_info.meta.key_input_files,
        "enablement does not enter the input key"
    );
    assert_eq!(
        cached_info.meta.key_defaults, uncached_info.meta.key_defaults,
        "enablement does not enter the defaults key"
    );
}
