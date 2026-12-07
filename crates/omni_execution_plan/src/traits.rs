use std::{
    collections::BTreeSet,
    error::Error,
    path::{Path, PathBuf},
};

use omni_configurations::MetaConfiguration;
use omni_core::{Project, ProjectGraph, TaskExecutionNode, TaskKey};
use omni_glob::GlobPatterns;
use omni_types::OmniPath;

use crate::{Call, ProjectSelector, ScmAffectedFilter};

/// A shared empty include/exclude set to return when a task has no cache info,
/// so [`Context::get_cache_input_files`] can hand back a reference in that case.
pub fn empty_cache_input_files() -> &'static GlobPatterns<OmniPath> {
    static EMPTY: std::sync::LazyLock<GlobPatterns<OmniPath>> =
        std::sync::LazyLock::new(GlobPatterns::default);
    &EMPTY
}

/// The result of selecting tasks: the canonical tasks the request matched
/// directly, and the expanded plan (matches plus their dependencies and, when
/// asked, dependents).
#[derive(Debug, Clone)]
pub struct ExecutionSelection {
    /// Canonical tasks that matched the selectors and filters, before any
    /// expansion. Each appears once, whatever mix of aliases, canonical names
    /// and patterns selected it.
    pub direct: Vec<TaskKey>,
    pub plan: Vec<Vec<TaskExecutionNode>>,
}

pub trait ExecutionPlanProvider {
    type Error: Error + Send + Sync + 'static;

    #[allow(clippy::result_large_err, clippy::too_many_arguments)]
    fn get_execution_selection(
        &self,
        call: &Call,
        project_filters: &[ProjectSelector],
        dir_filters: &[&str],
        meta_filter: Option<&str>,
        scm_affected_filter: Option<&ScmAffectedFilter>,
        ignore_deps: bool,
        with_dependents: bool,
    ) -> Result<ExecutionSelection, Self::Error>;

    #[allow(clippy::result_large_err, clippy::too_many_arguments)]
    fn get_execution_plan(
        &self,
        call: &Call,
        project_filters: &[ProjectSelector],
        dir_filters: &[&str],
        meta_filter: Option<&str>,
        scm_affected_filter: Option<&ScmAffectedFilter>,
        ignore_deps: bool,
        with_dependents: bool,
    ) -> Result<Vec<Vec<TaskExecutionNode>>, Self::Error> {
        Ok(self
            .get_execution_selection(
                call,
                project_filters,
                dir_filters,
                meta_filter,
                scm_affected_filter,
                ignore_deps,
                with_dependents,
            )?
            .plan)
    }
}

pub trait ProjectFilter {
    type Error;

    fn should_include_project(
        &self,
        project: &Project,
    ) -> Result<bool, Self::Error>;
}

pub trait TaskFilter {
    type Error;

    fn should_include_task(
        &self,
        node: &TaskExecutionNode,
    ) -> Result<bool, Self::Error>;
}

pub trait Context {
    type Error: Error + Send + Sync + 'static;

    fn get_project_meta_config(
        &self,
        project_name: &str,
    ) -> Option<&MetaConfiguration>;

    fn get_task_meta_config(
        &self,
        project_name: &str,
        task_name: &str,
    ) -> Option<&MetaConfiguration>;

    fn get_cache_input_files(
        &self,
        project_name: &str,
        task_name: &str,
    ) -> &GlobPatterns<OmniPath>;

    fn get_project_graph(&self) -> Result<ProjectGraph, Self::Error>;
    fn projects(&self) -> &[Project];
    fn root_dir(&self) -> &Path;

    /// Project-level dependents for affected selection. `None` means the
    /// context has no plugin evidence and the existing task-edge expansion is
    /// unchanged.
    fn impacted_projects(
        &self,
        _changed_workspace_paths: &[PathBuf],
    ) -> Result<Option<BTreeSet<String>>, Self::Error> {
        Ok(None)
    }
}
