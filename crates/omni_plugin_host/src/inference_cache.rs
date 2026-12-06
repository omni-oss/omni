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

use crate::identity::host_build_id;

/// Bump when the record/evidence encoding changes. A cache-only cold start.
pub const INFERENCE_RECORD_FORMAT_VERSION: u32 = 3;
/// Evidence bounds (also enforced by the P08 adapter's input limits).
pub const MAX_EVIDENCE_PATHS: usize = 4096;
pub const MAX_EVIDENCE_PATH_BYTES: usize = 4096;

/// A hook whose output can be reused.
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Serialize,
    Deserialize,
    strum::IntoStaticStr,
)]
#[serde(rename_all = "kebab-case")]
#[strum(serialize_all = "kebab-case")]
pub enum CachedHook {
    OnWorkspace,
    FilterCandidates,
    InferProjects,
    ResolveDependencies,
}

impl CachedHook {
    pub fn as_str(self) -> &'static str {
        self.into()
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
#[serde(
    tag = "hook",
    content = "outcome",
    rename_all = "kebab-case",
    deny_unknown_fields
)]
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
    /// Workspace-relative path used to re-observe the file.
    pub path: String,
    /// The typed input path the plugin read (`@project/...` or
    /// `@workspace/...`). Optional for records written before format 2.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_path: Option<String>,
    /// Root against which `input_path` must be resolved. Set when a batched
    /// read is attributed to a sibling result.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub authorizing_root: Option<String>,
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
        self.push_input(path, None, observation);
    }

    pub fn push_input(
        &mut self,
        path: impl Into<String>,
        input_path: Option<String>,
        observation: ObservationRecord,
    ) {
        self.push_input_for(path, input_path, None, observation);
    }

    pub fn push_input_for(
        &mut self,
        path: impl Into<String>,
        input_path: Option<String>,
        authorizing_root: Option<String>,
        observation: ObservationRecord,
    ) {
        self.paths.push(PathEvidenceRecord {
            path: path.into(),
            input_path,
            authorizing_root,
            observation,
        });
    }

    /// Sort by path and drop exact duplicates. Multiple different observations
    /// of one path are preserved: F10 records `exists`/`read`/`list` separately
    /// and the strongest content evidence must survive canonicalization.
    pub fn canonicalize(&mut self) {
        self.paths.sort_by(|a, b| {
            a.path.cmp(&b.path).then_with(|| {
                format!("{:?}", a.observation)
                    .cmp(&format!("{:?}", b.observation))
            })
        });
        self.paths.dedup();
    }

    /// Enforce count/path/digest bounds and reject malformed evidence.
    pub fn validate(&self) -> Result<(), InputValidationError> {
        if self.paths.len() > MAX_EVIDENCE_PATHS {
            return Err(InputValidationError::Limit(format!(
                "evidence has more than {MAX_EVIDENCE_PATHS} paths"
            )));
        }
        for entry in &self.paths {
            if entry.path.is_empty()
                || entry.path.len() > MAX_EVIDENCE_PATH_BYTES
                || entry.path.starts_with('/')
                || entry.path.contains('\\')
                || entry.path.split('/').any(|segment| segment == "..")
            {
                return Err(InputValidationError::Limit(format!(
                    "invalid evidence path `{}`",
                    entry.path
                )));
            }
            match &entry.observation {
                ObservationRecord::File { digest, .. }
                | ObservationRecord::Dir {
                    membership_digest: digest,
                    ..
                } => {
                    if digest.len() != 64
                        || !digest.bytes().all(|byte| byte.is_ascii_hexdigit())
                    {
                        return Err(InputValidationError::Limit(format!(
                            "invalid evidence digest for `{}`",
                            entry.path
                        )));
                    }
                }
                ObservationRecord::Present { kind } => {
                    if !matches!(
                        kind.as_str(),
                        "file" | "dir" | "symlink" | "other"
                    ) {
                        return Err(InputValidationError::Limit(format!(
                            "invalid evidence kind `{kind}`"
                        )));
                    }
                }
                ObservationRecord::Missing => {}
            }
        }
        Ok(())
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
    pub state: StateUpdate,
    pub claims: Vec<Claim>,
    pub notices: Vec<Notice>,
    pub dependencies: Vec<RootRef>,
    pub extra_inputs: Vec<InputPath>,
    pub evidence: EvidenceRecord,
}

