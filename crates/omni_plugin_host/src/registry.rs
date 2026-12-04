//! Registry supplied by the composition root.
//!
//! The host never imports concrete builtins or a runtime. It receives enabled
//! activation registrations, builds the static graph and schedules the supplied
//! typed handlers.

use crate::activation::{
    ActivationGraph, ActivationRegistration, build_activation_graph,
};

#[derive(Default)]
pub struct HostRegistry {
    registrations: Vec<ActivationRegistration>,
}

impl HostRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&mut self, registration: ActivationRegistration) {
        self.registrations.push(registration);
    }

    pub fn extend(
        &mut self,
        registrations: impl IntoIterator<Item = ActivationRegistration>,
    ) {
        self.registrations.extend(registrations);
    }

    pub fn registrations(&self) -> &[ActivationRegistration] {
        &self.registrations
    }

    pub fn enabled(&self) -> impl Iterator<Item = &ActivationRegistration> {
        self.registrations.iter().filter(|entry| entry.enabled())
    }

    pub fn enabled_count(&self) -> usize {
        self.enabled().count()
    }

    /// No enabled plugin means no graph and no scheduling work at all.
    pub fn is_empty(&self) -> bool {
        self.enabled_count() == 0
    }

    /// Build the graph, or `None` when nothing is enabled.
    ///
    /// The `None` short-circuit runs before negotiation or handler inspection,
    /// so a no-plugin pass does no host or registry work.
    pub fn build_graph(
        &self,
    ) -> Result<Option<ActivationGraph>, crate::activation::ActivationError>
    {
        if self.is_empty() {
            return Ok(None);
        }
        build_activation_graph(&self.registrations).map(Some)
    }
}
