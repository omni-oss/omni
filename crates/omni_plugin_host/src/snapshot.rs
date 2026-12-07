//! Committed session state, frozen stage snapshots and atomic staging.

use std::collections::{BTreeMap, BTreeSet};

use omni_plugin::{
    Claim, LimitId, Limits, Notice, ProjectContribution, ProjectRootId,
    StateSnapshot, StateUpdate, StateValue,
};

use crate::error::StageError;

/// The subset of session state that hooks receive as read-only input.
///
/// Root state is partitioned per activation. Two plugins evaluating the same
/// root keep isolated state partitions.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CommittedState {
    pub workspace: Option<StateValue>,
    pub roots: BTreeMap<String, BTreeMap<ProjectRootId, StateValue>>,
}

impl CommittedState {
    pub fn snapshot(&self, activation: &str) -> StateSnapshot {
        StateSnapshot {
            workspace: self.workspace.clone(),
            roots: self.roots.get(activation).cloned().unwrap_or_default(),
        }
    }

    pub fn root_state(
        &self,
        activation: &str,
        root: &ProjectRootId,
    ) -> Option<&StateValue> {
        self.roots.get(activation).and_then(|roots| roots.get(root))
    }

    pub fn activation_roots(
        &self,
        activation: &str,
    ) -> Option<&BTreeMap<ProjectRootId, StateValue>> {
        self.roots.get(activation)
    }
}

/// A validated claim with its host-owned publisher provenance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredClaim {
    pub activation: String,
    pub root: ProjectRootId,
    pub claim: Claim,
}

/// A notice with its provenance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredNotice {
    pub activation: String,
    pub stage: String,
    pub notice: Notice,
}

/// A frozen, read-only view of all committed discovery data.
///
/// Every invocation in a stage receives the same snapshot; no stage sees another
/// stage's pending writes.
#[derive(Debug, Clone, Default)]
pub struct StageSnapshot {
    pub state: CommittedState,
    /// root -> activation -> validated contribution.
    pub contributions:
        BTreeMap<ProjectRootId, BTreeMap<String, ProjectContribution>>,
    pub claims: Vec<StoredClaim>,
    pub notices: Vec<StoredNotice>,
    pub edges: BTreeMap<ProjectRootId, BTreeSet<ProjectRootId>>,
}

/// The mutable committed graph. Only [`PendingCommit::apply`] changes it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CommittedGraph {
    pub state: CommittedState,
    pub contributions:
        BTreeMap<ProjectRootId, BTreeMap<String, ProjectContribution>>,
    pub claims: Vec<StoredClaim>,
    pub notices: Vec<StoredNotice>,
    pub edges: BTreeMap<ProjectRootId, BTreeSet<ProjectRootId>>,
    /// Resolution edges by `(source root, activation)`. Used to union each
    /// activation's host-derived edges into its contribution before composition.
    pub edges_by_activation:
        BTreeMap<(ProjectRootId, String), BTreeSet<ProjectRootId>>,
}

impl CommittedGraph {
    pub fn snapshot(&self) -> StageSnapshot {
        StageSnapshot {
            state: self.state.clone(),
            contributions: self.contributions.clone(),
            claims: self.claims.clone(),
            notices: self.notices.clone(),
            edges: self.edges.clone(),
        }
    }
}

/// A stage's pending writes. Dropping it without [`Self::apply`] commits nothing.
#[derive(Debug, Clone, Default)]
pub struct PendingCommit {
    pub workspace_state: Option<StateUpdate>,
    pub root_state: BTreeMap<(String, ProjectRootId), StateUpdate>,
    pub contributions:
        BTreeMap<ProjectRootId, BTreeMap<String, ProjectContribution>>,
    pub claims: Vec<StoredClaim>,
    pub notices: Vec<StoredNotice>,
    pub edges: BTreeMap<ProjectRootId, BTreeSet<ProjectRootId>>,
    pub edges_by_activation:
        BTreeMap<(ProjectRootId, String), BTreeSet<ProjectRootId>>,
}

impl PendingCommit {
    /// Stage-local uniqueness: one activation may not write one root twice.
    pub fn record_root_state(
        &mut self,
        activation: &str,
        root: ProjectRootId,
        update: StateUpdate,
    ) -> Result<(), StageError> {
        let key = (activation.to_owned(), root.clone());
        if self.root_state.contains_key(&key) {
            return Err(StageError::DuplicateAssignment {
                activation: activation.to_owned(),
                root,
            });
        }
        self.root_state.insert(key, update);
        Ok(())
    }

