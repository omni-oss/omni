//! Inferred Cargo tasks for `@omni/rust`.

use std::collections::BTreeMap;

use config_utils::Presence;
use omni_plugin::{
    CacheContribution, CacheKeyContribution, Command, Globs, LocalTaskName,
    Operand, PathPattern, ProjectDiscoveryError, ProjectRootId,
    TaskContribution,
};

use super::manifest::CargoRoot;
use super::options::{RustOptions, RustTask};

pub(crate) fn build(
    root: &ProjectRootId,
    cargo: &CargoRoot,
    package_name: &str,
    options: &RustOptions,
) -> Result<BTreeMap<LocalTaskName, TaskContribution>, ProjectDiscoveryError> {
    let selected = options
        .tasks
        .as_ref()
        .map(|tasks| tasks.append.as_slice())
        .unwrap_or(&[RustTask::Build, RustTask::Check, RustTask::Test]);
    let mut out = BTreeMap::new();
    for task in selected {
        let name = task.to_string();
        let argv = vec![
            Operand::Literal {
                literal: "cargo".to_owned(),
            },
            Operand::Literal {
                literal: name.clone(),
            },
            Operand::Literal {
                literal: "--manifest-path".to_owned(),
            },
            Operand::Literal {
                literal: "Cargo.toml".to_owned(),
            },
            Operand::Literal {
                literal: "--package".to_owned(),
            },
            Operand::Literal {
                literal: package_name.to_owned(),
            },
        ];
        let mut include = vec![pattern(root, "@project/Cargo.toml")?];
        if let Some(owner) = &cargo.owner {
            include
                .push(pattern(root, &workspace_pattern(owner, "Cargo.toml"))?);
            include
                .push(pattern(root, &workspace_pattern(owner, "Cargo.lock"))?);
        } else {
            include.push(pattern(root, "@project/Cargo.lock")?);
            if let Some(context) = &cargo.context {
                include.push(pattern(
                    root,
                    &workspace_pattern(&context.owner, "Cargo.toml"),
                )?);
                include.push(pattern(
                    root,
                    &workspace_pattern(&context.owner, "Cargo.lock"),
                )?);
            }
        }
        out.insert(
            LocalTaskName::parse(&name).expect("known task name"),
            TaskContribution {
                exec: Presence::Value(Some(Command::Argv { argv })),
                cache: Presence::Value(Some(CacheContribution {
                    enabled: Presence::Absent,
                    key: Presence::Value(CacheKeyContribution {
                        defaults: Presence::Absent,
                        files: Presence::Value(Some(Globs {
                            include: Presence::Value(include),
                            exclude: Presence::Absent,
                        })),
                        env: Presence::Absent,
                    }),
                    output: Presence::Absent,
                })),
                ..Default::default()
            },
        );
    }
    Ok(out)
}

fn pattern(
    root: &ProjectRootId,
    value: &str,
) -> Result<PathPattern, ProjectDiscoveryError> {
    PathPattern::parse(value).map_err(|error| ProjectDiscoveryError {
        kind: omni_plugin::ErrorKind::MalformedInput,
        message: format!("invalid cache input pattern `{value}`: {error}"),
        root: Some(root.clone()),
        path: None,
        detail: None,
        format: None,
        version: None,
    })
}

/// A workspace root may contain glob metacharacters; escape them so the
/// input is the literal directory the manifest was read from.
fn workspace_pattern(owner: &str, file: &str) -> String {
    if owner == "." {
        format!("@workspace/{file}")
    } else {
        format!("@workspace/{}/{file}", literal_glob(owner))
    }
}

fn literal_glob(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for character in value.chars() {
        match character {
            '*' | '?' | '[' | ']' | '{' | '}' => {
                out.push('[');
                out.push(character);
                out.push(']');
            }
            character => out.push(character),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use omni_plugin::{InputPath, WorkspacePath};

    fn cargo(owner: Option<&str>) -> CargoRoot {
        CargoRoot {
            manifest: toml::Value::Table(Default::default()),
            package: None,
            workspace: None,
            owner: owner.map(str::to_owned),
            owner_manifest: None,
            context: None,
            lockfile: None,
        }
    }

    #[test]
    fn workspace_paths_are_escaped_as_literal_globs() {
        for owner in ["crates/core", "ws[dev]", "ws["] {
            let root = ProjectRootId::try_from("app".to_owned()).unwrap();
            let tasks = build(
                &root,
                &cargo(Some(owner)),
                "app",
                &RustOptions::default(),
            )
            .expect("literal pattern");
            let build = &tasks[&LocalTaskName::parse("build").unwrap()];
            let Presence::Value(Some(CacheContribution {
                key:
                    Presence::Value(CacheKeyContribution {
                        files: Presence::Value(Some(Globs { include, .. })),
                        ..
                    }),
                ..
            })) = &build.cache
            else {
                panic!("cache files");
            };
            let Presence::Value(patterns) = include else {
                panic!("include");
            };
            assert_eq!(
                patterns[1].as_str(),
                &workspace_pattern(owner, "Cargo.toml")
            );
            assert!(patterns[1].as_str().contains("Cargo.toml"));
            let _ = WorkspacePath::parse(owner);
        }
    }

    #[test]
    fn escaped_workspace_patterns_match_only_the_literal_owner() {
        for owner in ["ws", "ws[dev]", "ws["] {
            let value = workspace_pattern(owner, "Cargo.toml");
            let pattern = PathPattern::parse(&value).expect("valid pattern");
            let literal =
                InputPath::parse(&format!("@workspace/{owner}/Cargo.toml"))
                    .unwrap();
            assert!(pattern.contains(&literal), "{value} should match");
            let sibling =
                InputPath::parse("@workspace/ws-other/Cargo.toml").unwrap();
            if owner != "ws" {
                assert!(!pattern.contains(&sibling), "{value}");
            }
        }
    }

    #[test]
    fn an_ownerless_member_keeps_the_ancestor_workspace_inputs() {
        let root = ProjectRootId::try_from("apps/app".to_owned()).unwrap();
        let mut cargo = cargo(None);
        cargo.context = Some(super::super::manifest::WorkspaceContext {
            owner: ".".to_owned(),
        });
        let tasks =
            build(&root, &cargo, "app", &RustOptions::default()).unwrap();
        let build = &tasks[&LocalTaskName::parse("build").unwrap()];
        let Presence::Value(Some(CacheContribution {
            key:
                Presence::Value(CacheKeyContribution {
                    files: Presence::Value(Some(Globs { include, .. })),
                    ..
                }),
            ..
        })) = &build.cache
        else {
            panic!("cache files");
        };
        let Presence::Value(patterns) = include else {
            panic!("include");
        };
        assert!(
            patterns
                .iter()
                .any(|pattern| pattern.as_str() == "@workspace/Cargo.toml")
        );
        assert!(
            patterns
                .iter()
                .any(|pattern| pattern.as_str() == "@workspace/Cargo.lock")
        );
    }
}
