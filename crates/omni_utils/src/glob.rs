//! Process-wide memoization of compiled [`GlobSet`]s.
//!
//! Compiling a set of glob patterns is expensive: every pattern is parsed and
//! translated into a regex, and the combined set is compiled into a matching
//! automaton. Several hot paths (task input/output collection, project and
//! workspace hashing, task filtering) re-derive the *same* pattern sets on
//! every invocation, so the compilation cost is paid over and over for an
//! identical result.
//!
//! A compiled [`GlobSet`] is a pure function of its ordered pattern strings and
//! its build options, and is immutable once built, which makes it trivially
//! memoizable with no invalidation. [`build_glob_set`] returns a shared, cached
//! [`GlobSet`] keyed by the exact ordered patterns.

use std::{
    borrow::Cow,
    collections::HashMap,
    sync::{Arc, LazyLock, RwLock},
};

use globset::{Glob, GlobBuilder, GlobSet, GlobSetBuilder};

/// Options controlling how patterns are compiled into a [`GlobSet`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct GlobOptions {
    /// When true, `*` and `?` do not match across `/` (globset's
    /// `literal_separator`). Defaults to false, matching [`Glob::new`].
    pub literal_separator: bool,
}

/// Cache of compiled glob sets, keyed by the ordered list of pattern strings
/// together with the options they were compiled with.
///
/// The key stores the patterns verbatim (rather than a hash) so lookups are
/// exact and can never return a set compiled from a different pattern list or
/// under different options.
type GlobSetCache = HashMap<(Vec<String>, GlobOptions), Arc<GlobSet>>;

static GLOB_SET_CACHE: LazyLock<RwLock<GlobSetCache>> =
    LazyLock::new(|| RwLock::new(HashMap::new()));

/// Build, or reuse a previously built, compiled [`GlobSet`] for `patterns`.
///
/// This is the low-level builder. It compiles the patterns verbatim and knows
/// nothing about the `!` negation convention, so most code should go through
/// `omni_glob` instead (`include_set` for include-only sets, `GlobMatcher` for
/// negation-aware ones). Patterns are compiled with globset's default [`Glob::new`] options, so any
/// caller that would otherwise build its set with `Glob::new` can share cache
/// entries. The returned set is shared behind an [`Arc`]; it is immutable and
/// safe to use concurrently.
///
/// The cache is keyed by the ordered pattern strings, so callers that pass the
/// same patterns in the same order get the same compiled set. An empty
/// `patterns` slice yields an empty set (one that matches nothing), matching
/// the behavior of building an empty [`GlobSetBuilder`].
pub fn build_glob_set<S: AsRef<str>>(
    patterns: &[S],
) -> Result<Arc<GlobSet>, globset::Error> {
    build_glob_set_with(patterns, GlobOptions::default())
}

/// Build, or reuse a previously built, compiled [`GlobSet`] for `patterns`
/// under `opts`.
///
/// Behaves like [`build_glob_set`] but lets the caller control compilation via
/// [`GlobOptions`]. The same patterns compiled under different options are
/// distinct cache entries and never alias.
pub fn build_glob_set_with<S: AsRef<str>>(
    patterns: &[S],
    opts: GlobOptions,
) -> Result<Arc<GlobSet>, globset::Error> {
    let key: (Vec<String>, GlobOptions) = (
        patterns.iter().map(|p| p.as_ref().to_owned()).collect(),
        opts,
    );

    if let Some(hit) = read_cache().get(&key) {
        return Ok(Arc::clone(hit));
    }

    // Build outside the write lock so the (potentially slow) compilation never
    // blocks other lookups. Two threads racing on the same key simply compile
    // it twice; because identical inputs produce identical sets, whichever
    // insertion lands first wins and the other is discarded.
    let mut builder = GlobSetBuilder::new();
    for pattern in &key.0 {
        builder.add(compile_glob(pattern, opts)?);
    }
    let set = Arc::new(builder.build()?);

    let mut cache = write_cache();
    let entry = cache.entry(key).or_insert(set);
    Ok(Arc::clone(entry))
}

