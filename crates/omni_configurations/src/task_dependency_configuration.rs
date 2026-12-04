use std::borrow::Cow;
use std::fmt::Display;
use std::path::PathBuf;
use std::str::FromStr;

use garde::Validate;
use merge::Merge;
use schemars::JsonSchema;
use serde::de::Error;
use serde::{Deserialize, Serialize};
use strum::EnumIs;

use omni_core::TaskDependency;
use omni_path_utils::ProjectRootId;
use omni_types::{ReferenceError, ReferenceSurface, TaskReference};

#[derive(Debug, Clone, PartialEq, Eq, EnumIs, Validate)]
#[garde(allow_unvalidated)]
pub enum TaskDependencyConfiguration {
    Own {
        task: String,
    },
    ExplicitProject {
        project: String,
        task: String,
    },
    Upstream {
        task: String,
    },
    /// An internal reference resolved against the final runnable projects.
    ProjectRoot {
        project_root: ProjectRootId,
        task: String,
        origin: TaskReferenceOrigin,
        /// The activation that owns the target task. Plugin/host intermediate
        /// data only; `None` for a handwritten root reference.
        plugin: Option<String>,
    },
    /// A plugin-scoped own-task reference. The plugin is the activation the
    /// reference was emitted by, never a public alias.
    ScopedOwn {
        plugin: String,
        task: String,
    },
    /// A plugin-scoped upstream reference.
    ScopedUpstream {
        plugin: String,
        task: String,
    },
    /// A plugin-scoped explicit-project reference.
    ScopedExplicitProject {
        project: String,
        plugin: String,
        task: String,
    },
    /// A literal same-project reference whose raw name contains `::`. The
    /// final project identity map decides whether it uses the raw or escaped
    /// public key.
    OwnLiteral {
        task: String,
    },
    /// A literal explicit-project reference whose raw task name contains `::`.
    ExplicitProjectLiteral {
        project: String,
        task: String,
    },
    /// A literal upstream reference whose raw name contains `::`.
    UpstreamLiteral {
        task: String,
    },
}

/// The declaration that contributed an internal reference. Set it before
/// composition so inheritance cannot substitute the consuming task's origin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskReferenceOrigin {
    pub task: String,
    pub file: Option<PathBuf>,
}

impl Display for TaskReferenceOrigin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "task `{}`", self.task)?;
        if let Some(file) = &self.file {
            write!(f, " in `{}`", file.display())?;
        }
        Ok(())
    }
}

impl FromStr for TaskDependencyConfiguration {
    type Err = eyre::Error;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let reference = TaskReference::parse(s)
            .map_err(|e| eyre::eyre!("invalid task reference `{s}`: {e}"))?;
        Self::from_reference(&reference)
            .map_err(|e| eyre::eyre!("invalid task reference `{s}`: {e}"))
    }
}

impl TaskDependencyConfiguration {
    fn from_reference(
        reference: &TaskReference,
    ) -> Result<Self, ReferenceError> {
        reference.validate_for(ReferenceSurface::DependencyOrWith)?;
        let task = reference.task().to_string();
        let plugin = reference.plugin().map(str::to_string);
        Ok(match (reference.upstream(), reference.project(), plugin) {
            (true, _, Some(plugin)) => Self::ScopedUpstream { plugin, task },
            (true, _, None) if task.contains("::") => {
                Self::UpstreamLiteral { task }
            }
            (true, _, None) => Self::Upstream { task },
            (false, Some(project), Some(plugin)) => {
                Self::ScopedExplicitProject {
                    project: project.to_string(),
                    plugin,
                    task,
                }
            }
            (false, Some(project), None) if task.contains("::") => {
                Self::ExplicitProjectLiteral {
                    project: project.to_string(),
                    task,
                }
            }
            (false, Some(project), None) => Self::ExplicitProject {
                project: project.to_string(),
                task,
            },
            (false, None, Some(plugin)) => Self::ScopedOwn { plugin, task },
            (false, None, None) if task.contains("::") => {
                Self::OwnLiteral { task }
            }
            (false, None, None) => Self::Own { task },
        })
    }

