//! Field-wise task composition, atomic alias transitions and layer-only
//! `inherit` (RFC 0024 §7.2 / §17.9).

use config_utils::Replace;
use merge::Merge;
use omni_command_config::CommandConfig;
use omni_configurations::{
    FinalizedProject, LoadedLayer, ProjectLayer, TaskAliasLayer,
    TaskConfiguration, TaskDependencyConfiguration, TaskLayer, TaskMap,
};

fn layer(json: &str) -> LoadedLayer {
    LoadedLayer::unattributed(
        serde_json::from_str::<ProjectLayer>(json).unwrap(),
    )
}

fn try_compose(
    docs: &[&str],
) -> Result<FinalizedProject, omni_configurations::FinalizeError> {
    let mut it = docs.iter().map(|d| layer(d));
    let mut acc = it.next().unwrap();
    for next in it {
        acc.merge(next);
    }
    acc.finalize_composed()
}

fn compose(docs: &[&str]) -> FinalizedProject {
    try_compose(docs).unwrap()
}

fn project(tasks: &[&str]) -> String {
    format!(r#"{{"name":"p","tasks":{{{}}}}}"#, tasks.join(","))
}

/// Effective task `t` after composing the documents.
fn task(docs: &[&str]) -> TaskConfiguration {
    compose(docs).config.tasks.as_map()["t"].clone()
}

fn deps(task: &TaskConfiguration) -> Vec<TaskDependencyConfiguration> {
    task.dependencies.to_vec()
}

fn upstream(name: &str) -> TaskDependencyConfiguration {
    TaskDependencyConfiguration::Upstream { task: name.into() }
}

fn own(name: &str) -> TaskDependencyConfiguration {
    TaskDependencyConfiguration::Own { task: name.into() }
}

fn shell(cmd: &str) -> Option<Replace<CommandConfig>> {
    Some(Replace::new(CommandConfig::Shell(cmd.into())))
}

fn doc(task: &str) -> String {
    project(&[&format!(r#""t":{task}"#)])
}

#[test]
fn long_over_long_merges_fieldwise() {
    let t = task(&[
        &doc(r#"{"exec":"a","enabled":false,"env":{"vars":{"A":"1"}}}"#),
        &doc(r#"{"exec":"b","env":{"vars":{"B":"2"}}}"#),
    ]);
    assert_eq!(t.exec, shell("b"));
    assert_eq!(t.enabled, Some(false.into()));
    let vars = t.env.vars.unwrap().to_map_to_inner();
    assert_eq!(vars.len(), 2);
}

#[test]
fn a_command_override_keeps_other_fields() {
    let t = task(&[
        &doc(r#"{"exec":"old","dependencies":["d"]}"#),
        &doc(r#"{"exec":"new"}"#),
    ]);
    assert_eq!(t.exec, shell("new"));
    assert_eq!(deps(&t), vec![own("d")]);
}

#[test]
fn no_implicit_upstream_dependency_is_added() {
    let t = task(&[&doc(r#"{"exec":"cargo build"}"#)]);
    assert!(deps(&t).is_empty());
}

#[test]
fn an_explicit_upstream_dependency_is_kept() {
    let t = task(&[&doc(r#"{"exec":"cargo build","dependencies":["^t"]}"#)]);
    assert_eq!(deps(&t), vec![upstream("t")]);
}

#[test]
fn dependency_operators_replay_in_order() {
    let t = task(&[
        &doc(r#"{"exec":"a"}"#),
        &doc(r#"{"dependencies":{"append":["x"]}}"#),
        &doc(r#"{"dependencies":{"prepend":["y"]}}"#),
    ]);
    assert_eq!(deps(&t), vec![own("y"), own("x")]);
}

#[test]
fn dictionary_replace_discards_the_base_entries() {
    let t = task(&[
        &doc(r#"{"exec":"a","env":{"vars":{"A":"1"}}}"#),
        &doc(r#"{"env":{"vars":{"replace":{"B":"2"}}}}"#),
    ]);
    let vars = t.env.vars.unwrap().to_map_to_inner();
    assert_eq!(vars.len(), 1);
    assert_eq!(vars.get("B"), Some(&"2".to_string()));
}

#[test]
fn commandless_tasks_stay_valid() {
    let t =
        task(&[&doc(r#"{"description":"d"}"#), &doc(r#"{"enabled":true}"#)]);
    assert_eq!(t.exec, None);
    assert!(t.get_task("t").unwrap().exec.is_none());
}

#[test]
fn extends_works_over_long_form_only_tasks() {
    let docs = [
        project(&[
            r#""tpl":{"base":true,"exec":"tpl","env":{"vars":{"X":"1"}}}"#,
            r#""t":{"exec":"plain"}"#,
        ]),
        project(&[r#""t":{"extends":"tpl"}"#]),
    ];
    let t = task(&[&docs[0], &docs[1]]);
    assert_eq!(t.exec, shell("plain"));
    assert!(t.env.vars.is_some());
    assert!(deps(&t).is_empty());
}

#[test]
fn extends_of_unknown_task_is_reported() {
    let err = layer(&doc(r#"{"extends":"missing"}"#))
        .finalize_composed()
        .unwrap_err();
    assert!(err.to_string().contains("missing"), "{err}");
}

#[test]
fn base_marker_is_per_declaration() {
    let docs = [doc(r#"{"base":true,"exec":"a"}"#), doc(r#"{"exec":"b"}"#)];
    let finalized = compose(&[&docs[0], &docs[1]]);
    assert!(finalized.config.tasks.as_map().contains_key("t"));
}

// Shorthand removal.

#[test]
fn shorthand_values_are_rejected_at_parse() {
    for bad in [r#""echo hi""#, r#"["echo","hi"]"#] {
        let error = serde_json::from_str::<ProjectLayer>(&doc(bad))
            .unwrap_err()
            .to_string();
        assert!(error.contains("task `t`"), "{error}");
        assert!(
            error.contains("expected a task object or alias object"),
            "{error}"
        );
    }
}

#[test]
fn operator_named_tasks_need_an_envelope_and_object_value() {
    let valid: ProjectLayer = serde_json::from_str(
        r#"{"tasks":{"merge":{"replace":{"exec":"echo"}}}}"#,
    )
    .unwrap();
    assert!(
        valid
            .tasks
            .as_ref()
            .unwrap()
            .as_map()
            .contains_key("replace")
    );

    let error = serde_json::from_str::<ProjectLayer>(
        r#"{"tasks":{"merge":{"replace":"echo"}}}"#,
    )
    .unwrap_err()
    .to_string();
    assert!(error.contains("task `replace`"), "{error}");
}

// Aliases and atomic transitions.

fn alias(target: &str) -> TaskLayer {
    TaskLayer::Alias(TaskAliasLayer {
        alias: target.into(),
    })
}

fn with_task(t: TaskLayer) -> LoadedLayer {
    let mut l = LoadedLayer::default();
    l.update_layer(|layer| {
        layer
            .tasks
            .get_or_insert_with(|| {
                TaskMap::value_with_profile(Default::default())
            })
            .as_map_mut()
            .insert("t".to_string(), t);
    });
    l
}

fn effective(base: TaskLayer, over: TaskLayer) -> TaskLayer {
    let mut l = with_task(base);
    l.merge(with_task(over));
    l.layer().tasks.as_ref().unwrap().as_map()["t"].clone()
}

fn normal(json: &str) -> TaskLayer {
    let layer: ProjectLayer =
        serde_json::from_str(&project(&[&format!(r#""t":{json}"#)])).unwrap();
    layer.tasks.as_ref().unwrap().as_map()["t"].clone()
}

#[test]
fn mixed_alias_and_task_declarations_are_rejected_at_parse() {
    for bad in [
        r#"{"alias":"x","exec":"y"}"#,
        r#"{"exec":"y","alias":"x"}"#,
        r#"{"alias":1}"#,
    ] {
        assert!(
            serde_json::from_str::<ProjectLayer>(&project(&[&format!(
                r#""t":{bad}"#
            )]))
            .is_err(),
            "{bad}"
        );
    }
}

#[test]
fn an_alias_only_entry_parses() {
    let layer: ProjectLayer =
        serde_json::from_str(&project(&[r#""t":{"alias":"x"}"#])).unwrap();
    assert_eq!(layer.tasks.as_ref().unwrap().as_map()["t"], alias("x"));
}

#[test]
fn normal_to_alias_keeps_nothing_of_the_normal_task() {
    let rich = normal(
        r#"{"exec":"x","env":{"vars":{"A":"1"}},"cache":{"enabled":false},
        "dependencies":["d"]}"#,
    );
    assert_eq!(effective(rich, alias("u")), alias("u"));
}

#[test]
fn alias_to_normal_starts_a_distinct_definition() {
    let over = normal(r#"{"description":"only"}"#);
    assert_eq!(
        effective(alias("u"), over.clone())
            .into_long_form("t")
            .unwrap(),
        over.into_long_form("t").unwrap()
    );
}

#[test]
fn alias_over_alias_takes_the_higher_target() {
    assert_eq!(effective(alias("a"), alias("b")), alias("b"));
}

#[test]
fn alias_targets_are_validated() {
    let err =
        try_compose(&[&project(&[r#""a":{"alias":"missing"}"#])]).unwrap_err();
    assert!(err.to_string().contains("missing"), "{err}");
}

// Layer-only `inherit`.

#[test]
fn inherit_false_alone_suppresses_the_task() {
    let project = compose(&[
        &project(&[r#""t":{"exec":"old"}"#]),
        &project(&[r#""t":{"inherit":false}"#]),
    ]);
    assert!(!project.config.tasks.as_map().contains_key("t"));
}

#[test]
fn inherit_false_with_another_field_starts_fresh() {
    let t = task(&[
        &project(&[r#""t":{"exec":"old","env":{"vars":{"A":"1"}},
            "dependencies":["d"],"cache":{"enabled":false}}"#]),
        &project(&[r#""t":{"inherit":false,"exec":"new"}"#]),
    ]);
    assert_eq!(t.exec, shell("new"));
    assert!(
        t.env
            .vars
            .as_ref()
            .is_none_or(|vars| vars.as_map().is_empty())
    );
    assert!(deps(&t).is_empty());
    assert_eq!(t.cache.enabled, None);
}

#[test]
fn inherit_false_discards_the_earlier_extends() {
    let docs = [
        project(&[
            r#""old":{"base":true,"exec":"old"}"#,
            r#""t":{"extends":"old"}"#,
        ]),
        project(&[
            r#""tpl":{"base":true,"exec":"tpl"}"#,
            r#""t":{"inherit":false,"extends":"tpl"}"#,
        ]),
    ];
    let t = task(&[&docs[0], &docs[1]]);
    assert_eq!(t.exec, shell("tpl"));
}

#[test]
fn inherit_false_with_base_is_a_fresh_template() {
    let finalized = compose(&[
        &project(&[r#""t":{"exec":"old"}"#]),
        &project(&[r#""t":{"inherit":false,"base":true,"exec":"tpl"}"#]),
    ]);
    assert!(!finalized.config.tasks.as_map().contains_key("t"));

    let derived = compose(&[&project(&[
        r#""t":{"inherit":false,"base":true,"exec":"tpl"}"#,
        r#""derived":{"extends":"t"}"#,
    ])])
    .config
    .tasks
    .as_map()["derived"]
        .clone();
    assert_eq!(derived.exec, shell("tpl"));
}

#[test]
fn inherit_false_alone_on_a_new_key_stays_absent() {
    let finalized = compose(&[&project(&[r#""t":{"inherit":false}"#])]);
    assert!(!finalized.config.tasks.as_map().contains_key("t"));

    let t = task(&[&project(&[r#""t":{"inherit":false,"description":"d"}"#])]);
    assert!(t.exec.is_none());
    assert_eq!(t.description, Some(Replace::new("d".to_string())));
}

#[test]
fn a_fresh_declaration_after_an_alias_does_not_import_the_alias_target() {
    let docs = [
        project(&[r#""t":{"alias":"u"},"u":{"exec":"u"}"#]),
        project(&[r#""t":{"inherit":false,"description":"d"}"#]),
    ];
    let t = task(&[&docs[0], &docs[1]]);
    assert!(t.exec.is_none());
    assert_eq!(t.description, Some(Replace::new("d".to_string())));
}

#[test]
fn suppression_removes_the_key_inside_a_merge_envelope() {
    let project = compose(&[
        &project(&[r#""t":{"exec":"old"}"#]),
        r#"{"tasks":{"merge":{"t":{"inherit":false}}}}"#,
    ]);
    assert!(!project.config.tasks.as_map().contains_key("t"));
}

#[test]
fn replace_envelope_makes_inherit_moot() {
    let t = task(&[
        &project(&[r#""t":{"exec":"old"}"#]),
        r#"{"tasks":{"replace":{"t":{"exec":"new"}}}}"#,
    ]);
    assert_eq!(t.exec, shell("new"));
}

#[test]
fn a_suppressed_task_makes_an_alias_to_it_a_missing_target() {
    let err = try_compose(&[
        &project(&[r#""t":{"exec":"old"}"#]),
        &project(&[r#""t":{"inherit":false},"a":{"alias":"t"}"#]),
    ])
    .unwrap_err();
    assert!(err.to_string().contains("unknown task"), "{err}");
}

#[test]
fn an_alias_cannot_carry_inherit() {
    assert!(
        serde_json::from_str::<ProjectLayer>(
            r#"{"tasks":{"t":{"alias":"u","inherit":false}}}"#
        )
        .is_err()
    );
}

#[test]
fn true_and_omitted_inherit_behave_the_same() {
    let omitted = task(&[
        &doc(r#"{"exec":"old","env":{"vars":{"A":"1"}}}"#),
        &doc(r#"{"exec":"new"}"#),
    ]);
    let explicit = task(&[
        &doc(r#"{"exec":"old","env":{"vars":{"A":"1"}}}"#),
        &doc(r#"{"inherit":true,"exec":"new"}"#),
    ]);
    assert_eq!(omitted, explicit);
}

#[test]
fn a_lone_suppression_is_consumed_before_reusing_a_composed_layer() {
    let mut composed = layer(&project(&[r#""t":{"inherit":false}"#]));
    composed.merge(layer(&project(&[r#""u":{"exec":"u"}"#])));

    let mut lower = layer(&project(&[r#""t":{"exec":"old"}"#]));
    lower.merge(composed);
    let finalized = lower.finalize_composed().unwrap();
    let t = finalized.config.tasks.as_map()["t"].clone();
    assert_eq!(t.exec, shell("old"));
}

#[test]
fn a_recomposed_layer_does_not_keep_an_active_inherit_marker() {
    let mut composed = layer(&project(&[
        r#""t":{"exec":"old","env":{"vars":{"A":"1"}}}"#,
    ]));
    // The fresh reset is consumed while composing this layer.
    composed.merge(layer(&project(&[
        r#""t":{"inherit":false,"exec":"first"}"#,
    ])));
    // A later ordinary declaration must merge with the fresh task, not reset
    // it again because a stale `inherit: false` survived.
    composed.merge(layer(&project(&[r#""t":{"description":"d"}"#])));
    let merged = composed.finalize_composed().unwrap();
    let t = merged.config.tasks.as_map()["t"].clone();
    assert_eq!(t.exec, shell("first"));
    assert_eq!(t.description, Some(Replace::new("d".to_string())));
    assert!(
        t.env
            .vars
            .as_ref()
            .is_none_or(|vars| vars.as_map().is_empty())
    );
}

#[test]
fn inherit_null_is_rejected() {
    assert!(
        serde_json::from_str::<ProjectLayer>(
            r#"{"tasks":{"t":{"inherit":null,"exec":"x"}}}"#
        )
        .is_err()
    );
}