fn compile_glob(
    pattern: &str,
    opts: GlobOptions,
) -> Result<Glob, globset::Error> {
    if opts.literal_separator {
        GlobBuilder::new(pattern).literal_separator(true).build()
    } else {
        Glob::new(pattern)
    }
}

/// Escape glob metacharacters in `literal` so `globset` matches it literally.
///
/// Uses `[x]` character-class escaping for `*`, `?`, `[`, `]`, `{`, `}`, which
/// works on all platforms (including Windows where `\` is a path separator).
/// On Unix, `\` is also escaped as `\\` because `globset::Glob::new` enables
/// `backslash_escape` by default on non-Windows targets.
///
/// Note: this covers glob syntax only, not gitignore/`OverrideBuilder`-specific
/// leading `!` (negation) or `#` (comment) rules.
pub fn escape_glob_literal(literal: &str) -> Cow<'_, str> {
    let needs_escape = |c: char| {
        matches!(c, '*' | '?' | '[' | ']' | '{' | '}')
            || (!cfg!(windows) && c == '\\')
    };
    if !literal.chars().any(needs_escape) {
        return Cow::Borrowed(literal);
    }

    let mut out = String::with_capacity(literal.len() + 8);
    for c in literal.chars() {
        match c {
            '*' | '?' | '[' | ']' | '{' | '}' => {
                out.push('[');
                out.push(c);
                out.push(']');
            }
            '\\' if !cfg!(windows) => {
                out.push('\\');
                out.push('\\');
            }
            _ => out.push(c),
        }
    }
    Cow::Owned(out)
}

fn read_cache() -> std::sync::RwLockReadGuard<'static, GlobSetCache> {
    // The critical sections only touch the map (no user code runs while the
    // lock is held), so the lock cannot be poisoned in practice; recover the
    // guard defensively rather than propagating a panic.
    GLOB_SET_CACHE.read().unwrap_or_else(|e| e.into_inner())
}

