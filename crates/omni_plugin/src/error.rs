//! Typed discovery errors and transport-overflow classification.
//!
//! [`ProjectDiscoveryCapabilityError`] is the contract's error record, not a
//! host diagnostic: its field shape and [`ErrorKind`] spelling are fixed by
//! `project-discovery-v0` and are serialized across the plugin boundary.
//! [`ErrorValidation`] is an internal host check over that record; it uses
//! plain `thiserror` because it never reaches users directly. The same split
//! applies to the other validation errors in this crate.

use serde::{Deserialize, Serialize};

use crate::limits::{
    LimitExceededDetail, LimitId, LimitScope, LimitUnit, Limits, MissingLimit,
};
use crate::path::{ProjectRootId, WorkspacePath};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorKind {
    MalformedInput,
    UnsupportedInput,
    ContradictoryEvidence,
    AmbiguousEvidence,
    Internal,
    ClaimAccessDenied,
    ReadDenied,
    InvalidCursor,
    InputUnavailable,
    InvalidQuery,
    LimitExceeded,
    InvalidOutput,
    Timeout,
    Cancelled,
}

impl ErrorKind {
    pub fn is_plugin_origin(self) -> bool {
        matches!(
            self,
            Self::MalformedInput
                | Self::UnsupportedInput
                | Self::ContradictoryEvidence
                | Self::AmbiguousEvidence
                | Self::Internal
        )
    }

    pub fn is_host_origin(self) -> bool {
        !self.is_plugin_origin()
    }
}

#[derive(
    Debug, Clone, PartialEq, Eq, Serialize, Deserialize, thiserror::Error,
)]
#[error("{message}")]
#[serde(deny_unknown_fields)]
pub struct ProjectDiscoveryCapabilityError {
    pub kind: ErrorKind,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root: Option<ProjectRootId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<WorkspacePath>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<ErrorDetail>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

pub type ProjectDiscoveryError = ProjectDiscoveryCapabilityError;

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ErrorDetail {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<LimitId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<LimitScope>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<LimitUnit>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub configured: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempt: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query_index: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub io_class: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deadline: Option<String>,
}

impl ErrorDetail {
    pub fn limit_exceeded(detail: &LimitExceededDetail) -> Self {
        Self {
            limit: Some(detail.limit),
            scope: Some(detail.scope),
            unit: Some(detail.unit),
            configured: Some(detail.configured),
            observed: Some(detail.observed),
            attempt: detail.attempt,
            ..Self::default()
        }
    }

    pub fn invalid_query(query_index: Option<u32>) -> Self {
        Self {
            query_index,
            ..Self::default()
        }
    }

    pub fn invalid_cursor(position: Option<u64>) -> Self {
        Self {
            position,
            ..Self::default()
        }
    }

    pub fn claim_access_denied(subject: Option<String>) -> Self {
        Self {
            subject,
            ..Self::default()
        }
    }

    pub fn read_denied(subject: Option<String>) -> Self {
        Self {
            subject,
            ..Self::default()
        }
    }

    pub fn input_unavailable(io_class: Option<String>) -> Self {
        Self {
            io_class,
            ..Self::default()
        }
    }

    pub fn timeout(deadline: Option<String>) -> Self {
        Self {
            deadline,
            ..Self::default()
        }
    }

    pub fn cancelled(deadline: Option<String>) -> Self {
        Self {
            deadline,
            ..Self::default()
        }
    }
}

/// Internal host validation of a wire error.
///
/// This is control-flow for the host, not a user-facing diagnostic; the plugin
/// receives a [`ProjectDiscoveryCapabilityError`] instead.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ErrorValidation {
    #[error("guest error kind {0:?} is host-origin")]
    GuestKindIsHostOrigin(ErrorKind),
    #[error("host error kind {0:?} is plugin-origin")]
    HostKindIsPluginOrigin(ErrorKind),
    #[error("guest error must not carry host detail")]
    GuestDetailForbidden,
    #[error("guest error kind {0:?} may not carry format or version")]
    GuestFormatNotAllowed(ErrorKind),
    #[error("error root {0} is not assigned to this activation")]
    RootNotAssigned(ProjectRootId),
    #[error("limit-exceeded errors require complete limit detail")]
    LimitExceededDetailRequired,
    #[error("error detail does not match kind {0:?}")]
    DetailMismatch(ErrorKind),
    #[error("error message must not be empty")]
    EmptyMessage,
    #[error("error message is {len} bytes, over the {max}-byte limit")]
    MessageTooLong { len: usize, max: usize },
    #[error("missing limit `{0}`")]
    MissingLimit(LimitId),
    #[error("limit detail for `{limit}` does not match its scope or unit")]
    LimitDetailMismatch { limit: LimitId },
    #[error("limit {configured} was not exceeded (observed {observed})")]
    LimitNotExceeded { configured: u64, observed: u64 },
}

