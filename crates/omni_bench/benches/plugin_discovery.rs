//! RFC 0024 P15 discovery benchmarks B1-B10 (see
//! `docs/rfc/0024-tiered-project-discovery-plugins/implementation/plugins/P15-benchmarks.md`).
//!
//! Criterion settings are fixed in code (sample size 30, measurement time 5 s)
//! so reruns are comparable. Allocation, cache and limit observations are
//! printed as `P15-STAT` lines when `P15_STATS=1`; they run once, outside the
//! criterion samples. Fixtures are generated outside the timed region.
//!
//! This bench installs a counting allocator, so allocation numbers are not
//! comparable with the mimalloc-based `task_execution` bench.
#![allow(clippy::disallowed_macros)]
#![allow(clippy::result_large_err)]

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use async_trait::async_trait;
use criterion::{BatchSize, BenchmarkId, Criterion, criterion_group};
use omni_bench::alloc_counter::{CountingAllocator, measure};
use omni_cache::inference::{
    CacheScope, DiskInferenceCache, InferenceCache, LookupRequest,
    PublishRequest,
};
use omni_context::{Context, input_view_service::InputViewEvidence};
use omni_input_view::InputError;
use omni_plugin::{
    InferProjectsHandler, InferProjectsRequest, InferProjectsResponse,
    InferProjectsResult, InferenceContext, InferenceOutcome, LimitId,
    ModuleRegistry, NeverCancelled, Notice, NoticeSeverity,
    OwnedPluginServices, ProjectContribution, ProjectDiscoveryError,
    ProjectDiscoveryHandlers, ProjectRootId, StateUpdate,
};
use omni_plugin_configurations::{PluginHook, PluginManifest, PluginRuntime};
use omni_plugin_host::{
    ActivationRegistration, ArtifactIdentity, AssignedRoot, Assignments,
    BudgetConfig, CachedHook, CachedOutcome, EvidenceRecord,
    EvidenceValidation, Host, HostConfig, HostRegistry, InferenceInputs,
    InferenceRecord, InferenceRuntime, ObservationRecord, PathEvidenceRecord,
    discovery_host_config, inference_cache::INFERENCE_RECORD_FORMAT_VERSION,
};
use omni_plugin_runtime_wasm::{
    discovery::{CompiledCache, CompiledPlugin, WasmProjectDiscovery},
    engine::{WasmEngine, WasmEngineConfig},
};
use omni_test_utils::presets;
use omni_tracing_subscriber::TracingConfig;
use system_traits::impls::RealSys;

#[global_allocator]
static ALLOC: CountingAllocator = CountingAllocator;

const ROOTS: usize = 1000;

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build()
        .expect("tokio runtime")
}

fn wasm_bytes() -> Vec<u8> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../omni_plugin_runtime_wasm/fixtures/rust-guest/plugin.wasm");
    std::fs::read(&path).unwrap_or_else(|error| {
        panic!("missing fixture {}: {error}", path.display())
    })
}

fn stat(row: &str, detail: impl std::fmt::Display) {
    if std::env::var_os("P15_STATS").is_some() {
        println!("P15-STAT {row} {detail}");
    }
}

fn stats_enabled() -> bool {
    std::env::var_os("P15_STATS").is_some()
}

// ---- Context fixtures (B1, B2, B4) -------------------------------------

fn add_builtin_plugin(dir: &Path, name: &str) {
    let config = dir.join("workspace.omni.yaml");
    let mut text = std::fs::read_to_string(&config).expect("workspace config");
    text.push_str(&format!(
        "\nplugins:\n  - source: builtin\n    name: \"{name}\"\n"
    ));
    std::fs::write(config, text).expect("workspace config");
}

fn context(root: &Path) -> Context<RealSys> {
    Context::new(
        RealSys,
        "development",
        root,
        false,
        "workspace.omni.yaml",
        Some(vec![".env".into()]),
        &TracingConfig::disabled(),
    )
    .expect("context")
    .with_builtin_plugin_discovery()
    .expect("builtin plugin discovery")
}

async fn load_entries(root: &Path) -> usize {
    context(root)
        .load_project_config_entries()
        .await
        .expect("entries")
        .len()
}

async fn load_all(root: &Path) -> usize {
    let loaded = context(root).into_loaded().await.expect("loaded");
    loaded.projects().len()
}

fn js_large(plugin: Option<&str>) -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    presets::generate(dir.path(), &presets::JS_LARGE).expect("generate");
    if let Some(plugin) = plugin {
        add_builtin_plugin(dir.path(), plugin);
    }
    dir
}

// ---- Native and Wasm activations ---------------------------------------

