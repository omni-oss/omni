//! Inferred script tasks for `@omni/javascript`.

use std::collections::BTreeMap;

use config_utils::Presence;
use omni_plugin::{
    CacheContribution, CacheKeyContribution, Command, Globs, LimitId, Limits,
    LocalTaskName, Notice, NoticeSeverity, Operand, PathPattern,
    TaskContribution,
};

use super::manager::Manager;
use super::options::JsOptions;
use super::workspace::PackageJson;

pub(crate) fn build(
    manager: Manager,
    package: &PackageJson,
    options: &JsOptions,
    limits: &Limits,
) -> (BTreeMap<LocalTaskName, TaskContribution>, Vec<Notice>) {
    let mut tasks = BTreeMap::new();
    let mut notices = Vec::new();
    let max_name = limits.get(LimitId::MaxTaskNameBytes).unwrap_or(256);
    let include = options
        .scripts
        .as_ref()
        .and_then(|scripts| scripts.include.as_ref())
        .map(|list| list.append.as_slice());
    let exclude = options
        .scripts
        .as_ref()
        .and_then(|scripts| scripts.exclude.as_ref())
        .map(|list| list.append.as_slice())
        .unwrap_or(&[]);
    for (name, value) in &package.scripts {
        if let Some(include) = include
            && !include.iter().any(|allowed| allowed == name)
        {
            continue;
        }
        if exclude.iter().any(|removed| removed == name) {
            continue;
        }
        if !value.is_string() {
            notices
                .push(invalid_script(name, "the script body must be a string"));
            continue;
        }
        if name.is_empty() || name.contains('\0') {
            notices.push(invalid_script(
                name,
                "the script name must be non-empty without NUL",
            ));
            continue;
        }
        if name.len() as u64 > max_name {
            notices.push(invalid_script(
                name,
                "the script name exceeds `max_task_name_bytes`",
            ));
            continue;
        }
        let Ok(task_name) = LocalTaskName::parse(name) else {
            notices.push(invalid_script(name, "the script name is invalid"));
            continue;
        };
        if manager == Manager::Pnpm && name.starts_with('-') {
            notices.push(Notice {
                code: "plugin_builtins_unsupported_script".to_owned(),
                severity: NoticeSeverity::Warning,
                message: format!(
                    "pnpm cannot run a script named `{name}` unambiguously; the task is omitted"
                ),
                path: None,
            });
            continue;
        }
        tasks.insert(task_name, task(manager, name));
    }
    (tasks, notices)
}

fn invalid_script(name: &str, reason: &str) -> Notice {
    Notice {
        code: "plugin_builtins_invalid_script".to_owned(),
        severity: NoticeSeverity::Warning,
        message: format!("script `{name}` was omitted: {reason}"),
        path: None,
    }
}

