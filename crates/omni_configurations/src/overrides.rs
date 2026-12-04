//! Which earlier contributors a later one overrode (RFC 0024 F07.3), as
//! structured data for the notice (F07.4) and inspection (F07.5). Records hold
//! contributor ids and field paths only, never values.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use config_utils::{DictConfig, DynValue, Presence};
use omni_task_output_logs::OutputLogsSplit;
use omni_types::OmniPath;

use crate::{
    Contribution, ContributorId, EnabledScope, LoadedLayer, Origin,
    ProjectLayer, TaskLayer,
};

/// The tracked fields. Closed: other fields compose by replay without records.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum FieldPath {
    Name,
    Description,
    /// The whole project environment contribution.
    Env,
    Meta(Vec<String>),
    /// The project's whole project-dependency list.
    Dependencies,
    ProjectCacheEnabled,
    TaskCacheEnabled(String),
    /// A task's whole `dependencies` list.
    TaskDependencies(String),
    /// A task's whole `with` list.
    TaskWith(String),
    CacheKey,
    CacheKeyDefaults,
    CacheOutput,
    OutputLogs,
}

/// Which declaration tier a record compares. Only `cache.enabled` has an applied
/// tier; every other field is `Emitted`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum OverrideTier {
    Emitted,
    Applied,
}

/// Where an overridden contributor's `cache.enabled` declaration came from.
/// Ids and origins only, never values.
#[derive(Debug, Clone, PartialEq)]
pub struct OverrideLocation {
    pub field: FieldPath,
    pub tier: OverrideTier,
    pub contributor: ContributorId,
    pub origin: Arc<Origin>,
}

/// A later contributor's value for `field` that differs from earlier ones.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldOverride {
    /// The project root the contributors composed at.
    pub root: OmniPath,
    pub field: FieldPath,
    pub tier: OverrideTier,
    pub winner: ContributorId,
    /// Earlier contributors whose value differs from the winning one, in order.
    pub overridden: Vec<ContributorId>,
    /// An explicit layer (or a higher authored tier for `cache.enabled`)
    /// decides the field regardless, so the override changes nothing.
    pub masked_by_explicit: bool,
}

#[derive(Debug, Clone, PartialEq)]
enum Leaf {
    Str(String),
    Bool(bool),
    Dyn(DynValue),
    /// A dictionary or list node inside `meta`: lets a type change be seen.
    DictNode,
    ListNode,
    Logs(OutputLogsSplit),
}

impl Leaf {
    /// Whether this value is overridden by the effective one.
    fn differs_from(&self, effective: &Leaf) -> bool {
        self != effective
    }
}

fn meta_leaves(
    out: &mut Vec<(FieldPath, Leaf)>,
    path: &mut Vec<String>,
    dict: &DictConfig<DynValue>,
) {
    for (key, value) in dict.as_map() {
        path.push(key.clone());
        match value {
            DynValue::Dict(inner) => {
                out.push((FieldPath::Meta(path.clone()), Leaf::DictNode));
                meta_leaves(out, path, inner);
            }
            DynValue::List(_) => {
                out.push((FieldPath::Meta(path.clone()), Leaf::ListNode));
            }
            other => {
                out.push((
                    FieldPath::Meta(path.clone()),
                    Leaf::Dyn(other.clone()),
                ));
            }
        }
        path.pop();
    }
}

fn output_logs_split(logs: &crate::OutputLogsLayer) -> OutputLogsSplit {
    match logs {
        crate::OutputLogsLayer::Uniform(display) => OutputLogsSplit {
            new: Some(*display),
            cached: Some(*display),
        },
        crate::OutputLogsLayer::Split(split) => OutputLogsSplit {
            new: split.new.as_value().copied().flatten(),
            cached: split.cached.as_value().copied().flatten(),
        },
    }
}

fn json_leaf(value: &impl serde::Serialize) -> Leaf {
    Leaf::Str(serde_json::to_string(value).unwrap_or_default())
}

fn scoped_displays(
    contributions: &[Contribution],
    explicit: &[LoadedLayer],
) -> std::collections::BTreeSet<String> {
    contributions
        .iter()
        .map(|contribution| &contribution.layer)
        .chain(explicit.iter().map(|layer| layer.layer()))
        .flat_map(|layer| layer.tasks.as_value().into_iter())
        .flat_map(|tasks| tasks.as_map().keys())
        .filter(|key| crate::scoped_task_key_parts(key).is_some())
        .map(|key| crate::display_task_key(key))
        .collect()
}

