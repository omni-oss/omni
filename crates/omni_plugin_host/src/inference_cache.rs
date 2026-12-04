//! P07 inference-cache records and the captured-input boundary.
//!
//! The host owns the record schema and validation; the disk store in
//! `omni_cache::inference` owns paths and atomic publication. Evidence is kept
//! separately from the stable lookup identity: a changed/missing/membership
//! observation invalidates a record but does not create key cardinality.

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use omni_cache::inference::{CacheHeader, CacheScope, InferenceCache};
use omni_plugin::{
    CandidateDisposition, Claim, InferenceOutcome, InputPath, Notice,
    ProjectRootId, RootRef, StateUpdate,
};
use omni_plugin_configurations::PluginHook;
use serde::{Deserialize, Serialize};

use crate::identity::{INFERENCE_CACHE_FORMAT_VERSION, host_build_id};

/// Bump when the record/evidence encoding changes. A cache-only cold start.
pub const INFERENCE_RECORD_FORMAT_VERSION: u32 = 1;

/// A hook whose output can be reused.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize,
)]
#[serde(rename_all = "kebab-case")]
pub enum CachedHook {
    OnWorkspace,
    FilterCandidates,
    InferProjects,
    ResolveDependencies,
}

impl CachedHook {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::OnWorkspace => "on-workspace",
            Self::FilterCandidates => "filter-candidates",
            Self::InferProjects => "infer-projects",
            Self::ResolveDependencies => "resolve-dependencies",
        }
    }

    pub fn from_plugin_hook(hook: PluginHook) -> Option<Self> {
        match hook {
            PluginHook::OnWorkspace => Some(Self::OnWorkspace),
            PluginHook::FilterCandidates => Some(Self::FilterCandidates),
            PluginHook::InferProjects => Some(Self::InferProjects),
            PluginHook::ResolveDependencies => Some(Self::ResolveDependencies),
            PluginHook::Observe => None,
        }
    }
}

/// A stage-appropriate hook outcome.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "hook", content = "outcome", rename_all = "kebab-case")]
pub enum CachedOutcome {
    OnWorkspace {},
    FilterCandidates { disposition: CandidateDisposition },
    InferProjects { outcome: InferenceOutcome },
    ResolveDependencies {},
}

impl CachedOutcome {
    pub fn hook(&self) -> CachedHook {
        match self {
            Self::OnWorkspace {} => CachedHook::OnWorkspace,
            Self::FilterCandidates { .. } => CachedHook::FilterCandidates,
            Self::InferProjects { .. } => CachedHook::InferProjects,
            Self::ResolveDependencies {} => CachedHook::ResolveDependencies,
        }
    }
}

/// One observation of a tracked path, with content evidence only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case", deny_unknown_fields)]
pub enum ObservationRecord {
    File {
        len: u64,
        digest: String,
    },
    Missing,
    Present {
        kind: String,
    },
    Dir {
        entry_count: u32,
        membership_digest: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PathEvidenceRecord {
    pub path: String,
    pub observation: ObservationRecord,
}

/// Bounded, ordered evidence captured from the pass input view.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvidenceRecord {
    pub paths: Vec<PathEvidenceRecord>,
}

impl EvidenceRecord {
    pub fn is_empty(&self) -> bool {
        self.paths.is_empty()
    }

    pub fn push(
        &mut self,
        path: impl Into<String>,
        observation: ObservationRecord,
    ) {
        self.paths.push(PathEvidenceRecord {
            path: path.into(),
            observation,
        });
    }