/// A strict record decode/validation failure.
#[derive(Debug, thiserror::Error)]
pub enum RecordError {
    #[error("invalid inference record JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("unsupported inference record format {0}")]
    UnsupportedFormat(u32),
    #[error("record hook does not match its outcome")]
    HookMismatch,
    #[error("record root does not match its hook")]
    RootMismatch,
    #[error("record evidence is invalid: {0}")]
    Evidence(InputValidationError),
    #[error("record targets a different activation/root/identity")]
    TargetMismatch,
}

impl InferenceRecord {
    pub fn hook(&self) -> CachedHook {
        self.outcome.hook()
    }

    pub fn matches_hook(&self, hook: CachedHook) -> bool {
        self.hook == hook && self.outcome.hook() == hook
    }

    /// Validate the internal invariants a decoded record must satisfy.
    pub fn validate_self(&self) -> Result<(), RecordError> {
        if self.format != INFERENCE_RECORD_FORMAT_VERSION {
            return Err(RecordError::UnsupportedFormat(self.format));
        }
        if self.hook != self.outcome.hook() {
            return Err(RecordError::HookMismatch);
        }
        let root_hook = self.hook != CachedHook::OnWorkspace;
        if root_hook != self.root.is_some() {
            return Err(RecordError::RootMismatch);
        }
        if (self.hook != CachedHook::InferProjects && !self.claims.is_empty())
            || (self.hook != CachedHook::ResolveDependencies
                && !self.dependencies.is_empty())
            || (self.hook != CachedHook::FilterCandidates
                && !self.extra_inputs.is_empty())
        {
            return Err(RecordError::HookMismatch);
        }
        self.evidence.validate().map_err(RecordError::Evidence)?;
        Ok(())
    }

    /// Validate the record against the lookup target before reuse.
    pub fn validate_target(
        &self,
        hook: CachedHook,
        activation: &str,
        root: Option<&ProjectRootId>,
        identity: &str,
    ) -> Result<(), RecordError> {
        self.validate_self()?;
        if !self.matches_hook(hook)
            || self.activation != activation
            || self.root.as_ref() != root
            || self.identity != identity
        {
            return Err(RecordError::TargetMismatch);
        }
        Ok(())
    }