fn leaves(
    layer: &ProjectLayer,
    scoped_displays: &std::collections::BTreeSet<String>,
) -> Vec<(FieldPath, Leaf)> {
    let mut out = Vec::new();
    if let Presence::Value(name) = &layer.name {
        out.push((FieldPath::Name, Leaf::Str(name.clone())));
    }
    if let Presence::Value(Some(description)) = &layer.description {
        out.push((FieldPath::Description, Leaf::Str(description.clone())));
    }
    if let Presence::Value(env) = &layer.env
        && let Presence::Value(vars) = &env.vars
    {
        out.push((FieldPath::Env, json_leaf(vars)));
    }
    if let Presence::Value(meta) = &layer.meta {
        meta_leaves(&mut out, &mut Vec::new(), &meta.0);
    }
    if let Presence::Value(dependencies) = &layer.dependencies {
        out.push((FieldPath::Dependencies, json_leaf(dependencies)));
    }
    if let Presence::Value(cache) = &layer.cache {
        if let Presence::Value(key) = &cache.key {
            out.push((FieldPath::CacheKey, json_leaf(key)));
            if let Presence::Value(Some(defaults)) = &key.defaults {
                out.push((FieldPath::CacheKeyDefaults, Leaf::Bool(*defaults)));
            }
        }
        if let Presence::Value(output) = &cache.output {
            out.push((FieldPath::CacheOutput, json_leaf(output)));
        }
    }
    if let Presence::Value(Some(logs)) = &layer.output_logs {
        out.push((FieldPath::OutputLogs, Leaf::Logs(output_logs_split(logs))));
    }
    if let Some(tasks) = layer.tasks.as_value() {
        for (name, task) in tasks.as_map() {
            let name =
                crate::layer::display_task_key_with(name, scoped_displays);
            for declaration in task.long_forms() {
                if let Presence::Value(dependencies) = &declaration.dependencies
                {
                    out.push((
                        FieldPath::TaskDependencies(name.clone()),
                        json_leaf(dependencies),
                    ));
                }
                if let Presence::Value(with) = &declaration.with {
                    out.push((
                        FieldPath::TaskWith(name.clone()),
                        json_leaf(with),
                    ));
                }
            }
        }
    }
    out
}

/// What the explicit layers (and applied declarations) decide regardless of
/// contributor order.
#[derive(Default)]
struct Masks {
    name: bool,
    description: bool,
    env: bool,
    meta_replaced: bool,
    /// Paths an explicit layer sets to a non-dictionary value.
    meta_set: BTreeSet<Vec<String>>,
    meta_replaced_at: BTreeSet<Vec<String>>,
    /// Paths an explicit layer sets to a dictionary.
    meta_dict_at: BTreeSet<Vec<String>>,
    /// Paths an explicit layer sets to an additive list. It merges into a list
    /// and replaces any other value.
    meta_list_at: BTreeSet<Vec<String>>,
    dependencies: bool,
    tasks_aliased: BTreeSet<String>,
    tasks_reset: BTreeSet<String>,
    task_dependencies: BTreeSet<String>,
    task_with: BTreeSet<String>,
    key_defaults: bool,
    logs_new: bool,
    logs_cached: bool,
    tasks_replaced: bool,
    explicit_project_enabled: bool,
    explicit_tasks_enabled: BTreeSet<String>,
    authored_project_enabled: bool,
    authored_tasks_enabled: BTreeSet<String>,
}

fn meta_masks(
    masks: &mut Masks,
    path: &mut Vec<String>,
    dict: &DictConfig<DynValue>,
) {
    if dict.is_replace() {
        masks.meta_replaced_at.insert(path.clone());
    }
    for (key, value) in dict.as_map() {
        path.push(key.clone());
        match value {
            DynValue::Dict(inner) => {
                masks.meta_dict_at.insert(path.clone());
                meta_masks(masks, path, inner);
            }
            // An explicit additive list merges into the contributors' list.
            DynValue::List(list)
                if list.is_append() || list.is_prepend() || list.is_merge() =>
            {
                masks.meta_list_at.insert(path.clone());
            }
            _ => {
                masks.meta_set.insert(path.clone());
            }
        }
        path.pop();
    }
}

