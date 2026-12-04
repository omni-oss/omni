//! Canonical contribution wire shapes and their restricted validators.

use config_utils::Presence;
use omni_plugin::*;
use omni_task_output_logs::LogsDisplay;
use serde_json::{Value, json};

fn project(value: Value) -> ProjectContribution {
    serde_json::from_value(value).expect("valid project contribution")
}

fn task(value: Value) -> TaskContribution {
    serde_json::from_value(value).expect("valid task contribution")
}

const FULL_PROJECT: &str = r#"{
  "name": "frontend",
  "description": "web app",
  "meta": {"owner": {"team": "web"}},
  "env": {"vars": {"NODE_ENV": "production"}},
  "cache": {
    "enabled": true,
    "key": {
      "defaults": false,
      "files": {"include": ["@project/src/**"], "exclude": []},
      "env": ["CI"]
    },
    "output": {
      "files": {"include": ["@project/dist/**"]},
      "logs": false
    }
  },
  "dependencies": [{"project_root": "packages/core"}],
  "output_logs": {"new": "all", "cached": "never"},
  "tasks": {
    "build": {
      "base": true,
      "exec": {"kind": "argv", "argv": [{"literal": "pnpm"}, {"expr": "{{ x }}"}]},
      "retry_exec": {"kind": "shell", "shell": "pnpm run build"},
      "args": {"profile": "release"},
      "dependencies": [{"kind": "own", "task": "prepare"}],
      "with": [{"kind": "upstream", "task": "compile"}],
      "description": "build it",
      "enabled": "{{ env.CI }}",
      "interactive": false,
      "persistent": false,
      "extends": ["base"],
      "env": {"vars": {"A": "1"}},
      "cache": {"enabled": false},
      "meta": {"origin": "plugin"},
      "output_logs": {"new": "failed"},
      "retry": {
        "max_retries": 2,
        "strategy": "linear",
        "base": "500ms",
        "max_delay": "5s",
        "jitter": "full",
        "step": "1s"
      }
    }
  }
}"#;

#[test]
fn full_canonical_project_round_trips() {
    let parsed: ProjectContribution =
        serde_json::from_str(FULL_PROJECT).unwrap();
    parsed.validate().unwrap();
    assert_eq!(parsed.name.as_value(), Some(&Some("frontend".into())));

    let tasks = parsed.tasks.as_value().unwrap().as_ref().unwrap();
    let task = &tasks[&LocalTaskName::parse("build").unwrap()];
    assert_eq!(
        task.retry.as_value().unwrap().as_ref().unwrap().max_retries,
        Presence::Value(Some(2))
    );

    let encoded = serde_json::to_string(&parsed).unwrap();
    let reparsed: ProjectContribution = serde_json::from_str(&encoded).unwrap();
    assert_eq!(parsed, reparsed);
}

#[test]
fn absent_fields_are_omitted_and_null_clears() {
    let empty = project(json!({}));
    assert_eq!(serde_json::to_value(&empty).unwrap(), json!({}));

    let cleared: ProjectContribution = serde_json::from_str(
        r#"{"name":null,"env":{"vars":null},"tasks":null}"#,
    )
    .unwrap();
    let encoded = serde_json::to_value(&cleared).unwrap();
    assert_eq!(encoded["name"], Value::Null);
    assert_eq!(encoded["env"]["vars"], Value::Null);
    assert_eq!(encoded["tasks"], Value::Null);
}