fn write_cache() -> std::sync::RwLockWriteGuard<'static, GlobSetCache> {
    GLOB_SET_CACHE.write().unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_a_matching_set() {
        let set = build_glob_set(&["src/**/*.rs", "*.toml"]).unwrap();

        assert!(set.is_match("src/a/b.rs"));
        assert!(set.is_match("Cargo.toml"));
        assert!(!set.is_match("src/a/b.txt"));
    }

    #[test]
    fn empty_patterns_match_nothing() {
        let set = build_glob_set::<&str>(&[]).unwrap();

        assert!(set.is_empty());
        assert!(!set.is_match("anything"));
    }

    #[test]
    fn identical_patterns_return_the_same_cached_instance() {
        let a = build_glob_set(&["a/*.rs", "b/*.rs"]).unwrap();
        let b = build_glob_set(&["a/*.rs", "b/*.rs"]).unwrap();

        // A cache hit returns the very same allocation, not just an equal one.
        assert!(Arc::ptr_eq(&a, &b));
    }

    #[test]
    fn different_patterns_do_not_alias() {
        let a = build_glob_set(&["a/*.rs"]).unwrap();
        let b = build_glob_set(&["b/*.rs"]).unwrap();

        assert!(!Arc::ptr_eq(&a, &b));
        assert!(a.is_match("a/x.rs") && !a.is_match("b/x.rs"));
        assert!(b.is_match("b/x.rs") && !b.is_match("a/x.rs"));
    }

    #[test]
    fn order_is_significant_in_the_key() {
        let a = build_glob_set(&["a/*.rs", "b/*.rs"]).unwrap();
        let b = build_glob_set(&["b/*.rs", "a/*.rs"]).unwrap();

        // Different key ordering => distinct cache entries, but both must match
        // the same files.
        assert!(!Arc::ptr_eq(&a, &b));
        for f in ["a/x.rs", "b/y.rs"] {
            assert_eq!(a.is_match(f), b.is_match(f));
        }
    }

    #[test]
    fn accepts_owned_and_borrowed_pattern_types() {
        let owned: Vec<String> = vec!["*.md".to_string()];
        let set_owned = build_glob_set(&owned).unwrap();
        let set_borrowed = build_glob_set(&["*.md"]).unwrap();

        assert!(Arc::ptr_eq(&set_owned, &set_borrowed));
        assert!(set_owned.is_match("README.md"));
    }

    #[test]
    fn invalid_pattern_is_an_error() {
        // An unclosed character class is rejected by globset.
        assert!(build_glob_set(&["a[b"]).is_err());
    }

    #[test]
    fn literal_separator_stops_star_at_slash() {
        let opts = GlobOptions {
            literal_separator: true,
        };
        let set = build_glob_set_with(&["src/*"], opts).unwrap();

        assert!(set.is_match("src/a.rs"));
        assert!(!set.is_match("src/nested/a.rs"));
    }

    #[test]
    fn default_options_let_star_cross_slash() {
        let set = build_glob_set(&["src/*"]).unwrap();

        assert!(set.is_match("src/a.rs"));
        assert!(set.is_match("src/nested/a.rs"));
    }

    #[test]
    fn same_patterns_different_options_do_not_alias() {
        let default = build_glob_set(&["src/*"]).unwrap();
        let literal = build_glob_set_with(
            &["src/*"],
            GlobOptions {
                literal_separator: true,
            },
        )
        .unwrap();

        assert!(!Arc::ptr_eq(&default, &literal));
        assert!(default.is_match("src/nested/a.rs"));
        assert!(!literal.is_match("src/nested/a.rs"));
    }

    #[test]
    fn identical_patterns_and_options_share_one_instance() {
        let opts = GlobOptions {
            literal_separator: true,
        };
        let a = build_glob_set_with(&["src/*"], opts).unwrap();
        let b = build_glob_set_with(&["src/*"], opts).unwrap();

        assert!(Arc::ptr_eq(&a, &b));
    }

    #[test]
    fn build_glob_set_matches_explicit_default_options() {
        let implicit = build_glob_set(&["a/*.rs"]).unwrap();
        let explicit =
            build_glob_set_with(&["a/*.rs"], GlobOptions::default()).unwrap();

        assert!(Arc::ptr_eq(&implicit, &explicit));
    }

    #[test]
    fn escape_glob_literal_borrows_plain_strings() {
        let escaped = escape_glob_literal("crates/app/Cargo.toml");
        assert!(matches!(escaped, Cow::Borrowed("crates/app/Cargo.toml")));
    }

    #[test]
    fn escape_glob_literal_matches_only_literal_metacharacters() {
        let cases = [
            ("ws[/Cargo.toml", "ws-other/Cargo.toml"),
            ("ws[dev]/Cargo.toml", "wsd/Cargo.toml"),
            ("dir{a,b}/file.txt", "dira/file.txt"),
            ("a*b/c?d.txt", "axxb/cxd.txt"),
            ("plain]dir/file.txt", "plaindir/file.txt"),
        ];

        for (literal, unrelated) in cases {
            let pattern = escape_glob_literal(literal);
            let set = build_glob_set(&[pattern.as_ref()])
                .expect("escaped literal must compile");
            assert!(
                set.is_match(literal),
                "escaped {pattern:?} must match literal {literal:?}"
            );
            assert!(
                !set.is_match(unrelated),
                "escaped {pattern:?} must not match unrelated {unrelated:?}"
            );
        }
    }

    #[cfg(not(windows))]
    #[test]
    fn escape_glob_literal_escapes_backslash_on_unix() {
        let literal = r"dir\a/file\[1].txt";
        let pattern = escape_glob_literal(literal);
        let set = build_glob_set(&[pattern.as_ref()])
            .expect("escaped literal must compile");
        assert!(set.is_match(literal));
        assert!(!set.is_match("dira/file1.txt"));
    }
}
