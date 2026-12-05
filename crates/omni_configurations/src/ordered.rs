//! Ordered contributor composition (RFC 0024 F07.3): contributors compose in the
//! order of the given sequence, the later one wins, and explicit layers replay
//! over all of them.
//!
//! The extension graph still provides only ordered authored declarations; this
//! entry point takes already validated, activation-locally applied
//! contributions. It adds no plugin host and nothing in production calls it yet.

use std::collections::{HashMap, HashSet};

use config_utils::{DictConfig, ListConfig, Presence};
use merge::Merge;
use omni_config_types::{MergeSingleOrMany, SingleOrMany};
use omni_glob_config::MergeGlobLayer;
use omni_types::OmniPath;

use crate::{
    CacheLayer, ContributorId, DeclarationSource, EnabledDecl, LoadedLayer,
    OutputLogsLayer, ProjectLayer, TaskLayer, TaskLongFormLayer,
};

/// One contributor's finished contribution.
///
/// `layer` holds additive forms only and no `cache.enabled`; the tiered
/// `cache.enabled` declarations travel in `enabled`, each with an origin that
/// says whether the plugin emitted it (`DeclarationSource::Contributor` with
/// this contribution's id) or an applied file declared it.
#[derive(Debug, Clone)]
pub struct Contribution {
    pub id: ContributorId,
    pub layer: ProjectLayer,
    pub base_dir: OmniPath,
    pub enabled: Vec<EnabledDecl>,
}

/// The composed result: contributors in order, then explicit layers. Finalize
/// it with [`LoadedLayer::finalize_composed`].
#[derive(Debug, Clone)]
pub struct Composed {
    pub layer: LoadedLayer,
    /// Earlier contributors a later one overrode, by tracked field. Holds ids
    /// and paths only.
    pub overrides: Vec<crate::FieldOverride>,
    /// Where each overridden contributor of a `cache.enabled` record declared
    /// its value. Ids and origins only.
    pub override_locations: Vec<crate::OverrideLocation>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ComposeError {
    #[error("contributor `{id}` appears more than once in the order")]
    DuplicateInOrder { id: String },
    #[error("contributor `{id}` was given more than once")]
    DuplicateContribution { id: String },
    #[error("contribution from `{id}` is not in the order")]
    UnknownContributor { id: String },
    #[error("contributor `{id}` is in the order but gave no contribution")]
    MissingContribution { id: String },
    #[error(
        "contributor `{contributor}` declared `cache.enabled` with an origin that is not its own"
    )]
    ForeignOrigin { contributor: String },
    #[error(
        "contributor `{contributor}` declared `cache.enabled` for task `{task}`, which no layer declares"
    )]
    UnknownTask { contributor: String, task: String },
    #[error(
        "contributor `{contributor}` supplied `{field}` in a form it may not use: {reason}"
    )]
    ForbiddenForm {
        contributor: String,
        field: String,
        reason: &'static str,
    },
}

/// Compose `contributions` in `order` (earlier first, the later one wins), then
/// `explicit` layers in the given order, which beat every contributor. Arrival
/// order of `contributions` does not matter. With no contributors this is the
/// plain fold of `explicit`.
pub fn compose_ordered(
    root: OmniPath,
    order: &[ContributorId],
    contributions: Vec<Contribution>,
    explicit: Vec<LoadedLayer>,
) -> Result<Composed, ComposeError> {
    compose_ordered_impl(root, order, contributions, explicit, true)
}

/// Compose a host-built contributor whose layers were already validated at
/// their own input boundary. Authored applied operations stay in the layer and
/// must not be re-checked as raw plugin output.
pub fn compose_ordered_composed(
    root: OmniPath,
    order: &[ContributorId],
    contributions: Vec<Contribution>,
    explicit: Vec<LoadedLayer>,
) -> Result<Composed, ComposeError> {
    compose_ordered_impl(root, order, contributions, explicit, false)
}

