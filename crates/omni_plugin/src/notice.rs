//! Notices are transactional output values, not host diagnostics.

use serde::{Deserialize, Serialize};

use crate::path::WorkspacePath;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum NoticeSeverity {
    Info,
    Warning,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Notice {
    pub code: String,
    pub severity: NoticeSeverity,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<WorkspacePath>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum NoticeError {
    #[error("notice code must not be empty")]
    EmptyCode,
    #[error("notice code `{code}` is not snake_case")]
    CodeNotSnakeCase { code: String },
}

fn valid_code(code: &str) -> bool {
    let mut parts = code.split('_');
    let Some(first) = parts.next() else {
        return false;
    };
    if first.is_empty()
        || !first
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        || !first.as_bytes()[0].is_ascii_lowercase()
    {
        return false;
    }
    parts.all(|p| {
        !p.is_empty()
            && p.as_bytes()[0].is_ascii_lowercase()
            && p.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
    })
}

impl Notice {
    pub fn validate(&self) -> Result<(), NoticeError> {
        if self.code.is_empty() {
            return Err(NoticeError::EmptyCode);
        }
        if !valid_code(&self.code) {
            return Err(NoticeError::CodeNotSnakeCase {
                code: self.code.clone(),
            });
        }
        Ok(())
    }
}
