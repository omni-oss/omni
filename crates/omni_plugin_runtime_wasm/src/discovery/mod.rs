//! `project_discovery` component bindings and stage-scoped host services.

use std::sync::Arc;
use std::time::Duration;

use omni_plugin::{
    ExistsRequest, InputPath, OwnedPluginServices, ProjectRootId,
    ReadObservation, ReadRequest,
};
use serde::Deserialize;
use wasmtime::component::types::ComponentItem;

mod cache;
mod loader;
mod registration;
pub use cache::{CacheKey, CompiledCache, WIT_PACKAGE_VERSION};
pub use loader::WasmExternalPluginLoader;
pub use registration::{
    WasmProjectDiscovery, WasmRegistrationError, registration,
};
use serde_json::json;

wasmtime::component::bindgen!({
    path: "wit/project-discovery",
    world: "project-discovery",
    imports: { default: async },
    exports: { default: async },
});

/// The only import namespace a production component may use.
pub const HOST_INTERFACE: &str = "omni:project-discovery/host@0.1.0";
/// The only export interface a production component may provide.
pub const HOOKS_INTERFACE: &str = "omni:project-discovery/hooks@0.1.0";
/// The authorized host functions (the five capability groups).
pub const HOST_FUNCTIONS: &[&str] = &[
    "read",
    "exists",
    "list-index",
    "claims",
    "catalog",
    "final-projects",
];
/// The five production hook functions.
pub const HOOK_FUNCTIONS: &[&str] = &[
    "on-workspace",
    "filter-candidates",
    "infer-projects",
    "resolve-dependencies",
    "observe",
];

fn sanitize_name(name: &str) -> String {
    let mut out: String = name
        .chars()
        .filter(|character| !character.is_control())
        .take(128)
        .collect();
    if name.chars().count() > 128 {
        out.push('…');
    }
    out
}

/// A store limiter that caps the aggregate linear memory across every memory
/// in the store, not just each memory separately.
#[derive(Clone)]
pub struct AggregateMemoryLimiter {
    limit: usize,
    used: usize,
    inner: wasmtime::StoreLimits,
}

impl AggregateMemoryLimiter {
    pub fn new(limit: usize, inner: wasmtime::StoreLimits) -> Self {
        Self {
            limit,
            used: 0,
            inner,
        }
    }
}

impl wasmtime::ResourceLimiter for AggregateMemoryLimiter {
    fn memory_growing(
        &mut self,
        current: usize,
        desired: usize,
        maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        let delta = desired.saturating_sub(current);
        if self.used.saturating_add(delta) > self.limit {
            return Err(wasmtime::Error::msg(format!(
                "aggregate guest memory limit of {} bytes exceeded (used {} + requested {} bytes)",
                self.limit, self.used, delta
            )));
        }
        let allowed = self.inner.memory_growing(current, desired, maximum)?;
        if allowed {
            self.used = self.used.saturating_add(delta);
        }
        Ok(allowed)
    }

    fn memory_grow_failed(
        &mut self,
        error: wasmtime::Error,
    ) -> wasmtime::Result<()> {
        self.inner.memory_grow_failed(error)
    }

    fn table_growing(
        &mut self,
        current: usize,
        desired: usize,
        maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        self.inner.table_growing(current, desired, maximum)
    }

    fn table_grow_failed(
        &mut self,
        error: wasmtime::Error,
    ) -> wasmtime::Result<()> {
        self.inner.table_grow_failed(error)
    }

    fn instances(&self) -> usize {
        self.inner.instances()
    }

    fn tables(&self) -> usize {
        self.inner.tables()
    }

    fn memories(&self) -> usize {
        self.inner.memories()
    }
}

/// Host state for one store/instance.
#[derive(Clone)]
pub struct HostState {
    pub services: OwnedPluginServices,
    pub limits: AggregateMemoryLimiter,
    remaining_read_bytes: u64,
}