fn compose_ordered_impl(
    root: OmniPath,
    order: &[ContributorId],
    contributions: Vec<Contribution>,
    explicit: Vec<LoadedLayer>,
    validate_contributors: bool,
) -> Result<Composed, ComposeError> {
    let mut position: HashMap<&ContributorId, usize> = HashMap::new();
    for (index, id) in order.iter().enumerate() {
        if position.insert(id, index).is_some() {
            return Err(ComposeError::DuplicateInOrder {
                id: id.as_str().to_owned(),
            });
        }
    }
    let mut seen = HashSet::new();
    for contribution in &contributions {
        if !position.contains_key(&contribution.id) {
            return Err(ComposeError::UnknownContributor {
                id: contribution.id.as_str().to_owned(),
            });
        }
        if !seen.insert(&contribution.id) {
            return Err(ComposeError::DuplicateContribution {
                id: contribution.id.as_str().to_owned(),
            });
        }
    }
    if let Some(id) = order.iter().find(|id| !seen.contains(id)) {
        return Err(ComposeError::MissingContribution {
            id: id.as_str().to_owned(),
        });
    }

    let mut contributions = contributions;
    contributions.sort_by_key(|contribution| position[&contribution.id]);

    let mut declared_tasks: HashSet<String> = HashSet::new();
    for layer in contributions
        .iter()
        .map(|c| &c.layer)
        .chain(explicit.iter().map(|l| l.layer()))
    {
        declared_tasks.extend(declared_task_names(layer));
    }
    for contribution in &contributions {
        if validate_contributors {
            guard(contribution)?;
        }
        for decl in &contribution.enabled {
            if let DeclarationSource::Contributor { id } = &decl.origin.source
                && id != &contribution.id
            {
                return Err(ComposeError::ForeignOrigin {
                    contributor: contribution.id.as_str().to_owned(),
                });
            }
            if let crate::EnabledScope::Task(task) = &decl.scope
                && !declared_tasks.contains(task)
            {
                return Err(ComposeError::UnknownTask {
                    contributor: contribution.id.as_str().to_owned(),
                    task: crate::display_task_key(task),
                });
            }
        }
    }

    let (overrides, override_locations) =
        crate::overrides::compute(&root, &contributions, &explicit);
    let explicit_empty = explicit.is_empty();
    let layers = contributions
        .into_iter()
        .map(|c| {
            LoadedLayer::contributed(c.id, c.base_dir, c.layer)
                .with_enabled(c.enabled)
        })
        .chain(explicit);
    let mut composed: Option<LoadedLayer> = None;
    for layer in layers {
        match composed.as_mut() {
            Some(acc) => acc.merge(layer),
            None => composed = Some(layer),
        }
    }
    let mut layer = composed.unwrap_or_default();
    if explicit_empty {
        layer = layer.with_dir(root);
    }
    Ok(Composed {
        layer,
        overrides,
        override_locations,
    })
}

fn declared_task_names(layer: &ProjectLayer) -> Vec<String> {
    layer
        .tasks
        .as_value()
        .into_iter()
        .flat_map(|tasks| tasks.as_map().iter())
        .filter(|(_, task)| !matches!(task, TaskLayer::Alias(_)))
        .map(|(name, _)| name.clone())
        .collect()
}

struct Guard<'a> {
    contributor: &'a str,
}

