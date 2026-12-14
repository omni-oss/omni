//! `project_discovery` component bindings and stage-scoped host services.

use omni_plugin::{
    ExistsRequest, InputPath, NeverCancelled, OwnedPluginServices,
    ProjectRootId, ReadObservation, ReadRequest,
};
use serde::Deserialize;
use std::sync::Arc;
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

/// Host state for one store/instance.
#[derive(Clone)]
pub struct HostState {
    pub services: OwnedPluginServices,
}

impl HostState {
    pub fn new(services: OwnedPluginServices) -> Self {
        Self { services }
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
        ReadObservation::Found { path, bytes } => json!({
            "kind": "found",
            "path": path.as_str(),
            "bytes": bytes,
        })
        .to_string(),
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
}

impl std::fmt::Debug for CompiledPlugin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CompiledPlugin")
            .field("digest", &self.digest)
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
        })
    }

    pub fn digest(&self) -> &str {
        &self.digest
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
    ) -> Result<String, InvokeError> {
        let cancellation = services
            .cancellation
            .clone()
            .unwrap_or_else(|| Arc::new(NeverCancelled));
        let mut store = wasmtime::Store::new(
            self.engine.engine(),
            HostState::new(services),
        );
        let epoch_cancellation = Arc::clone(&cancellation);
        store.epoch_deadline_callback(move |_| {
            if epoch_cancellation.is_cancelled() {
                Err(wasmtime::Error::msg("guest cancelled"))
            } else {
                Ok(wasmtime::UpdateDeadline::Continue(1))
            }
        });
        store.set_epoch_deadline(1);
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
        let result = tokio::select! {
            result = call => result,
            () = cancellation.cancelled() => {
                Err(crate::engine::RuntimeError::Cancelled)
            }
        };
        match result {
            Ok(Ok(value)) => Ok(value),
            Ok(Err(error)) => Err(InvokeError::Guest {
                kind: error.kind,
                message: error.message,
            }),
            Err(error) => Err(InvokeError::Runtime(error)),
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
