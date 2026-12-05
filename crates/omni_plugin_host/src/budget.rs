//! Command and activation budgets, batch sizing and split classification.

use std::collections::BTreeMap;

use omni_plugin::{LimitExceededDetail, LimitId, LimitScope, ProjectRootId};

use crate::error::StageError;

/// Finite host configuration. The contract deliberately fixes no numbers; a
/// composition root supplies calibrated values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BudgetConfig {
    /// Aggregate work units for the whole command.
    pub host_units: u64,
    /// Work units one activation may spend within the command.
    pub plugin_units: u64,
    /// Physical dispatch attempts across batches, splits and retries.
    pub max_attempts: u64,
    /// Maximum split-tree depth for one batch.
    pub max_split_depth: u32,
    /// Maximum resident bytes retained by host-owned cache/staging state.
    pub max_memory_bytes: u64,
}

impl Default for BudgetConfig {
    fn default() -> Self {
        Self {
            host_units: 1_000_000,
            plugin_units: 100_000,
            max_attempts: 256,
            max_split_depth: 8,
            max_memory_bytes: 512 * 1024 * 1024,
        }
    }
}

impl BudgetConfig {
    pub fn new(
        host_units: u64,
        plugin_units: u64,
        max_attempts: u64,
        max_split_depth: u32,
    ) -> Self {
        Self {
            host_units,
            plugin_units,
            max_attempts,
            max_split_depth,
            ..Self::default()
        }
    }

    /// Replace the resident-memory ceiling.
    pub fn with_memory_bytes(mut self, max_memory_bytes: u64) -> Self {
        self.max_memory_bytes = max_memory_bytes;
        self
    }
}

/// Batch shape. Count and estimated bytes are both bounded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatchConfig {
    pub max_roots: usize,
    pub max_bytes: usize,
    pub max_concurrency: usize,
}

impl Default for BatchConfig {
    fn default() -> Self {
        Self {
            max_roots: 64,
            max_bytes: 1 << 20,
            max_concurrency: 4,
        }
    }
}

/// Per-command ledger. A failed split or retry already spent its work.
#[derive(Debug, Clone)]
pub struct BudgetLedger {
    config: BudgetConfig,
    host_used: u64,
    per_plugin: BTreeMap<String, u64>,
    attempts: u64,
    retained_bytes: u64,
}

impl BudgetLedger {
    pub fn new(config: BudgetConfig) -> Self {
        Self {
            config,
            host_used: 0,
            per_plugin: BTreeMap::new(),
            attempts: 0,
            retained_bytes: 0,
        }
    }

    pub fn config(&self) -> &BudgetConfig {
        &self.config
    }

    pub fn host_used(&self) -> u64 {
        self.host_used
    }

    pub fn plugin_used(&self, activation: &str) -> u64 {
        self.per_plugin.get(activation).copied().unwrap_or(0)
    }

    pub fn attempts(&self) -> u64 {
        self.attempts
    }

    pub fn remaining_host(&self) -> u64 {
        self.config.host_units.saturating_sub(self.host_used)
    }

    pub fn remaining_plugin(&self, activation: &str) -> u64 {
        self.config
            .plugin_units
            .saturating_sub(self.plugin_used(activation))
    }

    /// Charge one physical dispatch before it runs.
    pub fn charge_attempt(
        &mut self,
        activation: &str,
        units: u64,
    ) -> Result<(), StageError> {
        if self.attempts >= self.config.max_attempts {
            return Err(StageError::AttemptsExhausted);
        }
        self.try_charge_work(activation, units)?;
        self.attempts += 1;
        Ok(())
    }

    /// Atomically reserve work against both ceilings.
    ///
    /// A failed reservation admits no work: neither ledger is mutated.
    pub fn try_charge_work(
        &mut self,
        activation: &str,
        units: u64,
    ) -> Result<(), StageError> {
        let host_observed = self.host_used.saturating_add(units);
        let plugin_observed =
            self.plugin_used(activation).saturating_add(units);
        if host_observed > self.config.host_units {
            return Err(StageError::BudgetExhausted {
                scope: "host",
                activation: Some(activation.to_owned()),
                configured: self.config.host_units,
                observed: host_observed,
            });
        }
        if plugin_observed > self.config.plugin_units {
            return Err(StageError::BudgetExhausted {
                scope: "plugin",
                activation: Some(activation.to_owned()),
                configured: self.config.plugin_units,
                observed: plugin_observed,
            });
        }
        self.host_used = host_observed;
        self.per_plugin
            .insert(activation.to_owned(), plugin_observed);
        Ok(())
    }