impl HostState {
    pub fn new(
        services: OwnedPluginServices,
        limits: AggregateMemoryLimiter,
    ) -> Self {
        let remaining_read_bytes = services
            .limits
            .as_ref()
            .and_then(|limits| limits.get(omni_plugin::LimitId::MaxReadBytes))
            .unwrap_or(u64::MAX);
        Self {
            services,
            limits,
            remaining_read_bytes,
        }
    }
}

fn host_error(
    kind: &str,
    message: impl Into<String>,
) -> omni::project_discovery::host::HostError {
    omni::project_discovery::host::HostError {
        kind: kind.to_owned(),
        message: message.into(),
    }
}

fn parse_json<T: for<'de> Deserialize<'de>>(
    request: &str,
    what: &str,
) -> Result<T, omni::project_discovery::host::HostError> {
    serde_json::from_str(request).map_err(|error| {
        host_error("invalid_query", format!("invalid {what} request: {error}"))
    })
}

#[derive(Deserialize)]
struct ReadJson {
    root: String,
    path: String,
}

#[derive(Deserialize)]
struct ExistsJson {
    root: String,
    path: String,
}

async fn read_impl(
    state: &mut HostState,
    request: &str,
) -> Result<String, omni::project_discovery::host::HostError> {
    let request: ReadJson = parse_json(request, "read")?;
    let root = ProjectRootId::try_from(request.root)
        .map_err(|error| host_error("invalid_query", error.to_string()))?;
    let path = InputPath::try_from(request.path)
        .map_err(|error| host_error("invalid_query", error.to_string()))?;
    let inputs = state.services.inputs.as_ref().ok_or_else(|| {
        host_error("read_denied", "tracked inputs are unavailable")
    })?;
    let observation = inputs
        .read(ReadRequest { root, path })
        .await
        .map_err(|error| host_error("read_denied", error.to_string()))?;
    Ok(match observation {
        ReadObservation::Found { path, bytes } => {
            let len = bytes.len() as u64;
            if len > state.remaining_read_bytes {
                return Err(host_error(
                    "limit_exceeded",
                    format!(
                        "read of `{}` is {len} bytes, over the {} remaining batch bytes",
                        path.as_str(),
                        state.remaining_read_bytes
                    ),
                ));
            }
            state.remaining_read_bytes -= len;
            json!({
                "kind": "found",
                "path": path.as_str(),
                "bytes": bytes,
            })
            .to_string()
        }
        ReadObservation::Missing { path } => json!({
            "kind": "missing",
            "path": path.as_str(),
        })
        .to_string(),
    })
}

async fn exists_impl(
    services: &OwnedPluginServices,
    request: &str,
) -> Result<String, omni::project_discovery::host::HostError> {
    let request: ExistsJson = parse_json(request, "exists")?;
    let root = ProjectRootId::try_from(request.root)
        .map_err(|error| host_error("invalid_query", error.to_string()))?;
    let path = InputPath::try_from(request.path)
        .map_err(|error| host_error("invalid_query", error.to_string()))?;
    let inputs = services.inputs.as_ref().ok_or_else(|| {
        host_error("read_denied", "tracked inputs are unavailable")
    })?;
    let exists = inputs
        .exists(ExistsRequest { root, path })
        .await
        .map_err(|error| host_error("read_denied", error.to_string()))?;
    Ok(exists.to_string())
}

async fn claims_impl(
    services: &OwnedPluginServices,
    request: &str,
) -> Result<String, omni::project_discovery::host::HostError> {
    let request: omni_plugin::ClaimQueryRequest =
        parse_json(request, "claim query")?;
    let claims = services.claims.as_ref().ok_or_else(|| {
        host_error("claim_access_denied", "claim queries are unavailable")
    })?;
    let response = claims.claims(request).await.map_err(|error| {
        host_error("claim_access_denied", error.to_string())
    })?;
    serde_json::to_string(&response)
        .map_err(|error| host_error("internal", error.to_string()))
}