fn manifest(name: &str, runtime: &str) -> PluginManifest {
    serde_json::from_value(serde_json::json!({
        "name": name,
        "version": "1.0.0",
        "protocol": ">=0.1.0, <0.2.0",
        "runtime": runtime,
        "entry": "plugin.wasm",
        "modules": { "project_discovery": {
            "api": ">=0.1.0, <0.2.0",
            "hooks": ["infer-projects"],
            "claims": { "publishes": [], "consumes": [] },
            "package_systems": { "publishes": [], "consumes": [] },
            "dependencies": {},
        } },
    }))
    .expect("manifest")
}

type InferFn = dyn Fn(
        &InferProjectsRequest,
    ) -> Result<InferProjectsResponse, ProjectDiscoveryError>
    + Send
    + Sync;

struct Infer(Arc<InferFn>);

#[async_trait]
impl InferProjectsHandler for Infer {
    async fn infer_projects(
        &self,
        _ctx: &InferenceContext<'_>,
        req: InferProjectsRequest,
    ) -> Result<InferProjectsResponse, ProjectDiscoveryError> {
        (self.0)(&req)
    }
}

fn registration(
    name: &str,
    runtime: PluginRuntime,
    handlers: impl FnOnce(&PluginManifest) -> ProjectDiscoveryHandlers,
) -> ActivationRegistration {
    let manifest = manifest(
        name,
        if runtime == PluginRuntime::Wasm {
            "wasm"
        } else {
            "native"
        },
    );
    let handlers = handlers(&manifest);
    let mut registry = ModuleRegistry::new();
    registry
        .register_project_discovery_with_runtime(manifest, handlers, runtime)
        .expect("register");
    let registered = registry.project_discovery().expect("registered");
    ActivationRegistration::new(registered).with_artifact_identity(
        ArtifactIdentity::from_captured(
            name.as_bytes(),
            [("plugin.wasm".to_owned(), name.as_bytes().to_vec())],
            "plugin.wasm",
        ),
    )
}

fn native_registration(
    name: &str,
    infer: Arc<InferFn>,
) -> ActivationRegistration {
    registration(name, PluginRuntime::Native, |_| ProjectDiscoveryHandlers {
        infer_projects: Some(Arc::new(Infer(infer))),
        ..Default::default()
    })
}

fn accept_all(
    req: &InferProjectsRequest,
) -> Result<InferProjectsResponse, ProjectDiscoveryError> {
    Ok(InferProjectsResponse {
        results: req
            .roots
            .iter()
            .map(|root| InferProjectsResult {
                root: root.root.clone(),
                outcome: InferenceOutcome::Accepted {
                    project: Box::new(ProjectContribution::default()),
                },
                state: StateUpdate::Keep {},
                claims: Vec::new(),
                notices: Vec::new(),
            })
            .collect(),
    })
}

fn decline_all(
    req: &InferProjectsRequest,
) -> Result<InferProjectsResponse, ProjectDiscoveryError> {
    Ok(InferProjectsResponse {
        results: req
            .roots
            .iter()
            .map(|root| InferProjectsResult {
                root: root.root.clone(),
                outcome: InferenceOutcome::Declined {},
                state: StateUpdate::Keep {},
                claims: Vec::new(),
                notices: Vec::new(),
            })
            .collect(),
    })
}

struct WasmTier {
    cache: Arc<CompiledCache>,
    bytes: Arc<[u8]>,
}

impl WasmTier {
    fn new() -> Self {
        let config = WasmEngineConfig::default();
        let engine = WasmEngine::new(config.clone()).expect("engine");
        Self {
            cache: Arc::new(CompiledCache::new(
                engine,
                4,
                config.max_retained_component_bytes as usize,
            )),
            bytes: Arc::from(wasm_bytes()),
        }
    }

    fn registration(&self, name: &str) -> ActivationRegistration {
        let discovery = Arc::new(WasmProjectDiscovery::new(
            Arc::clone(&self.cache),
            Arc::clone(&self.bytes),
        ));
        registration(name, PluginRuntime::Wasm, |manifest| {
            discovery.handlers(manifest)
        })
    }
}

fn host_config(max_roots: usize) -> HostConfig {
    let mut config = discovery_host_config();
    config.budgets = BudgetConfig::new(1 << 40, 1 << 40, 1 << 20, 8);
    config.batches.max_roots = max_roots;
    config.batches.max_concurrency = 4;
    config
        .limits
        .set(LimitId::MaxHookAttempts, 1 << 20)
        .expect("attempts");
    config.identity.permission_profile = Some("p15-bench".into());
    config.identity.input_limits = "p15-bench".into();
    config
}

fn root_id(value: &str) -> ProjectRootId {
    ProjectRootId::try_from(value.to_owned()).expect("root")
}

fn assignments(activation: &str, roots: usize) -> Assignments {
    let mut out: Assignments = BTreeMap::new();
    out.insert(
        activation.to_owned(),
        (0..roots)
            .map(|index| AssignedRoot {
                root: root_id(&format!("p{index:04}")),
                markers: Vec::new(),
            })
            .collect(),
    );
    out
}

