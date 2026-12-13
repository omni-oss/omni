//! Migration catalog and pure document transform abstractions.

use std::collections::BTreeMap;

use omni_migration::{
    BackendSupport, Catalog, CatalogId, Chain, ChainBinding, ChainName, Step,
    StepCapabilities, StepId, Transition, Version,
};

use crate::types::{ManualStep, UnsupportedTransform};

/// Canonical chain name for workspace configuration migrations.
pub const WORKSPACE_CONFIG_CHAIN: ChainName =
    ChainName::new("workspace-config");

/// Explicit unversioned legacy workspace configuration baseline (RFC §14.5).
pub const LEGACY_BASELINE_VERSION: Version = Version(1);

/// Step identifier for the zero-step production catalog.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NoStep {}

impl StepId for NoStep {
    fn stable_id(&self) -> u32 {
        match *self {}
    }
}

/// Output of applying one pure transform step over the in-memory file snapshot.
#[derive(Debug, Clone, Default)]
pub struct StepTransformOutcome {
    /// Updated file contents (workspace-relative path -> bytes).
    pub files: BTreeMap<String, Vec<u8>>,
    /// Human-readable compatibility choices made by the transform.
    pub choices: Vec<String>,
    /// Any unsupported transformations that must refuse automatic apply.
    pub unsupported: Vec<UnsupportedTransform>,
    /// Any manual steps required from the user.
    pub manual_steps: Vec<ManualStep>,
}

/// Catalog of workspace configuration transitions with pure, deterministic
/// in-memory transforms.
pub trait ConfigCatalog<S: StepId>: Catalog<S> {
    /// The validated transition chain owned by this catalog.
    fn chain(&self) -> &Chain<'_, S>;

    /// Target version for ordinary `omni migrate plan` / `apply` when no
    /// explicit target is specified.
    fn latest_version(&self) -> Version;

    /// Pure, read-only transformation for step `step_id` over the current
    /// snapshot (`rel_path -> bytes`). Must never perform filesystem I/O.
    fn transform_step(
        &self,
        step_id: S,
        files: &BTreeMap<String, Vec<u8>>,
    ) -> StepTransformOutcome;
}

/// Production zero-step catalog: defines the unversioned legacy baseline at
/// `Version(1)` and performs no format transitions.
pub struct ProductionCatalog {
    chain: Chain<'static, NoStep>,
}

impl ProductionCatalog {
    pub fn new() -> Self {
        static EDGES: &[Transition<NoStep>] = &[];
        let chain = Chain::new(LEGACY_BASELINE_VERSION, EDGES)
            .expect("zero-step workspace-config chain is valid");
        Self { chain }
    }
}

impl Default for ProductionCatalog {
    fn default() -> Self {
        Self::new()
    }
}

impl Catalog<NoStep> for ProductionCatalog {
    fn id(&self) -> CatalogId {
        CatalogId(1)
    }

    fn binding(&self) -> ChainBinding {
        self.chain.binding(WORKSPACE_CONFIG_CHAIN)
    }

    fn backend(&self) -> BackendSupport {
        BackendSupport::DURABLE_NON_ATOMIC
    }

    fn capabilities(&self, step: Step<NoStep>) -> Option<StepCapabilities> {
        match step.id {}
    }
}

impl ConfigCatalog<NoStep> for ProductionCatalog {
    fn chain(&self) -> &Chain<'_, NoStep> {
        &self.chain
    }

    fn latest_version(&self) -> Version {
        LEGACY_BASELINE_VERSION
    }

    fn transform_step(
        &self,
        step_id: NoStep,
        _files: &BTreeMap<String, Vec<u8>>,
    ) -> StepTransformOutcome {
        match step_id {}
    }
}
