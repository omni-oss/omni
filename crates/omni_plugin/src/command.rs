//! Command operands: the logical literal/expression distinction.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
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
    #[error("non-literal-operand")]
    NonLiteralOperand { index: usize },
    #[error("shell-is-not-argv")]
    ShellIsNotArgv,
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
}
