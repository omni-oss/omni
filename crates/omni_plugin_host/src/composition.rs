//! P04.5 composition of activations at one root.
//!
//! Project fields compose in activation-list order with whole-value
//! last-present semantics; tasks remain scoped to their emitting activation.
//! The host lowers the composed result once to a `ProjectLayer` beneath
//! explicit layers and runs the ordinary R09/R10 merge. Reordering never picks
//! a winner beyond the configured activation order.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use config_utils::{ListConfig, Presence, Replace, merge::Merge};
use omni_configurations::{
    ComposeError, Composed, Contribution, ContributorId, DeclarationSource,
    EnabledDecl, EnabledScope, FieldOverride, LoadedLayer, Origin,
    OverrideLocation, ProjectLayer, TaskMap, compose_ordered,
};
use omni_plugin::{
    CacheContribution, ProjectContribution, ProjectRootId, RootRef,
};
use omni_types::OmniPath;

use crate::defaults::apply_activation_defaults;
use crate::lowering::{
    ActivationContribution, ComposedContribution, LoweredActivation,
    LoweringError, lower_activation,
};

/// The single synthetic contributor id used for the lowered plugin layer.
pub const COMPOSED_CONTRIBUTOR: &str = "@plugin-composed";

/// One root's activations after whole-value composition.
#[derive(Debug, Clone)]
pub struct ActivatedProject {
    pub root: ProjectRootId,
    pub layer: ProjectLayer,
    pub enabled: Vec<EnabledDecl>,
    /// Surviving project-root dependency references, before explicit names
    /// replace them and before final name resolution.
    pub root_dependencies: Vec<RootRef>,
    /// The activation that supplied each surviving root, for diagnostics.
    pub root_dependency_origins: BTreeMap<String, String>,
    /// Project dependencies after activation-local apply replay, before
    /// explicit layers. Contains `@root/...` placeholders and authored names.
    pub authored_dependencies: Option<ListConfig<Replace<String>>>,
    /// Qualified task keys each activation inferred, in activation order.
    pub tasks_by_activation: BTreeMap<String, Vec<String>>,
}

#[derive(Debug, thiserror::Error)]
pub enum CompositionError {
    #[error(transparent)]
    Lowering(#[from] LoweringError),
    #[error(transparent)]
    Compose(#[from] ComposeError),
    #[error(
        "dependency root `{root}` referenced by {origin} has no final runnable project"
    )]
    UnresolvedRoot { root: String, origin: String },
    #[error(
        "inference.plugins names `{id}`, which is not an enabled activation"
    )]
    UnknownAllowlistActivation { id: String },
}

/// Compose one root's activations to one resolved layer. It does not include
/// explicit layers; call [`compose_project`] for the full R09/R10 merge.
pub fn compose_activations(
    composed: &ComposedContribution,
    root_dir: &OmniPath,
) -> Result<ActivatedProject, CompositionError> {
    let mut lowered = composed
        .contributions
        .iter()
        .map(|contribution| lower_activation(contribution, root_dir))
        .collect::<Result<Vec<_>, _>>()?;
    for activation in &mut lowered {
        if let Some(defaults) = composed.defaults.get(&activation.activation) {
            let keys = activation
                .layer
                .tasks
                .as_value()
                .map(|tasks| tasks.as_map().keys().cloned().collect::<Vec<_>>())
                .unwrap_or_default();
            let enabled = apply_activation_defaults(
                &mut activation.layer,
                &activation.activation,
                &keys,
                defaults,
            );
            activation.enabled.extend(enabled);
        }
        if let Some(applied) = composed.applied.get(&activation.activation) {
            let mut loaded = LoadedLayer::fileless(
                omni_configurations::LayerId::new(format!(
                    "activation:{}",
                    activation.activation
                )),
                root_dir.clone(),
                activation.layer.clone(),
            );
            for layer in applied {
                loaded.merge(layer.clone());
            }
            activation.layer = loaded.layer().clone();
        }
    }

    let fields = compose_project_fields(&lowered);
    let lowered_fields = lower_activation(
        &ActivationContribution {
            activation: COMPOSED_CONTRIBUTOR.to_owned(),
            canonical_name: COMPOSED_CONTRIBUTOR.to_owned(),
            contribution: fields,
        },
        root_dir,
    )?;
    let mut layer = lowered_fields.layer;
    layer.tasks = compose_tasks(&lowered);

    let mut tasks_by_activation = BTreeMap::new();
    for activation in &lowered {
        let keys = activation
            .layer
            .tasks
            .as_value()
            .map(|tasks| tasks.as_map().keys().cloned().collect())
            .unwrap_or_default();
        tasks_by_activation.insert(activation.activation.clone(), keys);
    }

    let (root_dependencies, root_dependency_origins) =
        compose_root_dependencies(composed);
    Ok(ActivatedProject {
        root: composed.root.clone(),
        layer,
        enabled: compose_enabled(composed, &lowered),
        root_dependencies,
        root_dependency_origins,
        authored_dependencies: compose_authored_dependencies(&lowered),
        tasks_by_activation,
    })
}

