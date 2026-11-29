//! Neutral, dependency-free home for constants shared across omni crates: the
//! configuration file extensions omni recognizes, the `.omniignore` name, and
//! the `<stem>.omni.{ext}` manifest name templates.
//!
//! Crate-specific constants (cache/scratch directory names, environment-variable
//! names, regexes) stay in their owning crates; only the values that must agree
//! across subsystems live here.

/// The file extensions omni recognizes for hand-authored configuration, in
/// discovery priority order. The binary cache format is deliberately excluded:
/// it is a machine-only representation, never a configuration manifest.
pub const SUPPORTED_CONFIG_EXTS: &[&str] = &["yml", "yaml", "json", "toml"];

/// The per-directory ignore file honored by configuration discovery.
pub const OMNI_IGNORE: &str = ".omniignore";

/// The workspace-relative root of all omni-managed state.
pub const OMNI_DIR: &str = ".omni";

/// Directory segments that live directly under [`OMNI_DIR`]. Both the code that
/// writes into `.omni/` and any code that needs to name those locations (for
/// example ignore-file management) read these, so the two never drift.
pub const CACHE_SEGMENT: &str = "cache";
pub const SCRATCH_SEGMENT: &str = "scratch";
pub const TRACE_SEGMENT: &str = "trace";
pub const LOCKS_SEGMENT: &str = "locks";
pub const SOURCES_SEGMENT: &str = "sources";

/// Segments nested under `.omni/sources/`. The store holds commit-keyed
/// checkouts, `.pending` holds in-progress clones awaiting an atomic publish
/// into the store, and `refs` holds the per-subsystem reference sets that drive
/// garbage collection. Both the code that writes these locations and any code
/// that names them (ignore-file management, garbage collection) read these, so
/// the two never drift.
pub const STORE_SEGMENT: &str = "store";
pub const PENDING_SEGMENT: &str = ".pending";
pub const REFS_SEGMENT: &str = "refs";

/// The single committed lockfile that pins every remote source in a workspace,
/// kept at `.omni/sources/lock.json` and shared across all subsystems.
pub const SOURCE_LOCKFILE_NAME: &str = "lock.json";

/// The workspace-local advisory lock file that guards the load-modify-save of
/// [`SOURCE_LOCKFILE_NAME`], kept alongside it at `.omni/sources/lock.json.lock`.
/// Unlike the lockfile it guards, this is machine-only state and is never
/// committed, so ignore management keeps it excluded.
pub const SOURCE_LOCKFILE_LOCK_NAME: &str = "lock.json.lock";

/// The generator session document that remembers inputs and targets, kept at
/// `<output>/.omni/generator.json`. One output directory may commit its session;
/// the additive `.chain` chain marker and `.lock` guard written beside it are
/// machine-only and never committed.
pub const GENERATOR_SESSION_FILE: &str = "generator.json";

/// `.omni/` subdirectories composed from [`OMNI_DIR`] and the segments above.
pub const OMNI_CACHE_DIR: &str = ".omni/cache";
pub const OMNI_SCRATCH_DIR: &str = ".omni/scratch";
pub const OMNI_TRACE_DIR: &str = ".omni/trace";
pub const OMNI_LOCKS_DIR: &str = ".omni/locks";
pub const OMNI_SOURCES_DIR: &str = ".omni/sources";

/// Ignore files omni maintains by default when a workspace does not configure
/// its own list. `.omniignore` and `.ignore` are also honored by configuration
/// discovery, so naming them here keeps discovery and ignore management aligned.
pub const GITIGNORE: &str = ".gitignore";
pub const IGNORE: &str = ".ignore";
pub const DEFAULT_IGNORE_FILES: &[&str] = &[GITIGNORE, IGNORE, OMNI_IGNORE];

/// `<stem>.omni.{ext}` manifest name templates. `{ext}` is expanded with
/// [`config_file_names`] (or a caller-chosen extension via `str::replace`).
pub const WORKSPACE_OMNI: &str = "workspace.omni.{ext}";
pub const WORKTREE_OMNI: &str = "worktree.omni.{ext}";