    fn to_reference(&self) -> Result<TaskReference, ReferenceError> {
        let (upstream, project, plugin, task) = match self {
            Self::Own { task } => (false, None, None, task),
            Self::ExplicitProject { project, task } => {
                (false, Some(project), None, task)
            }
            Self::Upstream { task } => (true, None, None, task),
            Self::ScopedOwn { plugin, task } => {
                (false, None, Some(plugin), task)
            }
            Self::OwnLiteral { task } => (false, None, None, task),
            Self::ExplicitProjectLiteral { project, task } => {
                (false, Some(project), None, task)
            }
            Self::UpstreamLiteral { task } => (true, None, None, task),
            Self::ScopedUpstream { plugin, task } => {
                (true, None, Some(plugin), task)
            }
            Self::ScopedExplicitProject {
                project,
                plugin,
                task,
            } => (false, Some(project), Some(plugin), task),
            Self::ProjectRoot { .. } => {
                return Err(ReferenceError::NotAllowed {
                    surface: ReferenceSurface::DependencyOrWith,
                    reason: "use an internal project root in handwritten configuration",
                });
            }
        };
        TaskReference::from_raw_components(
            upstream,
            project.cloned(),
            plugin.cloned(),
            task.clone(),
        )
    }

    /// The canonical task-map key a same-project reference lowers to. The
    /// target project is resolved separately for an explicit-project
    /// reference. Upstreamness selects the lookup role, not the key spelling.
    fn task_key(&self) -> String {
        let (plugin, task) = match self {
            Self::Own { task }
            | Self::ExplicitProject { task, .. }
            | Self::ExplicitProjectLiteral { task, .. } => (None, task),
            Self::OwnLiteral { task } | Self::UpstreamLiteral { task } => {
                (None, task)
            }
            Self::Upstream { task } => (None, task),
            Self::ScopedOwn { plugin, task } => (Some(plugin), task),
            Self::ScopedUpstream { plugin, task } => (Some(plugin), task),
            Self::ScopedExplicitProject { plugin, task, .. } => {
                (Some(plugin), task)
            }
            Self::ProjectRoot { task, plugin, .. } => (plugin.as_ref(), task),
        };
        match plugin {
            Some(plugin) => TaskReference::from_raw_components(
                false,
                None,
                Some(plugin.clone()),
                task.clone(),
            )
            .map(|reference| reference.format())
            .unwrap_or_else(|_| task.clone()),
            None => task.clone(),
        }
    }
}

impl Display for TaskDependencyConfiguration {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Self::ProjectRoot {
            project_root, task, ..
        } = self
        {
            return write!(f, "task `{task}` at project root `{project_root}`");
        }
        match self.to_reference() {
            Ok(reference) => reference.format().fmt(f),
            // Variants are public, so a value built by hand can be invalid.
            Err(_) => write!(f, "<invalid task reference {self:?}>"),
        }
    }
}

impl Merge for TaskDependencyConfiguration {
    #[inline(always)]
    fn merge(&mut self, other: Self) {
        *self = other;
    }
}

/// The canonical task-map key for an activation-bound raw local name.
///
/// Public so the observe/reporting layer renders the same identity as the
/// composed task map instead of concatenating raw components.
pub fn task_key_for(plugin: Option<&str>, task: &str) -> String {
    match plugin {
        Some(plugin) => TaskReference::from_raw_components(
            false,
            None,
            Some(plugin.to_owned()),
            task.to_owned(),
        )
        .map(|reference| reference.format())
        .unwrap_or_else(|_| task.to_owned()),
        None => task.to_owned(),
    }
}

impl TaskDependencyConfiguration {
    pub fn task(&self) -> &str {
        match self {
            TaskDependencyConfiguration::Own { task }
            | TaskDependencyConfiguration::ExplicitProject { task, .. }
            | TaskDependencyConfiguration::ProjectRoot { task, .. }
            | TaskDependencyConfiguration::ScopedOwn { task, .. }
            | TaskDependencyConfiguration::ScopedUpstream { task, .. }
            | TaskDependencyConfiguration::ScopedExplicitProject {
                task, ..
            }
            | TaskDependencyConfiguration::OwnLiteral { task }
            | TaskDependencyConfiguration::ExplicitProjectLiteral {
                task,
                ..
            }
            | TaskDependencyConfiguration::UpstreamLiteral { task }
            | TaskDependencyConfiguration::Upstream { task } => task,
        }
    }