impl Guard<'_> {
    fn forbid(
        &self,
        field: &str,
        reason: &'static str,
    ) -> Result<(), ComposeError> {
        Err(ComposeError::ForbiddenForm {
            contributor: self.contributor.to_owned(),
            field: field.to_owned(),
            reason,
        })
    }

    fn no_clear<T>(
        &self,
        field: &str,
        value: &Presence<Option<T>>,
    ) -> Result<(), ComposeError> {
        if matches!(value, Presence::Value(None)) {
            self.forbid(field, "contributors cannot clear a field with `null`")
        } else {
            Ok(())
        }
    }

    fn list<T: Merge>(
        &self,
        field: &str,
        list: &Presence<ListConfig<T>>,
    ) -> Result<(), ComposeError> {
        match list {
            Presence::Absent => Ok(()),
            Presence::Value(list) if list.is_value() => Ok(()),
            Presence::Value(_) => self.forbid(
                field,
                "lists must use the resolved plain (whole-value) form",
            ),
        }
    }

    fn dict<T: Merge>(
        &self,
        field: &str,
        dict: &Presence<DictConfig<T>>,
    ) -> Result<(), ComposeError> {
        match dict {
            Presence::Absent => Ok(()),
            Presence::Value(dict) if dict.is_value() => Ok(()),
            Presence::Value(_) => self.forbid(
                field,
                "dictionaries must use the resolved plain (whole-value) form",
            ),
        }
    }

    fn side<T: Merge>(
        &self,
        field: &str,
        side: &MergeSingleOrMany<T>,
    ) -> Result<(), ComposeError> {
        match side {
            MergeSingleOrMany::List(list) if list.is_value() => Ok(()),
            _ => self.forbid(
                field,
                "patterns must use the resolved plain (whole-value) form",
            ),
        }
    }

    fn glob<T: Merge>(
        &self,
        field: &str,
        glob: &Presence<MergeGlobLayer<T>>,
    ) -> Result<(), ComposeError> {
        match glob {
            Presence::Absent => Ok(()),
            Presence::Value(MergeGlobLayer::IncludeAndExclude {
                include,
                exclude,
            }) => include
                .as_value()
                .into_iter()
                .chain(exclude.as_value())
                .try_for_each(|side| self.side(field, side)),
            Presence::Value(
                MergeGlobLayer::Single(_) | MergeGlobLayer::Many(_),
            ) => self.forbid(
                field,
                "patterns must use the resolved include/exclude form",
            ),
        }
    }

    fn cache(
        &self,
        scope: &str,
        cache: &Presence<CacheLayer>,
    ) -> Result<(), ComposeError> {
        let Some(cache) = cache.as_value() else {
            return Ok(());
        };
        if cache.remote.is_value() {
            return self.forbid(
                &format!("{scope}cache.remote"),
                "only explicit configuration sets it",
            );
        }
        if let Some(key) = cache.key.as_value() {
            self.no_clear(
                &format!("{scope}cache.key.defaults"),
                &key.defaults,
            )?;
            self.list(&format!("{scope}cache.key.env"), &key.env)?;
            self.glob(&format!("{scope}cache.key.files"), &key.files)?;
        }
        if let Some(output) = cache.output.as_value() {
            self.glob(&format!("{scope}cache.output.files"), &output.files)?;
        }
        Ok(())
    }

    fn task(
        &self,
        name: &str,
        task: &TaskLongFormLayer,
    ) -> Result<(), ComposeError> {
        let scope = format!("tasks.{name}.");
        if !task.inherit {
            return self.forbid(
                &format!("{scope}inherit"),
                "contributors cannot reset or suppress tasks",
            );
        }
        if matches!(&task.extends, Presence::Value(SingleOrMany::Many(items)) if items.is_empty())
        {
            return self.forbid(
                &format!("{scope}extends"),
                "contributors cannot clear `extends`",
            );
        }
        self.no_clear(&format!("{scope}exec"), &task.exec)?;
        self.no_clear(&format!("{scope}retry_exec"), &task.retry_exec)?;
        self.no_clear(&format!("{scope}description"), &task.description)?;
        self.no_clear(&format!("{scope}output_logs"), &task.output_logs)?;
        if let Presence::Value(Some(OutputLogsLayer::Split(split))) =
            &task.output_logs
        {
            self.no_clear(&format!("{scope}output_logs.new"), &split.new)?;
            self.no_clear(
                &format!("{scope}output_logs.cached"),
                &split.cached,
            )?;
        }
        self.no_clear(&format!("{scope}retry"), &task.retry)?;
        if let Presence::Value(Some(retry)) = &task.retry {
            self.no_clear(
                &format!("{scope}retry.max_retries"),
                &retry.max_retries,
            )?;
            self.no_clear(&format!("{scope}retry.strategy"), &retry.strategy)?;
            self.no_clear(&format!("{scope}retry.base"), &retry.base)?;
            self.no_clear(
                &format!("{scope}retry.max_delay"),
                &retry.max_delay,
            )?;
            self.no_clear(&format!("{scope}retry.jitter"), &retry.jitter)?;
            self.no_clear(&format!("{scope}retry.step"), &retry.step)?;
            self.no_clear(&format!("{scope}retry.factor"), &retry.factor)?;
        }
        self.dict(&format!("{scope}args"), &task.args)?;
        self.list(&format!("{scope}dependencies"), &task.dependencies)?;
        self.list(&format!("{scope}with"), &task.with)?;
        if task.redact.is_value() {
            return self.forbid(&format!("{scope}redact"), "host-owned");
        }
        if let Presence::Value(env) = &task.env {
            self.dict(&format!("{scope}env.vars"), &env.vars)?;
        }
        if let Presence::Value(meta) = &task.meta {
            self.dict_value(&format!("{scope}meta"), &meta.0)?;
        }
        self.cache(&scope, &task.cache)
    }

    fn dict_value<T: Merge>(
        &self,
        field: &str,
        dict: &DictConfig<T>,
    ) -> Result<(), ComposeError> {
        if !dict.is_value() {
            return self.forbid(
                field,
                "dictionaries must use the resolved plain (whole-value) form",
            );
        }
        Ok(())
    }
}

fn guard(contribution: &Contribution) -> Result<(), ComposeError> {
    let g = Guard {
        contributor: contribution.id.as_str(),
    };
    let layer = &contribution.layer;
    if matches!(&layer.extends, Presence::Value(SingleOrMany::Many(items)) if items.is_empty())
    {
        return g.forbid("extends", "contributors cannot clear `extends`");
    }
    g.no_clear("description", &layer.description)?;
    g.no_clear("output_logs", &layer.output_logs)?;
    if let Presence::Value(Some(OutputLogsLayer::Split(split))) =
        &layer.output_logs
    {
        g.no_clear("output_logs.new", &split.new)?;
        g.no_clear("output_logs.cached", &split.cached)?;
    }
    g.list("dependencies", &layer.dependencies)?;
    if let Presence::Value(env) = &layer.env {
        g.dict("env.vars", &env.vars)?;
    }
    if let Presence::Value(meta) = &layer.meta {
        g.dict_value("meta", &meta.0)?;
    }
    if layer.redact.is_value() {
        return g.forbid("redact", "host-owned");
    }
    g.cache("", &layer.cache)?;
    if let Some(tasks) = layer.tasks.as_value() {
        if tasks.is_replace() {
            return g
                .forbid("tasks", "`replace` would erase other contributors");
        }
        for (name, task) in tasks.as_map() {
            if matches!(task, TaskLayer::Alias(_)) {
                return g.forbid(
                    &format!("tasks.{name}"),
                    "contributors cannot declare aliases",
                );
            }
            for declaration in task.long_forms() {
                g.task(name, declaration)?;
            }
        }
    }
    Ok(())
}
