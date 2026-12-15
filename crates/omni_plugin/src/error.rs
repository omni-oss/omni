//! Typed discovery errors.
//!
//! [`ProjectDiscoveryError`] is the contract's error record, not a
//! host diagnostic: its field shape and [`ErrorKind`] spelling are fixed by
//! `project-discovery-v0` and are serialized across the plugin boundary.
//! [`ErrorValidation`] is an internal host check over that record; it uses
//! plain `thiserror` because it never reaches users directly. The same split
//! applies to the other validation errors in this crate.

use serde::{Deserialize, Serialize};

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
    InvalidOutput,
    InvalidPriorContribution,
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
pub struct ProjectDiscoveryError {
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

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ErrorDetail {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query_index: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub io_class: Option<String>,
}

impl ErrorDetail {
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
}

/// Internal host validation of a wire error.
///
/// This is control-flow for the host, not a user-facing diagnostic; the plugin
/// receives a [`ProjectDiscoveryError`] instead.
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
    #[error("error detail does not match kind {0:?}")]
    DetailMismatch(ErrorKind),
    #[error("error message must not be empty")]
    EmptyMessage,
}

impl ProjectDiscoveryError {
    pub fn validate_guest(
        &self,
        assigned_roots: &[ProjectRootId],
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
        Ok(())
    }

    pub fn validate_host(&self) -> Result<(), ErrorValidation> {
        if self.kind.is_plugin_origin() {
            return Err(ErrorValidation::HostKindIsPluginOrigin(self.kind));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TransportFailure {
    GuestReported { kind: ErrorKind, message: String },
}
