use omni_constants::{
    GENERATOR_SESSION_FILE, OMNI_CACHE_DIR, OMNI_DIR, OMNI_LOCKS_DIR,
    OMNI_SCRATCH_DIR, OMNI_SOURCES_DIR, OMNI_TRACE_DIR, REMOTE_CACHE_OMNI,
    SOURCE_LOCKFILE_LOCK_NAME, SOURCE_LOCKFILE_NAME, WORKTREE_OMNI,
};
use omni_ignore_core::{IgnoreContributor, IgnorePattern};

/// Emits the ordered set of patterns for omni's own state under `.omni/`. The
/// patterns are built from the same `omni_constants` segments the subsystems use
/// to write those paths, so a rename moves the writer and the ignore pattern
/// together. The `sources/lock.json` keep-rule is emitted right after the base
/// it re-includes and must never be reordered ahead of it. Its advisory lock
/// guard (`sources/lock.json.lock`) follows the keep-rule so the machine-only
/// lock file stays ignored even though the committed lockfile beside it does not.
/// Generator sessions are committed per output directory, so their `.chain`
/// marker and `.lock` guard use unanchored patterns and are ignored at any
/// depth; the session document itself stays trackable.
pub struct InternalContributor;

impl InternalContributor {
    fn lines() -> Vec<String> {
        let remote_cache = REMOTE_CACHE_OMNI.replace("{ext}", "*");
        vec![
            format!("/{OMNI_CACHE_DIR}/**"),
            format!("/{OMNI_LOCKS_DIR}/**"),
            format!("/{OMNI_DIR}/{remote_cache}"),
            format!("/{OMNI_SCRATCH_DIR}/**"),
            format!("/{OMNI_SOURCES_DIR}/**"),
            format!("!/{OMNI_SOURCES_DIR}/{SOURCE_LOCKFILE_NAME}"),
            format!("/{OMNI_SOURCES_DIR}/{SOURCE_LOCKFILE_LOCK_NAME}"),
            format!("/{OMNI_TRACE_DIR}/**"),
            format!("/{}", WORKTREE_OMNI.replace("{ext}", "*")),
            format!("**/{OMNI_DIR}/{GENERATOR_SESSION_FILE}.chain"),
            format!("**/{OMNI_DIR}/{GENERATOR_SESSION_FILE}.lock"),
        ]
    }
}

#[async_trait::async_trait]
impl IgnoreContributor for InternalContributor {
    fn name(&self) -> &'static str {
        "internal"
    }

    async fn patterns(&self) -> eyre::Result<Vec<IgnorePattern>> {
        Self::lines()
            .iter()
            .map(|line| IgnorePattern::raw(line).map_err(eyre::Report::from))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    #[tokio::test]
    async fn emits_the_expected_ordered_patterns() {
        let patterns = InternalContributor.patterns().await.unwrap();
        let lines: Vec<&str> =
            patterns.iter().map(IgnorePattern::as_str).collect();

        assert_eq!(
            lines,
            vec![
                "/.omni/cache/**",
                "/.omni/locks/**",
                "/.omni/remote-cache.omni.*",
                "/.omni/scratch/**",
                "/.omni/sources/**",
                "!/.omni/sources/lock.json",
                "/.omni/sources/lock.json.lock",
                "/.omni/trace/**",
                "/worktree.omni.*",
                "**/.omni/generator.json.chain",
                "**/.omni/generator.json.lock",
            ]
        );
    }

    #[tokio::test]
    async fn excludes_the_remote_cache_service_directory() {
        let lines = InternalContributor::lines();
        assert!(!lines.iter().any(|l| l.contains("remote_cache")));
    }

    #[tokio::test]
    async fn keep_rule_follows_its_base_pattern() {
        let lines = InternalContributor::lines();
        let base = lines.iter().position(|l| l == "/.omni/sources/**").unwrap();
        let keep = lines
            .iter()
            .position(|l| l == "!/.omni/sources/lock.json")
            .unwrap();
        assert_eq!(keep, base + 1);
    }

    #[tokio::test]
    async fn patterns_are_derived_from_constants() {
        let lines = InternalContributor::lines();
        assert_eq!(lines[0], format!("/{OMNI_CACHE_DIR}/**"));
        assert_eq!(lines[4], format!("/{OMNI_SOURCES_DIR}/**"));
        assert_eq!(
            lines[5],
            format!("!/{OMNI_SOURCES_DIR}/{SOURCE_LOCKFILE_NAME}")
        );
        assert_eq!(
            lines[6],
            format!("/{OMNI_SOURCES_DIR}/{SOURCE_LOCKFILE_LOCK_NAME}")
        );
        assert_eq!(
            lines[9],
            format!("**/{OMNI_DIR}/{GENERATOR_SESSION_FILE}.chain")
        );
        assert_eq!(
            lines[10],
            format!("**/{OMNI_DIR}/{GENERATOR_SESSION_FILE}.lock")
        );
    }

    fn gitignore_matcher() -> ignore::gitignore::Gitignore {
        let mut builder =
            ignore::gitignore::GitignoreBuilder::new(Path::new("/workspace"));
        for line in InternalContributor::lines() {
            builder.add_line(None, &line).unwrap();
        }
        builder.build().unwrap()
    }

    #[test]
    fn nested_generator_session_sidecars_are_ignored_but_the_session_is_not() {
        let matcher = gitignore_matcher();
        for sidecar in [
            "crates/foo/.omni/generator.json.chain",
            "crates/foo/.omni/generator.json.lock",
        ] {
            assert!(
                matcher
                    .matched_path_or_any_parents(sidecar, false)
                    .is_ignore(),
                "`{sidecar}` should be ignored"
            );
        }

        for tracked in
            ["crates/foo/.omni/generator.json", ".omni/generator.json"]
        {
            assert!(
                matcher
                    .matched_path_or_any_parents(tracked, false)
                    .is_none(),
                "`{tracked}` should stay trackable"
            );
        }
    }

    #[test]
    fn root_generator_session_sidecars_are_ignored() {
        let matcher = gitignore_matcher();
        for sidecar in
            [".omni/generator.json.chain", ".omni/generator.json.lock"]
        {
            assert!(
                matcher
                    .matched_path_or_any_parents(sidecar, false)
                    .is_ignore(),
                "`{sidecar}` should be ignored"
            );
        }
    }
}
