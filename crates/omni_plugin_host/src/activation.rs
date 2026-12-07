//! Static activation graph: identity, producer bindings, grants and ordering.
//!
//! The graph is built entirely from already-loaded registrations. It never
//! fetches a source, enables a plugin or starts a runtime. Every check here is a
//! load error raised before the first hook.

use std::collections::BTreeMap;

use omni_plugin::{ProjectDiscoveryHandlers, RegisteredProjectDiscovery};
use omni_plugin_configurations::{
    ModuleDependency, PackageSystemId, PluginHook, PluginManifest,
    ProjectDiscoveryModule,
};
use petgraph::Direction;
use petgraph::algo::{tarjan_scc, toposort};
use petgraph::graphmap::DiGraphMap;

/// One enabled activation supplied by the composition root.
#[derive(Clone)]
pub struct ActivationRegistration {
    manifest: PluginManifest,
    module: ProjectDiscoveryModule,
    handlers: ProjectDiscoveryHandlers,
    effective_id: String,
    options: BTreeMap<String, serde_json::Value>,
    dependency_bindings: BTreeMap<String, String>,
    artifact_identity: Option<crate::identity::ArtifactIdentity>,
    enabled: bool,
}

impl ActivationRegistration {
    /// Registers an already-validated project-discovery module.
    ///
    /// With no explicit alias the canonical manifest name is the effective id.
    pub fn new(registered: &RegisteredProjectDiscovery) -> Self {
        Self::with_declared_id(registered, None)
    }

    /// Registers a module whose workspace entry explicitly sets `id`.
    pub fn with_declared_id(
        registered: &RegisteredProjectDiscovery,
        declared_id: Option<&str>,
    ) -> Self {
        let manifest = registered.manifest().clone();
        let effective_id = declared_id
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| manifest.name.clone());
        Self {
            manifest,
            module: registered.module().clone(),
            handlers: registered.handlers().clone(),
            effective_id,
            options: BTreeMap::new(),
            dependency_bindings: BTreeMap::new(),
            artifact_identity: None,
            enabled: true,
        }
    }

    /// Re-applies a workspace `id` alias to an already-registered adapter.
    pub fn with_effective_id(mut self, id: &str) -> Self {
        self.effective_id = id.to_owned();
        self
    }

    pub fn with_options(
        mut self,
        options: BTreeMap<String, serde_json::Value>,
    ) -> Self {
        self.options = options;
        self
    }

    pub fn with_dependency_bindings(
        mut self,
        bindings: BTreeMap<String, String>,
    ) -> Self {
        self.dependency_bindings = bindings;
        self
    }

    /// Supply the verified artifact identity used for inference caching.
    ///
    /// Without one the activation still runs; its hooks are simply never
    /// reused from the inference cache.
    pub fn with_artifact_identity(
        mut self,
        identity: crate::identity::ArtifactIdentity,
    ) -> Self {
        self.artifact_identity = Some(identity);
        self
    }

    pub fn artifact_identity(
        &self,
    ) -> Option<&crate::identity::ArtifactIdentity> {
        self.artifact_identity.as_ref()
    }

    /// A disabled entry reserves no id and does no work.
    ///
    /// Disabled entries are dropped before graph construction; a binding that
    /// names one is reported as an unknown effective id.
    pub fn disabled(mut self) -> Self {
        self.enabled = false;
        self
    }

    pub fn enabled(&self) -> bool {
        self.enabled
    }

    pub fn effective_id(&self) -> &str {
        &self.effective_id
    }

    pub fn manifest(&self) -> &PluginManifest {
        &self.manifest
    }

    pub fn module(&self) -> &ProjectDiscoveryModule {
        &self.module
    }

    pub fn handlers(&self) -> &ProjectDiscoveryHandlers {
        &self.handlers
    }

    pub fn options(&self) -> &BTreeMap<String, serde_json::Value> {
        &self.options
    }

    pub fn dependency_bindings(&self) -> &BTreeMap<String, String> {
        &self.dependency_bindings
    }
}

/// The resolved producer for one consumer slot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProducerBinding {
    pub slot: String,
    pub producer: String,
    pub declared_plugin: String,
    pub read_claims: bool,
    pub read_contributions: bool,
}

/// One graph activation.
#[derive(Clone)]
pub struct Activation {
    pub effective_id: String,
    pub canonical_name: String,
    pub manifest: PluginManifest,
    pub module: ProjectDiscoveryModule,
    pub handlers: ProjectDiscoveryHandlers,
    pub options: BTreeMap<String, serde_json::Value>,
    pub bindings: BTreeMap<String, ProducerBinding>,
    pub artifact_identity: Option<crate::identity::ArtifactIdentity>,
}