async fn catalog_impl(
    services: &OwnedPluginServices,
    request: &str,
) -> Result<String, omni::project_discovery::host::HostError> {
    let request: omni_plugin::CatalogQueryRequest =
        parse_json(request, "catalog query")?;
    let catalog = services.catalog.as_ref().ok_or_else(|| {
        host_error("claim_access_denied", "catalog queries are unavailable")
    })?;
    let response = catalog.catalog(request).await.map_err(|error| {
        host_error("claim_access_denied", error.to_string())
    })?;
    serde_json::to_string(&response)
        .map_err(|error| host_error("internal", error.to_string()))
}

async fn final_projects_impl(
    services: &OwnedPluginServices,
    request: &str,
) -> Result<String, omni::project_discovery::host::HostError> {
    let request: omni_plugin::FinalProjectQueryRequest =
        parse_json(request, "final project query")?;
    let projects = services.final_projects.as_ref().ok_or_else(|| {
        host_error(
            "claim_access_denied",
            "final project queries are unavailable",
        )
    })?;
    let response = projects.final_projects(request).await.map_err(|error| {
        host_error("claim_access_denied", error.to_string())
    })?;
    serde_json::to_string(&response)
        .map_err(|error| host_error("internal", error.to_string()))
}

impl omni::project_discovery::host::Host for HostState {
    async fn read(
        &mut self,
        request: String,
    ) -> Result<String, omni::project_discovery::host::HostError> {
        read_impl(self, &request).await
    }

    async fn exists(
        &mut self,
        request: String,
    ) -> Result<String, omni::project_discovery::host::HostError> {
        exists_impl(&self.services, &request).await
    }

    async fn list_index(
        &mut self,
        _request: String,
    ) -> Result<String, omni::project_discovery::host::HostError> {
        Err(host_error(
            "claim_access_denied",
            "index queries are not available in this stage",
        ))
    }

    async fn claims(
        &mut self,
        request: String,
    ) -> Result<String, omni::project_discovery::host::HostError> {
        claims_impl(&self.services, &request).await
    }

    async fn catalog(
        &mut self,
        request: String,
    ) -> Result<String, omni::project_discovery::host::HostError> {
        catalog_impl(&self.services, &request).await
    }

    async fn final_projects(
        &mut self,
        request: String,
    ) -> Result<String, omni::project_discovery::host::HostError> {
        final_projects_impl(&self.services, &request).await
    }
}

/// A compiled component plus its cached linker/`InstancePre`.
pub struct CompiledPlugin {
    engine: crate::engine::WasmEngine,
    component: wasmtime::component::Component,
    pre: wasmtime::component::InstancePre<HostState>,
    digest: String,
    retained_bytes: usize,
}

impl std::fmt::Debug for CompiledPlugin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CompiledPlugin")
            .field("digest", &self.digest)
            .field("retained_bytes", &self.retained_bytes)
            .finish_non_exhaustive()
    }
}

impl CompiledPlugin {
    pub fn new(
        engine: &crate::engine::WasmEngine,
        bytes: &[u8],
    ) -> Result<Self, crate::engine::RuntimeError> {
        let component = engine.compile(bytes)?;
        validate_imports(&component, engine.engine())
            .map_err(crate::engine::RuntimeError::InvalidImport)?;
        validate_exports(&component, engine.engine())
            .map_err(crate::engine::RuntimeError::InvalidImport)?;
        validate_host_present(&component, engine.engine())
            .map_err(crate::engine::RuntimeError::InvalidImport)?;
        let digest = blake3::hash(bytes).to_hex().to_string();
        let mut linker =
            wasmtime::component::Linker::<HostState>::new(engine.engine());
        ProjectDiscovery::add_to_linker::<_, wasmtime::component::HasSelf<_>>(
            &mut linker,
            |state| state,
        )
        .map_err(|error| crate::engine::RuntimeError::classify(&error))?;
        let pre = linker
            .instantiate_pre(&component)
            .map_err(|error| crate::engine::RuntimeError::classify(&error))?;
        Ok(Self {
            engine: engine.clone(),
            component,
            pre,
            digest,
            retained_bytes: bytes.len(),
        })
    }