impl ProjectDiscoveryCapabilityError {
    pub fn validate_guest(
        &self,
        assigned_roots: &[ProjectRootId],
        limits: &Limits,
    ) -> Result<(), ErrorValidation> {
        if self.kind.is_host_origin() {
            return Err(ErrorValidation::GuestKindIsHostOrigin(self.kind));
        }
        if self.detail.is_some() {
            return Err(ErrorValidation::GuestDetailForbidden);
        }
        if self
            .root
            .as_ref()
            .is_some_and(|root| !assigned_roots.contains(root))
        {
            return Err(ErrorValidation::RootNotAssigned(
                self.root.clone().expect("checked"),
            ));
        }
        if (self.format.is_some() || self.version.is_some())
            && !matches!(
                self.kind,
                ErrorKind::MalformedInput | ErrorKind::UnsupportedInput
            )
        {
            return Err(ErrorValidation::GuestFormatNotAllowed(self.kind));
        }
        if self.message.is_empty() {
            return Err(ErrorValidation::EmptyMessage);
        }
        let max = limits.require(LimitId::MaxNoticeBytes).map_err(|_| {
            ErrorValidation::MissingLimit(LimitId::MaxNoticeBytes)
        })?;
        if self.message.len() as u64 > max {
            return Err(ErrorValidation::MessageTooLong {
                len: self.message.len(),
                max: max as usize,
            });
        }
        Ok(())
    }

    pub fn validate_host(
        &self,
        _limits: &Limits,
    ) -> Result<(), ErrorValidation> {
        if self.kind.is_plugin_origin() {
            return Err(ErrorValidation::HostKindIsPluginOrigin(self.kind));
        }
        if self.kind == ErrorKind::LimitExceeded {
            let detail = self
                .detail
                .as_ref()
                .ok_or(ErrorValidation::LimitExceededDetailRequired)?;
            let (
                Some(limit),
                Some(scope),
                Some(unit),
                Some(configured),
                Some(observed),
            ) = (
                detail.limit,
                detail.scope,
                detail.unit,
                detail.configured,
                detail.observed,
            )
            else {
                return Err(ErrorValidation::LimitExceededDetailRequired);
            };
            if scope != limit.scope() || unit != limit.unit() {
                return Err(ErrorValidation::LimitDetailMismatch { limit });
            }
            if observed <= configured {
                return Err(ErrorValidation::LimitNotExceeded {
                    configured,
                    observed,
                });
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TransportFailure {
    HostAggregateOverflow { detail: LimitExceededDetail },
    HostLimitExceeded(LimitExceededDetail),
    GuestReported { kind: ErrorKind, message: String },
}

impl TransportFailure {
    pub fn permits_split(&self) -> bool {
        matches!(
            self,
            Self::HostAggregateOverflow { detail } if detail.scope == LimitScope::Transport
        )
    }

    pub fn publishes_partial(&self) -> bool {
        false
    }
}

impl From<MissingLimit> for ProjectDiscoveryCapabilityError {
    fn from(value: MissingLimit) -> Self {
        Self {
            kind: ErrorKind::InvalidOutput,
            message: format!("missing limit `{}`", value.limit.as_str()),
            root: None,
            path: None,
            detail: None,
            format: None,
            version: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_only_for_host_aggregate_transport() {
        let detail = LimitExceededDetail {
            limit: LimitId::MaxOutputBytes,
            scope: LimitScope::Transport,
            unit: LimitUnit::Bytes,
            configured: 10,
            observed: 11,
            attempt: None,
        };
        assert!(
            TransportFailure::HostAggregateOverflow { detail }.permits_split()
        );
        assert!(!TransportFailure::HostLimitExceeded(detail).permits_split());
        assert!(
            !TransportFailure::GuestReported {
                kind: ErrorKind::LimitExceeded,
                message: "too big".into()
            }
            .permits_split()
        );
    }

    fn host_error(
        limit: LimitId,
        scope: LimitScope,
        unit: LimitUnit,
        configured: u64,
        observed: u64,
    ) -> ProjectDiscoveryCapabilityError {
        ProjectDiscoveryCapabilityError {
            kind: ErrorKind::LimitExceeded,
            message: "limit".into(),
            root: None,
            path: None,
            detail: Some(ErrorDetail {
                limit: Some(limit),
                scope: Some(scope),
                unit: Some(unit),
                configured: Some(configured),
                observed: Some(observed),
                ..ErrorDetail::default()
            }),
            format: None,
            version: None,
        }
    }

    #[test]
    fn host_limit_facts_are_validated() {
        let limits = Limits::new();
        assert!(matches!(
            host_error(
                LimitId::MaxReadBytes,
                LimitScope::Root,
                LimitUnit::Count,
                10,
                9
            )
            .validate_host(&limits),
            Err(ErrorValidation::LimitDetailMismatch {
                limit: LimitId::MaxReadBytes
            })
        ));
        assert!(matches!(
            host_error(
                LimitId::MaxReadBytes,
                LimitScope::Transport,
                LimitUnit::Bytes,
                10,
                10
            )
            .validate_host(&limits),
            Err(ErrorValidation::LimitNotExceeded { .. })
        ));
        assert!(
            host_error(
                LimitId::MaxReadBytes,
                LimitScope::Transport,
                LimitUnit::Bytes,
                10,
                11
            )
            .validate_host(&limits)
            .is_ok()
        );
    }

    #[test]
    fn guest_message_requires_a_configured_bound() {
        let error = ProjectDiscoveryCapabilityError {
            kind: ErrorKind::MalformedInput,
            message: "bad".into(),
            root: None,
            path: None,
            detail: None,
            format: None,
            version: None,
        };
        assert!(matches!(
            error.validate_guest(&[], &Limits::new()),
            Err(ErrorValidation::MissingLimit(LimitId::MaxNoticeBytes))
        ));
        let mut limits = Limits::new();
        limits.set(LimitId::MaxNoticeBytes, 3).unwrap();
        assert!(error.validate_guest(&[], &limits).is_ok());
    }
}