    /// Sort and de-duplicate by path; the last observation wins.
    pub fn canonicalize(&mut self) {
        self.paths.sort_by(|a, b| a.path.cmp(&b.path));
        self.paths.dedup_by(|later, earlier| {
            if later.path == earlier.path {
                earlier.observation = later.observation.clone();
                true
            } else {
                false
            }
        });
    }
}

/// The persisted logical record for one activation/hook/root (or singleton).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InferenceRecord {
    pub format: u32,
    pub hook: CachedHook,
    pub activation: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root: Option<ProjectRootId>,
    /// The stable semantic identity this record was written for.
    pub identity: String,
    pub outcome: CachedOutcome,
    #[serde(default)]
    pub state: StateUpdate,
    #[serde(default)]
    pub claims: Vec<Claim>,
    #[serde(default)]
    pub notices: Vec<Notice>,
    #[serde(default)]
    pub dependencies: Vec<RootRef>,
    #[serde(default)]
    pub extra_inputs: Vec<InputPath>,
    pub evidence: EvidenceRecord,
}

impl InferenceRecord {
    pub fn hook(&self) -> CachedHook {
        self.outcome.hook()
    }

    pub fn matches_hook(&self, hook: CachedHook) -> bool {
        self.hook == hook && self.outcome.hook() == hook
    }

    pub fn encode(&self) -> Result<Vec<u8>, serde_json::Error> {
        serde_json::to_vec(self)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, serde_json::Error> {
        serde_json::from_slice(bytes)
    }

    /// Build the small header the store checks before reading the body.
    pub fn header(&self, lookup_hash: &str, body: &[u8]) -> CacheHeader {
        CacheHeader {
            format: INFERENCE_CACHE_FORMAT_VERSION,
            host_impl: host_build_id(),
            hook: self.hook().as_str().to_owned(),
            lookup_hash: lookup_hash.to_owned(),
            identity_hash: self.identity.clone(),
            body_len: body.len() as u64,
            body_hash: hex_digest(body),
        }
    }
}

pub fn hex_digest(bytes: &[u8]) -> String {
    blake3::hash(bytes).to_hex().to_string()
}

/// Why evidence could not be validated. A denial, containment failure or
/// unavailable service makes reuse a miss; the live path then reports the
/// authoritative error.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum InputValidationError {
    #[error("input evidence is unavailable: {0}")]
    Unavailable(String),
    #[error("input evidence was denied: {0}")]
    Denied(String),
    #[error("input evidence is outside the containment root: {0}")]
    Containment(String),
    #[error("input evidence exceeded a bound: {0}")]
    Limit(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EvidenceValidation {
    Unchanged,
    Changed { changes: Vec<String> },
}

/// Host-owned captured-input service.
///
/// The P08 adapter records every `read`/`exists`/`list` observation against the
/// requesting `(activation, hook, root)`, validates an external evidence record
/// through the same authorization and containment path as a live read, and
/// merges validated observations into the pass view so the final revalidation
/// covers them.
#[async_trait]
pub trait InferenceInputs: Send + Sync {
    /// Start a fresh attribution bucket for one invocation.
    fn begin_invocation(
        &self,
        activation: &str,
        hook: CachedHook,
        root: Option<&ProjectRootId>,
    );

    /// Evidence observed during the current invocation for this target.
    fn evidence_for(
        &self,
        activation: &str,
        hook: CachedHook,
        root: Option<&ProjectRootId>,
    ) -> EvidenceRecord;

    /// Re-observe external evidence. `Err` is a reuse miss, not a pass failure.
    async fn validate_evidence(
        &self,
        evidence: &EvidenceRecord,
    ) -> Result<EvidenceValidation, InputValidationError>;

    /// Include validated evidence in the pass's final revalidation.
    async fn track_validated(
        &self,
        evidence: &EvidenceRecord,
    ) -> Result<(), InputValidationError>;
}

/// Host-owned inference cache wiring, supplied by the composition root.
#[derive(Clone)]
pub struct InferenceRuntime {
    pub cache: Arc<dyn InferenceCache>,
    pub inputs: Arc<dyn InferenceInputs>,
    pub scope: CacheScope,
    pub max_candidates: usize,
    pub max_body_bytes: u64,
    pub max_total_bytes: u64,
    pub max_provisional_records: usize,
    pub max_provisional_bytes: u64,
}

/// A bounded, sanitized cache warning. These never fail a pass.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CacheWarning {
    pub code: &'static str,
    pub message: String,
}

pub const MAX_CACHE_WARNINGS: usize = 16;

/// A service that disables inference caching: claimers always miss.
pub struct UnavailableInferenceInputs;

#[async_trait]
impl InferenceInputs for UnavailableInferenceInputs {
    fn begin_invocation(
        &self,
        _activation: &str,
        _hook: CachedHook,
        _root: Option<&ProjectRootId>,
    ) {
    }