/// Machine-local policy is not an ordinary task input or manifest.
pub fn is_worktree_configuration_name(name: &str) -> bool {
    name.strip_prefix(WORKTREE_OMNI.trim_end_matches("{ext}"))
        .is_some_and(|ext| SUPPORTED_CONFIG_EXTS.contains(&ext))
}
pub const PROJECT_OMNI: &str = "project.omni.{ext}";
pub const GENERATOR_OMNI: &str = "generator.omni.{ext}";
pub const TOOL_OMNI: &str = "tool.omni.{ext}";
pub const PLUGIN_OMNI: &str = "plugin.omni.{ext}";
pub const PROJECTION_OMNI: &str = "projection.omni.{ext}";
pub const PACK_OMNI: &str = "pack.omni.{ext}";
pub const REMOTE_CACHE_OMNI: &str = "remote-cache.omni.{ext}";

/// The manifest templates that make up omni's control plane. Projecting a
/// source entry onto any of these is refused unless explicitly allowed.
pub const CONTROL_PLANE_MANIFESTS: &[&str] = &[
    WORKSPACE_OMNI,
    PROJECT_OMNI,
    TOOL_OMNI,
    GENERATOR_OMNI,
    PLUGIN_OMNI,
];

/// Expand a `{ext}` manifest template across every supported configuration
/// extension, yielding the concrete file names in discovery priority order.
pub fn config_file_names(template: &str) -> Vec<String> {
    SUPPORTED_CONFIG_EXTS
        .iter()
        .map(|ext| template.replace("{ext}", ext))
        .collect()
}

/// The text that replaces a redacted value in logs, diagnostics and dry-run
/// output. Every omni surface uses this one value.
pub const REDACTED_PLACEHOLDER: &str = "<redacted>";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_file_names_expand_every_extension_in_order() {
        assert_eq!(
            config_file_names(GENERATOR_OMNI),
            vec![
                "generator.omni.yml",
                "generator.omni.yaml",
                "generator.omni.json",
                "generator.omni.toml",
            ]
        );
    }

    #[test]
    fn every_template_carries_the_ext_placeholder() {
        for template in [
            WORKSPACE_OMNI,
            PROJECT_OMNI,
            GENERATOR_OMNI,
            TOOL_OMNI,
            PLUGIN_OMNI,
            PROJECTION_OMNI,
            REMOTE_CACHE_OMNI,
        ] {
            assert!(
                template.contains("{ext}"),
                "template `{template}` must carry an `{{ext}}` placeholder"
            );
        }
    }

    #[test]
    fn control_plane_manifests_are_the_config_loading_stems() {
        assert_eq!(
            CONTROL_PLANE_MANIFESTS,
            &[
                WORKSPACE_OMNI,
                PROJECT_OMNI,
                TOOL_OMNI,
                GENERATOR_OMNI,
                PLUGIN_OMNI
            ]
        );
    }

    #[test]
    fn composed_omni_dirs_are_the_root_joined_with_their_segment() {
        for (composed, segment) in [
            (OMNI_CACHE_DIR, CACHE_SEGMENT),
            (OMNI_SCRATCH_DIR, SCRATCH_SEGMENT),
            (OMNI_TRACE_DIR, TRACE_SEGMENT),
            (OMNI_LOCKS_DIR, LOCKS_SEGMENT),
            (OMNI_SOURCES_DIR, SOURCES_SEGMENT),
        ] {
            assert_eq!(composed, format!("{OMNI_DIR}/{segment}"));
        }
    }

    #[test]
    fn default_ignore_files_are_the_three_named_files() {
        assert_eq!(
            DEFAULT_IGNORE_FILES,
            &[".gitignore", ".ignore", ".omniignore"]
        );
    }

    #[test]
    fn sources_nested_segments_have_their_expected_names() {
        assert_eq!(STORE_SEGMENT, "store");
        assert_eq!(PENDING_SEGMENT, ".pending");
        assert_eq!(REFS_SEGMENT, "refs");
        assert_eq!(SOURCE_LOCKFILE_NAME, "lock.json");
        assert_eq!(SOURCE_LOCKFILE_LOCK_NAME, "lock.json.lock");
        assert_eq!(GENERATOR_SESSION_FILE, "generator.json");
    }

    #[test]
    fn advisory_lock_name_is_the_lockfile_name_with_a_lock_suffix() {
        assert_eq!(
            SOURCE_LOCKFILE_LOCK_NAME,
            format!("{SOURCE_LOCKFILE_NAME}.lock")
        );
    }
}
