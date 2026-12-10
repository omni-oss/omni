use std::path::{Path, PathBuf};

use omni_configurations::ProjectConfiguration;
use omni_context::{ConfigLocation, Context, ContextSys, ProjectConfigEntry};
use omni_types::OmniPath;
use path_clean::clean;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::operations::plugin::PluginInspectionResponse;

// ── Request ───────────────────────────────────────────────────────────────────

/// Which project configurations to list besides the runnable projects.
///
/// Every flag only adds entries, so they combine with OR.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct ProjectListRequest {
    /// Also list configs marked `base: true`.
    #[serde(default)]
    pub include_base: bool,
    /// Also list configs reached only through `extends`.
    #[serde(default)]
    pub include_extended: bool,
    /// List every loaded config.
    #[serde(default)]
    pub all: bool,
}

impl ProjectListRequest {
    fn includes(&self, entry: &ProjectConfigEntry) -> bool {
        self.all
            || entry.is_runnable()
            || (self.include_base && entry.config.base)
            || (self.include_extended && !entry.discovered)
    }
}

/// Selects one loaded project configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProjectSelector {
    /// The config with this project name.
    Name(String),
    /// The config stored at this absolute path; callers resolve relative
    /// input before building the selector.
    Path(PathBuf),
}

// ── Response ──────────────────────────────────────────────────────────────────

/// A selected project configuration. `dir` and `file` are skipped on the
/// wire, so a deserialized response has an empty `dir` and no `file`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ProjectConfigResponse {
    pub config: ProjectConfiguration,
    /// The project's root directory. Location is not authored configuration,
    /// so it is not part of the wire shape.
    #[serde(skip)]
    #[schemars(skip)]
    pub dir: OmniPath,
    /// The config file, `None` for a virtual project. Not on the wire.
    #[serde(skip)]
    #[schemars(skip)]
    pub file: Option<PathBuf>,
    /// Non-fatal notes about the selection, such as other configs sharing
    /// the requested name.
    pub warnings: Vec<String>,
    /// Plugin inspection data when explicitly requested.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugins: Option<PluginInspectionResponse>,
}

impl ProjectConfigResponse {
    fn new(entry: ProjectConfigEntry) -> Self {
        Self {
            file: entry.file_path().map(Path::to_path_buf),
            dir: entry.root_dir,
            config: entry.config,
            warnings: Vec::new(),
            plugins: None,
        }
    }
}

/// A listed project configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProjectListEntry {
    pub name: String,
    /// Workspace-relative, `/`-separated path to the config file.
    pub path: String,
    /// Whether the config is marked `base: true`.
    pub base: bool,
    /// Whether project discovery found the config, as opposed to it being
    /// reached only through `extends`.
    pub discovered: bool,
}

// ── Handlers ─────────────────────────────────────────────────────────────────

/// List the project configurations selected by `req`, sorted by name and
/// path. With a default request only runnable projects are listed.
pub async fn handle_project_list<TSys: ContextSys>(
    ctx: &Context<TSys>,
    req: ProjectListRequest,
) -> eyre::Result<Vec<ProjectListEntry>> {
    let entries = ctx.load_project_config_entries().await?;

    let mut listed = entries
        .iter()
        .filter(|entry| req.includes(entry))
        .map(|entry| {
            Ok(ProjectListEntry {
                name: entry.config.name.clone(),
                path: workspace_relative_path(ctx.root_dir(), entry)?,
                base: entry.config.base,
                discovered: entry.discovered,
            })
        })
        .collect::<eyre::Result<Vec<_>>>()?;

    listed.sort_by(|a, b| (&a.name, &a.path).cmp(&(&b.name, &b.path)));

    Ok(listed)
}

/// Return the full configuration selected by `selector`.
///
/// Every loaded config is searched, including base templates and configs
/// reached only through `extends`. When a name matches several configs, a
/// single runnable project wins; two or more runnable projects are an error;
/// otherwise the first match by path is returned with a warning.
pub async fn handle_project_config<TSys: ContextSys>(
    ctx: &Context<TSys>,
    selector: ProjectSelector,
) -> eyre::Result<ProjectConfigResponse> {
    let entries = ctx.load_project_config_entries().await?;

    match selector {
        ProjectSelector::Name(name) => {
            select_by_name(ctx.root_dir(), entries, &name)
        }
        ProjectSelector::Path(path) => {
            select_by_path(ctx.sys(), entries, &path)
        }
    }
}

/// Like [`handle_project_config`], optionally attaching plugin inspection data.
pub async fn handle_project_config_with_plugins<TSys: ContextSys>(
    ctx: &Context<TSys>,
    selector: ProjectSelector,
    include_plugins: bool,
) -> eyre::Result<ProjectConfigResponse> {
    if !include_plugins {
        return handle_project_config(ctx, selector).await;
    }
    #[cfg(feature = "plugin-host")]
    {
        let (entries, retained) = ctx
            .load_project_config_entries_with_discovery_fresh()
            .await?;
        let mut response = match selector {
            ProjectSelector::Name(name) => {
                select_by_name(ctx.root_dir(), entries, &name)?
            }
            ProjectSelector::Path(path) => {
                select_by_path(ctx.sys(), entries, &path)?
            }
        };
        response.plugins =
            Some(crate::operations::plugin::handle_plugin_inspect_retained(
                ctx,
                retained.as_ref(),
            )?);
        Ok(response)
    }
    #[cfg(not(feature = "plugin-host"))]
    {
        let mut response = handle_project_config(ctx, selector).await?;
        response.plugins = Some(
            crate::operations::plugin::PluginInspectionResponse::no_runtime(),
        );
        Ok(response)
    }
}