fn start(registry: &HostRegistry, config: HostConfig) -> Host {
    Host::start(registry, config, Arc::new(NeverCancelled)).expect("host")
}

// ---- Warm inference fixture (B3, B10) ----------------------------------

struct Warm {
    registry: HostRegistry,
    cache: Arc<dyn InferenceCache>,
    inputs: Arc<InputViewEvidence>,
    scope: CacheScope,
    assignments: Assignments,
    max_roots: usize,
    _tmp: tempfile::TempDir,
}

impl Warm {
    fn runtime(&self) -> InferenceRuntime {
        InferenceRuntime {
            cache: Arc::clone(&self.cache),
            inputs: self.inputs.clone(),
            scope: self.scope.clone(),
            max_candidates: 4,
            max_body_bytes: 1 << 20,
            max_total_bytes: 4 << 20,
            max_command_lookup_bytes: 1 << 30,
            max_provisional_records: 2 * ROOTS,
            max_provisional_bytes: 1 << 30,
        }
    }

    async fn pass(&self) -> Host {
        let mut host = start(&self.registry, host_config(self.max_roots))
            .with_inference(self.runtime());
        host.run_inference_stage(&self.assignments)
            .await
            .expect("inference stage");
        host
    }
}

async fn warm(registration: ActivationRegistration, max_roots: usize) -> Warm {
    let tmp = tempfile::tempdir().expect("tempdir");
    let workspace = tmp.path().join("ws");
    std::fs::create_dir_all(&workspace).expect("workspace");
    let inputs =
        Arc::new(InputViewEvidence::open(&workspace).expect("contained reads"));
    let name = registration_name(&registration);
    let mut registry = HostRegistry::new();
    registry.register(registration);
    let fixture = Warm {
        registry,
        cache: Arc::new(DiskInferenceCache::new(tmp.path().join("cache"))),
        inputs,
        scope: CacheScope::from_canonical_root(&workspace),
        assignments: assignments(&name, ROOTS),
        max_roots,
        _tmp: tmp,
    };
    let mut cold = fixture.pass().await;
    let token = cold.accept_pass();
    cold.publish_inference_cache(token).await.expect("publish");
    fixture
}

fn registration_name(registration: &ActivationRegistration) -> String {
    let mut registry = HostRegistry::new();
    registry.register(registration.clone());
    let host = start(&registry, host_config(1));
    host.graph()
        .activations()
        .next()
        .expect("one activation")
        .effective_id
        .clone()
}

// ---- Cache record fixture (B9, B10) ------------------------------------

struct Record {
    _tmp: tempfile::TempDir,
    workspace: PathBuf,
    cache: DiskInferenceCache<RealSys>,
    scope: CacheScope,
    inputs: InputViewEvidence,
    record: InferenceRecord,
    root: ProjectRootId,
    lookup_hash: String,
}

impl Record {
    fn new() -> Option<Self> {
        let tmp = tempfile::tempdir().expect("tempdir");
        let workspace = tmp.path().join("ws");
        std::fs::create_dir_all(workspace.join("solo")).expect("solo");
        std::fs::write(workspace.join("solo/package.json"), b"{}")
            .expect("marker");
        let inputs = match InputViewEvidence::open(&workspace) {
            Ok(inputs) => inputs,
            Err(InputError::ContainmentUnsupported) => return None,
            Err(err) => panic!("input view: {err}"),
        };
        let root = root_id("solo");
        let record = InferenceRecord {
            format: INFERENCE_RECORD_FORMAT_VERSION,
            hook: CachedHook::InferProjects,
            activation: "@omni/javascript".into(),
            root: Some(root.clone()),
            identity: "p15-identity".into(),
            outcome: CachedOutcome::InferProjects {
                outcome: InferenceOutcome::Declined {},
            },
            state: StateUpdate::default(),
            claims: Vec::new(),
            notices: Vec::new(),
            dependencies: Vec::new(),
            extra_inputs: Vec::new(),
            evidence: EvidenceRecord {
                paths: vec![PathEvidenceRecord {
                    path: "solo/package.json".into(),
                    input_path: Some("@project/package.json".into()),
                    authorizing_root: None,
                    observation: ObservationRecord::File {
                        len: 2,
                        digest: blake3::hash(b"{}").to_hex().to_string(),
                    },
                }],
            },
        };
        Some(Self {
            scope: CacheScope::from_canonical_root(&workspace),
            cache: DiskInferenceCache::new(tmp.path().join("cache")),
            workspace,
            _tmp: tmp,
            inputs,
            record,
            root,
            lookup_hash: blake3::hash(b"p15-lookup").to_hex().to_string(),
        })
    }