impl Masks {
    fn from_explicit(
        explicit: &[LoadedLayer],
        scoped_displays: &std::collections::BTreeSet<String>,
    ) -> Self {
        let mut masks = Masks::default();
        let mut project_enabled = false;
        let mut tasks_enabled = BTreeSet::new();
        for loaded in explicit {
            let layer = loaded.layer();
            masks.name |= layer.name.is_value();
            masks.description |= layer.description.is_value();
            if let Presence::Value(env) = &layer.env
                && let Presence::Value(vars) = &env.vars
            {
                masks.env |= vars.is_replace();
            }
            if let Presence::Value(dependencies) = &layer.dependencies {
                masks.dependencies |=
                    dependencies.is_value() || dependencies.is_replace();
            }
            if let Presence::Value(meta) = &layer.meta {
                if meta.0.is_replace() {
                    masks.meta_replaced = true;
                }
                meta_masks(&mut masks, &mut Vec::new(), &meta.0);
            }
            if let Presence::Value(cache) = &layer.cache {
                if let Presence::Value(key) = &cache.key {
                    masks.key_defaults |= key.defaults.is_value();
                }
                match &cache.enabled {
                    Presence::Absent => {}
                    Presence::Value(None) => project_enabled = false,
                    Presence::Value(Some(_)) => project_enabled = true,
                }
            }
            match &layer.output_logs {
                Presence::Absent => {}
                Presence::Value(None) => {
                    masks.logs_new = true;
                    masks.logs_cached = true;
                }
                Presence::Value(Some(crate::OutputLogsLayer::Uniform(_))) => {
                    masks.logs_new = true;
                    masks.logs_cached = true;
                }
                Presence::Value(Some(crate::OutputLogsLayer::Split(split))) => {
                    masks.logs_new |= split.new.is_value();
                    masks.logs_cached |= split.cached.is_value();
                }
            }
            if let Some(tasks) = layer.tasks.as_value() {
                masks.tasks_replaced |= tasks.is_replace();
                for (name, task) in tasks.as_map() {
                    let name = crate::layer::display_task_key_with(
                        name,
                        scoped_displays,
                    );
                    if matches!(task, TaskLayer::Alias(_)) {
                        masks.tasks_aliased.insert(name.clone());
                    }
                    if task.resets_inheritance() {
                        masks.tasks_reset.insert(name.clone());
                    }
                    for declaration in task.long_forms() {
                        if let Presence::Value(list) = &declaration.dependencies
                            && (list.is_value() || list.is_replace())
                        {
                            masks.task_dependencies.insert(name.clone());
                        }
                        if let Presence::Value(list) = &declaration.with
                            && (list.is_value() || list.is_replace())
                        {
                            masks.task_with.insert(name.clone());
                        }
                        if let Presence::Value(cache) = &declaration.cache {
                            match &cache.enabled {
                                Presence::Absent => {}
                                Presence::Value(None) => {
                                    tasks_enabled.remove(&name);
                                }
                                Presence::Value(Some(_)) => {
                                    tasks_enabled.insert(name.clone());
                                }
                            }
                        }
                    }
                }
            }
        }
        masks.explicit_project_enabled = project_enabled;
        masks.explicit_tasks_enabled = tasks_enabled;
        masks.authored_project_enabled = masks.explicit_project_enabled;
        masks.authored_tasks_enabled = masks.explicit_tasks_enabled.clone();
        masks
    }

    /// Whether explicit configuration decides the field regardless of the
    /// contributors. `winner_is_dict` says whether the winning `meta` node is a
    /// dictionary (an explicit dictionary merges into it; over anything else it
    /// replaces it). `logs` lists the facets that are overridden.
    fn masks(
        &self,
        field: &FieldPath,
        tier: OverrideTier,
        winner_is_dict: bool,
        winner_is_list: bool,
        logs: (bool, bool),
    ) -> bool {
        match field {
            FieldPath::Name => self.name,
            FieldPath::Description => self.description,
            FieldPath::Env => self.env,
            FieldPath::Meta(path) => {
                self.meta_replaced
                    || self
                        .meta_replaced_at
                        .iter()
                        .any(|at| path.starts_with(at))
                    || (1..=path.len())
                        .any(|n| self.meta_set.contains(&path[..n]))
                    || (!winner_is_dict && self.meta_dict_at.contains(path))
                    || (1..path.len())
                        .any(|n| self.meta_list_at.contains(&path[..n]))
                    || (!winner_is_list && self.meta_list_at.contains(path))
            }
            FieldPath::Dependencies => self.dependencies,
            FieldPath::CacheKey | FieldPath::CacheOutput => false,
            FieldPath::CacheKeyDefaults => self.key_defaults,
            FieldPath::TaskDependencies(task) => {
                self.tasks_replaced
                    || self.tasks_aliased.contains(task)
                    || self.tasks_reset.contains(task)
                    || self.task_dependencies.contains(task)
            }
            FieldPath::TaskWith(task) => {
                self.tasks_replaced
                    || self.tasks_aliased.contains(task)
                    || self.tasks_reset.contains(task)
                    || self.task_with.contains(task)
            }
            FieldPath::OutputLogs => {
                let (new, cached) = logs;
                (new || cached)
                    && (!new || self.logs_new)
                    && (!cached || self.logs_cached)
            }
            FieldPath::ProjectCacheEnabled => match tier {
                OverrideTier::Emitted => self.authored_project_enabled,
                OverrideTier::Applied => self.explicit_project_enabled,
            },
            FieldPath::TaskCacheEnabled(task) => match tier {
                OverrideTier::Emitted => {
                    self.authored_project_enabled
                        || self.authored_tasks_enabled.contains(task)
                        || self.tasks_replaced
                        || self.tasks_aliased.contains(task)
                        || self.tasks_reset.contains(task)
                }
                OverrideTier::Applied => {
                    self.explicit_tasks_enabled.contains(task)
                        || self.tasks_replaced
                        || self.tasks_aliased.contains(task)
                        || self.tasks_reset.contains(task)
                }
            },
        }
    }
}