fn select_by_name(
    root_dir: &Path,
    entries: Vec<ProjectConfigEntry>,
    name: &str,
) -> eyre::Result<ProjectConfigResponse> {
    let mut matches = entries
        .into_iter()
        .filter(|entry| entry.config.name == name)
        .map(|entry| {
            let path = workspace_relative_path(root_dir, &entry)?;
            Ok((path, entry))
        })
        .collect::<eyre::Result<Vec<_>>>()?;
    matches.sort_by(|(a, _), (b, _)| a.cmp(b));

    let (mut runnable, templates): (Vec<_>, Vec<_>) = matches
        .into_iter()
        .partition(|(_, entry)| entry.is_runnable());

    if runnable.len() > 1 {
        let paths = runnable
            .iter()
            .map(|(path, _)| path.as_str())
            .collect::<Vec<_>>();
        eyre::bail!(
            "duplicate project name '{name}' defined by: {}. Use --path to select one",
            paths.join(", ")
        );
    }

    if let Some((_, entry)) = runnable.pop() {
        return Ok(ProjectConfigResponse::new(entry));
    }

    let mut templates = templates.into_iter();
    let (selected_path, selected) = templates
        .next()
        .ok_or_else(|| eyre::eyre!("No project named '{}' found", name))?;
    let others = templates.map(|(path, _)| path).collect::<Vec<_>>();

    let mut response = ProjectConfigResponse::new(selected);
    if !others.is_empty() {
        response.warnings.push(format!(
            "multiple configurations named '{name}' found; showing {selected_path}. Other matches: {}. Use --path to select one",
            others.join(", ")
        ));
    }

    Ok(response)
}

fn select_by_path<TSys: ContextSys>(
    sys: &TSys,
    entries: Vec<ProjectConfigEntry>,
    path: &Path,
) -> eyre::Result<ProjectConfigResponse> {
    // The workspace root is canonicalized when the context loads (on Windows
    // that yields a `\\?\` verbatim path with long names), so compare
    // canonical forms rather than the caller's lexical path.
    let canonical =
        |p: &Path| sys.fs_canonicalize(p).unwrap_or_else(|_| clean(p));
    let path = canonical(path);

    entries
        .into_iter()
        .find(|entry| {
            entry
                .file_path()
                .is_some_and(|file| canonical(file) == path)
        })
        .map(ProjectConfigResponse::new)
        .ok_or_else(|| {
            eyre::eyre!("no loaded project configuration at {}", path.display())
        })
}

/// The entry's workspace-relative location: its config file, or for a
/// virtual project (which has no file) its root.
fn workspace_relative_path(
    root_dir: &Path,
    entry: &ProjectConfigEntry,
) -> eyre::Result<String> {
    let file = match &entry.location {
        ConfigLocation::File(file) => file,
        ConfigLocation::Virtual(key) => return Ok(key.root().to_string()),
    };
    let relative = file.strip_prefix(root_dir).map_err(|_| {
        eyre::eyre!(
            "project configuration {} is outside the workspace root {}",
            file.display(),
            root_dir.display()
        )
    })?;

    Ok(relative
        .components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/"))
}

#[cfg(test)]
mod tests {
    use omni_context::LogicalProjectKey;
    use omni_path_utils::{ProjectRootId, WorkspacePath};

    use super::*;

    fn virtual_entry(name: &str, root: &str) -> ProjectConfigEntry {
        ProjectConfigEntry::new_virtual(
            serde_json::from_value(serde_json::json!({ "name": name }))
                .unwrap(),
            PathBuf::from("/w").join(root).into(),
            LogicalProjectKey::new(ProjectRootId::new(
                WorkspacePath::parse(root).unwrap(),
            )),
        )
    }

    #[test]
    fn the_response_wire_shape_has_no_location_fields() {
        let response = ProjectConfigResponse::new(virtual_entry("v", "apps/v"));

        assert_eq!(response.dir.path().unwrap(), Path::new("/w/apps/v"));
        assert_eq!(response.file, None);
        let json = serde_json::to_value(&response).unwrap();
        let mut keys = json.as_object().unwrap().keys().collect::<Vec<_>>();
        keys.sort();
        assert_eq!(keys, ["config", "warnings"]);
        let schema =
            serde_json::to_value(schemars::schema_for!(ProjectConfigResponse))
                .unwrap();
        let props = schema["properties"].as_object().unwrap();
        assert!(!props.contains_key("dir") && !props.contains_key("file"));
    }

    #[test]
    fn virtual_project_is_listed_by_root_not_a_file_path() {
        let entry = virtual_entry("v", "apps/v");

        let path = workspace_relative_path(Path::new("/w"), &entry).unwrap();

        assert_eq!(path, "apps/v");
        assert!(ProjectListRequest::default().includes(&entry));
    }

    #[test]
    fn virtual_project_is_selectable_by_name_but_never_by_file_path() {
        let by_name = select_by_name(
            Path::new("/w"),
            vec![virtual_entry("v", "apps/v")],
            "v",
        )
        .unwrap();
        assert_eq!(by_name.config.name, "v");

        let by_path = select_by_path(
            &system_traits::impls::RealSys,
            vec![virtual_entry("v", "apps/v")],
            Path::new("/w/apps/v"),
        );
        assert!(by_path.is_err());
    }
}