    /// Charge work actually performed, recording it even when it exhausts a
    /// ceiling.
    pub fn charge_work(
        &mut self,
        activation: &str,
        units: u64,
    ) -> Result<(), StageError> {
        let host_observed = self.host_used.saturating_add(units);
        let plugin_used = self.plugin_used(activation);
        let plugin_observed = plugin_used.saturating_add(units);
        // Attempted work is spent even when it exhausts a ceiling; record it
        // before reporting the first exceeded dimension.
        self.host_used = host_observed;
        self.per_plugin
            .insert(activation.to_owned(), plugin_observed);
        if host_observed > self.config.host_units {
            return Err(StageError::BudgetExhausted {
                scope: "host",
                activation: Some(activation.to_owned()),
                configured: self.config.host_units,
                observed: host_observed,
            });
        }
        if plugin_observed > self.config.plugin_units {
            return Err(StageError::BudgetExhausted {
                scope: "plugin",
                activation: Some(activation.to_owned()),
                configured: self.config.plugin_units,
                observed: plugin_observed,
            });
        }
        Ok(())
    }

    /// Charge work that was attempted even though the attempt failed.
    ///
    /// The physical attempt is already charged before dispatch; this only
    /// records the work the failed attempt spent and never adds a second
    /// attempt.
    pub fn charge_failed_attempt(
        &mut self,
        activation: &str,
        units: u64,
    ) -> Result<(), StageError> {
        self.charge_work(activation, units)
    }

    /// Charge host-only work such as cache reads, decoding and validation.
    ///
    /// This never spends a plugin's per-hook allowance: a cache hit did not run
    /// the hook. It is still bounded by the command ceiling.
    pub fn charge_host_work(&mut self, units: u64) -> Result<(), StageError> {
        let observed = self.host_used.saturating_add(units);
        self.host_used = observed;
        if observed > self.config.host_units {
            return Err(StageError::BudgetExhausted {
                scope: "host",
                activation: None,
                configured: self.config.host_units,
                observed,
            });
        }
        Ok(())
    }

    /// Reserve resident bytes for retained cache/staging state.
    pub fn retain_bytes(&mut self, bytes: u64) -> Result<(), StageError> {
        let observed = self.retained_bytes.saturating_add(bytes);
        if observed > self.config.max_memory_bytes {
            return Err(StageError::BudgetExhausted {
                scope: "memory",
                activation: None,
                configured: self.config.max_memory_bytes,
                observed,
            });
        }
        self.retained_bytes = observed;
        Ok(())
    }

    /// Release a reservation made by [`Self::retain_bytes`].
    pub fn release_bytes(&mut self, bytes: u64) {
        self.retained_bytes = self.retained_bytes.saturating_sub(bytes);
    }

    pub fn retained_bytes(&self) -> u64 {
        self.retained_bytes
    }
}

/// Deterministically partition ordered `(root, estimated_bytes)` items into
/// batches bounded by count and bytes. A singleton that exceeds the byte cap is
/// still its own batch; the host then reports a root-specific failure.
pub fn bounded_batches(
    items: Vec<(ProjectRootId, usize)>,
    config: &BatchConfig,
) -> Vec<Vec<ProjectRootId>> {
    let max_roots = config.max_roots.max(1);
    let max_bytes = config.max_bytes.max(1);
    let mut batches = Vec::new();
    let mut current = Vec::new();
    let mut bytes = 0usize;
    for (root, size) in items {
        let would_exceed_count = current.len() >= max_roots;
        let would_exceed_bytes =
            !current.is_empty() && bytes + size > max_bytes;
        if would_exceed_count || would_exceed_bytes {
            batches.push(std::mem::take(&mut current));
            bytes = 0;
        }
        current.push(root);
        bytes = bytes.saturating_add(size);
    }
    if !current.is_empty() {
        batches.push(current);
    }
    batches
}

/// Whether one host-owned limit detail is an attributable aggregate transport
/// overflow that may be split.
///
/// Scope alone is not enough: `MaxPageBytes` and `MaxRuntimeMemoryBytes` are
/// also transport-scoped but are logical/resident limits. Only the per-batch
/// output/read byte limits qualify, with the byte unit and an actually exceeded
/// value.
pub fn is_split_eligible(detail: &LimitExceededDetail) -> bool {
    matches!(
        detail.limit,
        LimitId::MaxOutputBytes | LimitId::MaxReadBytes
    ) && detail.scope == LimitScope::Transport
        && detail.unit == omni_plugin::LimitUnit::Bytes
        && detail.observed > detail.configured
}