impl Activation {
    pub fn has_hook(&self, hook: PluginHook) -> bool {
        self.module.hooks.contains(&hook)
    }

    pub fn publishes_claims(&self) -> &[omni_plugin_configurations::ClaimKind] {
        &self.module.claims.publishes
    }

    pub fn consumes_claims(&self) -> &[omni_plugin_configurations::ClaimKind] {
        &self.module.claims.consumes
    }

    pub fn binding(&self, slot: &str) -> Option<&ProducerBinding> {
        self.bindings.get(slot)
    }

    pub fn contribution_slots(&self) -> impl Iterator<Item = &ProducerBinding> {
        self.bindings
            .values()
            .filter(|binding| binding.read_contributions)
    }
}

/// A validated static activation graph.
#[derive(Clone)]
pub struct ActivationGraph {
    activations: BTreeMap<String, Activation>,
    /// Activation-list order from the registry input. Composition precedence.
    declaration_order: Vec<String>,
    /// Producers before consumers, deterministic within a level. Scheduling.
    order: Vec<String>,
}

impl ActivationGraph {
    /// An empty graph used by an idle host with no enabled plugin.
    pub fn empty() -> Self {
        Self {
            activations: BTreeMap::new(),
            declaration_order: Vec::new(),
            order: Vec::new(),
        }
    }

    pub fn get(&self, effective_id: &str) -> Option<&Activation> {
        self.activations.get(effective_id)
    }

    /// Scheduling order: producers before consumers, `(level, id)` within a
    /// level. Not composition precedence.
    pub fn activations(&self) -> impl Iterator<Item = &Activation> {
        self.order.iter().filter_map(|id| self.activations.get(id))
    }

    /// Activation-list order, earlier first. This is what §7.3 composition uses.
    pub fn activation_list(&self) -> impl Iterator<Item = &Activation> {
        self.declaration_order
            .iter()
            .filter_map(|id| self.activations.get(id))
    }

    /// Scheduling order. See [`Self::activation_list`] for composition.
    pub fn ids(&self) -> &[String] {
        &self.order
    }

    /// Position in activation-list order.
    pub fn position_in_activation_list(&self, id: &str) -> usize {
        self.declaration_order
            .iter()
            .position(|candidate| candidate == id)
            .unwrap_or(usize::MAX)
    }

    pub fn is_empty(&self) -> bool {
        self.activations.is_empty()
    }

    pub fn len(&self) -> usize {
        self.activations.len()
    }

    /// Activations with a registered handler for `hook`, in dependency order.
    pub fn with_hook(&self, hook: PluginHook) -> Vec<&Activation> {
        self.activations()
            .filter(|activation| activation.has_hook(hook))
            .collect()
    }

    /// All roots a producer may publish for a consumer view.
    pub fn producer_for_slot(
        &self,
        consumer: &str,
        slot: &str,
    ) -> Option<&Activation> {
        let binding = self.get(consumer)?.binding(slot)?;
        self.get(&binding.producer)
    }

    /// The ordinary-inference participants, producers before consumers.
    pub fn inference_order(&self) -> Vec<&Activation> {
        self.with_hook(PluginHook::InferProjects)
    }

    /// The resolution participants, producers before consumers.
    pub fn resolution_order(&self) -> Vec<&Activation> {
        self.with_hook(PluginHook::ResolveDependencies)
    }
}

/// Static activation errors. Each one is a load error.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ActivationError {
    #[error("activation `{canonical}` has an empty effective id")]
    EmptyEffectiveId { canonical: String },
    #[error("duplicate enabled effective id `{id}`")]
    DuplicateEffectiveId { id: String },
    #[error(
        "activation `{consumer}` slot `{slot}` requires producer plugin `{plugin}`, but no enabled activation has that canonical name"
    )]
    MissingProducer {
        consumer: String,
        slot: String,
        plugin: String,
    },
    #[error(
        "activation `{consumer}` slot `{slot}` declares plugin `{plugin}`, which exists only under explicit alias ids {candidates:?}; set `dependency_bindings.{slot}` to one of them"
    )]
    NoDefaultProducer {
        consumer: String,
        slot: String,
        plugin: String,
        candidates: Vec<String>,
    },
    #[error(
        "activation `{consumer}` slot `{slot}` names unknown effective id `{target}`"
    )]
    UnknownBinding {
        consumer: String,
        slot: String,
        target: String,
    },
    #[error(
        "activation `{consumer}` slot `{slot}` binds `{target}` (canonical `{canonical}`), but the slot declares plugin `{declared}`"
    )]
    BindingNameMismatch {
        consumer: String,
        slot: String,
        target: String,
        canonical: String,
        declared: String,
    },
    #[error(
        "activation `{consumer}` binds undeclared dependency slot `{slot}`"
    )]
    UnknownSlot { consumer: String, slot: String },
    #[error("dependency cycle across activations {activations:?}")]
    DependencyCycle { activations: Vec<String> },
    #[error(
        "activation `{consumer}` slot `{slot}` grants `read.contributions` to producer `{producer}`, but the producer does not implement `infer-projects`"
    )]
    ProducerCannotContribute {
        consumer: String,
        slot: String,
        producer: String,
    },
    #[error(
        "activation `{consumer}` slot `{slot}` grants `read.contributions`, but the consumer does not implement `infer-projects`"
    )]
    ConsumerCannotContribute { consumer: String, slot: String },
    #[error(
        "activation `{activation}` publishes package system `{system}` owned by `{owner}`, not its canonical name `{canonical}`"
    )]
    PackageSystemOwnership {
        activation: String,
        canonical: String,
        system: String,
        owner: String,
    },
}

