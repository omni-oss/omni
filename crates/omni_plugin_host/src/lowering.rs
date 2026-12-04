//! P04.2 lowering seam.
//!
//! P06 owns scheduling, validation and composition of canonical
//! [`omni_plugin::ProjectContribution`] values. Turning that composed view into
//! host configuration layers (alias qualification, `ProjectLayer`, R09/R10
//! merge) is P04.2's job. This module is the boundary between the two: it
//! defines the composed input and a lowering trait, and intentionally contains
//! no lowering implementation.
//!
//! The crate therefore imports neither `omni_configurations` nor any host
//! configuration/render type in its public surface.

use omni_plugin::{ProjectContribution, ProjectRootId};

/// One activation's validated contribution at one root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActivationContribution {
    /// Effective activation id. P04.2 qualifies task names with this value.
    pub activation: String,
    /// Canonical manifest name. Publisher/ownership identity only; task
    /// scoping uses the effective `activation` id, not this name.
    pub canonical_name: String,
    pub contribution: ProjectContribution,
}

/// Contributions for one root in activation-list order, earlier first.
///
/// §7.3 composition uses the activation list, not dependency order or a stable
/// effective-id order. Tasks stay under their producer-local names; P04.2
/// qualifies them after every contribution is settled.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComposedContribution {
    pub root: ProjectRootId,
    pub contributions: Vec<ActivationContribution>,
}

impl ComposedContribution {
    pub fn new(
        root: ProjectRootId,
        contributions: Vec<ActivationContribution>,
    ) -> Self {
        Self {
            root,
            contributions,
        }
    }
}

/// The P04.2 implementation supplied by the composition root.
///
/// It is generic rather than object-safe because the lowered host layer type is
/// not part of this crate. P06 never calls it; the seam exists so P04.2 and P08
/// can lower exactly what the host validated.
pub trait ContributionLowering {
    type Lowered;
    type Error;

    fn lower(
        &self,
        composed: &ComposedContribution,
    ) -> Result<Self::Lowered, Self::Error>;
}