    pub fn project(&self) -> Option<&str> {
        match self {
            TaskDependencyConfiguration::Own { .. }
            | TaskDependencyConfiguration::ProjectRoot { .. }
            | TaskDependencyConfiguration::ScopedOwn { .. }
            | TaskDependencyConfiguration::ScopedUpstream { .. }
            | TaskDependencyConfiguration::OwnLiteral { .. }
            | TaskDependencyConfiguration::UpstreamLiteral { .. }
            | TaskDependencyConfiguration::Upstream { .. } => None,
            TaskDependencyConfiguration::ExplicitProject {
                project, ..
            }
            | TaskDependencyConfiguration::ExplicitProjectLiteral {
                project,
                ..
            }
            | TaskDependencyConfiguration::ScopedExplicitProject {
                project,
                ..
            } => Some(project),
        }
    }

    pub fn plugin(&self) -> Option<&str> {
        match self {
            TaskDependencyConfiguration::ScopedOwn { plugin, .. }
            | TaskDependencyConfiguration::ScopedUpstream { plugin, .. }
            | TaskDependencyConfiguration::ScopedExplicitProject {
                plugin,
                ..
            } => Some(plugin),
            TaskDependencyConfiguration::ProjectRoot { plugin, .. } => {
                plugin.as_deref()
            }
            TaskDependencyConfiguration::Own { .. }
            | TaskDependencyConfiguration::OwnLiteral { .. }
            | TaskDependencyConfiguration::ExplicitProjectLiteral { .. }
            | TaskDependencyConfiguration::UpstreamLiteral { .. }
            | TaskDependencyConfiguration::ExplicitProject { .. }
            | TaskDependencyConfiguration::Upstream { .. } => None,
        }
    }

    /// Resolve a literal reference through the target project's finalized
    /// identity map. The raw identity stays for literal-only projects; a
    /// scoped task occupying the same public spelling, or an existing escaped
    /// literal task or alias, selects the escaped key. A reference that names
    /// no literal task stays escaped so it fails as missing instead of binding
    /// to the unrelated scoped task.
    pub fn resolve_literal_task_key<'a>(
        &mut self,
        own: &'a crate::FinalizedProject,
        explicit: impl Fn(&str) -> Option<&'a crate::FinalizedProject>,
        upstream: &[&'a crate::FinalizedProject],
    ) {
        fn escape(task: &str) -> String {
            TaskReference::from_raw_components(
                false,
                None,
                None,
                task.to_owned(),
            )
            .map(|reference| reference.format())
            .unwrap_or_else(|_| task.to_owned())
        }
        fn key(project: &crate::FinalizedProject, task: &str) -> String {
            // The finalization identity map is authoritative: it already
            // resolved collisions between a scoped task and several literal
            // spellings, regardless of declaration order.
            if let Some(display) =
                project.task_identity.get(&crate::literal_task_key(task))
            {
                return display.clone();
            }
            if project.scoped_displays.contains(task) {
                // No literal or alias owns this name. Choose an escaped key
                // no task owns, so the reference fails as a missing literal
                // instead of binding to the scoped task. Re-escape when a
                // different literal owns the first candidate.
                let mut display = escape(task);
                while project.config.tasks.as_map().contains_key(&display)
                    || project.aliases.resolve(&display).is_some()
                {
                    display = escape(&display);
                }
                return display;
            }
            task.to_owned()
        }
        *self = match self {
            Self::OwnLiteral { task } => Self::Own {
                task: key(own, task),
            },
            Self::ExplicitProjectLiteral { project, task } => {
                if let Some(target) = explicit(project) {
                    Self::ExplicitProject {
                        project: project.clone(),
                        task: key(target, task),
                    }
                } else {
                    self.clone()
                }
            }
            Self::UpstreamLiteral { task } => {
                // Resolve against the upstream projects, which are the targets
                // of `^` references. Prefer a spelling that one of them needs
                // over the raw identity that only literal-only targets use.
                let resolved: Vec<String> =
                    upstream.iter().map(|target| key(target, task)).collect();
                let chosen = resolved
                    .iter()
                    .find(|candidate| *candidate != task)
                    .cloned()
                    .unwrap_or_else(|| task.clone());
                Self::Upstream { task: chosen }
            }
            _ => return,
        };
    }