/// Classify an attributable host transport overflow. Only an aggregate
/// transport-size overflow may split; every other limit is terminal.
pub fn overflow(detail: LimitExceededDetail) -> StageError {
    StageError::LimitExceeded {
        split_eligible: is_split_eligible(&detail),
        detail,
        root: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use omni_plugin::WorkspacePath;

    fn root(value: &str) -> ProjectRootId {
        ProjectRootId::new(WorkspacePath::parse(value).unwrap())
    }

    #[test]
    fn batches_respect_count_and_bytes() {
        let config = BatchConfig {
            max_roots: 2,
            max_bytes: 100,
            max_concurrency: 1,
        };
        let batches = bounded_batches(
            vec![
                (root("a"), 60),
                (root("b"), 60),
                (root("c"), 30),
                (root("d"), 30),
            ],
            &config,
        );
        assert_eq!(batches.len(), 3);
        assert_eq!(batches[0], vec![root("a")]);
        assert_eq!(batches[1], vec![root("b"), root("c")]);
        assert_eq!(batches[2], vec![root("d")]);
    }

    #[test]
    fn failed_attempts_consume_budget() {
        let mut ledger = BudgetLedger::new(BudgetConfig::new(10, 10, 2, 2));
        ledger.charge_attempt("a", 3).unwrap();
        ledger.charge_failed_attempt("a", 3).unwrap();
        assert_eq!(ledger.host_used(), 6);
        assert_eq!(ledger.attempts(), 1);
        ledger.charge_attempt("a", 3).unwrap();
        assert!(matches!(
            ledger.charge_attempt("a", 1),
            Err(StageError::AttemptsExhausted)
        ));
    }

    #[test]
    fn only_aggregate_transport_byte_overflows_split() {
        let detail =
            |limit, scope, unit, configured, observed| LimitExceededDetail {
                limit,
                scope,
                unit,
                configured,
                observed,
                attempt: None,
            };
        assert!(is_split_eligible(&detail(
            LimitId::MaxOutputBytes,
            LimitScope::Transport,
            omni_plugin::LimitUnit::Bytes,
            10,
            11,
        )));
        assert!(is_split_eligible(&detail(
            LimitId::MaxReadBytes,
            LimitScope::Transport,
            omni_plugin::LimitUnit::Bytes,
            10,
            11,
        )));
        assert!(!is_split_eligible(&detail(
            LimitId::MaxPageBytes,
            LimitScope::Transport,
            omni_plugin::LimitUnit::Bytes,
            10,
            11,
        )));
        assert!(!is_split_eligible(&detail(
            LimitId::MaxRuntimeMemoryBytes,
            LimitScope::Transport,
            omni_plugin::LimitUnit::Bytes,
            10,
            11,
        )));
        assert!(!is_split_eligible(&detail(
            LimitId::MaxOutputBytes,
            LimitScope::Root,
            omni_plugin::LimitUnit::Bytes,
            10,
            11,
        )));
        assert!(!is_split_eligible(&detail(
            LimitId::MaxOutputBytes,
            LimitScope::Transport,
            omni_plugin::LimitUnit::Count,
            10,
            11,
        )));
        assert!(!is_split_eligible(&detail(
            LimitId::MaxOutputBytes,
            LimitScope::Transport,
            omni_plugin::LimitUnit::Bytes,
            10,
            10,
        )));
    }

    #[test]
    fn failed_attempt_charges_work_not_a_second_attempt() {
        let mut ledger = BudgetLedger::new(BudgetConfig::new(10, 10, 2, 2));
        ledger.charge_attempt("a", 3).unwrap();
        ledger.charge_failed_attempt("a", 2).unwrap();
        assert_eq!(ledger.attempts(), 1);
        assert_eq!(ledger.host_used(), 5);
    }
}

#[cfg(test)]
mod memory_tests {
    use super::*;

    #[test]
    fn host_work_does_not_spend_a_plugin_allowance() {
        let mut ledger = BudgetLedger::new(BudgetConfig::new(10, 2, 2, 1));
        ledger.charge_host_work(5).unwrap();
        assert_eq!(ledger.host_used(), 5);
        assert_eq!(ledger.plugin_used("p"), 0);
        assert!(matches!(
            ledger.charge_host_work(6),
            Err(StageError::BudgetExhausted { scope: "host", .. })
        ));
        // Attempted host work is recorded even when it exhausts.
        assert_eq!(ledger.host_used(), 11);
    }

    #[test]
    fn retained_memory_is_bounded_and_released() {
        let mut ledger = BudgetLedger::new(
            BudgetConfig::new(10, 10, 2, 1).with_memory_bytes(8),
        );
        ledger.retain_bytes(6).unwrap();
        assert_eq!(ledger.retained_bytes(), 6);
        assert!(matches!(
            ledger.retain_bytes(3),
            Err(StageError::BudgetExhausted {
                scope: "memory",
                ..
            })
        ));
        assert_eq!(
            ledger.retained_bytes(),
            6,
            "a rejected reservation changes nothing"
        );
        ledger.release_bytes(6);
        assert_eq!(ledger.retained_bytes(), 0);
        ledger.release_bytes(10);
        assert_eq!(ledger.retained_bytes(), 0, "release saturates");
    }
}