    async fn publish(&self) -> usize {
        let body = self.record.encode().expect("encode");
        let header = self.record.header(&self.lookup_hash, &body);
        self.cache
            .publish(PublishRequest {
                scope: &self.scope,
                lookup_hash: &self.lookup_hash,
                header: &header,
                body: &body,
                evidence_paths: &[],
            })
            .await
            .expect("publish");
        body.len()
    }

    async fn lookup(
        &self,
    ) -> (Vec<omni_cache::inference::CacheCandidate>, u64) {
        let body = self.record.encode().expect("encode");
        let header = self.record.header(&self.lookup_hash, &body);
        let attempted = Arc::new(AtomicU64::new(0));
        let candidates = self
            .cache
            .lookup(LookupRequest {
                scope: &self.scope,
                format: header.format,
                host_impl: &header.host_impl,
                lookup_hash: &self.lookup_hash,
                max_candidates: 4,
                max_body_bytes: 1 << 20,
                max_total_bytes: 4 << 20,
                attempted_bytes: Arc::clone(&attempted),
            })
            .await
            .expect("lookup");
        (candidates, attempted.load(Ordering::Relaxed))
    }

    async fn validate(
        &self,
        candidates: &[omni_cache::inference::CacheCandidate],
    ) -> bool {
        let mut unchanged = true;
        for candidate in candidates {
            let decoded =
                InferenceRecord::decode(&candidate.body).expect("decode");
            unchanged &= self
                .inputs
                .validate_evidence(
                    "@omni/javascript",
                    CachedHook::InferProjects,
                    Some(&self.root),
                    &decoded.evidence,
                )
                .await
                .expect("validate")
                == EvidenceValidation::Unchanged;
        }
        unchanged
    }

    fn change_evidence(&self) {
        std::fs::write(self.workspace.join("solo/package.json"), b"{\"a\":1}")
            .expect("change marker");
    }
}

// ---- B1, B2, B4 ---------------------------------------------------------

fn b1_b2_b4(c: &mut Criterion) {
    let rt = runtime();
    let none = js_large(None);
    let unmatched = js_large(Some("@omni/rust"));
    let mut group = c.benchmark_group("p15_discovery");
    group.bench_function("b1_no_plugins", |b| {
        b.to_async(&rt).iter(|| load_entries(none.path()));
    });
    group.bench_function("b2_unmatched_markers", |b| {
        b.to_async(&rt).iter(|| load_entries(unmatched.path()));
    });
    group.bench_function("b4_explicit_projects_1000", |b| {
        b.to_async(&rt).iter(|| load_all(none.path()));
    });
    group.finish();
    if stats_enabled() {
        let (count, alloc) = measure(|| rt.block_on(load_all(none.path())));
        stat(
            "B4",
            format!(
                "projects={count} allocs={} total_bytes={} peak_bytes={}",
                alloc.allocations, alloc.total_bytes, alloc.peak_bytes
            ),
        );
        let (count, alloc) = measure(|| rt.block_on(load_entries(none.path())));
        stat(
            "B1",
            format!(
                "entries={count} allocs={} total_bytes={} peak_bytes={}",
                alloc.allocations, alloc.total_bytes, alloc.peak_bytes
            ),
        );
        let (count, alloc) =
            measure(|| rt.block_on(load_entries(unmatched.path())));
        stat(
            "B2",
            format!(
                "entries={count} allocs={} total_bytes={} peak_bytes={}",
                alloc.allocations, alloc.total_bytes, alloc.peak_bytes
            ),
        );
    }
}

// ---- B3 -----------------------------------------------------------------

fn b3(c: &mut Criterion) {
    let rt = runtime();
    let wasm = WasmTier::new();
    let tiers: Vec<(&str, usize, ActivationRegistration)> = vec![
        (
            "native",
            64,
            native_registration("@p15/warm", Arc::new(accept_all)),
        ),
        ("wasm", 1, wasm.registration("@p15/warm-wasm")),
    ];
    let mut group = c.benchmark_group("p15_warm_inference_1000");
    for (tier, max_roots, registration) in tiers {
        let fixture = rt.block_on(warm(registration, max_roots));
        let host = rt.block_on(fixture.pass());
        let metrics = host.metrics();
        assert_eq!(
            metrics.inference_hits, ROOTS as u64,
            "{tier}: warm pass must be all cache hits"
        );
        assert_eq!(metrics.dispatches, 0, "{tier}: warm pass runs no hook");
        group.bench_function(format!("b3_warm_{tier}"), |b| {
            b.to_async(&rt).iter(|| fixture.pass());
        });
        if stats_enabled() {
            let (host, alloc) = measure(|| rt.block_on(fixture.pass()));
            let metrics = host.metrics();
            let ledger = host.budget();
            let ledger = ledger.lock().expect("ledger");
            stat(
                &format!("B3-{tier}"),
                format!(
                    "lookups={} hits={} misses={} dispatches={} attempts={} host_units={} retained_bytes={} allocs={} total_bytes={} peak_bytes={}",
                    metrics.inference_lookups,
                    metrics.inference_hits,
                    metrics.inference_misses,
                    metrics.dispatches,
                    ledger.attempts(),
                    ledger.host_used(),
                    ledger.retained_bytes(),
                    alloc.allocations,
                    alloc.total_bytes,
                    alloc.peak_bytes
                ),
            );
            drop(ledger);
            let cold_ledger = {
                let mut cold = start(&fixture.registry, host_config(max_roots));
                rt.block_on(cold.run_inference_stage(&fixture.assignments))
                    .expect("cold");
                let ledger = cold.budget();
                let ledger = ledger.lock().expect("ledger");
                (
                    ledger.attempts(),
                    ledger.host_used(),
                    ledger.plugin_used(&registration_name_of(&fixture)),
                    ledger.retained_bytes(),
                )
            };
            stat(
                &format!("B3-{tier}-cold-ledger"),
                format!(
                    "attempts={} host_units={} plugin_units={} retained_bytes={}",
                    cold_ledger.0, cold_ledger.1, cold_ledger.2, cold_ledger.3
                ),
            );
        }
    }
    group.finish();
}

