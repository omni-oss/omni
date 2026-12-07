//! Command-scoped input budget (P08.2). One budget is shared by every view a
//! command opens, so a second attempt cannot refund what the first one read.
//! Per-view limits still apply on top; the two are charged independently.

use std::{collections::BTreeSet, sync::Mutex};

use omni_path_utils::WorkspacePath;

use crate::{
    digest::Digest, error::BudgetKind, error::InputError, limits::InputLimits,
};

/// Counters charged against an [`InputBudget`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct InputBudgetUsage {
    pub operations: usize,
    pub total_bytes: u64,
    pub total_dir_entries: usize,
    pub loaded_files: usize,
}

#[derive(Debug, Default)]
struct State {
    usage: InputBudgetUsage,
    loaded: BTreeSet<(WorkspacePath, Digest)>,
}

#[derive(Debug)]
pub struct InputBudget {
    limits: InputLimits,
    state: Mutex<State>,
}

impl InputBudget {
    /// The command limits are the `max_operations`, `max_total_bytes` and
    /// `max_total_dir_entries` of `limits`, counted across every view.
    pub fn new(limits: InputLimits) -> Self {
        Self {
            limits,
            state: Mutex::default(),
        }
    }

    pub fn usage(&self) -> InputBudgetUsage {
        lock(&self.state).usage
    }

    pub fn limits(&self) -> &InputLimits {
        &self.limits
    }

    pub(crate) fn charge_operation(&self) -> Result<(), InputError> {
        let mut state = lock(&self.state);
        if state.usage.operations >= self.limits.max_operations {
            return Err(InputError::CommandBudget(BudgetKind::Operations));
        }
        state.usage.operations += 1;
        Ok(())
    }

    pub(crate) fn charge_bytes(&self, bytes: u64) -> Result<(), InputError> {
        let mut state = lock(&self.state);
        charge_bytes_locked(&self.limits, &mut state, bytes)
    }

    pub(crate) fn charge_dir_entry(&self) -> Result<(), InputError> {
        let mut state = lock(&self.state);
        if state.usage.total_dir_entries >= self.limits.max_total_dir_entries {
            return Err(InputError::CommandBudget(BudgetKind::TotalDirEntries));
        }
        state.usage.total_dir_entries += 1;
        Ok(())
    }

    /// Charges a bootstrap file once per `(path, digest)`. A repeat (a replay
    /// into a fresh attempt) is free, so its bytes are not multiplied.
    pub(crate) fn charge_loaded(
        &self,
        path: &WorkspacePath,
        digest: Digest,
        len: u64,
    ) -> Result<(), InputError> {
        let mut state = lock(&self.state);
        let key = (path.clone(), digest);
        if state.loaded.contains(&key) {
            return Ok(());
        }
        charge_bytes_locked(&self.limits, &mut state, len)?;
        state.loaded.insert(key);
        state.usage.loaded_files += 1;
        Ok(())
    }
}

fn charge_bytes_locked(
    limits: &InputLimits,
    state: &mut State,
    bytes: u64,
) -> Result<(), InputError> {
    let total = state.usage.total_bytes.saturating_add(bytes);
    if total > limits.max_total_bytes {
        return Err(InputError::CommandBudget(BudgetKind::TotalBytes));
    }
    state.usage.total_bytes = total;
    Ok(())
}

fn lock(mutex: &Mutex<State>) -> std::sync::MutexGuard<'_, State> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}
