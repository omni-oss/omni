//! Plugin-wire command operands: the canonical tagged command shape.
//!
//! The host execution type is [`omni_command_config::CommandConfig`]. This
//! module keeps a separate wire DTO because the plugin contract spells a
//! command as `{kind: argv|shell}` and argv operands as `{literal}`/`{expr}`,
//! and does not expose the host-only `Interpolated` operand. The conversions
//! below lower the wire DTO into the host type (and back, rejecting host-only
//! interpolation) instead of duplicating command semantics.

use serde::{Deserialize, Serialize};

/// One argv operand. The object carries exactly one of `literal` or `expr`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum Operand {
    Literal { literal: String },
    Expr { expr: String },
}

/// A canonical command: an argv plan or a shell string, never both.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Command {
    Argv { argv: Vec<Operand> },
    Shell { shell: String },
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CommandError {
    #[error("argv operand {index} is not a literal")]
    NonLiteralOperand { index: usize },
    #[error("a shell command is not an argv plan")]
    ShellIsNotArgv,
    #[error("argv operand {index} uses host-only interpolation")]
    InterpolatedOperand { index: usize },
}

impl From<Operand> for omni_command_config::CommandOperand {
    fn from(value: Operand) -> Self {
        match value {
            Operand::Literal { literal } => Self::Literal(literal),
            Operand::Expr { expr } => Self::Expression(expr),
        }
    }
}

impl From<Command> for omni_command_config::CommandConfig {
    fn from(value: Command) -> Self {
        match value {
            Command::Shell { shell } => Self::Shell(shell),
            Command::Argv { argv } => {
                Self::Operands(argv.into_iter().map(Into::into).collect())
            }
        }
    }
}

impl TryFrom<omni_command_config::CommandConfig> for Command {
    type Error = CommandError;

    fn try_from(
        value: omni_command_config::CommandConfig,
    ) -> Result<Self, Self::Error> {
        Ok(match value {
            omni_command_config::CommandConfig::Shell(shell) => {
                Self::Shell { shell }
            }
            omni_command_config::CommandConfig::Argv(items) => Self::Argv {
                argv: items
                    .into_iter()
                    .map(|literal| Operand::Literal { literal })
                    .collect(),
            },
            omni_command_config::CommandConfig::Operands(items) => {
                let mut argv = Vec::with_capacity(items.len());
                for (index, item) in items.into_iter().enumerate() {
                    argv.push(match item {
                        omni_command_config::CommandOperand::Literal(
                            literal,
                        ) => Operand::Literal { literal },
                        omni_command_config::CommandOperand::Expression(
                            expr,
                        ) => Operand::Expr { expr },
                        omni_command_config::CommandOperand::Interpolated {
                            ..
                        } => {
                            return Err(CommandError::InterpolatedOperand {
                                index,
                            });
                        }
                    });
                }
                Self::Argv { argv }
            }
        })
    }
}

impl Command {
    pub fn validate_literal_argv(&self) -> Result<(), CommandError> {
        match self {
            Self::Shell { .. } => Err(CommandError::ShellIsNotArgv),
            Self::Argv { argv } => {
                for (index, arg) in argv.iter().enumerate() {
                    if matches!(arg, Operand::Expr { .. }) {
                        return Err(CommandError::NonLiteralOperand { index });
                    }
                }
                Ok(())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn literal_argv() {
        let cmd: Command = serde_json::from_str(
            r#"{"kind":"argv","argv":[{"literal":"pnpm"},{"literal":"run"},{"literal":"build"}]}"#,
        )
        .unwrap();
        assert!(cmd.validate_literal_argv().is_ok());
        let expr: Command = serde_json::from_str(
            r#"{"kind":"argv","argv":[{"literal":"pnpm"},{"expr":"{{ x }}"}]}"#,
        )
        .unwrap();
        assert_eq!(
            expr.validate_literal_argv(),
            Err(CommandError::NonLiteralOperand { index: 1 })
        );
        let shell: Command = serde_json::from_str(
            r#"{"kind":"shell","shell":"pnpm run build"}"#,
        )
        .unwrap();
        assert_eq!(
            shell.validate_literal_argv(),
            Err(CommandError::ShellIsNotArgv)
        );
    }

    #[test]
    fn old_untagged_forms_are_rejected() {
        for json in [
            r#""pnpm run build""#,
            r#"["pnpm","run","build"]"#,
            r#"[{"literal":"pnpm"}]"#,
        ] {
            assert!(
                serde_json::from_str::<Command>(json).is_err(),
                "must reject {json}"
            );
        }
    }

    #[test]
    fn tagged_round_trip_keeps_operands() {
        for json in [
            r#"{"kind":"argv","argv":[{"literal":"pnpm"},{"expr":"{{ x }}"}]}"#,
            r#"{"kind":"shell","shell":"pnpm run build"}"#,
        ] {
            let first: Command = serde_json::from_str(json).unwrap();
            let encoded = serde_json::to_string(&first).unwrap();
            let second: Command = serde_json::from_str(&encoded).unwrap();
            assert_eq!(first, second);
        }
    }

    #[test]
    fn lowers_to_and_from_command_config() {
        let command: Command = serde_json::from_str(
            r#"{"kind":"argv","argv":[{"literal":"pnpm"},{"expr":"{{ x }}"}]}"#,
        )
        .unwrap();
        let config: omni_command_config::CommandConfig = command.clone().into();
        assert_eq!(
            config,
            omni_command_config::CommandConfig::Operands(vec![
                omni_command_config::CommandOperand::Literal("pnpm".into()),
                omni_command_config::CommandOperand::Expression(
                    "{{ x }}".into()
                ),
            ])
        );
        assert_eq!(Command::try_from(config).unwrap(), command);
    }

    #[test]
    fn rejects_host_interpolated_operands() {
        let config = omni_command_config::CommandConfig::operands([
            omni_command_config::CommandOperand::interpolated(
                "{{ n }}",
                [("n", "v")],
            ),
        ]);
        assert_eq!(
            Command::try_from(config),
            Err(CommandError::InterpolatedOperand { index: 0 })
        );
    }
}