    pub(crate) fn lower<E>(
        self,
        resolve_root: impl FnOnce(
            &ProjectRootId,
            &str,
            &TaskReferenceOrigin,
        ) -> Result<String, E>,
    ) -> Result<TaskDependency, E> {
        let key = self.task_key();
        Ok(match self {
            Self::Own { .. }
            | Self::OwnLiteral { .. }
            | Self::ScopedOwn { .. } => TaskDependency::Own { task: key },
            Self::ExplicitProject { project, .. }
            | Self::ExplicitProjectLiteral { project, .. }
            | Self::ScopedExplicitProject { project, .. } => {
                TaskDependency::ExplicitProject { project, task: key }
            }
            Self::Upstream { .. }
            | Self::UpstreamLiteral { .. }
            | Self::ScopedUpstream { .. } => {
                TaskDependency::Upstream { task: key }
            }
            Self::ProjectRoot {
                project_root,
                origin,
                ..
            } => {
                let project = resolve_root(&project_root, &key, &origin)?;
                TaskDependency::ExplicitProject { project, task: key }
            }
        })
    }
}

/// The structured form: raw components, never reparsed as shorthand.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[allow(dead_code)]
struct TaskDependencyObject {
    /// The project that owns the task. Omit for a task in the same project.
    project: Option<String>,
    /// The activation that owns the target task. Omit for an unqualified task
    /// or alias.
    plugin: Option<String>,
    /// The raw task name. Characters such as `#`, `::` and a leading `^` are
    /// literal here, not syntax.
    task: String,
}

impl<'de> Deserialize<'de> for TaskDependencyConfiguration {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        struct V;

        impl<'de> serde::de::Visitor<'de> for V {
            type Value = TaskDependencyConfiguration;

            fn expecting(
                &self,
                f: &mut std::fmt::Formatter<'_>,
            ) -> std::fmt::Result {
                f.write_str(
                    "a task reference string or a `{ project?, task }` object",
                )
            }

            fn visit_str<E: Error>(self, s: &str) -> Result<Self::Value, E> {
                TaskDependencyConfiguration::from_str(s).map_err(E::custom)
            }

            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                map: A,
            ) -> Result<Self::Value, A::Error> {
                let obj = TaskDependencyObject::deserialize(
                    serde::de::value::MapAccessDeserializer::new(map),
                )?;
                let reference = TaskReference::from_raw_components(
                    false,
                    obj.project,
                    obj.plugin,
                    obj.task,
                )
                .map_err(A::Error::custom)?;
                TaskDependencyConfiguration::from_reference(&reference)
                    .map_err(A::Error::custom)
            }
        }

        deserializer.deserialize_any(V)
    }
}

impl Serialize for TaskDependencyConfiguration {
    fn serialize<S>(&self, s: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        if let Self::ProjectRoot {
            project_root,
            task,
            origin,
            plugin,
        } = self
        {
            // Inspection-only: the single key is not part of the authorable
            // syntax, so `Deserialize` rejects this form as user config.
            return InternalProjectRootOutput {
                internal_project_root: InternalProjectRootBody {
                    project_root: project_root.to_string(),
                    plugin: plugin.as_deref(),
                    task,
                    origin: InternalOriginBody {
                        task: &origin.task,
                        file: origin.file.as_deref(),
                    },
                },
            }
            .serialize(s);
        }
        let reference =
            self.to_reference().map_err(serde::ser::Error::custom)?;
        reference.format().serialize(s)
    }
}

#[derive(Serialize)]
struct InternalProjectRootOutput<'a> {
    #[serde(rename = "$internal_project_root")]
    internal_project_root: InternalProjectRootBody<'a>,
}

#[derive(Serialize)]
struct InternalProjectRootBody<'a> {
    project_root: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    plugin: Option<&'a str>,
    task: &'a str,
    origin: InternalOriginBody<'a>,
}

#[derive(Serialize)]
struct InternalOriginBody<'a> {
    task: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    file: Option<&'a std::path::Path>,
}