    /// Add a notice, collapsing an identical notice already staged in this
    /// pass. Cache hits and live results share this path.
    pub fn push_notice(&mut self, notice: StoredNotice) {
        if !self.notices.contains(&notice) {
            self.notices.push(notice);
        }
    }

    pub fn record_contribution(
        &mut self,
        root: ProjectRootId,
        activation: String,
        contribution: ProjectContribution,
    ) {
        self.contributions
            .entry(root)
            .or_default()
            .insert(activation, contribution);
    }

    /// Apply the whole commit. Infallible by construction: every value was
    /// validated before it entered the pending commit.
    pub fn apply(self, graph: &mut CommittedGraph) {
        if let Some(update) = self.workspace_state {
            apply_state(&mut graph.state.workspace, update);
        }
        for ((activation, root), update) in self.root_state {
            match update {
                StateUpdate::Keep {} => {}
                StateUpdate::Replace(value) => {
                    graph
                        .state
                        .roots
                        .entry(activation)
                        .or_default()
                        .insert(root, value);
                }
                StateUpdate::Clear {} => {
                    if let Some(roots) = graph.state.roots.get_mut(&activation)
                    {
                        roots.remove(&root);
                    }
                }
            }
        }
        for (root, contributions) in self.contributions {
            graph
                .contributions
                .entry(root)
                .or_default()
                .extend(contributions);
        }
        for (root, targets) in self.edges {
            graph.edges.entry(root).or_default().extend(targets);
        }
        for ((root, activation), targets) in self.edges_by_activation {
            graph
                .edges_by_activation
                .entry((root, activation))
                .or_default()
                .extend(targets);
        }
        graph.claims.extend(self.claims);
        graph.notices.extend(self.notices);
    }
}

fn apply_state(current: &mut Option<StateValue>, update: StateUpdate) {
    match update {
        StateUpdate::Keep {} => {}
        StateUpdate::Replace(value) => *current = Some(value),
        StateUpdate::Clear {} => *current = None,
    }
}

/// Validate one state update against `max_state_bytes`.
pub fn validate_state_update(
    update: &StateUpdate,
    limits: &Limits,
) -> Result<(), StageError> {
    if let StateUpdate::Replace(value) = update {
        value.validate(limits).map_err(|problem| match problem {
            omni_plugin::LimitProblem::Missing { limit } => {
                StageError::MissingLimit { limit }
            }
            omni_plugin::LimitProblem::Exceeded(violation) => {
                StageError::LimitExceeded {
                    detail: violation.to_error_detail(),
                    split_eligible: false,
                    root: None,
                }
            }
        })?;
    }
    Ok(())
}

/// Validate one response's notices: count, per-notice bytes and paths.
/// Validate one response's total notice count.
pub fn validate_notice_count(
    activation: &str,
    total: usize,
    limits: &Limits,
) -> Result<(), StageError> {
    let max = limits
        .require(LimitId::MaxNoticesPerResponse)
        .map_err(|_| StageError::MissingLimit {
            limit: LimitId::MaxNoticesPerResponse,
        })?;
    if total as u64 > max {
        return Err(StageError::Output {
            activation: activation.to_owned(),
            hook: "notices",
            source: omni_plugin::OutputError::NoticeCountTooLarge {
                observed: total as u64,
                configured: max,
            },
        });
    }
    Ok(())
}

/// Validate each notice in one result. The response-wide count is checked once
/// by [`validate_notice_count`], because the contract limit is per hook
/// response, not per result.
pub fn validate_notices(
    activation: &str,
    notices: &[Notice],
    limits: &Limits,
) -> Result<(), StageError> {
    for notice in notices {
        notice
            .validate(limits)
            .map_err(|error| StageError::InvalidNotice {
                activation: activation.to_owned(),
                message: error.to_string(),
            })?;
    }
    Ok(())
}

/// Validate a published claim against host limits.
pub fn validate_claim(
    activation: &str,
    claim: &Claim,
    limits: &Limits,
) -> Result<(), StageError> {
    claim
        .validate(limits)
        .map_err(|error| StageError::InvalidOutput {
            activation: activation.to_owned(),
            hook: "claims",
            message: error.to_string(),
        })
}
