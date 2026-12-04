//! §6.1 per-activation/per-root dispositions and scheduling consequences.

use std::collections::{BTreeMap, BTreeSet};

use omni_plugin::ProjectRootId;

/// Participation facts produced by the filter and inference stages.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Dispositions {
    /// Filter declined or did not select this activation/root.
    pub filter_declined: BTreeMap<String, BTreeSet<ProjectRootId>>,
    /// Inference accepted.
    pub accepted: BTreeMap<String, BTreeSet<ProjectRootId>>,
    /// Inference declined. Claims may still be published.
    pub inference_declined: BTreeMap<String, BTreeSet<ProjectRootId>>,
}

impl Dispositions {
    /// Filter declines are binding; an omitted filter keeps the candidate.
    pub fn filter_kept(&self, activation: &str, root: &ProjectRootId) -> bool {
        !self
            .filter_declined
            .get(activation)
            .is_some_and(|roots| roots.contains(root))
    }

    /// Inference runs only for kept roots of an activation that declares it.
    pub fn inference_eligible(
        &self,
        activation: &str,
        root: &ProjectRootId,
    ) -> bool {
        self.filter_kept(activation, root)
    }

    /// Accepted roots only; a decline never becomes resolution eligibility.
    pub fn resolution_eligible(
        &self,
        activation: &str,
        root: &ProjectRootId,
    ) -> bool {
        self.accepted
            .get(activation)
            .is_some_and(|roots| roots.contains(root))
    }

    pub fn mark_accepted(&mut self, activation: &str, root: ProjectRootId) {
        self.accepted
            .entry(activation.to_owned())
            .or_default()
            .insert(root);
    }

    pub fn mark_declined(&mut self, activation: &str, root: ProjectRootId) {
        self.inference_declined
            .entry(activation.to_owned())
            .or_default()
            .insert(root);
    }

    pub fn mark_filter_declined(
        &mut self,
        activation: &str,
        root: ProjectRootId,
    ) {
        self.filter_declined
            .entry(activation.to_owned())
            .or_default()
            .insert(root);
    }

    /// Existence intersection: explicit roots always survive their own rules.
    /// An all-declined candidate without an explicit project drops out.
    pub fn root_survives(
        &self,
        root: &ProjectRootId,
        explicit_roots: &BTreeSet<ProjectRootId>,
    ) -> bool {
        explicit_roots.contains(root)
            || self.accepted.values().any(|roots| roots.contains(root))
    }
}
