//! Plugin-wire command operands: the logical literal/expression distinction.
//!
//! The host execution type is [`omni_command_config::CommandConfig`]. This
//! module keeps a separate wire DTO because the plugin contract spells argv
//! operands as `{literal}` / `{expr}` and does not expose the host-only
//! `Interpolated` operand. The conversions below lower the wire DTO into the
//! host type (and back, rejecting host-only interpolation) instead of
//! duplicating command semantics.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum CommandOperand {
    Literal(String),
    Expr(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Command {
    Shell(String),
    Argv(Vec<CommandOperand>),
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

impl From<CommandOperand> for omni_command_config::CommandOperand {
    fn from(value: CommandOperand) -> Self {
        match value {
            CommandOperand::Literal(value) => Self::Literal(value),
            CommandOperand::Expr(value) => Self::Expression(value),
        }
    }
}

impl From<Command> for omni_command_config::CommandConfig {
    fn from(value: Command) -> Self {
        match value {
            Command::Shell(value) => Self::Shell(value),
            Command::Argv(items) => {
                Self::Operands(items.into_iter().map(Into::into).collect())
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
            omni_command_config::CommandConfig::Shell(value) => {
                Self::Shell(value)
            }
            omni_command_config::CommandConfig::Argv(items) => Self::Argv(
                items.into_iter().map(CommandOperand::Literal).collect(),
            ),
            omni_command_config::CommandConfig::Operands(items) => {
                let mut operands = Vec::with_capacity(items.len());
                for (index, item) in items.into_iter().enumerate() {
                    operands.push(match item {
                        omni_command_config::CommandOperand::Literal(value) => {
                            CommandOperand::Literal(value)
                        }
                        omni_command_config::CommandOperand::Expression(
                            value,
                        ) => CommandOperand::Expr(value),
                        omni_command_config::CommandOperand::Interpolated {
                            ..
                        } => {
                            return Err(CommandError::InterpolatedOperand {
                                index,
                            });
                        }
                    });
                }
                Self::Argv(operands)
            }
        })
    }
}

impl Command {
    pub fn validate_literal_argv(&self) -> Result<(), CommandError> {
        match self {
            Self::Shell(_) => Err(CommandError::ShellIsNotArgv),
            Self::Argv(args) => {
                for (index, arg) in args.iter().enumerate() {
                    if matches!(arg, CommandOperand::Expr(_)) {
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
            r#"[{"literal":"pnpm"},{"literal":"run"},{"literal":"build"}]"#,
        )
        .unwrap();
        assert!(cmd.validate_literal_argv().is_ok());
        let raw: Result<Command, _> =
            serde_json::from_str(r#"["pnpm","run","build"]"#);
        assert!(raw.is_err());
        let expr: Command =
            serde_json::from_str(r#"[{"literal":"pnpm"},{"expr":"{{ x }}"}]"#)
                .unwrap();
        assert_eq!(
            expr.validate_literal_argv(),
            Err(CommandError::NonLiteralOperand { index: 1 })
        );
    }

    #[test]
    fn lowers_to_and_from_command_config() {
        let command: Command =
            serde_json::from_str(r#"[{"literal":"pnpm"},{"expr":"{{ x }}"}]"#)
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
}
