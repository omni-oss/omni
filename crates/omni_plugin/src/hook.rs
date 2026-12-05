//! Envelope, hook requests/results and response validation.

use std::collections::BTreeMap;

use omni_plugin_configurations::PluginHook;
use semver::Version;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::claim::Claim;
use crate::contribution::{ProjectContribution, RootRef};
use crate::error::ProjectDiscoveryError;
use crate::limits::{LimitExceededDetail, LimitId, Limits};
use crate::notice::Notice;
use crate::path::{InputPath, PathPattern, ProjectRootId, WorkspacePath};
use crate::state::{StateSnapshot, StateUpdate, StateValue};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModuleId {
    pub name: String,
    pub api: Version,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Envelope {
    pub protocol: Version,
    pub module: ModuleId,
    pub hook: PluginHook,
    pub invocation_id: String,
    #[serde(with = "crate::json::strict_value_map")]
    pub options: BTreeMap<String, Value>,
    pub negotiated_features: Vec<String>,
    pub limits: Limits,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_state: Option<StateValue>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum HookError {
    #[error("expected module `project_discovery`, found `{found}`")]
    WrongModuleName { found: String },
    #[error("expected hook {expected:?}, found {found:?}")]
    WrongHook {
        expected: PluginHook,
        found: PluginHook,
    },
    #[error("missing required limit `{limit}`")]
    MissingRequiredLimit { limit: LimitId },
    #[error("state snapshot does not match the envelope")]
    StateMismatch,
    #[error("state is {observed} bytes, over the {configured}-byte limit")]
    StateTooLarge { observed: u64, configured: u64 },
}

impl Envelope {
    pub fn validate(&self) -> Result<(), HookError> {
        if self.module.name != "project_discovery" {
            return Err(HookError::WrongModuleName {
                found: self.module.name.clone(),
            });
        }
        Ok(())
    }

    pub fn validate_hook(&self, expected: PluginHook) -> Result<(), HookError> {
        if self.hook != expected {
            return Err(HookError::WrongHook {
                expected,
                found: self.hook,
            });
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum HookResponse<R> {
    Ok(R),
    Error(Box<ProjectDiscoveryError>),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OnWorkspaceRequest {
    pub envelope: Envelope,
    #[serde(default)]
    pub scopes: Vec<InputScope>,
    #[serde(default)]
    pub markers: Vec<WorkspacePath>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct InputScope {
    pub include: Vec<PathPattern>,
    pub exclude: Vec<PathPattern>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OnWorkspaceResult {
    #[serde(default)]
    pub workspace_state: StateUpdate,
    #[serde(default)]
    pub notices: Vec<Notice>,
}

impl OnWorkspaceResult {
    pub fn unchanged() -> Self {
        Self {
            workspace_state: StateUpdate::Keep {},
            notices: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CandidateRoot {
    pub root: ProjectRootId,
    #[serde(default)]
    pub markers: Vec<WorkspacePath>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<StateValue>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FilterCandidatesRequest {
    pub envelope: Envelope,
    pub roots: Vec<CandidateRoot>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FilterCandidatesResponse {
    pub results: Vec<FilterCandidatesResult>,
}

impl FilterCandidatesResponse {
    pub fn keep_all(req: &FilterCandidatesRequest) -> Self {
        Self {
            results: req
                .roots
                .iter()
                .map(|root| FilterCandidatesResult {
                    root: root.root.clone(),
                    disposition: CandidateDisposition::Kept,
                    extra_inputs: Vec::new(),
                    state: StateUpdate::Keep {},
                    notices: Vec::new(),
                })
                .collect(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FilterCandidatesResult {
    pub root: ProjectRootId,
    pub disposition: CandidateDisposition,
    #[serde(default)]
    pub extra_inputs: Vec<InputPath>,
    #[serde(default)]
    pub state: StateUpdate,
    #[serde(default)]
    pub notices: Vec<Notice>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CandidateDisposition {
    Kept,
    Declined,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InferenceRoot {
    pub root: ProjectRootId,
    #[serde(default)]
    pub markers: Vec<WorkspacePath>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<StateValue>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct DependencyHandle(String);

impl DependencyHandle {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<String> for DependencyHandle {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl std::fmt::Display for DependencyHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InferProjectsRequest {
    pub envelope: Envelope,
    pub roots: Vec<InferenceRoot>,
    #[serde(
        default,
        deserialize_with = "crate::json::strict_map::deserialize"
    )]
    pub dependency_handles: BTreeMap<String, DependencyHandle>,
    #[serde(
        default,
        deserialize_with = "crate::json::strict_map::deserialize"
    )]
    pub producer_contributions:
        BTreeMap<ProjectRootId, Vec<ProducerContribution>>,
}

/// A read-only contribution from a bound producer for this infer-projects call.
///
/// `project` uses the producer's local task names; the host qualifies them only
/// after every contribution is settled. This is inspection data, not a consume
/// or merge instruction.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProducerContribution {
    /// Dependency slot with `read.contributions`.
    pub slot: String,
    /// Bound producing activation.
    pub activation: String,
    pub project: ProjectContribution,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InferProjectsResponse {
    pub results: Vec<InferProjectsResult>,
}

impl InferProjectsResponse {
    pub fn decline_all(req: &InferProjectsRequest) -> Self {
        Self {
            results: req
                .roots
                .iter()
                .map(|root| InferProjectsResult {
                    root: root.root.clone(),
                    outcome: InferenceOutcome::Declined {},
                    state: StateUpdate::Keep {},
                    claims: Vec::new(),
                    notices: Vec::new(),
                })
                .collect(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InferProjectsResult {
    pub root: ProjectRootId,
    pub outcome: InferenceOutcome,
    #[serde(default)]
    pub state: StateUpdate,
    #[serde(default)]
    pub claims: Vec<Claim>,
    #[serde(default)]
    pub notices: Vec<Notice>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum InferenceOutcome {
    Accepted { project: Box<ProjectContribution> },
    Declined {},
}

impl<'de> Deserialize<'de> for InferenceOutcome {
    fn deserialize<D: serde::Deserializer<'de>>(
        d: D,
    ) -> Result<Self, D::Error> {
        use serde::de::Error as _;
        let mut object = crate::strict::decode_strict(d)?;
        object
            .reject_unknown(&["accepted", "declined"])
            .map_err(D::Error::custom)?;
        let accepted = object.take("accepted");
        let declined = object.take("declined");
        match (accepted, declined) {
            (Some(_), Some(_)) => Err(D::Error::custom("two_outcome_tags")),
            (None, None) => Err(D::Error::custom("untagged_outcome")),
            (Some(accepted), None) => {
                let value = accepted.into_value();
                let payload = value
                    .as_object()
                    .ok_or_else(|| D::Error::custom("accepted_not_object"))?;
                if payload.len() != 1 || !payload.contains_key("project") {
                    return Err(D::Error::custom("accepted_keys"));
                }
                let project =
                    serde_json::from_value(payload["project"].clone())
                        .map_err(D::Error::custom)?;
                Ok(Self::Accepted {
                    project: Box::new(project),
                })
            }
            (None, Some(declined)) => {
                let value = declined.into_value();
                let payload = value
                    .as_object()
                    .ok_or_else(|| D::Error::custom("declined_not_object"))?;
                if !payload.is_empty() {
                    return Err(D::Error::custom("declined_payload"));
                }
                Ok(Self::Declined {})
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResolutionRoot {
    pub root: ProjectRootId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<StateValue>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResolveDependenciesRequest {
    pub envelope: Envelope,
    pub roots: Vec<ResolutionRoot>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResolveDependenciesResponse {
    pub results: Vec<ResolveDependenciesResult>,
}

impl ResolveDependenciesResponse {
    pub fn unchanged(req: &ResolveDependenciesRequest) -> Self {
        Self {
            results: req
                .roots
                .iter()
                .map(|root| ResolveDependenciesResult {
                    root: root.root.clone(),
                    dependencies: Vec::new(),
                    state: StateUpdate::Keep {},
                    notices: Vec::new(),
                })
                .collect(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResolveDependenciesResult {
    pub root: ProjectRootId,
    #[serde(default)]
    pub dependencies: Vec<RootRef>,
    #[serde(default)]
    pub state: StateUpdate,
    #[serde(default)]
    pub notices: Vec<Notice>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ObserveRequest {
    pub envelope: Envelope,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ObserveResponse {
    #[serde(default)]
    pub notices: Vec<Notice>,
    #[serde(default)]
    pub inspection: Vec<InspectionEntry>,
}

impl ObserveResponse {
    pub fn empty() -> Self {
        Self {
            notices: Vec::new(),
            inspection: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InspectionEntry {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root: Option<ProjectRootId>,
    pub key: String,
    pub value: InspectionValue,
}

#[derive(Debug, Clone, PartialEq)]
pub enum InspectionValue {
    Bool(bool),
    Int(i64),
    Float(f64),
    String(String),
    Null,
}

impl Serialize for InspectionValue {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Bool(v) => s.serialize_bool(*v),
            Self::Int(v) => s.serialize_i64(*v),
            Self::Float(v) => {
                if v.is_finite() {
                    s.serialize_f64(*v)
                } else {
                    Err(serde::ser::Error::custom(
                        "inspection float must be finite",
                    ))
                }
            }
            Self::String(v) => s.serialize_str(v),
            Self::Null => s.serialize_unit(),
        }
    }
}

impl<'de> Deserialize<'de> for InspectionValue {
    fn deserialize<D: serde::Deserializer<'de>>(
        d: D,
    ) -> Result<Self, D::Error> {
        struct V;
        impl<'de> serde::de::Visitor<'de> for V {
            type Value = InspectionValue;
            fn expecting(
                &self,
                f: &mut std::fmt::Formatter<'_>,
            ) -> std::fmt::Result {
                f.write_str("a scalar inspection value")
            }
            fn visit_bool<E>(self, v: bool) -> Result<Self::Value, E> {
                Ok(InspectionValue::Bool(v))
            }
            fn visit_i64<E>(self, v: i64) -> Result<Self::Value, E> {
                Ok(InspectionValue::Int(v))
            }
            fn visit_u64<E: serde::de::Error>(
                self,
                v: u64,
            ) -> Result<Self::Value, E> {
                i64::try_from(v)
                    .map(InspectionValue::Int)
                    .map_err(|_| E::custom("inspection integer out of range"))
            }
            fn visit_f64<E: serde::de::Error>(
                self,
                v: f64,
            ) -> Result<Self::Value, E> {
                if v.is_finite() {
                    Ok(InspectionValue::Float(v))
                } else {
                    Err(E::custom("non-finite float"))
                }
            }
            fn visit_str<E>(self, v: &str) -> Result<Self::Value, E> {
                Ok(InspectionValue::String(v.to_owned()))
            }
            fn visit_string<E>(self, v: String) -> Result<Self::Value, E> {
                Ok(InspectionValue::String(v))
            }
            fn visit_unit<E>(self) -> Result<Self::Value, E> {
                Ok(InspectionValue::Null)
            }
            fn visit_none<E>(self) -> Result<Self::Value, E> {
                Ok(InspectionValue::Null)
            }
        }
        d.deserialize_any(V)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum OutputError {
    #[error("missing a result for project root {root}")]
    MissingResult { root: ProjectRootId },
    #[error("duplicate result for project root {root}")]
    DuplicateResult { root: ProjectRootId },
    #[error("result for project root {root} was not assigned")]
    UnassignedResult { root: ProjectRootId },
    #[error("declined outcome must have an empty payload")]
    InvalidDeclinedPayload,
    #[error("accepted outcome is missing the project payload")]
    MissingProject,
    #[error("inference outcome must be accepted or declined")]
    UntaggedOutcome,
    #[error("inference outcome has more than one outcome tag")]
    ExtraOutcomeTag,
    #[error("response contains both ok and error keys")]
    BothResponseKeys,
    #[error("unknown field `{field}`")]
    UnknownField { field: String },
    #[error("duplicate key `{key}`")]
    DuplicateKey { key: String },
    #[error("duplicate alias for field `{field}`")]
    DuplicateAlias { field: String },
    #[error("missing required tag")]
    MissingTag,
    #[error("unknown tag `{tag}`")]
    UnknownTag { tag: String },
    #[error("argv operand {index} is not a literal")]
    NonLiteralOperand { index: usize },
    #[error("a shell command is not an argv plan")]
    ShellIsNotArgv,
    #[error("state is {observed} bytes, over the {configured}-byte limit")]
    StateTooLarge { observed: u64, configured: u64 },
    #[error("too many claims: {observed}, over {configured}")]
    ClaimCountTooLarge { observed: u64, configured: u64 },
    #[error("claim is {observed} bytes, over the {configured}-byte limit")]
    ClaimTooLarge { observed: u64, configured: u64 },
    #[error("claims total {observed} bytes, over the {configured}-byte limit")]
    ClaimsTotalTooLarge { observed: u64, configured: u64 },
    #[error("too many notices: {observed}, over {configured}")]
    NoticeCountTooLarge { observed: u64, configured: u64 },
    #[error("task name is {observed} bytes, over the {configured}-byte limit")]
    TaskNameTooLong { observed: u64, configured: u64 },
    #[error("too many queries: {count}, over {max}")]
    TooManyQueries { count: usize, max: u64 },
    #[error("too many page items: {count}, over {max}")]
    TooManyPageItems { count: usize, max: u64 },
    #[error("page is {observed} bytes, over the {configured}-byte limit")]
    PageTooLarge { observed: u64, configured: u64 },
    #[error("page has a next cursor but no items")]
    EmptyPageWithNext,
    #[error("too many inspection entries: {count}, over {max}")]
    TooManyInspectionEntries { count: usize, max: u64 },
    #[error("inspection value is {len} bytes, over the {max}-byte limit")]
    InspectionValueTooLarge { len: u64, max: u64 },
    #[error("input {path} is outside the hook scope")]
    ExtraInputOutsideScope { path: InputPath },
    #[error("inspection root {root} is not authorized")]
    UnauthorizedInspectionRoot { root: ProjectRootId },
    #[error("inspection key must not be empty")]
    EmptyInspectionKey,
    #[error("subject {subject} is not authorized")]
    UnauthorizedSubject { subject: ProjectRootId },
    #[error("missing limit `{limit}`")]
    MissingLimit { limit: LimitId },
    #[error("limit exceeded: {0:?}")]
    LimitExceeded(LimitExceededDetail),
    #[error("inspection float must be finite")]
    NonFiniteFloat,
    #[error("invalid task name: {source}")]
    InvalidTaskName {
        #[source]
        source: crate::path::PathError,
    },
    #[error("invalid task reference `{reference}`: {message}")]
    InvalidTaskReference { reference: String, message: String },
    #[error("invalid project root: {source}")]
    InvalidProjectRoot {
        #[source]
        source: crate::path::PathError,
    },
    #[error("project-root dependency is missing its origin")]
    MissingReferenceOrigin,
}

pub fn validate_root_coverage(
    assigned: &[ProjectRootId],
    reported: &[ProjectRootId],
) -> Result<(), OutputError> {
    let mut seen = std::collections::HashSet::new();
    for root in reported {
        if !seen.insert(root) {
            return Err(OutputError::DuplicateResult { root: root.clone() });
        }
        if !assigned.contains(root) {
            return Err(OutputError::UnassignedResult { root: root.clone() });
        }
    }
    for root in assigned {
        if !seen.contains(root) {
            return Err(OutputError::MissingResult { root: root.clone() });
        }
    }
    Ok(())
}

pub fn validate_envelope_state(
    envelope: &Envelope,
    assigned: &[ProjectRootId],
    roots: &[crate::services::RootStateMirror],
    snapshot: &StateSnapshot,
) -> Result<(), HookError> {
    let limits = &envelope.limits;
    if let Some(state) = &envelope.workspace_state {
        state.validate(limits).map_err(|problem| match problem {
            crate::limits::LimitProblem::Missing { limit } => {
                HookError::MissingRequiredLimit { limit }
            }
            crate::limits::LimitProblem::Exceeded(violation) => {
                HookError::StateTooLarge {
                    observed: violation.observed,
                    configured: violation.configured,
                }
            }
        })?;
    }
    if envelope.workspace_state != snapshot.workspace {
        return Err(HookError::StateMismatch);
    }
    let mut seen = std::collections::HashSet::new();
    if roots.len() != assigned.len() {
        return Err(HookError::StateMismatch);
    }
    for mirror in roots {
        if !seen.insert(mirror.root.clone()) {
            return Err(HookError::StateMismatch);
        }
        if !assigned.contains(&mirror.root) {
            return Err(HookError::StateMismatch);
        }
        if mirror.state != snapshot.roots.get(&mirror.root).cloned() {
            return Err(HookError::StateMismatch);
        }
        if let Some(state) = &mirror.state {
            state.validate(limits).map_err(|problem| match problem {
                crate::limits::LimitProblem::Missing { limit } => {
                    HookError::MissingRequiredLimit { limit }
                }
                crate::limits::LimitProblem::Exceeded(violation) => {
                    HookError::StateTooLarge {
                        observed: violation.observed,
                        configured: violation.configured,
                    }
                }
            })?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inspection_floats_must_be_finite() {
        assert!(serde_json::to_string(&InspectionValue::Float(1.5)).is_ok());
        assert!(
            serde_json::to_string(&InspectionValue::Float(f64::NAN)).is_err()
        );
        assert!(
            serde_json::to_string(&InspectionValue::Float(f64::INFINITY))
                .is_err()
        );
    }

    #[test]
    fn root_coverage_h04() {
        let p = ProjectRootId::new(WorkspacePath::parse("p").unwrap());
        let q = ProjectRootId::new(WorkspacePath::parse("q").unwrap());
        let other = ProjectRootId::new(WorkspacePath::parse("other").unwrap());
        assert!(
            validate_root_coverage(
                &[p.clone(), q.clone()],
                std::slice::from_ref(&p)
            )
            .is_err()
        );
        assert!(
            validate_root_coverage(
                &[p.clone(), q.clone()],
                &[p.clone(), p.clone()]
            )
            .is_err()
        );
        assert!(
            validate_root_coverage(
                &[p.clone(), q.clone()],
                &[p.clone(), q.clone(), other]
            )
            .is_err()
        );
        assert!(
            validate_root_coverage(&[p.clone(), q.clone()], &[q, p]).is_ok()
        );
    }
}

#[cfg(test)]
mod state_tests {
    use super::*;

    #[test]
    fn state_mirrors_reject_duplicates() {
        let p = ProjectRootId::new(WorkspacePath::parse("p").unwrap());
        let q = ProjectRootId::new(WorkspacePath::parse("q").unwrap());
        let envelope = Envelope {
            protocol: Version::new(0, 1, 0),
            module: ModuleId {
                name: "project_discovery".into(),
                api: Version::new(0, 1, 0),
            },
            hook: PluginHook::InferProjects,
            invocation_id: "i".into(),
            options: BTreeMap::new(),
            negotiated_features: vec![],
            limits: Limits::new(),
            workspace_state: None,
        };
        let snapshot = StateSnapshot::default();
        let roots = vec![
            crate::services::RootStateMirror {
                root: p.clone(),
                state: None,
            },
            crate::services::RootStateMirror {
                root: p.clone(),
                state: None,
            },
        ];
        assert!(matches!(
            validate_envelope_state(&envelope, &[p, q], &roots, &snapshot),
            Err(HookError::StateMismatch)
        ));
    }
}