fn task(manager: Manager, name: &str) -> TaskContribution {
    let mut argv = vec![
        Operand::Literal {
            literal: manager.as_str().to_owned(),
        },
        Operand::Literal {
            literal: "run".to_owned(),
        },
    ];
    if name.starts_with('-') && manager != Manager::Pnpm {
        argv.push(Operand::Literal {
            literal: "--".to_owned(),
        });
    }
    argv.push(Operand::Literal {
        literal: name.to_owned(),
    });
    TaskContribution {
        exec: Presence::Value(Some(Command::Argv { argv })),
        cache: Presence::Value(Some(CacheContribution {
            enabled: Presence::Absent,
            key: Presence::Value(CacheKeyContribution {
                defaults: Presence::Absent,
                files: Presence::Value(Some(Globs {
                    include: Presence::Value(vec![
                        PathPattern::parse("@project/package.json")
                            .expect("literal pattern"),
                    ]),
                    exclude: Presence::Absent,
                })),
                env: Presence::Absent,
            }),
            output: Presence::Absent,
        })),
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::javascript::workspace::PackageJson;

    fn package(scripts: serde_json::Value) -> PackageJson {
        PackageJson {
            scripts: scripts
                .as_object()
                .unwrap()
                .iter()
                .map(|(name, value)| (name.clone(), value.clone()))
                .collect(),
            ..Default::default()
        }
    }

    #[test]
    fn all_valid_scripts_are_tasks_with_literal_argv() {
        let (tasks, notices) = build(
            Manager::Yarn,
            &package(json!({
                "build": "vite build",
                "check:translations": "node check.js",
                "prebuild": "node pre.js",
                "bad name with spaces": "echo ok",
                "$VAR": "echo var",
                "{{ args.x }}": "echo tera",
                "build::prod": "echo delimiter",
                "project#task": "echo hash",
                "broken": 42
            })),
            &JsOptions::default(),
            &Limits::new(),
        );
        assert_eq!(notices.len(), 1);
        assert_eq!(tasks.len(), 8);
        let build = &tasks[&LocalTaskName::parse("build").unwrap()];
        let Presence::Value(Some(Command::Argv { argv })) = &build.exec else {
            panic!("argv");
        };
        assert_eq!(
            argv,
            &vec![
                Operand::Literal {
                    literal: "yarn".into()
                },
                Operand::Literal {
                    literal: "run".into()
                },
                Operand::Literal {
                    literal: "build".into()
                },
            ]
        );
    }

    #[test]
    fn task_dto_round_trips_and_has_no_edges_or_outputs() {
        let (tasks, _) = build(
            Manager::Npm,
            &package(json!({"build": "x"})),
            &JsOptions::default(),
            &Limits::new(),
        );
        let task = &tasks[&LocalTaskName::parse("build").unwrap()];
        let value = serde_json::to_value(task).unwrap();
        let decoded: TaskContribution = serde_json::from_value(value).unwrap();
        assert_eq!(&decoded, task);
        assert!(task.dependencies.is_absent());
        assert!(task.with.is_absent());
        assert!(matches!(
            &task.cache,
            Presence::Value(Some(cache)) if cache.output.is_absent()
        ));
    }

    #[test]
    fn option_looking_names_use_the_separator_and_pnpm_rejects_them() {
        let scripts = package(json!({"--watch": "node watch.js"}));
        let (yarn, _) = build(
            Manager::Yarn,
            &scripts,
            &JsOptions::default(),
            &Limits::new(),
        );
        let Presence::Value(Some(Command::Argv { argv })) =
            &yarn[&LocalTaskName::parse("--watch").unwrap()].exec
        else {
            panic!("argv");
        };
        assert_eq!(
            argv[2],
            Operand::Literal {
                literal: "--".into()
            }
        );
        for manager in [Manager::Npm, Manager::Bun] {
            let (tasks, _) =
                build(manager, &scripts, &JsOptions::default(), &Limits::new());
            let Presence::Value(Some(Command::Argv { argv })) =
                &tasks[&LocalTaskName::parse("--watch").unwrap()].exec
            else {
                panic!("argv");
            };
            assert_eq!(
                argv,
                &vec![
                    Operand::Literal {
                        literal: manager.as_str().into()
                    },
                    Operand::Literal {
                        literal: "run".into()
                    },
                    Operand::Literal {
                        literal: "--".into()
                    },
                    Operand::Literal {
                        literal: "--watch".into()
                    },
                ]
            );
        }
        let (pnpm, notices) = build(
            Manager::Pnpm,
            &scripts,
            &JsOptions::default(),
            &Limits::new(),
        );
        assert!(pnpm.is_empty());
        assert_eq!(notices[0].code, "plugin_builtins_unsupported_script");
    }

    #[test]
    fn empty_nul_and_over_limit_script_names_are_diagnosed() {
        let long = "a".repeat(300);
        let mut scripts = serde_json::Map::new();
        scripts.insert(String::new(), json!("x"));
        scripts.insert("nul\u{0}name".to_owned(), json!("x"));
        scripts.insert(long, json!("x"));
        let (tasks, notices) = build(
            Manager::Npm,
            &package(serde_json::Value::Object(scripts)),
            &JsOptions::default(),
            &Limits::new(),
        );
        assert!(tasks.is_empty());
        assert_eq!(notices.len(), 3);
    }

    #[test]
    fn include_and_exclude_narrow_the_task_set() {
        let package = package(json!({"build": "x", "test": "y"}));
        let (tasks, _) = build(
            Manager::Npm,
            &package,
            &JsOptions {
                scripts: Some(crate::javascript::options::ScriptsOptions {
                    include: Some(crate::javascript::options::AppendList {
                        append: vec!["build".into(), "test".into()],
                    }),
                    exclude: Some(crate::javascript::options::AppendList {
                        append: vec!["test".into()],
                    }),
                }),
                ..Default::default()
            },
            &Limits::new(),
        );
        assert_eq!(tasks.len(), 1);
        assert!(tasks.contains_key(&LocalTaskName::parse("build").unwrap()));
    }
}
