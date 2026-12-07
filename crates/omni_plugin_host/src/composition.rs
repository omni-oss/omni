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
    CacheLayer, ComposeError, Composed, Contribution, ContributorId,
    DeclarationSource, EnabledDecl, EnabledScope, FieldOverride, LoadedLayer,
    Origin, OverrideLocation, ProjectLayer, TaskLayer, TaskMap,
};
use omni_plugin::{ProjectRootId, RootRef};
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
        let mut loaded = LoadedLayer::fileless(
            omni_configurations::LayerId::new(format!(
                "activation:{}",
                activation.activation
            )),
            root_dir.clone(),
            activation.layer.clone(),
        );
        loaded.attribute_task_origins(
            DeclarationSource::ComposedContributor {
                id: ContributorId::new(&*activation.activation),
            },
            root_dir.clone(),
        );
        if let Some(applied) = composed.applied.get(&activation.activation) {
            for layer in applied {
                loaded.merge(layer.clone());
            }
        }
        activation.layer = loaded.layer().clone();
        let declared: std::collections::HashSet<String> = activation
            .layer
            .tasks
            .as_value()
            .map(|tasks| {
                tasks
                    .as_map()
                    .iter()
                    .filter(|(_, task)| {
                        matches!(
                            task,
                            TaskLayer::Normal(declarations)
                                if declarations.has_contributor_origin()
                        )
                    })
                    .map(|(name, _)| name.clone())
                    .collect()
            })
            .unwrap_or_default();
        activation
            .enabled
            .retain(|declaration| match &declaration.scope {
                EnabledScope::Project => true,
                EnabledScope::Task(task) => declared.contains(task),
            });
    }

    let mut layer = compose_project_layer(&lowered);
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

    let (mut root_dependencies, mut root_dependency_origins) =
        compose_root_dependencies(composed);
    let authored_dependencies =
        compose_authored_dependencies(composed, &lowered);
    if let Some(dependencies) = &authored_dependencies {
        let surviving: std::collections::HashSet<String> = dependencies
            .as_vec()
            .iter()
            .map(|dependency| dependency.as_ref().clone())
            .collect();
        root_dependencies.retain(|root| {
            surviving.contains(&format!("@root/{}", root.project_root.as_str()))
        });
        root_dependency_origins
            .retain(|root, _| surviving.contains(&format!("@root/{root}")));
    } else {
        root_dependencies.clear();
        root_dependency_origins.clear();
    }
    Ok(ActivatedProject {
        root: composed.root.clone(),
        layer,
        enabled: compose_enabled(composed, &lowered),
        root_dependencies,
        root_dependency_origins,
        authored_dependencies,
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
    let mut composed = omni_configurations::compose_ordered_composed(
        root_dir.clone(),
        &[contributor_id(COMPOSED_CONTRIBUTOR)],
        vec![contribution],
        explicit,
    )?;
    composed.overrides = overrides;
    composed.override_locations = override_locations;
    Ok(composed)
}

/// Prepare one activation's contribution for the override record pass:
/// lower it, attribute its task origins, replay the applied layers, and drop
/// enablement declarations for tasks that did not survive the replay.
fn prepare_override_contribution(
    contribution: &ActivationContribution,
    root_dir: &OmniPath,
    applied: &[LoadedLayer],
) -> Result<Contribution, CompositionError> {
    let mut lowered = lower_activation(contribution, root_dir)?;
    let mut loaded = LoadedLayer::fileless(
        omni_configurations::LayerId::new(format!(
            "record:{}",
            contribution.activation
        )),
        root_dir.clone(),
        lowered.layer,
    );
    loaded.attribute_task_origins(
        DeclarationSource::ComposedContributor {
            id: contributor_id(&contribution.activation),
        },
        root_dir.clone(),
    );
    let mut dependencies = match &contribution.contribution.dependencies {
        Presence::Absent => None,
        Presence::Value(None) => Some(ListConfig::value(Vec::new())),
        Presence::Value(Some(deps)) => Some(ListConfig::value(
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
    for applied_layer in applied {
        loaded.merge(applied_layer.clone());
        if let Presence::Value(operation) = &applied_layer.layer().dependencies
        {
            match &mut dependencies {
                Some(base) => base.merge(operation.clone()),
                None => dependencies = Some(operation.clone()),
            }
        }
    }
    let mut layer = loaded.layer().clone();
    layer.dependencies = match dependencies {
        Some(dependencies) => {
            Presence::Value(ListConfig::value(dependencies.into_vec()))
        }
        None => Presence::Absent,
    };
    // Match the main composition path: an applied layer may remove a task the
    // plugin emitted, so drop declarations that no longer name a surviving
    // contributor task before ordered composition validates them.
    let declared: std::collections::HashSet<String> = layer
        .tasks
        .as_value()
        .map(|tasks| {
            tasks
                .as_map()
                .iter()
                .filter(|(_, task)| {
                    matches!(
                        task,
                        TaskLayer::Normal(declarations)
                            if declarations.has_contributor_origin()
                    )
                })
                .map(|(name, _)| name.clone())
                .collect()
        })
        .unwrap_or_default();
    lowered
        .enabled
        .retain(|declaration| match &declaration.scope {
            EnabledScope::Project => true,
            EnabledScope::Task(task) => declared.contains(task),
        });
    Ok(Contribution {
        id: contributor_id(&contribution.activation),
        layer,
        base_dir: root_dir.clone(),
        enabled: lowered.enabled,
    })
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
        let applied = composed
            .applied
            .get(&contribution.activation)
            .map(Vec::as_slice)
            .unwrap_or_default();
        let prepared =
            prepare_override_contribution(contribution, root_dir, applied)?;
        order.push(prepared.id.clone());
        contributions.push(prepared);
    }
    let composed = omni_configurations::compose_ordered_composed(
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

fn compose_project_layer(lowered: &[LoweredActivation]) -> ProjectLayer {
    let mut composed = ProjectLayer::default();
    for activation in lowered {
        let canonical = &activation.contribution;
        let layer = &activation.layer;
        if layer.name.is_value() {
            composed.name = layer.name.clone();
        } else if matches!(canonical.name, Presence::Value(None)) {
            composed.name = Presence::Absent;
        }
        if layer.description.is_value() {
            composed.description = layer.description.clone();
        } else if matches!(canonical.description, Presence::Value(None)) {
            composed.description = Presence::Value(None);
        }
        if layer.meta.is_value() {
            composed.meta = layer.meta.clone();
        } else if matches!(canonical.meta, Presence::Value(None)) {
            composed.meta = Presence::Value(
                omni_configurations::MetaConfiguration::default(),
            );
        }
        if layer.env.is_value() {
            composed.env = layer.env.clone();
        } else if matches!(canonical.env, Presence::Value(None)) {
            composed.env = Presence::Value(
                omni_configurations::ProjectEnvLayer::default(),
            );
        }
        if layer.output_logs.is_value() {
            composed.output_logs = layer.output_logs;
        } else if matches!(canonical.output_logs, Presence::Value(None)) {
            composed.output_logs = Presence::Value(None);
        }
        if let Presence::Value(cache) = &layer.cache {
            if composed.cache.is_absent() {
                composed.cache = Presence::Value(CacheLayer::default());
            }
            let target = composed.cache.as_value_mut().expect("cache inserted");
            if cache.key.is_value() {
                target.key = cache.key.clone();
            }
            if cache.output.is_value() {
                target.output = cache.output.clone();
            }
        } else if matches!(canonical.cache, Presence::Value(None)) {
            composed.cache = Presence::Value(CacheLayer::default());
        }
    }
    composed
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
    let mut applied_project: Option<EnabledDecl> = None;
    for (activation, lowered) in composed.contributions.iter().zip(lowered) {
        match &activation.contribution.cache {
            Presence::Value(None) => {
                enabled.clear();
                applied_project = None;
            }
            Presence::Value(Some(cache)) => {
                if matches!(cache.enabled, Presence::Value(None)) {
                    enabled.retain(|decl| {
                        !matches!(decl.scope, EnabledScope::Project)
                    });
                    applied_project = None;
                }
            }
            Presence::Absent => {}
        }
        enabled.extend(lowered.enabled.clone());
        if let Some(applied) = composed.applied.get(&activation.activation) {
            for layer in applied {
                let Presence::Value(cache) = &layer.layer().cache else {
                    continue;
                };
                match &cache.enabled {
                    Presence::Absent => {}
                    Presence::Value(None) => {
                        // A later applied clear withdraws earlier applied
                        // project opinions; canonical declarations stay.
                        enabled.retain(|decl| {
                            !(matches!(decl.scope, EnabledScope::Project)
                                && decl
                                    .origin
                                    .source
                                    .contributor_id()
                                    .is_none())
                        });
                        applied_project = None;
                    }
                    Presence::Value(Some(value)) => {
                        let source = layer
                            .file()
                            .path()
                            .ok()
                            .map(|path| DeclarationSource::file(path.into()))
                            .unwrap_or_else(|| DeclarationSource::Fileless {
                                id: omni_configurations::LayerId::new(format!(
                                    "apply:{}",
                                    activation.activation
                                )),
                            });
                        applied_project = Some(EnabledDecl {
                            scope: EnabledScope::Project,
                            value: *value,
                            origin: Arc::new(Origin::new(
                                source,
                                layer.dir().clone(),
                            )),
                        });
                    }
                }
            }
        }
        // Flush at the activation's position so later activations compose
        // above it and later canonical clears remove it.
        if let Some(declaration) = applied_project.take() {
            enabled.push(declaration);
        }
    }
    enabled
}

fn compose_authored_dependencies(
    composed: &ComposedContribution,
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
        if let Some(applied) = composed.applied.get(&activation.activation) {
            for layer in applied {
                if let Presence::Value(operation) = &layer.layer().dependencies
                {
                    match &mut value {
                        Some(base) => base.merge(operation.clone()),
                        None => value = Some(operation.clone()),
                    }
                }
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

/// Derive surviving workspace-local roots from a fully composed layer after
/// explicit dependency operations have replayed.
pub fn surviving_roots_from_composed(
    composed: &Composed,
    origins: &BTreeMap<String, String>,
) -> (Vec<RootRef>, BTreeMap<String, String>) {
    let mut roots = Vec::new();
    let mut surviving_origins = BTreeMap::new();
    if let Presence::Value(dependencies) = &composed.layer.layer().dependencies
    {
        for dependency in dependencies.as_vec() {
            let Some(root) = dependency.as_ref().strip_prefix("@root/") else {
                continue;
            };
            if let Ok(project_root) = omni_plugin::WorkspacePath::parse(root) {
                roots.push(RootRef { project_root });
                if let Some(origin) = origins.get(root) {
                    surviving_origins.insert(root.to_owned(), origin.clone());
                }
            }
        }
    }
    (roots, surviving_origins)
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
        let mut layer = self.layer;
        if let Some(dependencies) = self.authored_dependencies {
            layer.dependencies = Presence::Value(dependencies);
        }
        Contribution {
            id: ContributorId::new(COMPOSED_CONTRIBUTOR),
            layer,
            base_dir,
            enabled: self.enabled,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lowering::ActivationContribution;
    use omni_plugin::ProjectContribution;

    #[test]
    fn plugin_overrides_keeps_a_surviving_task_enablement_declaration() {
        let root = OmniPath::new("packages/web");
        let mut applied_layer: ProjectLayer =
            serde_json::from_value(serde_json::json!({"name": "web"})).unwrap();
        let mut applied_tasks = TaskMap::value_with_profile(Default::default());
        applied_tasks.as_map_mut().insert(
            omni_configurations::scoped_task_key("frontend", "build"),
            serde_json::from_value(serde_json::json!({"inherit": false}))
                .unwrap(),
        );
        applied_layer.tasks = Presence::Value(applied_tasks);
        let applied = LoadedLayer::fileless(
            omni_configurations::LayerId::new("apply:frontend"),
            OmniPath::new("packages/web"),
            applied_layer,
        );
        let composed = ComposedContribution::new(
            ProjectRootId::try_from("packages/web".to_string()).unwrap(),
            vec![ActivationContribution {
                activation: "frontend".into(),
                canonical_name: "@omni/javascript".into(),
                contribution: serde_json::from_value(serde_json::json!({
                    "name": "web",
                    "tasks": {
                        "build": {
                            "exec": {"kind": "shell", "shell": "a"},
                            "cache": {"enabled": true}
                        },
                        "lint": {
                            "exec": {"kind": "shell", "shell": "b"},
                            "cache": {"enabled": false}
                        }
                    }
                }))
                .unwrap(),
            }],
        )
        .with_applied(BTreeMap::from([(
            "frontend".to_string(),
            vec![applied],
        )]));
        let prepared = prepare_override_contribution(
            &composed.contributions[0],
            &root,
            &composed.applied["frontend"],
        )
        .unwrap();
        let enabled = &prepared.enabled;
        let lint = omni_configurations::scoped_task_key("frontend", "lint");
        let build = omni_configurations::scoped_task_key("frontend", "build");
        assert!(
            enabled.iter().any(|declaration| {
                matches!(&declaration.scope, EnabledScope::Task(task) if task == &lint)
            }),
            "the surviving task keeps its declaration: {enabled:?}"
        );
        assert!(
            !enabled.iter().any(|declaration| {
                matches!(&declaration.scope, EnabledScope::Task(task) if task == &build)
            }),
            "the removed task declaration is filtered: {enabled:?}"
        );
    }

    #[test]
    fn a_later_activation_present_dependency_list_replaces_the_earlier_one() {
        let root = ProjectRootId::try_from("packages/web".to_string()).unwrap();
        let dependency = ProjectContribution {
            dependencies: Presence::Value(Some(vec![omni_plugin::RootRef {
                project_root: omni_plugin::WorkspacePath::parse("lib").unwrap(),
            }])),
            ..Default::default()
        };
        let composed = ComposedContribution::new(
            root,
            vec![
                ActivationContribution {
                    activation: "a".into(),
                    canonical_name: "@omni/a".into(),
                    contribution: dependency,
                },
                ActivationContribution {
                    activation: "b".into(),
                    canonical_name: "@omni/b".into(),
                    contribution: ProjectContribution {
                        dependencies: Presence::Value(Some(Vec::new())),
                        ..Default::default()
                    },
                },
            ],
        );
        let (roots, _) = compose_root_dependencies(&composed);
        assert!(
            roots.is_empty(),
            "a later activation's present empty list replaces the earlier list"
        );
    }
}
