//! Notices are transactional output values, not host diagnostics.

use serde::{Deserialize, Serialize};

use crate::limits::{LimitId, Limits, MissingLimit};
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
    #[error("notice code is {len} bytes, over the {max}-byte limit")]
    CodeTooLong { len: usize, max: usize },
    #[error("notice code `{code}` is not snake_case")]
    CodeNotSnakeCase { code: String },
    #[error(
        "notice message is {len} bytes, over the {max}-byte limit for {limit}"
    )]
    MessageTooLong {
        limit: LimitId,
        len: usize,
        max: usize,
    },
    #[error("notice path violates a host limit: {0}")]
    PathLimit(crate::limits::LimitProblem),
    #[error("missing limit `{limit}`")]
    MissingLimit { limit: LimitId },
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
    pub fn validate(&self, limits: &Limits) -> Result<(), NoticeError> {
        if self.code.is_empty() {
            return Err(NoticeError::EmptyCode);
        }
        if self.code.len() > 64 {
            return Err(NoticeError::CodeTooLong {
                len: self.code.len(),
                max: 64,
            });
        }
        if !valid_code(&self.code) {
            return Err(NoticeError::CodeNotSnakeCase {
                code: self.code.clone(),
            });
        }
        let max = limits.require(LimitId::MaxNoticeBytes).map_err(
            |MissingLimit { limit }| NoticeError::MissingLimit { limit },
        )?;
        if self.message.len() as u64 > max {
            return Err(NoticeError::MessageTooLong {
                limit: LimitId::MaxNoticeBytes,
                len: self.message.len(),
                max: max as usize,
            });
        }
        if let Some(path) = &self.path {
            path.validate(limits).map_err(NoticeError::PathLimit)?;
        }
        Ok(())
    }
}