/// Build the graph from enabled registrations.
pub fn build_activation_graph(
    registrations: &[ActivationRegistration],
) -> Result<ActivationGraph, ActivationError> {
    let enabled: Vec<&ActivationRegistration> = registrations
        .iter()
        .filter(|entry| entry.enabled())
        .collect();

    let mut by_id: BTreeMap<String, usize> = BTreeMap::new();
    let mut by_canonical: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (index, registration) in enabled.iter().enumerate() {
        let id = registration.effective_id();
        if id.is_empty() {
            return Err(ActivationError::EmptyEffectiveId {
                canonical: registration.manifest().name.clone(),
            });
        }
        if by_id.insert(id.to_owned(), index).is_some() {
            return Err(ActivationError::DuplicateEffectiveId {
                id: id.to_owned(),
            });
        }
        by_canonical
            .entry(registration.manifest().name.clone())
            .or_default()
            .push(id.to_owned());
    }
    for candidates in by_canonical.values_mut() {
        candidates.sort();
    }
    let declaration_order: Vec<String> = enabled
        .iter()
        .map(|registration| registration.effective_id().to_owned())
        .collect();

    let mut activations = BTreeMap::new();
    for registration in &enabled {
        let id = registration.effective_id().to_owned();
        let module = registration.module();

        // Config-free ownership check. This repeats the manifest check on
        // purpose: the graph must not trust a registration built by hand.
        for system in &module.package_systems.publishes {
            validate_publish_ownership(
                &id,
                &registration.manifest().name,
                system,
            )?;
        }

        for (slot, target) in registration.dependency_bindings() {
            if !module.dependencies.contains_key(slot) {
                return Err(ActivationError::UnknownSlot {
                    consumer: id.clone(),
                    slot: slot.clone(),
                });
            }
            if !by_id.contains_key(target) {
                return Err(ActivationError::UnknownBinding {
                    consumer: id.clone(),
                    slot: slot.clone(),
                    target: target.clone(),
                });
            }
        }

        let mut bindings = BTreeMap::new();
        for (slot, dependency) in &module.dependencies {
            let (read_claims, read_contributions) = dependency.read.grants();
            let producer = resolve_producer(
                &id,
                slot,
                dependency,
                registration.dependency_bindings().get(slot),
                &by_id,
                &by_canonical,
                &enabled,
            )?;
            if read_contributions
                && !module.hooks.contains(&PluginHook::InferProjects)
            {
                return Err(ActivationError::ConsumerCannotContribute {
                    consumer: id.clone(),
                    slot: slot.clone(),
                });
            }
            let producer_registration = enabled[by_id[&producer]];
            let producer_module = producer_registration.module();
            if read_contributions
                && !producer_module.hooks.contains(&PluginHook::InferProjects)
            {
                return Err(ActivationError::ProducerCannotContribute {
                    consumer: id.clone(),
                    slot: slot.clone(),
                    producer: producer.clone(),
                });
            }
            bindings.insert(
                slot.clone(),
                ProducerBinding {
                    slot: slot.clone(),
                    producer,
                    declared_plugin: dependency.plugin.clone(),
                    read_claims,
                    read_contributions,
                },
            );
        }

        activations.insert(
            id.clone(),
            Activation {
                effective_id: id,
                canonical_name: registration.manifest().name.clone(),
                manifest: registration.manifest().clone(),
                module: module.clone(),
                handlers: registration.handlers().clone(),
                options: registration.options().clone(),
                bindings,
                artifact_identity: registration.artifact_identity().cloned(),
            },
        );
    }

    let order = dependency_order(&activations)?;
    Ok(ActivationGraph {
        activations,
        declaration_order,
        order,
    })
}