impl JsonSchema for TaskDependencyConfiguration {
    fn schema_name() -> Cow<'static, str> {
        "TaskDependencyConfiguration".into()
    }

    fn json_schema(
        generator: &mut schemars::SchemaGenerator,
    ) -> schemars::Schema {
        schemars::json_schema!({
            "description": "A task reference: a string (`task`, `project#task`, `plugin::task`, `^task`; escape `\\`, `#`, `:` and `^` with a backslash) or a `{ project?, plugin?, task }` object whose values are literal.",
            "anyOf": [
                generator.subschema_for::<String>(),
                generator.subschema_for::<TaskDependencyObject>(),
            ]
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_deserialize_own() {
        let dc: TaskDependencyConfiguration = serde_json::from_str("\"task\"")
            .expect("Can't parse DependencyConfiguration");

        assert!(dc.is_own(), "Should be own");
        assert_eq!(dc.task(), "task");
    }

    #[test]
    fn test_deserialize_explicit_project() {
        let dc: TaskDependencyConfiguration =
            serde_json::from_str("\"project#task\"")
                .expect("Can't parse DependencyConfiguration");

        assert!(dc.is_explicit_project(), "Should be explicit");
        assert_eq!(dc.project().unwrap(), "project");
        assert_eq!(dc.task(), "task");
    }

    #[test]
    fn test_deserialize_upstream() {
        let dc: TaskDependencyConfiguration = serde_json::from_str("\"^task\"")
            .expect("Can't parse DependencyConfiguration");

        assert!(dc.is_upstream(), "Should be upstream");
        assert_eq!(dc.task(), "task");
    }

    #[test]
    fn test_serialize_own() {
        let dc = TaskDependencyConfiguration::Own {
            task: "task".to_string(),
        };

        let serialized = serde_json::to_string(&dc)
            .expect("Can't serialize DependencyConfiguration");

        assert_eq!(serialized, "\"task\"");
    }

    #[test]
    fn test_serialize_explicit_project() {
        let dc = TaskDependencyConfiguration::ExplicitProject {
            project: "project".to_string(),
            task: "task".to_string(),
        };

        let serialized = serde_json::to_string(&dc)
            .expect("Can't serialize DependencyConfiguration");

        assert_eq!(serialized, "\"project#task\"");
    }

    #[test]
    fn test_serialize_upstream() {
        let dc = TaskDependencyConfiguration::Upstream {
            task: "task".to_string(),
        };

        let serialized = serde_json::to_string(&dc)
            .expect("Can't serialize DependencyConfiguration");

        assert_eq!(serialized, "\"^task\"");
    }

    #[test]
    fn test_deserialize_special_chars() {
        const PROJECT_NAME: &str = "@repo/project.name-with_@special-chars";
        const TASK_NAME: &str = "@task:name";

        let dc: TaskDependencyConfiguration =
            serde_json::from_str(&format!("\"{PROJECT_NAME}#{TASK_NAME}\""))
                .expect("Can't parse DependencyConfiguration");

        assert!(dc.is_explicit_project(), "Should be explicit");
        assert_eq!(dc.project().unwrap(), PROJECT_NAME);
        assert_eq!(dc.task(), TASK_NAME);
    }

    fn parse(json: &str) -> Result<TaskDependencyConfiguration, String> {
        serde_json::from_str(json).map_err(|e| e.to_string())
    }

    #[test]
    fn object_form_keeps_raw_components() {
        let dc =
            parse(r#"{"project":"common","task":"native::build"}"#).unwrap();
        assert_eq!(
            dc,
            TaskDependencyConfiguration::ExplicitProjectLiteral {
                project: "common".into(),
                task: "native::build".into()
            }
        );
        // The literal name serializes escaped, so it round-trips.
        let text = serde_json::to_string(&dc).unwrap();
        assert_eq!(text, r#""common#native\\:\\:build""#);
        assert_eq!(parse(&text).unwrap(), dc);

        let own = parse(r#"{"task":"^x"}"#).unwrap();
        assert_eq!(own, TaskDependencyConfiguration::Own { task: "^x".into() });
        assert_eq!(parse(&serde_json::to_string(&own).unwrap()).unwrap(), own);
    }

    #[test]
    fn object_form_is_strict() {
        assert!(parse(r#"{"task":"a","extra":1}"#).is_err());
        assert!(
            parse(r#"{"project_root":"packages/shared","task":"a"}"#).is_err()
        );
        assert!(parse(r#"{"task":"a","task":"b"}"#).is_err());
        assert!(parse(r#"{"project":"p"}"#).is_err());
        assert!(parse(r#"{"project":"","task":"a"}"#).is_err());
        assert!(parse(r#"{"task":""}"#).is_err());
    }

    #[test]
    fn internal_roots_require_normalized_paths_and_have_no_config_encoding() {
        use omni_path_utils::WorkspacePath;

        for root in [
            "../shared",
            "/shared",
            "packages/../shared",
            "packages//shared",
        ] {
            assert!(WorkspacePath::parse(root).is_err(), "{root}");
        }
        let reference = TaskDependencyConfiguration::ProjectRoot {
            project_root: ProjectRootId::new(
                WorkspacePath::parse("packages/shared").unwrap(),
            ),
            task: "watch".into(),
            origin: TaskReferenceOrigin {
                task: "run".into(),
                file: None,
            },
            plugin: None,
        };
        assert_eq!(
            reference.to_string(),
            "task `watch` at project root `packages/shared`"
        );
    }

    #[test]
    fn internal_root_serializes_as_a_non_authorable_form() {
        use omni_path_utils::WorkspacePath;

        let reference = TaskDependencyConfiguration::ProjectRoot {
            project_root: ProjectRootId::new(
                WorkspacePath::parse("packages/shared").unwrap(),
            ),
            task: "watch".into(),
            origin: TaskReferenceOrigin {
                task: "run".into(),
                file: Some("apps/web/project.omni.yaml".into()),
            },
            plugin: None,
        };
        let json = serde_json::to_string(&reference).unwrap();
        let value: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(
            value,
            serde_json::json!({"$internal_project_root": {
                "project_root": "packages/shared",
                "task": "watch",
                "origin": {"task": "run", "file": "apps/web/project.omni.yaml"},
            }})
        );
        // The printed form is never accepted back as user config.
        assert!(parse(&json).is_err());
        assert!(
            parse(r#"{"$internal_project_root":{"task":"watch"}}"#).is_err()
        );
    }

    #[test]
    fn strings_are_parsed_strictly() {
        // The old unanchored regex silently truncated this to `a`.
        assert_eq!(
            parse(r#""a b""#).unwrap(),
            TaskDependencyConfiguration::Own { task: "a b".into() }
        );
        assert!(parse(r#""a#b#c""#).is_err());
        assert!(parse(r#""^p#t""#).is_err());
        assert!(parse(r#""""#).is_err());
        assert_eq!(
            parse(r#""lint:fix""#).unwrap(),
            TaskDependencyConfiguration::Own {
                task: "lint:fix".into()
            }
        );
    }

    #[test]
    fn plugin_scopes_parse_and_round_trip() {
        let scoped = parse(r#""native::build""#).unwrap();
        assert_eq!(
            scoped,
            TaskDependencyConfiguration::ScopedOwn {
                plugin: "native".into(),
                task: "build".into(),
            }
        );
        assert_eq!(
            serde_json::to_string(&scoped).unwrap(),
            r#""native::build""#
        );
        let upstream = parse(r#""^native::build""#).unwrap();
        assert_eq!(
            upstream,
            TaskDependencyConfiguration::ScopedUpstream {
                plugin: "native".into(),
                task: "build".into(),
            }
        );
        let cross = parse(r#""common#native::build""#).unwrap();
        assert_eq!(
            cross,
            TaskDependencyConfiguration::ScopedExplicitProject {
                project: "common".into(),
                plugin: "native".into(),
                task: "build".into(),
            }
        );
        assert_eq!(
            serde_json::to_string(&cross).unwrap(),
            r#""common#native::build""#
        );
        // The escaped form is the literal task name.
        assert_eq!(
            parse(r#""native\\:\\:build""#).unwrap(),
            TaskDependencyConfiguration::OwnLiteral {
                task: "native::build".into()
            }
        );
    }

    #[test]
    fn object_plugin_field_is_raw_and_structured() {
        let dc =
            parse(r#"{"project":"common","plugin":"native","task":"build"}"#)
                .unwrap();
        assert_eq!(
            dc,
            TaskDependencyConfiguration::ScopedExplicitProject {
                project: "common".into(),
                plugin: "native".into(),
                task: "build".into(),
            }
        );
        let own =
            parse(r#"{"plugin":"native","task":"build::debug"}"#).unwrap();
        assert_eq!(
            own,
            TaskDependencyConfiguration::ScopedOwn {
                plugin: "native".into(),
                task: "build::debug".into(),
            }
        );
        assert_eq!(
            serde_json::to_string(&own).unwrap(),
            r#""native::build\\:\\:debug""#
        );
    }

    #[test]
    fn hand_built_invalid_values_do_not_panic() {
        let bad = TaskDependencyConfiguration::Own {
            task: String::new(),
        };
        assert!(bad.to_string().contains("invalid"));
        assert!(serde_json::to_string(&bad).is_err());
    }

    #[test]
    fn schema_accepts_string_or_object() {
        let schema = schemars::schema_for!(TaskDependencyConfiguration);
        let v = serde_json::to_value(&schema).unwrap();
        assert_eq!(v["anyOf"].as_array().unwrap().len(), 2);
    }
}