fn registration_name_of(fixture: &Warm) -> String {
    fixture
        .assignments
        .keys()
        .next()
        .expect("activation")
        .clone()
}

// ---- B5 -----------------------------------------------------------------

fn b5(c: &mut Criterion) {
    let rt = runtime();
    let mut group = c.benchmark_group("p15_many_plugins");
    for plugins in [1usize, 10, 50] {
        let mut registry = HostRegistry::new();
        let mut assigned: Assignments = BTreeMap::new();
        for index in 0..plugins {
            let name = format!("@p15/many-{index:03}");
            registry
                .register(native_registration(&name, Arc::new(decline_all)));
            assigned.extend(assignments(&name, 1));
        }
        group.bench_with_input(
            BenchmarkId::new("b5_activations_at_one_root", plugins),
            &plugins,
            |b, _| {
                b.iter_batched(
                    || start(&registry, host_config(64)),
                    |mut host| {
                        rt.block_on(host.run_inference_stage(&assigned))
                            .expect("stage")
                    },
                    BatchSize::SmallInput,
                );
            },
        );
    }
    group.finish();
}

// ---- B6 -----------------------------------------------------------------

fn wasm_services() -> OwnedPluginServices {
    OwnedPluginServices {
        limits: Some(Arc::new(host_config(1).limits)),
        ..Default::default()
    }
}

fn wasm_request(roots: usize) -> String {
    let roots: Vec<_> = (0..roots)
        .map(|index| serde_json::json!({ "root": format!("p{index:04}") }))
        .collect();
    serde_json::json!({
        "envelope": {
            "protocol": "0.1.0",
            "module": { "name": "project_discovery", "api": "0.1.0" },
            "hook": "infer-projects",
            "invocation_id": "p15",
            "options": {},
            "negotiated_features": [],
            "limits": {}
        },
        "roots": roots,
    })
    .to_string()
}

fn b6(c: &mut Criterion) {
    let rt = runtime();
    let bytes = wasm_bytes();
    let mut group = c.benchmark_group("p15_cold_start");
    group.bench_function("b6_native_handler_and_first_invocation", |b| {
        b.iter(|| {
            let mut registry = HostRegistry::new();
            registry.register(native_registration(
                "@p15/cold",
                Arc::new(accept_all),
            ));
            let mut host = start(&registry, host_config(64));
            rt.block_on(host.run_inference_stage(&assignments("@p15/cold", 1)))
                .expect("stage")
        });
    });
    group.bench_function("b6_wasm_engine_compile_first_invocation", |b| {
        b.iter(|| {
            let engine =
                WasmEngine::new(WasmEngineConfig::default()).expect("engine");
            let plugin = CompiledPlugin::new(&engine, &bytes).expect("compile");
            rt.block_on(plugin.invoke(
                PluginHook::InferProjects,
                wasm_request(1),
                wasm_services(),
                Duration::from_secs(5),
            ))
            .expect("first invocation")
        });
    });
    group.bench_function("b6_wasm_default_allocator_engine_compile", |b| {
        b.iter(|| {
            let mut config = wasmtime::Config::new();
            config.wasm_component_model(true);
            config.wasm_component_model_async(true);
            let engine = wasmtime::Engine::new(&config).expect("engine");
            wasmtime::component::Component::new(&engine, &bytes)
                .expect("compile")
        });
    });
    group.finish();
}

// ---- B7 -----------------------------------------------------------------