fn validate_publish_ownership(
    activation: &str,
    canonical: &str,
    system: &PackageSystemId,
) -> Result<(), ActivationError> {
    if let Some(owner) = system.owner()
        && owner != canonical
    {
        return Err(ActivationError::PackageSystemOwnership {
            activation: activation.to_owned(),
            canonical: canonical.to_owned(),
            system: system.as_str().to_owned(),
            owner: owner.to_owned(),
        });
    }
    Ok(())
}

fn resolve_producer(
    consumer: &str,
    slot: &str,
    dependency: &ModuleDependency,
    explicit: Option<&String>,
    by_id: &BTreeMap<String, usize>,
    by_canonical: &BTreeMap<String, Vec<String>>,
    enabled: &[&ActivationRegistration],
) -> Result<String, ActivationError> {
    if let Some(target) = explicit {
        let index = *by_id.get(target).ok_or_else(|| {
            ActivationError::UnknownBinding {
                consumer: consumer.to_owned(),
                slot: slot.to_owned(),
                target: target.clone(),
            }
        })?;
        let canonical = &enabled[index].manifest().name;
        if canonical != &dependency.plugin {
            return Err(ActivationError::BindingNameMismatch {
                consumer: consumer.to_owned(),
                slot: slot.to_owned(),
                target: target.clone(),
                canonical: canonical.clone(),
                declared: dependency.plugin.clone(),
            });
        }
        return Ok(target.clone());
    }

    // The canonical default is exactly the producer whose effective id equals
    // the declared canonical name. Never guess an explicitly aliased producer.
    if let Some(index) = by_id.get(&dependency.plugin)
        && enabled[*index].manifest().name == dependency.plugin
    {
        return Ok(dependency.plugin.clone());
    }

    let candidates = by_canonical
        .get(&dependency.plugin)
        .cloned()
        .unwrap_or_default();
    if candidates.is_empty() {
        Err(ActivationError::MissingProducer {
            consumer: consumer.to_owned(),
            slot: slot.to_owned(),
            plugin: dependency.plugin.clone(),
        })
    } else {
        Err(ActivationError::NoDefaultProducer {
            consumer: consumer.to_owned(),
            slot: slot.to_owned(),
            plugin: dependency.plugin.clone(),
            candidates,
        })
    }
}

/// Topological order over producer -> consumer edges.
///
/// petgraph owns cycle detection. The order itself is made deterministic by
/// sorting activations by `(longest producer path, UTF-8 effective id)`; an edge
/// always increases the level, so producers stay before consumers regardless of
/// insertion or completion order.
fn dependency_order(
    activations: &BTreeMap<String, Activation>,
) -> Result<Vec<String>, ActivationError> {
    let mut graph: DiGraphMap<&str, ()> = DiGraphMap::new();
    for id in activations.keys() {
        graph.add_node(id.as_str());
    }
    for activation in activations.values() {
        for binding in activation.bindings.values() {
            graph.add_edge(
                binding.producer.as_str(),
                activation.effective_id.as_str(),
                (),
            );
        }
    }

    let topo = match toposort(&graph, None) {
        Ok(order) => order,
        Err(_) => {
            let mut cycle: Vec<String> = tarjan_scc(&graph)
                .into_iter()
                .filter(|component| {
                    component.len() > 1
                        || (component.len() == 1
                            && graph.contains_edge(component[0], component[0]))
                })
                .flatten()
                .map(ToOwned::to_owned)
                .collect();
            cycle.sort();
            cycle.dedup();
            return Err(ActivationError::DependencyCycle {
                activations: cycle,
            });
        }
    };

    let mut level: BTreeMap<&str, usize> =
        graph.nodes().map(|id| (id, 0usize)).collect();
    for node in topo {
        let current = level[&node];
        let mut consumers: Vec<&str> = graph
            .neighbors_directed(node, Direction::Outgoing)
            .collect();
        consumers.sort();
        for consumer in consumers {
            let entry = level.get_mut(consumer).expect("consumer node exists");
            *entry = (*entry).max(current + 1);
        }
    }

    let mut order: Vec<String> = activations.keys().cloned().collect();
    order.sort_by(|a, b| {
        level[a.as_str()]
            .cmp(&level[b.as_str()])
            .then_with(|| a.cmp(b))
    });
    Ok(order)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_graph_has_no_order() {
        let activations = BTreeMap::new();
        assert!(dependency_order(&activations).unwrap().is_empty());
    }
}