type Key = (FieldPath, OverrideTier);

/// One `cache.enabled` declaration of a group: contributor, value and origin,
/// in composition order.
type Declaration = (ContributorId, bool, Arc<Origin>);

/// Records for contributors already sorted in composition order.
pub(crate) fn compute(
    root: &OmniPath,
    contributions: &[Contribution],
    explicit: &[LoadedLayer],
) -> (Vec<FieldOverride>, Vec<OverrideLocation>) {
    let scoped_displays = scoped_displays(contributions, explicit);
    let mut masks = Masks::from_explicit(explicit, &scoped_displays);
    let mut groups: BTreeMap<Key, Vec<(ContributorId, Leaf)>> = BTreeMap::new();
    // The declarations behind each `cache.enabled` group, in composition
    // order: the location of an overridden contributor comes from here.
    let mut declarations: BTreeMap<
        Key,
        Vec<(ContributorId, bool, Arc<Origin>)>,
    > = BTreeMap::new();
    for contribution in contributions {
        for (field, leaf) in leaves(&contribution.layer, &scoped_displays) {
            groups
                .entry((field, OverrideTier::Emitted))
                .or_default()
                .push((contribution.id.clone(), leaf));
        }
        for decl in &contribution.enabled {
            if decl.origin.source.is_activation_defaults() {
                continue;
            }
            let applied = decl.origin.source.contributor_id().is_none();
            let (field, tier) = match (&decl.scope, applied) {
                (EnabledScope::Project, false) => {
                    (FieldPath::ProjectCacheEnabled, OverrideTier::Emitted)
                }
                (EnabledScope::Project, true) => {
                    masks.authored_project_enabled = true;
                    (FieldPath::ProjectCacheEnabled, OverrideTier::Applied)
                }
                (EnabledScope::Task(name), false) => (
                    FieldPath::TaskCacheEnabled(
                        crate::layer::display_task_key_with(
                            name,
                            &scoped_displays,
                        ),
                    ),
                    OverrideTier::Emitted,
                ),
                (EnabledScope::Task(name), true) => {
                    let name = crate::layer::display_task_key_with(
                        name,
                        &scoped_displays,
                    );
                    masks.authored_tasks_enabled.insert(name.clone());
                    (FieldPath::TaskCacheEnabled(name), OverrideTier::Applied)
                }
            };
            groups
                .entry((field.clone(), tier))
                .or_default()
                .push((contribution.id.clone(), Leaf::Bool(decl.value)));
            declarations.entry((field, tier)).or_default().push((
                contribution.id.clone(),
                decl.value,
                Arc::clone(&decl.origin),
            ));
        }
    }
    let mut records: Vec<(FieldOverride, bool)> = groups
        .into_iter()
        .filter_map(|((field, tier), entries)| {
            let found = decide(&entries)?;
            let masked_by_explicit = masks.masks(
                &field,
                tier,
                found.winner_is_dict,
                found.winner_is_list,
                found.logs_facets,
            );
            Some((
                FieldOverride {
                    root: root.clone(),
                    field,
                    tier,
                    winner: found.winner,
                    overridden: found.overridden,
                    masked_by_explicit,
                },
                found.winner_is_dict,
            ))
        })
        .collect();
    // A nested `meta` record is stale when a proper ancestor ends up as a
    // non-dictionary value: the nested keys are not in the composed result.
    let scalar_ancestors: Vec<Vec<String>> = records
        .iter()
        .filter_map(|(record, is_dict)| match &record.field {
            FieldPath::Meta(path) if !is_dict => Some(path.clone()),
            _ => None,
        })
        .collect();
    records.retain(|(record, _)| match &record.field {
        FieldPath::Meta(path) => !scalar_ancestors.iter().any(|ancestor| {
            path.len() > ancestor.len() && path.starts_with(ancestor)
        }),
        _ => true,
    });
    let records: Vec<FieldOverride> =
        records.into_iter().map(|(record, _)| record).collect();
    let locations = records
        .iter()
        .flat_map(|record| locations_of(record, &declarations))
        .collect();
    (records, locations)
}

