//! Captured legacy (eager, default-filled) effective configuration versus the
//! presence-aware layers for the documented RFC 0024 R04/R10 changes.
//!
//! The legacy pipeline merged finalized eager types. R10 removes `Merge` from
//! those types, so this file is a captured snapshot: comments record the legacy
//! result, and assertions pin the new effective result. It cannot detect drift
//! in the removed pipeline, only in today's loader. Fixture 15: every case below
//! differs only where the plan says the effective behavior changes.

use merge::Merge;
use omni_configurations::{FinalizedProject, LoadedLayer, ProjectLayer};

fn new(docs: &[&str]) -> FinalizedProject {
    let mut it = docs.iter().map(|d| {
        LoadedLayer::unattributed(
            serde_json::from_str::<ProjectLayer>(d).unwrap(),
        )
    });
    let mut acc = it.next().unwrap();
    for next in it {
        acc.merge(next);
    }
    acc.finalize_composed().unwrap()
}

const BASE_LOGS_FALSE: &str = r#"{"name":"base","cache":{"output":{"logs":false}},"tasks":{"t":{"exec":"echo"}}}"#;

#[test]
fn child_omitting_logs_no_longer_resets_the_base() {
    let child = r#"{"name":"app","cache":{"key":{"env":["E"]}}}"#;
    // Captured legacy result: the omitted `logs` defaulted to `true`.
    assert!(!new(&[BASE_LOGS_FALSE, child]).config.cache.output.logs);
}

#[test]
fn child_stating_logs_true_still_wins() {
    let child = r#"{"name":"app","cache":{"output":{"logs":true}}}"#;
    // Captured legacy result: `true` still wins, so this case is unchanged.
    assert!(new(&[BASE_LOGS_FALSE, child]).config.cache.output.logs);
}

#[test]
fn task_cache_omitting_logs_no_longer_resets_the_project() {
    let doc = r#"{"name":"a","cache":{"output":{"logs":false}},
        "tasks":{"t":{"cache":{"key":{"env":["T"]}}}}}"#;
    // Captured legacy project-to-task fold: the omitted task `logs` reset to
    // `true`. The new fold keeps the project `false`.
    assert!(!new(&[doc]).task_cache["t"].output.logs);
}

#[test]
fn explicit_task_logs_true_still_wins() {
    let doc = r#"{"name":"a","cache":{"output":{"logs":false}},
        "tasks":{"t":{"cache":{"output":{"logs":true}}}}}"#;
    // Captured legacy result: the explicit `true` still wins.
    assert!(new(&[doc]).task_cache["t"].output.logs);
}

#[test]
fn a_child_may_omit_the_name_when_a_base_supplies_it() {
    let child = r#"{"description":"d"}"#;
    assert!(
        serde_json::from_str::<omni_configurations::ProjectConfiguration>(
            child
        )
        .is_err()
    );
    assert_eq!(new(&[r#"{"name":"base"}"#, child]).config.name, "base");
}

#[test]
fn unchanged_cases_stay_identical() {
    let docs = [
        r#"{"name":"a","dependencies":["x"],"cache":{"enabled":true,
        "key":{"files":{"include":["i"],"exclude":["x"]}}}}"#,
        r#"{"name":"b","dependencies":{"append":["y"]},
        "cache":{"key":{"files":{"include":{"append":["j"]}}}}}"#,
    ];
    let n = new(&docs).config;
    assert_eq!(n.name, "b");
    assert_eq!(n.dependencies.into_vec().len(), 2);
    let files = n.cache.key.files.normalize();
    assert_eq!(files.include.len(), 2);
    assert_eq!(files.exclude.len(), 1);
    assert_eq!(n.cache.enabled.map(|e| *e.as_ref()), Some(true));
}