fn b7(c: &mut Criterion) {
    let rt = runtime();
    let wasm = WasmTier::new();
    let plugin = wasm.cache.get_or_compile(&wasm.bytes).expect("compile");
    let mut registry = HostRegistry::new();
    registry.register(native_registration("@p15/batch", Arc::new(accept_all)));
    let mut group = c.benchmark_group("p15_invocation_batches");
    for roots in [1usize, 8, 64, 256] {
        let assigned = assignments("@p15/batch", roots);
        group.bench_with_input(
            BenchmarkId::new("b7_native_host_stage", roots),
            &roots,
            |b, &roots| {
                b.iter_batched(
                    || start(&registry, host_config(roots)),
                    |mut host| {
                        rt.block_on(host.run_inference_stage(&assigned))
                            .expect("stage")
                    },
                    BatchSize::SmallInput,
                );
            },
        );
        let request = wasm_request(roots);
        group.bench_with_input(
            BenchmarkId::new("b7_wasm_invoke", roots),
            &roots,
            |b, _| {
                b.to_async(&rt).iter(|| {
                    plugin.invoke(
                        PluginHook::InferProjects,
                        request.clone(),
                        wasm_services(),
                        Duration::from_secs(5),
                    )
                });
            },
        );
    }
    group.finish();

    // Matched rerun (§10.1): the same compiled component, linker and
    // `InstancePre`, one root, and a host operation that returns immediately
    // in both rows. `on-workspace` makes no host call; `infer-projects` makes
    // one read that fails at once (no inputs service is attached).
    let mut group = c.benchmark_group("p15_matched_async_rerun");
    for (name, hook) in [
        ("on_workspace_no_host_call", PluginHook::OnWorkspace),
        ("infer_one_immediate_host_read", PluginHook::InferProjects),
    ] {
        let request = wasm_request(1);
        group.bench_function(format!("b7_matched_{name}"), |b| {
            b.to_async(&rt).iter(|| {
                plugin.invoke(
                    hook,
                    request.clone(),
                    wasm_services(),
                    Duration::from_secs(5),
                )
            });
        });
    }
    group.finish();
}

// ---- B8 -----------------------------------------------------------------

fn bulky(max_output: u64) -> (Arc<InferFn>, HostConfig) {
    let message = "x".repeat(100);
    let handler: Arc<InferFn> = Arc::new(move |req| {
        let mut response = accept_all(req)?;
        for result in &mut response.results {
            result.notices.push(Notice {
                code: "bulk".into(),
                severity: NoticeSeverity::Info,
                message: message.clone(),
                path: None,
            });
        }
        Ok(response)
    });
    let mut config = host_config(64);
    config
        .limits
        .set(LimitId::MaxOutputBytes, max_output)
        .expect("output");
    (handler, config)
}

fn b8(c: &mut Criterion) {
    let rt = runtime();
    let assigned = assignments("@p15/split", 64);
    let mut group = c.benchmark_group("p15_split_attempts");
    for (label, max_output) in
        [("whole_batch_fits", 1u64 << 20), ("split_to_pairs", 700)]
    {
        let (handler, config) = bulky(max_output);
        let mut registry = HostRegistry::new();
        registry.register(native_registration("@p15/split", handler));
        group.bench_function(format!("b8_{label}"), |b| {
            b.iter_batched(
                || start(&registry, config.clone()),
                |mut host| {
                    rt.block_on(host.run_inference_stage(&assigned))
                        .expect("stage")
                },
                BatchSize::SmallInput,
            );
        });
        if stats_enabled() {
            let mut host = start(&registry, config.clone());
            let (_, alloc) = measure(|| {
                rt.block_on(host.run_inference_stage(&assigned))
                    .expect("stage")
            });
            let ledger = host.budget();
            let ledger = ledger.lock().expect("ledger");
            stat(
                &format!("B8-{label}"),
                format!(
                    "attempts={} host_units={} dispatches={} allocs={} total_bytes={} peak_bytes={}",
                    ledger.attempts(),
                    ledger.host_used(),
                    host.metrics().dispatches,
                    alloc.allocations,
                    alloc.total_bytes,
                    alloc.peak_bytes
                ),
            );
        }
    }
    group.finish();
    // The restart row is reported as not measured; see P15-benchmarks.md.
}

// ---- B9, B10 ------------------------------------------------------------

