//! Semantic identity inputs for inference caching.
//!
//! P06 computes the canonical identity; P07 owns storage. Invocation ids, batch
//! order and completion order are deliberately absent.

use std::collections::BTreeSet;

use omni_plugin::{PackageSystem, ProducerContribution};
use serde::Serialize;

use crate::activation::{Activation, ActivationGraph};

/// The effective read-grant set and package-system sets for one consumer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GrantIdentity {
    pub activation: String,
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub published_claims: BTreeSet<String>,
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub consumed_claims: BTreeSet<String>,
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub published_systems: BTreeSet<String>,
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub consumed_systems: BTreeSet<String>,
    pub slots: Vec<SlotGrantIdentity>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SlotGrantIdentity {
    pub slot: String,
    pub declared_plugin: String,
    pub producer: String,
    pub read_claims: bool,
    pub read_contributions: bool,
    /// `consumer.consumes ∩ producer.publishes`, sorted.
    pub claim_kinds: BTreeSet<String>,
    /// `consumer.consumes ∩ producer.publishes` package systems, sorted.
    pub claim_systems: BTreeSet<String>,
}

/// A semantic producer-contribution view: direct slots, sorted, no invocation
/// metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProducerContributionIdentity {
    pub slot: String,
    pub activation: String,
    pub project: serde_json::Value,
}

/// The inference cache identity for one consumer at one root.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct InferenceCacheIdentity {
    pub grants: GrantIdentity,
    /// Frozen semantic producer-claim view consumed by dependent inference.
    pub claim_view: String,
    pub producer_contributions: Vec<ProducerContributionIdentity>,
}

impl InferenceCacheIdentity {
    pub fn fingerprint(&self) -> String {
        // `serde_json` over the deterministic struct/map order is the canonical
        // semantic input. P07 hashes this value; P06 does not.
        serde_json::to_string(self).expect("identity is serializable")
    }
}

/// Build the effective grant identity for one activation.
pub fn grant_identity(
    graph: &ActivationGraph,
    activation: &Activation,
) -> GrantIdentity {
    let mut slots = Vec::new();
    for binding in activation.bindings.values() {
        let producer = graph.get(&binding.producer);
        let claim_systems: BTreeSet<String> = producer
            .map(|producer| {
                let published: BTreeSet<String> = producer
                    .module
                    .package_systems
                    .publishes
                    .iter()
                    .map(|system| system.as_str().to_owned())
                    .collect();
                activation
                    .module
                    .package_systems
                    .consumes
                    .iter()
                    .filter(|system| published.contains(system.as_str()))
                    .map(|system| system.as_str().to_owned())
                    .collect()
            })
            .unwrap_or_default();
        let claim_kinds: BTreeSet<String> = producer
            .map(|producer| {
                let published: std::collections::HashSet<
                    omni_plugin_configurations::ClaimKind,
                > = producer.publishes_claims().iter().copied().collect();
                let intersected: Vec<omni_plugin_configurations::ClaimKind> =
                    activation
                        .consumes_claims()
                        .iter()
                        .copied()
                        .filter(|kind| published.contains(kind))
                        .collect();
                claim_names(&intersected)
            })
            .unwrap_or_default();
        slots.push(SlotGrantIdentity {
            slot: binding.slot.clone(),
            declared_plugin: binding.declared_plugin.clone(),
            producer: binding.producer.clone(),
            read_claims: binding.read_claims,
            read_contributions: binding.read_contributions,
            claim_kinds,
            claim_systems,
        });
    }
    slots.sort_by(|a, b| a.slot.cmp(&b.slot));

    GrantIdentity {
        activation: activation.effective_id.clone(),
        published_claims: claim_names(activation.publishes_claims()),
        consumed_claims: claim_names(activation.consumes_claims()),
        published_systems: activation
            .module
            .package_systems
            .publishes
            .iter()
            .map(|system| system.as_str().to_owned())
            .collect(),
        consumed_systems: activation
            .module
            .package_systems
            .consumes
            .iter()
            .map(|system| system.as_str().to_owned())
            .collect(),
        slots,
    }
}

fn claim_names(
    kinds: &[omni_plugin_configurations::ClaimKind],
) -> BTreeSet<String> {
    kinds
        .iter()
        .map(|kind| {
            let converted: omni_plugin::ClaimKind = (*kind).into();
            serde_json::to_string(&converted)
                .expect("claim kind serializes")
                .trim_matches('"')
                .to_owned()
        })
        .collect()
}

/// Build the semantic prior-contribution identity. Order is resolved by
/// `(activation, slot)`, never by batch completion.
pub fn producer_contribution_identity(
    contributions: &[ProducerContribution],
) -> Vec<ProducerContributionIdentity> {
    let mut out: Vec<ProducerContributionIdentity> = contributions
        .iter()
        .map(|contribution| ProducerContributionIdentity {
            slot: contribution.slot.clone(),
            activation: contribution.activation.clone(),
            project: serde_json::to_value(&contribution.project)
                .expect("project contribution serializes"),
        })
        .collect();
    out.sort_by(|a, b| {
        a.activation
            .cmp(&b.activation)
            .then_with(|| a.slot.cmp(&b.slot))
    });
    out
}

/// Convenience: the effective package-system intersection for a slot.
pub fn slot_claim_systems(
    consumer_systems: &[PackageSystem],
    producer_systems: &[PackageSystem],
) -> BTreeSet<String> {
    let published: BTreeSet<&str> =
        producer_systems.iter().map(PackageSystem::as_str).collect();
    consumer_systems
        .iter()
        .filter(|system| published.contains(system.as_str()))
        .map(|system| system.as_str().to_owned())
        .collect()
}