/// Compose activations and replay explicit layers beneath the ordinary host
/// merge, then attach the plugin whole-value override records.
pub fn compose_project(
    composed: &ComposedContribution,
    root_dir: &OmniPath,
    explicit: Vec<LoadedLayer>,
) -> Result<Composed, CompositionError> {
    let activated = compose_activations(composed, root_dir)?;
    let (overrides, override_locations) =
        plugin_overrides(composed, root_dir, &explicit)?;
    let enabled = activated
        .enabled
        .into_iter()
        .map(|mut declaration| {
            if declaration.origin.source.contributor_id().is_some() {
                declaration.origin = Arc::new(Origin::new(
                    DeclarationSource::ComposedContributor {
                        id: ContributorId::new(
                            declaration
                                .origin
                                .source
                                .contributor_id()
                                .expect("contributor origin")
                                .as_str(),
                        ),
                    },
                    declaration.origin.base_dir.clone(),
                ));
            }
            declaration
        })
        .collect();
    let mut layer = activated.layer;
    if let Some(dependencies) = activated.authored_dependencies {
        layer.dependencies = Presence::Value(dependencies);
    }
    let contribution = Contribution {
        id: ContributorId::new(COMPOSED_CONTRIBUTOR),
        layer,
        base_dir: root_dir.clone(),
        enabled,
    };
    let mut composed = compose_ordered(
        root_dir.clone(),
        &[contributor_id(COMPOSED_CONTRIBUTOR)],
        vec![contribution],
        explicit,
    )?;
    composed.overrides = overrides;
    composed.override_locations = override_locations;
    Ok(composed)
}

/// Compute the plugin-composition override records without using the merged
/// plugin layer. Each activation is passed separately so the record log sees
/// the later whole value that replaced an earlier one, with explicit masking.
fn plugin_overrides(
    composed: &ComposedContribution,
    root_dir: &OmniPath,
    explicit: &[LoadedLayer],
) -> Result<(Vec<FieldOverride>, Vec<OverrideLocation>), CompositionError> {
    let mut contributions = Vec::with_capacity(composed.contributions.len());
    let mut order = Vec::with_capacity(composed.contributions.len());
    for contribution in &composed.contributions {
        let lowered = lower_activation(contribution, root_dir)?;
        let mut layer = lowered.layer;
        layer.dependencies = match &contribution.contribution.dependencies {
            Presence::Absent => Presence::Absent,
            Presence::Value(None) => {
                Presence::Value(ListConfig::value(Vec::new()))
            }
            Presence::Value(Some(deps)) => Presence::Value(ListConfig::value(
                deps.iter()
                    .map(|root| {
                        Replace::new(format!(
                            "@root/{}",
                            root.project_root.as_str()
                        ))
                    })
                    .collect::<Vec<_>>(),
            )),
        };
        order.push(contributor_id(&contribution.activation));
        contributions.push(Contribution {
            id: contributor_id(&contribution.activation),
            layer,
            base_dir: root_dir.clone(),
            enabled: lowered.enabled,
        });
    }
    let composed = compose_ordered(
        root_dir.clone(),
        &order,
        contributions,
        explicit.to_vec(),
    )?;
    Ok((composed.overrides, composed.override_locations))
}