fn b9_b10(c: &mut Criterion) {
    let rt = runtime();
    let Some(record) = Record::new() else {
        println!("p15 B9/B10 skipped: contained reads are unsupported here");
        return;
    };
    let body = rt.block_on(record.publish());
    let mut group = c.benchmark_group("p15_cache_io");
    group.bench_function("b9_publish", |b| {
        b.to_async(&rt).iter(|| record.publish());
    });
    group.bench_function("b9_lookup", |b| {
        b.to_async(&rt).iter(|| record.lookup());
    });
    let (candidates, _) = rt.block_on(record.lookup());
    group.bench_function("b9_decode", |b| {
        b.iter(|| {
            for candidate in &candidates {
                std::hint::black_box(
                    InferenceRecord::decode(&candidate.body).expect("decode"),
                );
            }
        });
    });
    group.finish();

    let mut group = c.benchmark_group("p15_invalidation");
    group.bench_function("b10_unchanged_evidence", |b| {
        b.to_async(&rt).iter(|| async {
            let (candidates, _) = record.lookup().await;
            assert!(record.validate(&candidates).await);
        });
    });
    if stats_enabled() {
        let (out, alloc) = measure(|| {
            rt.block_on(async {
                let published = record.publish().await;
                let (candidates, attempted) = record.lookup().await;
                for candidate in &candidates {
                    std::hint::black_box(
                        InferenceRecord::decode(&candidate.body)
                            .expect("decode"),
                    );
                }
                (published, attempted, candidates.len())
            })
        });
        stat(
            "B9",
            format!(
                "record_bytes={body} published={} lookup_attempted_bytes={} candidates={} allocs={} total_bytes={} peak_bytes={}",
                out.0,
                out.1,
                out.2,
                alloc.allocations,
                alloc.total_bytes,
                alloc.peak_bytes
            ),
        );
    }
    record.change_evidence();
    group.bench_function("b10_changed_evidence", |b| {
        b.to_async(&rt).iter(|| async {
            let (candidates, _) = record.lookup().await;
            assert!(!record.validate(&candidates).await);
        });
    });
    group.finish();
}

// ---- LimitId observations ----------------------------------------------

fn tracked_files(root: &Path) -> Option<Vec<PathBuf>> {
    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["ls-files", "-z"])
        .output()
        .ok()?;
    output.status.success().then(|| {
        output
            .stdout
            .split(|byte| *byte == 0)
            .filter(|path| !path.is_empty())
            .map(|path| PathBuf::from(String::from_utf8_lossy(path).as_ref()))
            .collect()
    })
}

struct Observed {
    entries: usize,
    tasks: usize,
    max_task_name: usize,
    claims: usize,
    max_claims_per_root: usize,
    max_claim_bytes: usize,
    max_package_name: usize,
    max_version: usize,
    notices: usize,
    dispatches: u64,
    inference_lookups: u64,
    inference_hits: u64,
    inference_misses: u64,
    wall: Duration,
}

async fn observe(root: &Path) -> Result<Observed, String> {
    let started = std::time::Instant::now();
    let (entries, retained) = context(root)
        .load_project_config_entries_with_discovery()
        .await
        .map_err(|error| format!("{error:?}"))?;
    let wall = started.elapsed();
    let retained = retained.unwrap_or_default();
    let mut tasks = 0;
    let mut max_task_name = 0;
    for entry in &entries {
        for name in entry.config.tasks.keys() {
            tasks += 1;
            max_task_name = max_task_name.max(name.to_string().len());
        }
    }
    let mut per_root: BTreeMap<String, usize> = BTreeMap::new();
    let mut max_claim_bytes = 0;
    let mut max_package_name = 0;
    let mut max_version = 0;
    for stored in &retained.claims {
        *per_root.entry(stored.root.to_string()).or_default() += 1;
        let value = serde_json::to_value(&stored.claim).expect("claim json");
        max_claim_bytes = max_claim_bytes
            .max(serde_json::to_vec(&value).expect("claim bytes").len());
        if let Some(name) = value.get("name").and_then(|v| v.as_str()) {
            max_package_name = max_package_name.max(name.len());
        }
        if let Some(version) = value.get("version").and_then(|v| v.as_str()) {
            max_version = max_version.max(version.len());
        }
    }
    Ok(Observed {
        entries: entries.len(),
        tasks,
        max_task_name,
        claims: retained.claims.len(),
        max_claims_per_root: per_root.values().copied().max().unwrap_or(0),
        max_claim_bytes,
        max_package_name,
        max_version,
        notices: retained.diagnostics.items.len(),
        dispatches: retained.metrics.dispatches,
        inference_lookups: retained.metrics.inference_lookups,
        inference_hits: retained.metrics.inference_hits,
        inference_misses: retained.metrics.inference_misses,
        wall,
    })
}

fn report_observed(
    label: &str,
    observed: &Result<Observed, String>,
    alloc: impl std::fmt::Display,
) {
    let observed = match observed {
        Ok(observed) => observed,
        Err(error) => {
            stat(label, format!("failed: {error}"));
            return;
        }
    };
    stat(
        label,
        format!(
            "entries={} tasks={} max_task_name_bytes={} claims={} max_claims_per_root={} max_claim_bytes={} max_package_name_bytes={} max_version_bytes={} diagnostics={} dispatches={} lookups={} hits={} misses={} wall_ms={} {alloc}",
            observed.entries,
            observed.tasks,
            observed.max_task_name,
            observed.claims,
            observed.max_claims_per_root,
            observed.max_claim_bytes,
            observed.max_package_name,
            observed.max_version,
            observed.notices,
            observed.dispatches,
            observed.inference_lookups,
            observed.inference_hits,
            observed.inference_misses,
            observed.wall.as_millis(),
        ),
    );
}