#[test]
fn present_values_replace_whole_values() {
    let parsed =
        project(json!({"name": "a", "dependencies": [{"project_root": "p"}]}));
    assert_eq!(parsed.name.as_value(), Some(&Some("a".to_owned())));
    assert_eq!(
        parsed
            .dependencies
            .as_value()
            .unwrap()
            .as_ref()
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn host_merge_and_alias_fields_are_rejected() {
    for value in [
        json!({"append": []}),
        json!({"prepend": []}),
        json!({"replace": []}),
        json!({"merge": {}}),
        json!({"inherit": {}}),
        json!({"alias": {}}),
        json!({"file": "x"}),
        json!({"dir": "x"}),
        json!({"base": true}),
        json!({"extends": []}),
        json!({"inference": {}}),
        json!({"redact": {}}),
        json!({"cache": {"remote": false}}),
    ] {
        assert!(
            serde_json::from_value::<ProjectContribution>(value.clone())
                .is_err(),
            "project must reject {value}"
        );
    }
}

#[test]
fn task_host_fields_and_old_retry_fields_are_rejected() {
    for value in [
        json!({"output_logs": "failed"}),
        json!({"dependencies": {"append": []}}),
        json!({"with": {"append": []}}),
        json!({"inherit": {}}),
        json!({"alias": {}}),
        json!({"cache": {"remote": false}}),
        json!({"max_retries": 1}),
        json!({"retry_interval": "1s"}),
        json!({"if": false}),
        json!({"command": ["pnpm"]}),
        json!({"redact": {}}),
    ] {
        assert!(
            serde_json::from_value::<TaskContribution>(value.clone()).is_err(),
            "task must reject {value}"
        );
    }
}

#[test]
fn extends_validation_maps_to_invalid_output() {
    let task_name = LocalTaskName::parse("build").unwrap();
    let empty = task(json!({"extends": []}));
    let error = empty.validate(&task_name).unwrap_err();
    assert_eq!(error.error_kind(), ErrorKind::InvalidOutput);
    assert_eq!(
        error,
        ContributionValidationError::EmptyExtends {
            task: task_name.clone()
        }
    );

    let named = task(json!({"extends": ["base"]}));
    assert!(named.validate(&task_name).is_ok());

    let project = project(json!({
        "tasks": {"build": {"extends": []}},
    }));
    assert_eq!(
        project.validate().unwrap_err().error_kind(),
        ErrorKind::InvalidOutput
    );
}

#[test]
fn output_logs_contribution_is_the_split_object_only() {
    for value in [
        json!(["failed"]),
        json!(["never", "all"]),
        json!("failed"),
        json!([["never", "all"]]),
        json!({"new": "all", "cached_typo": "never"}),
    ] {
        assert!(
            serde_json::from_value::<OutputLogsContribution>(value.clone())
                .is_err(),
            "output_logs must reject {value}"
        );
    }

    let split: OutputLogsContribution =
        serde_json::from_value(json!({"new": null, "cached": "never"}))
            .unwrap();
    assert_eq!(split.new, Presence::Value(None));
    assert_eq!(split.cached, Presence::Value(Some(LogsDisplay::Never)));
    let encoded = serde_json::to_string(&split).unwrap();
    let reparsed: OutputLogsContribution =
        serde_json::from_str(&encoded).unwrap();
    assert_eq!(split, reparsed);
    assert_eq!(
        serde_json::from_value::<OutputLogsContribution>(json!({})).unwrap(),
        OutputLogsContribution::default()
    );
}

#[test]
fn cache_sides_and_globs_presence() {
    let parsed = project(json!({
        "cache": {
            "key": {
                "defaults": true,
                "files": {"include": ["@project/src/**"]},
                "env": null
            },
            "output": {
                "files": {"include": [], "exclude": ["@project/dist/**"]},
                "logs": true
            }
        }
    }));
    let cache = parsed.cache.as_value().unwrap().as_ref().unwrap();
    let key = cache.key.as_value().unwrap();
    assert_eq!(key.defaults, Presence::Value(Some(true)));
    let files = key.files.as_value().unwrap().as_ref().unwrap();
    assert_eq!(
        files.include.as_value().unwrap()[0].as_str(),
        "@project/src/**"
    );
    assert!(files.exclude.is_absent());
    assert_eq!(key.env, Presence::Value(None));

    let output = cache.output.as_value().unwrap();
    let output_files = output.files.as_value().unwrap().as_ref().unwrap();
    assert!(output_files.include.as_value().unwrap().is_empty());
    assert_eq!(
        output_files.exclude.as_value().unwrap()[0].as_str(),
        "@project/dist/**"
    );
    assert_eq!(output.logs, Presence::Value(Some(true)));

    // An absent side stays absent, while a present empty side stays present.
    let empty_sides = project(json!({"cache": {"key": {}}}));
    let key = empty_sides
        .cache
        .as_value()
        .unwrap()
        .as_ref()
        .unwrap()
        .key
        .as_value()
        .unwrap();
    assert!(key.files.is_absent());
    assert_eq!(
        serde_json::to_value(&empty_sides).unwrap(),
        json!({"cache": {"key": {}}})
    );
}

#[test]
fn retry_is_the_nested_canonical_object() {
    let parsed = task(json!({
        "retry": {
            "max_retries": 3,
            "strategy": "exponential",
            "base": "1s",
            "max_delay": "30s",
            "jitter": "equal",
            "factor": 2.0
        }
    }));
    let retry = parsed.retry.as_value().unwrap().as_ref().unwrap();
    assert_eq!(retry.max_retries, Presence::Value(Some(3)));
    assert!(retry.step.is_absent());

    let empty = task(json!({"retry": {}}));
    let retry = empty.retry.as_value().unwrap().as_ref().unwrap();
    assert!(retry.strategy.is_absent());
    assert_eq!(serde_json::to_value(&empty).unwrap()["retry"], json!({}));
}

#[test]
fn enabled_accepts_bool_and_expression() {
    let boolean = task(json!({"enabled": false}));
    assert_eq!(
        boolean.enabled,
        Presence::Value(Some(omni_config_types::TeraExprBoolean::Boolean(
            false
        )))
    );
    let expression = task(json!({"enabled": "{{ x }}"}));
    assert!(matches!(
        expression.enabled,
        Presence::Value(Some(omni_config_types::TeraExprBoolean::Expr(_)))
    ));
}

#[test]
fn tasks_map_is_presence_aware() {
    let omitted = project(json!({}));
    assert!(omitted.tasks.is_absent());

    let explicit_empty = project(json!({"tasks": {}}));
    assert_eq!(
        explicit_empty.tasks,
        Presence::Value(Some(std::collections::BTreeMap::new()))
    );

    let cleared = project(json!({"tasks": null}));
    assert_eq!(cleared.tasks, Presence::Value(None));

    assert!(
        serde_json::from_str::<ProjectContribution>(
            r#"{"tasks": {"build": {}, "build": {}}}"#
        )
        .is_err()
    );
}

#[test]
fn command_wire_is_tagged_and_closed() {
    let argv: Command = serde_json::from_value(json!({
        "kind": "argv",
        "argv": [{"literal": "pnpm"}, {"expr": "{{ x }}"}]
    }))
    .unwrap();
    assert_eq!(
        argv,
        Command::Argv {
            argv: vec![
                Operand::Literal {
                    literal: "pnpm".into()
                },
                Operand::Expr {
                    expr: "{{ x }}".into()
                },
            ]
        }
    );
    let shell: Command =
        serde_json::from_value(json!({"kind": "shell", "shell": "echo hi"}))
            .unwrap();
    assert_eq!(
        shell,
        Command::Shell {
            shell: "echo hi".into()
        }
    );
    for value in [
        json!("echo hi"),
        json!(["pnpm", "run"]),
        json!([{"literal": "pnpm"}]),
        json!({"kind": "argv", "argv": [{"literal": "a", "expr": "b"}]}),
        json!({"kind": "argv", "argv": [{"literal": "a"}], "extra": 1}),
        json!({"kind": "bogus"}),
    ] {
        assert!(
            serde_json::from_value::<Command>(value.clone()).is_err(),
            "command must reject {value}"
        );
    }
}