/// One location per overridden contributor: the contributor's last declaration
/// of the same field and tier whose value differs from the winner's.
fn locations_of(
    record: &FieldOverride,
    declarations: &BTreeMap<Key, Vec<Declaration>>,
) -> Vec<OverrideLocation> {
    if record.overridden.is_empty() {
        return Vec::new();
    }
    let key = (record.field.clone(), record.tier);
    let Some(decls) = declarations.get(&key) else {
        return Vec::new();
    };
    let Some((_, winner_value, _)) =
        decls.iter().rev().find(|(id, ..)| id == &record.winner)
    else {
        return Vec::new();
    };
    record
        .overridden
        .iter()
        .filter_map(|contributor| {
            let (_, _, origin) =
                decls.iter().rev().find(|(id, value, _)| {
                    id == contributor && value != winner_value
                })?;
            Some(OverrideLocation {
                field: record.field.clone(),
                tier: record.tier,
                contributor: contributor.clone(),
                origin: Arc::clone(origin),
            })
        })
        .collect()
}

struct Decided {
    winner: ContributorId,
    overridden: Vec<ContributorId>,
    winner_is_dict: bool,
    winner_is_list: bool,
    logs_facets: (bool, bool),
}

/// The winner and overridden contributors of one field. `entries` are in
/// composition order.
fn decide(entries: &[(ContributorId, Leaf)]) -> Option<Decided> {
    let (last_id, last) = entries.last()?;
    if let Leaf::Logs(_) = last {
        return decide_logs(entries);
    }
    let mut overridden: Vec<ContributorId> = Vec::new();
    for (id, leaf) in entries {
        if leaf.differs_from(last) && !overridden.contains(id) {
            overridden.push(id.clone());
        }
    }
    overridden.retain(|id| id != last_id);
    if overridden.is_empty() {
        return None;
    }
    Some(Decided {
        winner: last_id.clone(),
        overridden,
        winner_is_dict: matches!(last, Leaf::DictNode),
        winner_is_list: matches!(last, Leaf::ListNode),
        logs_facets: (false, false),
    })
}

/// `output_logs` facets (`new`, `cached`) are separate leaves: a contributor is
/// overridden when it set a facet that a later one set differently, and the
/// winner is the last contributor that set an overridden facet.
fn decide_logs(entries: &[(ContributorId, Leaf)]) -> Option<Decided> {
    type Facet =
        fn(&OutputLogsSplit) -> Option<omni_task_output_logs::LogsDisplay>;
    let facets: [Facet; 2] = [|s| s.new, |s| s.cached];
    let mut flags = [false; 2];
    let mut winner: Option<usize> = None;
    let mut overridden: Vec<ContributorId> = Vec::new();
    for (slot, facet) in facets.iter().enumerate() {
        let setters: Vec<(usize, &ContributorId, _)> = entries
            .iter()
            .enumerate()
            .filter_map(|(index, (id, leaf))| match leaf {
                Leaf::Logs(split) => {
                    facet(split).map(|value| (index, id, value))
                }
                _ => None,
            })
            .collect();
        let Some(&(last_index, last_id, last_value)) = setters.last() else {
            continue;
        };
        for (_, id, value) in &setters {
            if *value != last_value
                && *id != last_id
                && !overridden.contains(id)
            {
                overridden.push((*id).clone());
            }
            if *value != last_value && *id != last_id {
                flags[slot] = true;
            }
        }
        if flags[slot] {
            winner = Some(winner.map_or(last_index, |w| w.max(last_index)));
        }
    }
    let winner = entries[winner?].0.clone();
    overridden.retain(|id| id != &winner);
    overridden.sort_by_key(|id| entries.iter().position(|(e, _)| e == id));
    if overridden.is_empty() {
        return None;
    }
    Some(Decided {
        winner,
        overridden,
        winner_is_dict: false,
        winner_is_list: false,
        logs_facets: (flags[0], flags[1]),
    })
}