fn contributor_id(name: &str) -> ContributorId {
    ContributorId::new(name)
}

fn compose_project_fields(
    lowered: &[LoweredActivation],
) -> ProjectContribution {
    let mut project = ProjectContribution::default();
    let mut cache: Option<CacheContribution> = None;
    let mut cache_cleared = false;
    for activation in lowered {
        let source = &activation.contribution;
        if source.name.is_value() {
            project.name = source.name.clone();
        }
        if source.description.is_value() {
            project.description = source.description.clone();
        }
        if source.meta.is_value() {
            project.meta = source.meta.clone();
        }
        if source.env.is_value() {
            project.env = source.env.clone();
        }
        if source.output_logs.is_value() {
            project.output_logs = source.output_logs.clone();
        }
        match &source.cache {
            Presence::Absent => {}
            Presence::Value(None) => {
                cache = None;
                cache_cleared = true;
            }
            Presence::Value(Some(contribution)) => {
                cache_cleared = false;
                let target = cache.get_or_insert_with(Default::default);
                if contribution.enabled.is_value() {
                    target.enabled = contribution.enabled;
                }
                if contribution.key.is_value() {
                    target.key = contribution.key.clone();
                }
                if contribution.output.is_value() {
                    target.output = contribution.output.clone();
                }
            }
        }
    }
    project.cache = match (cache, cache_cleared) {
        (Some(mut cache), _) => {
            // Enablement is a separate tier candidate, never a layer value.
            cache.enabled = Presence::Absent;
            Presence::Value(Some(cache))
        }
        (None, true) => Presence::Value(None),
        (None, false) => Presence::Absent,
    };
    // Project dependencies are kept as workspace-local roots until after
    // composition and explicit replacement.
    project.dependencies = Presence::Absent;
    project.tasks = Presence::Absent;
    project
}

fn compose_tasks(lowered: &[LoweredActivation]) -> Presence<TaskMap> {
    let mut tasks = maps::Map::default();
    for activation in lowered {
        if let Some(source) = activation.layer.tasks.as_value() {
            for (key, task) in source.as_map() {
                tasks.insert(key.clone(), task.clone());
            }
        }
    }
    if tasks.is_empty() {
        Presence::Absent
    } else {
        Presence::Value(TaskMap::value_with_profile(tasks))
    }
}

fn compose_enabled(
    composed: &ComposedContribution,
    lowered: &[LoweredActivation],
) -> Vec<EnabledDecl> {
    let mut enabled: Vec<EnabledDecl> = Vec::new();
    for (activation, lowered) in composed.contributions.iter().zip(lowered) {
        match &activation.contribution.cache {
            Presence::Value(None) => enabled.clear(),
            Presence::Value(Some(cache)) => {
                if matches!(cache.enabled, Presence::Value(None)) {
                    enabled.retain(|decl| {
                        !matches!(decl.scope, EnabledScope::Project)
                    });
                }
            }
            Presence::Absent => {}
        }
        enabled.extend(lowered.enabled.clone());
    }
    enabled
}

fn compose_authored_dependencies(
    lowered: &[LoweredActivation],
) -> Option<ListConfig<Replace<String>>> {
    let mut composed_dependencies: Option<ListConfig<Replace<String>>> = None;
    for activation in lowered {
        let mut value = match &activation.contribution.dependencies {
            Presence::Absent => None,
            Presence::Value(None) => Some(ListConfig::value(Vec::new())),
            Presence::Value(Some(roots)) => Some(ListConfig::value(
                roots
                    .iter()
                    .map(|root| {
                        Replace::new(format!(
                            "@root/{}",
                            root.project_root.as_str()
                        ))
                    })
                    .collect::<Vec<_>>(),
            )),
        };
        if let Presence::Value(applied) = &activation.layer.dependencies {
            match &mut value {
                Some(base) => base.merge(applied.clone()),
                None => value = Some(applied.clone()),
            }
        }
        if let Some(dependencies) = &mut value {
            *dependencies = ListConfig::value(dependencies.clone().into_vec());
            composed_dependencies = Some(dependencies.clone());
        }
    }
    composed_dependencies
}