fn file_extremes(root: &Path, files: &[PathBuf], label: &str) {
    let mut max_path = 0;
    let mut max_manifest = 0;
    let mut manifests = 0;
    let mut max_depth = 0;
    let mut dir_entries: BTreeMap<PathBuf, usize> = BTreeMap::new();
    for file in files {
        max_path = max_path.max(file.as_os_str().len());
        max_depth = max_depth.max(file.components().count());
        if let Some(parent) = file.parent() {
            *dir_entries.entry(parent.to_path_buf()).or_default() += 1;
        }
        let name = file.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if matches!(name, "package.json" | "Cargo.toml") {
            manifests += 1;
            if let Ok(meta) = std::fs::metadata(root.join(file)) {
                max_manifest = max_manifest.max(meta.len() as usize);
            }
        }
    }
    stat(
        label,
        format!(
            "files={} max_path_bytes={max_path} max_path_depth={max_depth} manifests={manifests} max_manifest_bytes={max_manifest} max_dir_entries={}",
            files.len(),
            dir_entries.values().copied().max().unwrap_or(0)
        ),
    );
}

fn copy_repo(files: &[PathBuf], source: &Path, dest: &Path) {
    for file in files {
        let from = source.join(file);
        let to = dest.join(file);
        if let Some(parent) = to.parent() {
            std::fs::create_dir_all(parent).expect("dir");
        }
        if from.is_file() {
            let _ = std::fs::copy(&from, &to);
        }
    }
}

fn observe_limits(_c: &mut Criterion) {
    if !stats_enabled() {
        return;
    }
    let rt = runtime();

    for preset in [&presets::JS_SMALL, &presets::JS_MEDIUM, &presets::JS_LARGE]
    {
        let js = tempfile::tempdir().expect("tempdir");
        presets::generate(js.path(), preset).expect("generate");
        let packages = js.path().join("packages");
        if packages.is_dir() {
            for entry in std::fs::read_dir(&packages).expect("packages") {
                let entry = entry.expect("entry");
                if entry.path().is_dir() {
                    std::fs::write(entry.path().join("package.json"), "{}")
                        .expect("package.json");
                }
            }
        }
        add_builtin_plugin(js.path(), "@omni/javascript");
        let (observed, alloc) = measure(|| rt.block_on(observe(js.path())));
        report_observed(
            &format!("LIMITS-{}-javascript", preset.workspace_name),
            &observed,
            format!(
                "allocs={} peak_bytes={}",
                alloc.allocations, alloc.peak_bytes
            ),
        );
    }

    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let Some(files) = tracked_files(&repo) else {
        stat("LIMITS-this_repo", "not measured: git ls-files unavailable");
        return;
    };
    let copy = tempfile::tempdir().expect("tempdir");
    copy_repo(&files, &repo, copy.path());
    file_extremes(copy.path(), &files, "FILES-this_repo");
    let config = copy.path().join("workspace.omni.yaml");
    let mut text = std::fs::read_to_string(&config).expect("workspace config");
    for key in ["generators:", "projections:"] {
        if let Some(start) = text.find(&format!("\n{key}")) {
            let rest = &text[start + 1..];
            let end = rest[key.len()..]
                .find("\n\n")
                .map(|at| start + 1 + key.len() + at)
                .unwrap_or(text.len());
            text.replace_range(start..end, "");
        }
    }
    std::fs::write(&config, &text).expect("workspace config");
    for plugin in ["@omni/rust", "@omni/javascript"] {
        std::fs::write(&config, &text).expect("workspace config");
        add_builtin_plugin(copy.path(), plugin);
        let (observed, alloc) = measure(|| rt.block_on(observe(copy.path())));
        report_observed(
            &format!("LIMITS-this_repo-{plugin}"),
            &observed,
            format!(
                "allocs={} peak_bytes={}",
                alloc.allocations, alloc.peak_bytes
            ),
        );
        let second = rt.block_on(observe(copy.path()));
        report_observed(
            &format!("LIMITS-this_repo-{plugin}-second-pass"),
            &second,
            "",
        );
    }
}

fn criterion_config() -> Criterion {
    Criterion::default()
        .sample_size(30)
        .measurement_time(Duration::from_secs(5))
}

criterion_group!(
    name = benches_group;
    config = criterion_config();
    targets = observe_limits, b1_b2_b4, b3, b5, b6, b7, b8, b9_b10
);

fn main() {
    benches_group();
    Criterion::default().configure_from_args().final_summary();
}
