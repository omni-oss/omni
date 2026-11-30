use async_trait::async_trait;
use omni_plugin::*;
use omni_plugin_configurations::PluginManifest;

struct Workspace;
#[async_trait]
impl OnWorkspaceHandler for Workspace {
    async fn on_workspace(
        &self,
        _ctx: &WorkspaceContext<'_>,
        _req: OnWorkspaceRequest,
    ) -> Result<OnWorkspaceResult, ProjectDiscoveryCapabilityError> {
        Ok(OnWorkspaceResult::unchanged())
    }
}

struct Infer;
#[async_trait]
impl InferRootsHandler for Infer {
    async fn infer_roots(
        &self,
        _ctx: &InferenceContext<'_>,
        req: InferRootsRequest,
    ) -> Result<InferRootsResponse, ProjectDiscoveryCapabilityError> {
        Ok(InferRootsResponse::decline_all(&req))
    }
}

fn manifest(hooks: &str) -> PluginManifest {
    serde_json::from_str(&format!(
        r#"{{
          "name": "@test/plugin",
          "version": "0.1.0",
          "protocol": ">=0.1.0, <0.2.0",
          "runtime": "native",
          "entry": "./x",
          "capabilities": [
            {{ "name": "project_discovery", "api": ">=0.1.0, <0.2.0", "hooks": {hooks} }}
          ]
        }}"#
    ))
    .unwrap()
}

#[test]
fn matching_hooks_register() {
    let mut registry = CapabilityRegistry::new();
    let handlers = ProjectDiscoveryHandlers {
        on_workspace: Some(std::sync::Arc::new(Workspace)),
        infer_roots: Some(std::sync::Arc::new(Infer)),
        ..Default::default()
    };
    registry
        .register_project_discovery(
            manifest(r#"["on-workspace","infer-roots"]"#),
            handlers,
        )
        .unwrap();
    assert!(registry.project_discovery().is_some());
}

#[test]
fn declared_but_not_registered_fails() {
    let mut registry = CapabilityRegistry::new();
    let handlers = ProjectDiscoveryHandlers {
        on_workspace: Some(std::sync::Arc::new(Workspace)),
        ..Default::default()
    };
    let err = registry
        .register_project_discovery(
            manifest(r#"["on-workspace","infer-roots"]"#),
            handlers,
        )
        .unwrap_err();
    assert!(matches!(err, RegistryError::DeclaredHookNotRegistered(_)));
}

#[test]
fn registered_but_not_declared_fails() {
    let mut registry = CapabilityRegistry::new();
    let handlers = ProjectDiscoveryHandlers {
        on_workspace: Some(std::sync::Arc::new(Workspace)),
        infer_roots: Some(std::sync::Arc::new(Infer)),
        ..Default::default()
    };
    let err = registry
        .register_project_discovery(manifest(r#"["on-workspace"]"#), handlers)
        .unwrap_err();
    assert!(matches!(err, RegistryError::RegisteredHookNotDeclared(_)));
}

#[test]
fn misspelled_hook_fails_deserialize() {
    let err = serde_json::from_str::<PluginManifest>(
        r#"{"name":"@test/p","version":"0.1.0","protocol":">=0.1.0","runtime":"native","entry":"./x","capabilities":[{"name":"project_discovery","api":">=0.1.0","hooks":["infer_rootz"]}]}"#,
    );
    assert!(err.is_err());
}

#[test]
fn duplicate_registration_fails() {
    let mut registry = CapabilityRegistry::new();
    let make = || ProjectDiscoveryHandlers {
        on_workspace: Some(std::sync::Arc::new(Workspace)),
        ..Default::default()
    };
    registry
        .register_project_discovery(manifest(r#"["on-workspace"]"#), make())
        .unwrap();
    assert!(matches!(
        registry
            .register_project_discovery(manifest(r#"["on-workspace"]"#), make())
            .unwrap_err(),
        RegistryError::AlreadyRegistered
    ));
}