    fn evidence_for(
        &self,
        _activation: &str,
        _hook: CachedHook,
        _root: Option<&ProjectRootId>,
    ) -> EvidenceRecord {
        EvidenceRecord::default()
    }

    async fn validate_evidence(
        &self,
        _evidence: &EvidenceRecord,
    ) -> Result<EvidenceValidation, InputValidationError> {
        Err(InputValidationError::Unavailable(
            "no inference input service is wired".into(),
        ))
    }

    async fn track_validated(
        &self,
        _evidence: &EvidenceRecord,
    ) -> Result<(), InputValidationError> {
        Ok(())
    }
}

/// Evidence downcast helpers used by tests and the P08 adapter.
pub fn file_observation(
    len: u64,
    digest: impl Into<String>,
) -> ObservationRecord {
    ObservationRecord::File {
        len,
        digest: digest.into(),
    }
}

pub fn dir_observation(
    entry_count: u32,
    membership_digest: impl Into<String>,
) -> ObservationRecord {
    ObservationRecord::Dir {
        entry_count,
        membership_digest: membership_digest.into(),
    }
}

pub fn evidence_map(
    evidence: &EvidenceRecord,
) -> BTreeMap<&str, &ObservationRecord> {
    evidence
        .paths
        .iter()
        .map(|entry| (entry.path.as_str(), &entry.observation))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use omni_plugin::{InferenceOutcome, ProjectContribution};

    fn record() -> InferenceRecord {
        let mut evidence = EvidenceRecord::default();
        evidence.push("package.json", file_observation(4, "abcd"));
        evidence.push("missing.txt", ObservationRecord::Missing);
        InferenceRecord {
            format: INFERENCE_RECORD_FORMAT_VERSION,
            hook: CachedHook::InferProjects,
            activation: "a".into(),
            root: Some(ProjectRootId::try_from("root".to_owned()).unwrap()),
            identity: "identity".into(),
            outcome: CachedOutcome::InferProjects {
                outcome: InferenceOutcome::Accepted {
                    project: Box::new(ProjectContribution::default()),
                },
            },
            state: StateUpdate::Keep {},
            claims: Vec::new(),
            notices: Vec::new(),
            dependencies: Vec::new(),
            extra_inputs: Vec::new(),
            evidence,
        }
    }

    #[test]
    fn record_round_trips_with_strict_shape() {
        let record = record();
        let bytes = record.encode().unwrap();
        assert_eq!(InferenceRecord::decode(&bytes).unwrap(), record);
        let header = record.header("lookup", &bytes);
        assert_eq!(header.hook, "infer-projects");
        assert_eq!(header.body_len, bytes.len() as u64);
    }

    #[test]
    fn unknown_fields_and_hook_mismatch_are_rejected() {
        let mut value = serde_json::to_value(record()).unwrap();
        value["unexpected"] = serde_json::json!(1);
        assert!(
            InferenceRecord::decode(&serde_json::to_vec(&value).unwrap())
                .is_err()
        );

        let mut record = record();
        record.outcome = CachedOutcome::ResolveDependencies {};
        assert!(!record.matches_hook(CachedHook::InferProjects));
    }

    #[test]
    fn evidence_is_canonical_and_deterministic() {
        let mut a = EvidenceRecord::default();
        a.push("b", ObservationRecord::Missing);
        a.push("a", file_observation(1, "x"));
        let mut b = EvidenceRecord::default();
        b.push("a", file_observation(1, "x"));
        b.push("b", ObservationRecord::Missing);
        a.canonicalize();
        b.canonicalize();
        assert_eq!(a, b);
        assert_eq!(evidence_map(&a).len(), 2);
    }
}
