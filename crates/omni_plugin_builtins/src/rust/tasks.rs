//! Inferred Cargo tasks for `@omni/rust`.

use std::collections::BTreeMap;

use config_utils::Presence;
use omni_plugin::{
    CacheContribution, CacheKeyContribution, Command, Globs, LocalTaskName,
    Operand, PathPattern, TaskContribution,
};

use super::manifest::CargoRoot;
use super::options::{RustOptions, RustTask};

pub(crate) fn build(
    cargo: &CargoRoot,
    package_name: &str,
    options: &RustOptions,
) -> BTreeMap<LocalTaskName, TaskContribution> {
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
        let mut include = vec![
            PathPattern::parse("@project/Cargo.toml").expect("literal pattern"),
        ];
        if let Some(owner) = &cargo.owner {
            let (manifest, lock) = if owner == "." {
                ("@workspace/Cargo.toml", "@workspace/Cargo.lock")
            } else {
                ("@workspace/", "@workspace/")
            };
            let manifest = if owner == "." {
                manifest.to_owned()
            } else {
                format!("{manifest}{owner}/Cargo.toml")
            };
            let lock = if owner == "." {
                lock.to_owned()
            } else {
                format!("{lock}{owner}/Cargo.lock")
            };
            include
                .push(PathPattern::parse(&manifest).expect("literal pattern"));
            include.push(PathPattern::parse(&lock).expect("literal pattern"));
        } else {
            include.push(
                PathPattern::parse("@project/Cargo.lock")
                    .expect("literal pattern"),
            );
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
    out
}
