//! Source-free static validation for plugin activation entries and manifests.
//!
//! Everything here operates on already-parsed values: no source is read, no
//! manifest is fetched. That keeps a disabled entry's structural errors
//! reportable without materializing anything.

use std::borrow::Borrow;

use maps::{Map, OrderedMap};
use omni_source_configurations::SourceConfig;
use serde_validate::{Validate, declare_adapter};

use crate::{
    entry::{PluginEntryBase, PluginSourceConfiguration},
    manifest::{
        ParticipationMode, PluginHook, PluginManifest, ProjectDiscoveryModule,
    },
};

/// A source-independent manifest declaration error.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct ManifestValidationError {
    message: String,
}

impl ManifestValidationError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

/// The segment grammar shared by canonical plugin names and consumer aliases:
/// one optional `@scope/` segment plus one name segment, each drawn from
/// `[A-Za-z0-9._-]+`.
fn valid_segment(segment: &str) -> bool {
    !segment.is_empty()
        && segment
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

/// Whether `value` is a valid plugin name or explicit consumer id.
///
/// `::` is reserved for system-composed parent/child hierarchies, so neither
/// form accepts it. NUL, whitespace and empty segments are rejected by the
/// segment grammar.
pub(crate) fn is_valid_plugin_name(value: &str) -> bool {
    match value.strip_prefix('@') {
        Some(rest) => {
            let mut parts = rest.split('/');
            matches!(
                (parts.next(), parts.next(), parts.next()),
                (Some(scope), Some(name), None)
                    if valid_segment(scope) && valid_segment(name)
            )
        }
        None => valid_segment(value),
    }
}

fn has_glob_metacharacters(value: &str) -> bool {
    value.contains(['*', '?', '[', ']', '{', '}'])
}

fn validate_artifact_relative(
    value: &str,
    field: &str,
) -> Result<(), ManifestValidationError> {
    if value.is_empty() {
        return Err(ManifestValidationError::new(format!(
            "plugin manifest `{field}` must not be empty"
        )));
    }
    if value.contains('\0') {
        return Err(ManifestValidationError::new(format!(
            "plugin manifest `{field}` must not contain NUL"
        )));
    }
    let bytes = value.as_bytes();
    if value.starts_with('/')
        || value.starts_with('\\')
        || (bytes.len() >= 2
            && bytes[1] == b':'
            && (bytes[0] as char).is_ascii_alphabetic())
    {
        return Err(ManifestValidationError::new(format!(
            "plugin manifest `{field}` must be artifact-relative, not absolute: `{value}`"
        )));
    }
    if value.split(['/', '\\']).any(|part| part == "..") {
        return Err(ManifestValidationError::new(format!(
            "plugin manifest `{field}` must not escape the artifact directory: `{value}`"
        )));
    }
    Ok(())
}

/// Normalize an artifact-relative path used by a plugin manifest or a git
/// source `subdir`.
///
/// Trailing/duplicate separators and `.` segments are removed. Backslashes,
/// NUL, absolute/drive-prefixed values, `..` and an empty result are rejected.
/// The returned value is the one stored in descriptors and artifact identity.
pub fn normalize_artifact_relative(
    value: &str,
    field: &str,
) -> Result<String, ManifestValidationError> {
    if value.is_empty() {
        return Err(ManifestValidationError::new(format!(
            "plugin `{field}` must not be empty"
        )));
    }
    if value.contains('\0') {
        return Err(ManifestValidationError::new(format!(
            "plugin `{field}` must not contain NUL"
        )));
    }
    if value.contains('\\') {
        return Err(ManifestValidationError::new(format!(
            "plugin `{field}` must use `/` separators: `{value}`"
        )));
    }
    let bytes = value.as_bytes();
    if value.starts_with('/')
        || (bytes.len() >= 2
            && bytes[1] == b':'
            && (bytes[0] as char).is_ascii_alphabetic())
    {
        return Err(ManifestValidationError::new(format!(
            "plugin `{field}` must be artifact-relative, not absolute: `{value}`"
        )));
    }
    let mut parts = Vec::new();
    for part in value.split('/') {
        match part {
            "" | "." => continue,
            ".." => {
                return Err(ManifestValidationError::new(format!(
                    "plugin `{field}` must not escape the artifact directory: `{value}`"
                )));
            }
            part => parts.push(part),
        }
    }
    if parts.is_empty() {
        return Err(ManifestValidationError::new(format!(
            "plugin `{field}` must name a file or directory: `{value}`"
        )));
    }
    let normalized = parts.join("/");
    let bytes = normalized.as_bytes();
    if normalized.starts_with('/')
        || (bytes.len() >= 2
            && bytes[1] == b':'
            && (bytes[0] as char).is_ascii_alphabetic())
    {
        return Err(ManifestValidationError::new(format!(
            "plugin `{field}` must be artifact-relative after normalization: `{value}`"
        )));
    }
    Ok(normalized)
}

fn validate_marker(marker: &str) -> Result<(), ManifestValidationError> {
    let invalid = marker.is_empty()
        || marker == "."
        || marker == ".."
        || marker.contains('\0')
        || marker.contains(['/', '\\', '*', '?', '[', ']', '{', '}']);
    if invalid {
        return Err(ManifestValidationError::new(format!(
            "plugin manifest discovery marker must be a literal filename: `{marker}`"
        )));
    }
    Ok(())
}

fn validate_rooted_input(
    input: &str,
    side: &str,
) -> Result<(), ManifestValidationError> {
    let rooted = input
        .strip_prefix("@project/")
        .or_else(|| input.strip_prefix("@workspace/"));
    match rooted {
        Some(rest)
            if !rest.is_empty()
                && !rest.split('/').any(|part| part == "." || part == "..") =>
        {
            Ok(())
        }
        _ => Err(ManifestValidationError::new(format!(
            "plugin manifest discovery inputs `{side}` entry must be rooted at \
             `@project/` or `@workspace/` and must not contain `.`/`..` \
             segments: `{input}`"
        ))),
    }
}

/// The wire identity of the only v0 module. The closed struct key is the
/// module identity; there is no separate `name` field.
const PROJECT_DISCOVERY_MODULE: &str = "project_discovery";

fn validate_project_discovery_module(
    manifest_name: &str,
    module: &ProjectDiscoveryModule,
) -> Result<(), ManifestValidationError> {
    if module.api.trim().is_empty() {
        return Err(ManifestValidationError::new(format!(
            "plugin manifest module `{PROJECT_DISCOVERY_MODULE}` must declare \
             a non-empty `api` semver range"
        )));
    }

    if let Some(participation) = &module.participation
        && participation.mode == ParticipationMode::ResolutionOnly
    {
        if !module.hooks.contains(&PluginHook::ResolveDependencies) {
            return Err(ManifestValidationError::new(format!(
                "module `{PROJECT_DISCOVERY_MODULE}` declares resolution-only \
                 participation but does not implement `resolve-dependencies`"
            )));
        }
        if module.hooks.contains(&PluginHook::InferProjects) {
            return Err(ManifestValidationError::new(format!(
                "module `{PROJECT_DISCOVERY_MODULE}` declares resolution-only \
                 participation and must not implement `infer-projects`"
            )));
        }
        if participation.roots.is_none() {
            return Err(ManifestValidationError::new(format!(
                "module `{PROJECT_DISCOVERY_MODULE}` declares resolution-only \
                 participation but is missing required `roots` \
                 (`all-approved` or `marked`)"
            )));
        }
    }

    for (slot, dependency) in &module.dependencies {
        if slot.trim().is_empty() {
            return Err(ManifestValidationError::new(
                "plugin manifest dependency slot must not be empty",
            ));
        }
        if !is_valid_plugin_name(&dependency.plugin) {
            return Err(ManifestValidationError::new(format!(
                "plugin manifest dependency `{slot}` names an invalid plugin \
                 `{}`; use the `@scope/name` convention",
                dependency.plugin
            )));
        }
        let (claims, contributions) = dependency.read.grants();
        if !claims && !contributions {
            return Err(ManifestValidationError::new(format!(
                "plugin manifest dependency `{slot}` has an all-false `read` \
                 object; grant `claims`, `contributions`, or both, or omit \
                 `read` for claims-only"
            )));
        }
        if contributions && !module.hooks.contains(&PluginHook::InferProjects) {
            return Err(ManifestValidationError::new(format!(
                "plugin manifest dependency `{slot}` grants `contributions` \
                 but module `{PROJECT_DISCOVERY_MODULE}` does not implement \
                 `infer-projects`"
            )));
        }
    }

    // Only `publishes` is owner-checked: `consumes` may reference another
    // plugin's extension namespace. Ownership is the manifest's canonical name
    // compared exactly and case-sensitively, never an activation id or alias.
    for system in &module.package_systems.publishes {
        if let Some(owner) = system.owner()
            && owner != manifest_name
        {
            return Err(ManifestValidationError::new(format!(
                "plugin manifest publishes package system `{system}` owned by \
                 `{owner}`, but the manifest name is `{manifest_name}`; an \
                 extension must be owned by the plugin's canonical name"
            )));
        }
    }

    if let Some(discovery) = &module.discovery {
        for marker in &discovery.markers {
            validate_marker(marker)?;
        }
        for input in &discovery.inputs.include {
            validate_rooted_input(input, "include")?;
        }
        for input in &discovery.inputs.exclude {
            validate_rooted_input(input, "exclude")?;
        }
    }

    Ok(())
}

/// Validates the static declarations of a manifest.
pub(crate) fn validate_manifest_declarations(
    manifest: &PluginManifest,
) -> Result<(), ManifestValidationError> {
    if !is_valid_plugin_name(&manifest.name) {
        return Err(ManifestValidationError::new(format!(
            "invalid plugin name `{}`: use the `@scope/name` convention with \
             `[A-Za-z0-9._-]` segments; `::` is reserved",
            manifest.name
        )));
    }
    if manifest.version.trim().is_empty() {
        return Err(ManifestValidationError::new(
            "plugin manifest `version` must not be empty",
        ));
    }
    if manifest.protocol.trim().is_empty() {
        return Err(ManifestValidationError::new(
            "plugin manifest `protocol` must not be empty",
        ));
    }
    validate_artifact_relative(&manifest.entry, "entry")?;

    if let Some(module) = &manifest.modules.project_discovery {
        validate_project_discovery_module(&manifest.name, module)?;
    }

    Ok(())
}

/// Validates consumer bindings against a known manifest.
///
/// The manifest owns the author-defined slot names; a binding to a slot the
/// consumer does not declare is a configuration error. The bound target is a
/// consumer alias or canonical name, so it uses the same plugin-name grammar.
/// Cross-activation target existence is P09/P06's job once manifests are read.
pub fn validate_manifest_bindings(
    manifest: &PluginManifest,
    bindings: &Map<String, String>,
) -> Result<(), ManifestValidationError> {
    let dependencies = manifest
        .modules
        .project_discovery
        .as_ref()
        .map(|module| &module.dependencies);
    for (slot, target) in bindings {
        if !dependencies
            .is_some_and(|dependencies| dependencies.contains_key(slot))
        {
            return Err(ManifestValidationError::new(format!(
                "plugin binding slot `{slot}` is not declared in the \
                 manifest's `modules.{PROJECT_DISCOVERY_MODULE}.dependencies`"
            )));
        }
        if !is_valid_plugin_name(target) {
            return Err(ManifestValidationError::new(format!(
                "plugin binding `{slot}` names an invalid plugin `{target}`; \
                 use the `@scope/name` convention"
            )));
        }
    }
    Ok(())
}

/// The dependency bindings carried by every module activation.
///
/// Today only `project_discovery` exists; adding a module means adding a closed
/// struct field, not iterating an open map.
fn module_dependency_bindings(
    base: &PluginEntryBase,
) -> impl Iterator<Item = (&str, &str)> {
    base.modules
        .project_discovery
        .iter()
        .flat_map(|module| module.dependency_bindings.iter())
        .map(|(slot, target)| (slot.as_str(), target.as_str()))
}

/// Validates the workspace plugin list without reading any source.
pub fn validate_plugin_entries(
    entries: &[PluginSourceConfiguration],
) -> Result<(), String> {
    for (index, entry) in entries.iter().enumerate() {
        let location = format!("plugins[{index}] ({})", entry.locator());

        if let Some(id) = entry.declared_id()
            && !is_valid_plugin_name(id)
        {
            return Err(format!(
                "Invalid plugin id `{id}` at {location}: use the `@scope/name` \
                 convention with `[A-Za-z0-9._-]` segments; `::` is reserved"
            ));
        }

        if let Some(name) = entry.canonical_name()
            && !is_valid_plugin_name(name)
        {
            return Err(format!(
                "Invalid plugin name `{name}` at {location}: use the \
                 `@scope/name` convention with `[A-Za-z0-9._-]` segments; `::` \
                 is reserved"
            ));
        }

        if let Some(subdir) = entry.git_subdir() {
            if let Err(err) = validate_artifact_relative(subdir, "subdir") {
                return Err(format!("{err} at {location}"));
            }
            if has_glob_metacharacters(subdir) {
                return Err(format!(
                    "A plugin git source `subdir` must be a literal directory, \
                     not a discovery glob: `{subdir}` at {location}"
                ));
            }
        }

        if let PluginSourceConfiguration::External(SourceConfig::Local(local)) =
            entry
        {
            if local.path.as_slice().is_some() {
                return Err(format!(
                    "A plugin local source must be a single directory at \
                     {location}: `path` must be one string, not a list"
                ));
            }
            let path =
                local.path.iter().next().map(String::as_str).unwrap_or("");
            if path.is_empty() {
                return Err(format!(
                    "A plugin local source `path` must not be empty at {location}"
                ));
            }
            if has_glob_metacharacters(path) {
                return Err(format!(
                    "A plugin local source `path` must be a literal directory, \
                     not a discovery glob: `{path}` at {location}"
                ));
            }
        }

        for (slot, binding) in module_dependency_bindings(entry.base()) {
            if slot.trim().is_empty() || binding.trim().is_empty() {
                return Err(format!(
                    "Plugin dependency binding `{slot}` at {location} must name \
                     a non-empty effective id"
                ));
            }
            if !is_valid_plugin_name(binding) {
                return Err(format!(
                    "Plugin dependency binding `{slot}` at {location} names an \
                     invalid plugin `{binding}`; use the `@scope/name` \
                     convention"
                ));
            }
        }
    }

    // Effective ids must be unique across enabled activations. Disabled
    // entries reserve nothing, and an external entry without an explicit id
    // stays unknown until P09 reads its manifest.
    let mut known: OrderedMap<&str, (usize, String)> = OrderedMap::new();
    for (index, entry) in entries.iter().enumerate() {
        if !entry.is_enabled() {
            continue;
        }
        let Some(id) = entry.effective_id() else {
            continue;
        };
        let location = format!("plugins[{index}] ({})", entry.locator());
        if let Some((previous_index, previous_locator)) = known.get(id) {
            return Err(format!(
                "Duplicate plugin effective id `{id}`: \
                 plugins[{previous_index}] ({previous_locator}) and {location}\n\
                 Assign a distinct explicit `id` to one of these activations."
            ));
        }
        known.insert(id, (index, entry.locator()));
    }

    // Bindings must name an enabled effective id when the enabled set is
    // statically complete. An unknown external inferred id defers to P09; a
    // disabled id always reserves nothing.
    let mut disabled: OrderedMap<&str, ()> = OrderedMap::new();
    for entry in entries.iter().filter(|entry| !entry.is_enabled()) {
        if let Some(id) = entry.effective_id() {
            disabled.insert(id, ());
        }
    }
    let complete = entries
        .iter()
        .filter(|entry| entry.is_enabled())
        .all(|entry| entry.effective_id().is_some());

    for (index, entry) in entries.iter().enumerate() {
        if !entry.is_enabled() {
            continue;
        }
        let location = format!("plugins[{index}] ({})", entry.locator());
        for (slot, target) in module_dependency_bindings(entry.base()) {
            if known.contains_key(target) {
                continue;
            }
            if complete {
                if disabled.contains_key(target) {
                    return Err(format!(
                        "Plugin dependency binding `{slot}` at {location} names \
                         the disabled activation `{target}`; disabled \
                         activations reserve no effective id"
                    ));
                }
                return Err(format!(
                    "Plugin dependency binding `{slot}` at {location} names the \
                     unknown effective id `{target}`; no enabled activation has \
                     that id"
                ));
            }
        }
    }

    Ok(())
}

/// Serde adapter that validates the workspace `plugins` list at parse time.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct PluginSourcesValidator;

impl<T: Borrow<Vec<PluginSourceConfiguration>>> Validate<T>
    for PluginSourcesValidator
{
    fn validate(value: &T) -> Result<(), String> {
        validate_plugin_entries(value.borrow())
    }
}

declare_adapter!(
    module: validate_plugin_sources,
    target: Vec<PluginSourceConfiguration>,
    adapter: PluginSourcesValidator,
);

#[cfg(test)]
mod pipeline_tests {
    use super::*;

    #[test]
    fn plugin_sources_validate_empty() {
        let empty: Vec<PluginSourceConfiguration> = Vec::new();
        assert!(PluginSourcesValidator::validate(&empty).is_ok());
    }
}

#[cfg(test)]
mod artifact_path_tests {
    use super::normalize_artifact_relative;

    #[test]
    fn artifact_paths_normalize_only_safe_segments() {
        assert_eq!(
            normalize_artifact_relative("plugins/frontend/", "subdir").unwrap(),
            "plugins/frontend"
        );
        assert_eq!(
            normalize_artifact_relative("dist//./plugin.wasm", "entry")
                .unwrap(),
            "dist/plugin.wasm"
        );
        for invalid in [
            "", ".", "..", "../x", "/x", "C:/x", "./C:/x", "a\\b", "a\0b",
        ] {
            assert!(
                normalize_artifact_relative(invalid, "entry").is_err(),
                "{invalid:?} should be rejected"
            );
        }
    }
}