    pub fn encode(&self) -> Result<Vec<u8>, RecordError> {
        self.validate_self()?;
        let mut canonical = self.clone();
        canonical.evidence.canonicalize();
        serde_json::to_vec(&canonical).map_err(RecordError::Json)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, RecordError> {
        let record: Self = serde_json::from_slice(bytes)?;
        record.validate_self()?;
        Ok(record)
    }

    /// Build the small header the store checks before reading the body.
    pub fn header(&self, lookup_hash: &str, body: &[u8]) -> CacheHeader {
        CacheHeader {
            format: crate::identity::INFERENCE_CACHE_FORMAT_VERSION,
            host_impl: host_build_id(),
            hook: self.hook.as_str().to_owned(),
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
    #[error("input validation was cancelled")]
    Cancelled,
    #[error("input validation exhausted a command budget: {0}")]
    Budget(String),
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

    /// Start one invocation whose assigned roots are exactly `roots`. The
    /// default keeps the single-root API; adapters that enforce per-root reads
    /// override this to replace, not accumulate, the assigned set.
    fn begin_batch(
        &self,
        activation: &str,
        hook: CachedHook,
        roots: &[ProjectRootId],
    ) {
        for root in roots {
            self.begin_invocation(activation, hook, Some(root));
        }
    }

    /// Evidence observed during the current invocation for this target.
    fn evidence_for(
        &self,
        activation: &str,
        hook: CachedHook,
        root: Option<&ProjectRootId>,
    ) -> EvidenceRecord;

    /// Whether this service can validate and capture evidence at all.
    fn is_available(&self) -> bool {
        true
    }

    /// Re-observe external evidence for one target. A mismatch is a reuse
    /// miss; `Cancelled`/`Budget` are fatal for the pass.
    async fn validate_evidence(
        &self,
        activation: &str,
        hook: CachedHook,
        root: Option<&ProjectRootId>,
        evidence: &EvidenceRecord,
    ) -> Result<EvidenceValidation, InputValidationError>;

    /// Include validated evidence in the pass's final revalidation.
    async fn track_validated(
        &self,
        activation: &str,
        hook: CachedHook,
        root: Option<&ProjectRootId>,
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
    pub max_command_lookup_bytes: u64,
    pub max_provisional_records: usize,
    pub max_provisional_bytes: u64,
}

/// A bounded, sanitized cache warning. These never fail a pass. Attribution is
/// optional: sites that know the activation, hook or root record it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CacheWarning {
    pub code: &'static str,
    pub message: String,
    pub activation: Option<String>,
    pub hook: Option<&'static str>,
    pub root: Option<ProjectRootId>,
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

    fn is_available(&self) -> bool {
        false
    }

    async fn validate_evidence(
        &self,
        _activation: &str,
        _hook: CachedHook,
        _root: Option<&ProjectRootId>,
        _evidence: &EvidenceRecord,
    ) -> Result<EvidenceValidation, InputValidationError> {
        Err(InputValidationError::Unavailable(
            "no inference input service is wired".into(),
        ))
    }

    async fn track_validated(
        &self,
        _activation: &str,
        _hook: CachedHook,
        _root: Option<&ProjectRootId>,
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
) -> BTreeMap<&str, Vec<&ObservationRecord>> {
    let mut out: BTreeMap<&str, Vec<&ObservationRecord>> = BTreeMap::new();
    for entry in &evidence.paths {
        out.entry(entry.path.as_str())
            .or_default()
            .push(&entry.observation);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use omni_plugin::{InferenceOutcome, ProjectContribution};

    fn record() -> InferenceRecord {
        let mut evidence = EvidenceRecord::default();
        evidence.push("package.json", file_observation(4, "a".repeat(64)));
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
        let mut expected = record.clone();
        expected.evidence.canonicalize();
        assert_eq!(InferenceRecord::decode(&bytes).unwrap(), expected);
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
    fn wrong_format_nested_unknown_and_root_invariants_are_rejected() {
        let mut value = serde_json::to_value(record()).unwrap();
        value["format"] = serde_json::json!(99);
        assert!(
            InferenceRecord::decode(&serde_json::to_vec(&value).unwrap())
                .is_err()
        );

        let mut value = serde_json::to_value(record()).unwrap();
        value["outcome"]["bogus"] = serde_json::json!(1);
        assert!(
            InferenceRecord::decode(&serde_json::to_vec(&value).unwrap())
                .is_err()
        );

        let mut value = serde_json::to_value(record()).unwrap();
        value["root"] = serde_json::Value::Null;
        assert!(
            InferenceRecord::decode(&serde_json::to_vec(&value).unwrap())
                .is_err()
        );
    }

    #[test]
    fn compatible_multi_observations_survive_canonicalization() {
        let mut evidence = EvidenceRecord::default();
        evidence.push("p", file_observation(4, "c".repeat(64)));
        evidence.push(
            "p",
            ObservationRecord::Present {
                kind: "file".into(),
            },
        );
        evidence.canonicalize();
        assert_eq!(evidence.paths.len(), 2, "content evidence is not dropped");
        assert!(evidence.validate().is_ok());
    }

    #[test]
    fn evidence_is_canonical_and_deterministic() {
        let mut a = EvidenceRecord::default();
        a.push("b", ObservationRecord::Missing);
        a.push("a", file_observation(1, "b".repeat(64)));
        let mut b = EvidenceRecord::default();
        b.push("a", file_observation(1, "b".repeat(64)));
        b.push("b", ObservationRecord::Missing);
        a.canonicalize();
        b.canonicalize();
        assert_eq!(a, b);
        assert_eq!(evidence_map(&a).len(), 2);
    }
}
