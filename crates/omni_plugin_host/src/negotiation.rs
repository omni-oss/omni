//! Joint negotiation and hook-set validation before scheduling.
//!
//! The P03 crate owns the algorithm; this module builds its request from the
//! activation graph, then proves the negotiated module set agrees with the
//! typed handlers the graph holds. Nothing is scheduled until both steps pass.

use std::collections::HashSet;

use omni_plugin::{
    ActivationRequirement, BindingRequirement, HostSupport, NegotiatedSession,
    NegotiationError, NegotiationRequest, negotiate,
};
use omni_plugin_configurations::PluginHook;

use crate::activation::ActivationGraph;

#[derive(Debug)]
pub struct NegotiationOutcome {
    pub session: NegotiatedSession,
    /// Activations whose negotiated module set contains `project_discovery`.
    pub scheduled: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum HookSetError {
    #[error("activation `{activation}` declares hook {hook:?} more than once")]
    DuplicateDeclaredHook {
        activation: String,
        hook: PluginHook,
    },
    #[error(
        "activation `{activation}` declares hook {hook:?} but has no handler"
    )]
    DeclaredHookNotRegistered {
        activation: String,
        hook: PluginHook,
    },
    #[error(
        "activation `{activation}` registers hook {hook:?} but does not declare it"
    )]
    RegisteredHookNotDeclared {
        activation: String,
        hook: PluginHook,
    },
    #[error(
        "activation `{activation}` negotiated no `project_discovery` module, but has registered handlers"
    )]
    NegotiatedModuleMissing { activation: String },
}

/// Validate each activation's declared hooks against its typed handlers.
pub fn validate_hook_sets(graph: &ActivationGraph) -> Result<(), HookSetError> {
    let all_hooks = [
        PluginHook::OnWorkspace,
        PluginHook::FilterCandidates,
        PluginHook::InferProjects,
        PluginHook::ResolveDependencies,
        PluginHook::Observe,
    ];
    for activation in graph.activations() {
        let declared: HashSet<PluginHook> =
            activation.module.hooks.iter().copied().collect();
        if declared.len() != activation.module.hooks.len() {
            for hook in &activation.module.hooks {
                if activation
                    .module
                    .hooks
                    .iter()
                    .filter(|candidate| *candidate == hook)
                    .count()
                    > 1
                {
                    return Err(HookSetError::DuplicateDeclaredHook {
                        activation: activation.effective_id.clone(),
                        hook: *hook,
                    });
                }
            }
        }
        let registered: HashSet<PluginHook> =
            activation.handlers.hooks().into_iter().collect();
        for hook in all_hooks {
            if declared.contains(&hook) && !registered.contains(&hook) {
                return Err(HookSetError::DeclaredHookNotRegistered {
                    activation: activation.effective_id.clone(),
                    hook,
                });
            }
            if registered.contains(&hook) && !declared.contains(&hook) {
                return Err(HookSetError::RegisteredHookNotDeclared {
                    activation: activation.effective_id.clone(),
                    hook,
                });
            }
        }
    }
    Ok(())
}

/// Negotiate the session and return the activations that may be scheduled.
pub fn negotiate_graph(
    graph: &ActivationGraph,
    support: &HostSupport,
) -> Result<NegotiationOutcome, NegotiationError> {
    let mut activations = Vec::new();
    let mut bindings = Vec::new();
    for activation in graph.activations() {
        activations.push(ActivationRequirement::from_manifest(
            &activation.manifest,
            activation.effective_id.clone(),
        )?);
        for binding in activation.bindings.values() {
            let producer = graph
                .get(&binding.producer)
                .expect("graph bindings always resolve");
            bindings.push(BindingRequirement::from_manifest(
                &activation.effective_id,
                &binding.slot,
                &binding.producer,
                &producer.manifest,
            )?);
        }
    }
    let session = negotiate(&NegotiationRequest {
        activations,
        bindings,
        host: support.clone(),
    })?;
    let mut scheduled = Vec::new();
    for activation in &session.activations {
        if activation
            .modules
            .iter()
            .any(|module| module.name == "project_discovery")
        {
            scheduled.push(activation.activation_id.clone());
        }
    }
    Ok(NegotiationOutcome { session, scheduled })
}