fn compose_root_dependencies(
    composed: &ComposedContribution,
) -> (Vec<RootRef>, BTreeMap<String, String>) {
    let mut roots = Vec::new();
    let mut origins = BTreeMap::new();
    for activation in &composed.contributions {
        match &activation.contribution.dependencies {
            Presence::Absent => {}
            Presence::Value(None) => {
                roots.clear();
                origins.clear();
            }
            Presence::Value(Some(dependencies)) => {
                roots = dependencies.clone();
                origins = dependencies
                    .iter()
                    .map(|root| {
                        (
                            root.project_root.as_str().to_owned(),
                            activation.activation.clone(),
                        )
                    })
                    .collect();
            }
        }
    }
    (roots, origins)
}

/// Resolve surviving project-root references after composition and explicit
/// replacement. Missing roots carry the contributor provenance that supplied
/// them.
pub fn resolve_root_dependencies(
    roots: &[RootRef],
    catalog: &BTreeMap<String, String>,
) -> Result<Vec<String>, CompositionError> {
    resolve_root_dependencies_with_origins(roots, &BTreeMap::new(), catalog)
}

/// Resolve surviving project-root references with the activation that
/// supplied each one, for actionable missing-root diagnostics.
pub fn resolve_root_dependencies_with_origins(
    roots: &[RootRef],
    origins: &BTreeMap<String, String>,
    catalog: &BTreeMap<String, String>,
) -> Result<Vec<String>, CompositionError> {
    let mut resolved = Vec::new();
    for root in roots {
        let key = root.project_root.as_str();
        let name = catalog.get(key).ok_or_else(|| {
            CompositionError::UnresolvedRoot {
                root: key.to_owned(),
                origin: origins
                    .get(key)
                    .cloned()
                    .unwrap_or_else(|| "plugin contribution".to_owned()),
            }
        })?;
        if !resolved.contains(name) {
            resolved.push(name.clone());
        }
    }
    Ok(resolved)
}

/// Validate a project `inference.plugins` allowlist against the enabled
/// activation ids. The P04.1 context also performs this check; this is the
/// host-side guard for callers composing outside a loaded context.
pub fn validate_allowlist(
    allowlist: &[String],
    enabled_ids: &BTreeSet<String>,
) -> Result<(), CompositionError> {
    for id in allowlist {
        if !enabled_ids.contains(id) {
            return Err(CompositionError::UnknownAllowlistActivation {
                id: id.clone(),
            });
        }
    }
    Ok(())
}

/// Narrow activations by a project `inference.plugins` allowlist. The list
/// only narrows; it never reorders or enables.
pub fn filter_activations(
    contributions: Vec<ActivationContribution>,
    allowlist: Option<&[String]>,
) -> Vec<ActivationContribution> {
    let Some(allowlist) = allowlist else {
        return contributions;
    };
    let allowed: BTreeSet<&str> =
        allowlist.iter().map(String::as_str).collect();
    contributions
        .into_iter()
        .filter(|contribution| {
            allowed.contains(contribution.activation.as_str())
        })
        .collect()
}

/// The provider roots that survived composition, in activation order.
pub fn surviving_roots(activated: &ActivatedProject) -> &[RootRef] {
    &activated.root_dependencies
}

// Keep the public layer constructor available to callers that build a
// contribution from an activated project.
impl ActivatedProject {
    pub fn into_contribution(self, base_dir: OmniPath) -> Contribution {
        Contribution {
            id: ContributorId::new(COMPOSED_CONTRIBUTOR),
            layer: self.layer,
            base_dir,
            enabled: self.enabled,
        }
    }
}