    pub fn digest(&self) -> &str {
        &self.digest
    }

    /// Captured component bytes retained by this compiled entry.
    pub fn retained_bytes(&self) -> usize {
        self.retained_bytes
    }

    pub fn component(&self) -> &wasmtime::component::Component {
        &self.component
    }

    /// Invoke one hook in a fresh store.
    pub async fn invoke(
        &self,
        hook: omni_plugin_configurations::PluginHook,
        request: String,
        services: OwnedPluginServices,
        deadline: Duration,
    ) -> Result<String, InvokeError> {
        let host_memory = services
            .limits
            .as_ref()
            .and_then(|limits| {
                limits.get(omni_plugin::LimitId::MaxRuntimeMemoryBytes)
            })
            .unwrap_or(usize::MAX as u64)
            .min(self.engine.config().max_memory_bytes as u64)
            as usize;
        let limits = wasmtime::StoreLimitsBuilder::new()
            .memory_size(host_memory)
            .instances(8)
            .trap_on_grow_failure(true)
            .build();
        let limits = AggregateMemoryLimiter::new(host_memory, limits);
        let mut store = wasmtime::Store::new(
            self.engine.engine(),
            HostState::new(services, limits),
        );
        store.limiter(|state| &mut state.limits);
        store
            .set_fuel(self.engine.config().fuel_per_attempt)
            .map_err(|error| {
                InvokeError::Runtime(crate::engine::RuntimeError::classify(
                    &error,
                ))
            })?;
        let deadline = deadline.min(self.engine.config().attempt_deadline);
        store.set_epoch_deadline(self.engine.epoch_deadline(deadline));
        let call = async {
            let instance =
                self.pre.instantiate_async(&mut store).await.map_err(
                    |error| crate::engine::RuntimeError::classify(&error),
                )?;
            let plugin = ProjectDiscovery::new(&mut store, &instance).map_err(
                |error| crate::engine::RuntimeError::classify(&error),
            )?;
            match hook {
                omni_plugin_configurations::PluginHook::OnWorkspace => {
                    plugin
                        .omni_project_discovery_hooks()
                        .call_on_workspace(&mut store, &request)
                        .await
                }
                omni_plugin_configurations::PluginHook::FilterCandidates => {
                    plugin
                        .omni_project_discovery_hooks()
                        .call_filter_candidates(&mut store, &request)
                        .await
                }
                omni_plugin_configurations::PluginHook::InferProjects => {
                    plugin
                        .omni_project_discovery_hooks()
                        .call_infer_projects(&mut store, &request)
                        .await
                }
                omni_plugin_configurations::PluginHook::ResolveDependencies => {
                    plugin
                        .omni_project_discovery_hooks()
                        .call_resolve_dependencies(&mut store, &request)
                        .await
                }
                omni_plugin_configurations::PluginHook::Observe => {
                    plugin
                        .omni_project_discovery_hooks()
                        .call_observe(&mut store, &request)
                        .await
                }
            }
            .map_err(|error| crate::engine::RuntimeError::classify(&error))
        };
        match tokio::time::timeout(deadline, call).await {
            Ok(Ok(Ok(value))) => Ok(value),
            Ok(Ok(Err(error))) => Err(InvokeError::Guest {
                kind: error.kind,
                message: error.message,
            }),
            Ok(Err(error)) => Err(InvokeError::Runtime(error)),
            Err(_) => {
                Err(InvokeError::Runtime(crate::engine::RuntimeError::Deadline))
            }
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum InvokeError {
    #[error(transparent)]
    Runtime(#[from] crate::engine::RuntimeError),
    #[error("guest error {kind}: {message}")]
    Guest { kind: String, message: String },
}

/// Reject components whose import set is not the authorized host namespace.
pub fn validate_imports(
    component: &wasmtime::component::Component,
    engine: &wasmtime::Engine,
) -> Result<(), String> {
    for (name, item) in component.component_type().imports(engine) {
        let name = name.to_string();
        if name != HOST_INTERFACE {
            return Err(format!(
                "unauthorized component import `{}`",
                sanitize_name(&name)
            ));
        }
        let ComponentItem::ComponentInstance(instance) = item.ty else {
            return Err(format!(
                "host import `{}` is not an interface instance",
                sanitize_name(&name)
            ));
        };
        for (function, item) in instance.exports(engine) {
            if !matches!(item.ty, ComponentItem::ComponentFunc(_)) {
                continue;
            }
            if !HOST_FUNCTIONS.contains(&function) {
                return Err(format!(
                    "unauthorized host function `{}` imported from `{}`",
                    sanitize_name(function),
                    sanitize_name(&name)
                ));
            }
        }
    }
    Ok(())
}

/// Reject a component that does not import the production host interface.
pub fn validate_host_present(
    component: &wasmtime::component::Component,
    engine: &wasmtime::Engine,
) -> Result<(), String> {
    if component
        .component_type()
        .imports(engine)
        .any(|(name, _)| name == HOST_INTERFACE)
    {
        return Ok(());
    }
    Err(format!("component does not import `{HOST_INTERFACE}`"))
}

/// Reject components whose export set is not the production hooks world.
pub fn validate_exports(
    component: &wasmtime::component::Component,
    engine: &wasmtime::Engine,
) -> Result<(), String> {
    let mut found_hooks = false;
    for (name, item) in component.component_type().exports(engine) {
        let name = name.to_string();
        if name != HOOKS_INTERFACE {
            return Err(format!(
                "unauthorized component export `{}`",
                sanitize_name(&name)
            ));
        }
        found_hooks = true;
        let ComponentItem::ComponentInstance(instance) = item.ty else {
            return Err(format!(
                "hooks export `{}` is not an interface instance",
                sanitize_name(&name)
            ));
        };
        let functions: Vec<String> = instance
            .exports(engine)
            .filter(|(_, item)| {
                matches!(item.ty, ComponentItem::ComponentFunc(_))
            })
            .map(|(function, _)| function.to_string())
            .collect();
        for required in HOOK_FUNCTIONS {
            if !functions.iter().any(|function| function == required) {
                return Err(format!(
                    "hooks export `{}` is missing `{required}`",
                    sanitize_name(&name)
                ));
            }
        }
        for function in &functions {
            if !HOOK_FUNCTIONS.contains(&function.as_str()) {
                return Err(format!(
                    "unauthorized hook export `{}`",
                    sanitize_name(function)
                ));
            }
        }
    }
    if !found_hooks {
        return Err(format!("component does not export `{HOOKS_INTERFACE}`"));
    }
    Ok(())
}

pub fn _arc<T>(value: T) -> Arc<T> {
    Arc::new(value)
}

#[cfg(test)]
mod limiter_tests {
    use super::*;
    use wasmtime::ResourceLimiter as _;

    #[test]
    fn aggregate_memory_cap_charges_every_memory() {
        let inner = wasmtime::StoreLimitsBuilder::new()
            .memory_size(1024 * 1024)
            .trap_on_grow_failure(true)
            .build();
        let mut limiter = AggregateMemoryLimiter::new(1024 * 1024, inner);

        // One memory may use 640 KiB.
        assert!(limiter.memory_growing(0, 640 * 1024, None).unwrap());
        // A second 640 KiB memory would exceed the 1 MiB aggregate cap.
        assert!(limiter.memory_growing(0, 640 * 1024, None).is_err());
        // A smaller second memory still fits.
        assert!(limiter.memory_growing(0, 128 * 1024, None).unwrap());
    }
}
