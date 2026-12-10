//! Host-owned finite limits.

use std::collections::BTreeMap;

use serde::de::{MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    Hash,
    PartialOrd,
    Ord,
    Serialize,
    Deserialize,
    strum::AsRefStr,
    strum::EnumIter,
    strum::EnumCount,
)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case")]
pub enum LimitId {
    MaxPathBytes,
    MaxTaskNameBytes,
    MaxStateBytes,
    MaxNoticeBytes,
    MaxNoticesPerResponse,
    MaxClaimsPerRoot,
    MaxClaimBytes,
    MaxClaimsTotal,
    MaxPackageNameBytes,
    MaxPackageSystemBytes,
    MaxManifestBytes,
    MaxVersionBytes,
    MaxQueriesPerCall,
    MaxPageSize,
    MaxPageBytes,
    MaxPriorContributionsPerRoot,
    MaxPriorContributionBytes,
    MaxIndexEntries,
    MaxIndexDepth,
    MaxObserveProjects,
    MaxObserveTasks,
    MaxInspectionEntries,
    MaxInspectionBytes,
    MaxOutputBytes,
    MaxReadBytes,
    MaxRuntimeMemoryBytes,
    HookBatchDeadline,
    InferenceCommandDeadline,
    MaxHookAttempts,
    MaxSplitDepth,
    MaxRestartsPerCommand,
}

impl LimitId {
    pub fn as_str(&self) -> &str {
        self.as_ref()
    }

    pub const fn scope(self) -> LimitScope {
        use LimitId::*;
        match self {
            MaxPathBytes
            | MaxTaskNameBytes
            | MaxStateBytes
            | MaxNoticeBytes
            | MaxClaimsPerRoot
            | MaxClaimBytes
            | MaxPackageNameBytes
            | MaxVersionBytes
            | MaxObserveTasks
            | MaxInspectionEntries
            | MaxInspectionBytes
            | MaxPriorContributionsPerRoot
            | MaxPriorContributionBytes => LimitScope::Root,
            MaxNoticesPerResponse
            | MaxPackageSystemBytes
            | MaxManifestBytes
            | MaxQueriesPerCall
            | MaxPageSize
            | MaxIndexEntries
            | MaxIndexDepth
            | MaxObserveProjects
            | HookBatchDeadline => LimitScope::Activation,
            MaxPageBytes
            | MaxOutputBytes
            | MaxReadBytes
            | MaxRuntimeMemoryBytes => LimitScope::Transport,
            MaxClaimsTotal
            | MaxHookAttempts
            | MaxSplitDepth
            | MaxRestartsPerCommand
            | InferenceCommandDeadline => LimitScope::Command,
        }
    }

    pub const fn unit(self) -> LimitUnit {
        use LimitId::*;
        match self {
            MaxPathBytes
            | MaxTaskNameBytes
            | MaxStateBytes
            | MaxNoticeBytes
            | MaxClaimBytes
            | MaxPackageNameBytes
            | MaxPackageSystemBytes
            | MaxManifestBytes
            | MaxVersionBytes
            | MaxInspectionBytes
            | MaxPageBytes
            | MaxPriorContributionBytes
            | MaxOutputBytes
            | MaxReadBytes
            | MaxRuntimeMemoryBytes => LimitUnit::Bytes,
            MaxIndexDepth | MaxSplitDepth => LimitUnit::Units,
            HookBatchDeadline | InferenceCommandDeadline => LimitUnit::Duration,
            _ => LimitUnit::Count,
        }
    }
}

impl std::fmt::Display for LimitId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_ref())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LimitScope {
    Root,
    Transport,
    Activation,
    Command,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LimitUnit {
    Bytes,
    Count,
    Duration,
    Units,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("missing limit `{limit}`")]
pub struct MissingLimit {
    pub limit: LimitId,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("invalid value {value} for limit `{limit}`")]
pub struct InvalidLimit {
    pub limit: LimitId,
    pub value: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("invalid host value for limit `{limit}`: {reason}")]
pub struct HostConfigError {
    pub limit: LimitId,
    pub reason: HostConfigReason,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostConfigReason {
    Missing,
    Zero,
    TooLarge,
}

impl std::fmt::Display for HostConfigReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Missing => "missing",
            Self::Zero => "zero",
            Self::TooLarge => "too large",
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LimitViolation {
    pub limit: LimitId,
    pub configured: u64,
    pub observed: u64,
}

impl std::fmt::Display for LimitViolation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "limit `{}` (configured {}, observed {})",
            self.limit, self.configured, self.observed
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum LimitProblem {
    #[error("missing limit `{limit}`")]
    Missing { limit: LimitId },
    #[error("limit {0} was exceeded")]
    Exceeded(LimitViolation),
}

impl LimitProblem {
    pub fn to_host_config(&self) -> Option<HostConfigError> {
        match self {
            Self::Missing { limit } => Some(HostConfigError {
                limit: *limit,
                reason: HostConfigReason::Missing,
            }),
            Self::Exceeded(_) => None,
        }
    }
}

impl From<MissingLimit> for LimitProblem {
    fn from(value: MissingLimit) -> Self {
        Self::Missing { limit: value.limit }
    }
}

impl InvalidLimit {
    pub fn to_host_config(&self) -> HostConfigError {
        let reason = if self.value == 0 {
            HostConfigReason::Zero
        } else {
            HostConfigReason::TooLarge
        };
        HostConfigError {
            limit: self.limit,
            reason,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LimitExceededDetail {
    pub limit: LimitId,
    pub scope: LimitScope,
    pub unit: LimitUnit,
    pub configured: u64,
    pub observed: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempt: Option<u8>,
}

impl LimitViolation {
    pub fn to_error_detail(&self) -> LimitExceededDetail {
        LimitExceededDetail {
            limit: self.limit,
            scope: self.limit.scope(),
            unit: self.limit.unit(),
            configured: self.configured,
            observed: self.observed,
            attempt: None,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Limits(BTreeMap<LimitId, u64>);

impl Limits {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn get(&self, id: LimitId) -> Option<u64> {
        self.0.get(&id).copied()
    }

    pub fn set(&mut self, id: LimitId, value: u64) -> Result<(), InvalidLimit> {
        let allowed = if id == LimitId::MaxRestartsPerCommand {
            value <= 1
        } else {
            value > 0
        };
        if !allowed {
            return Err(InvalidLimit { limit: id, value });
        }
        self.0.insert(id, value);
        Ok(())
    }

    pub fn require(&self, id: LimitId) -> Result<u64, MissingLimit> {
        self.0.get(&id).copied().ok_or(MissingLimit { limit: id })
    }

    pub fn iter(&self) -> impl Iterator<Item = (LimitId, u64)> + '_ {
        self.0.iter().map(|(k, v)| (*k, *v))
    }
}

impl Serialize for Limits {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        self.0.serialize(s)
    }
}

impl<'de> Deserialize<'de> for Limits {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = Limits;
            fn expecting(
                &self,
                f: &mut std::fmt::Formatter<'_>,
            ) -> std::fmt::Result {
                f.write_str("a map of limit ids to positive values")
            }
            fn visit_map<A: MapAccess<'de>>(
                self,
                mut map: A,
            ) -> Result<Self::Value, A::Error> {
                let mut limits = Limits::new();
                while let Some((key, value)) =
                    map.next_entry::<LimitId, u64>()?
                {
                    if limits.get(key).is_some() {
                        return Err(serde::de::Error::custom(format!(
                            "duplicate limit `{}`",
                            key.as_str()
                        )));
                    }
                    limits.set(key, value).map_err(|e| {
                        serde::de::Error::custom(format!(
                            "invalid limit: {e:?}"
                        ))
                    })?;
                }
                Ok(limits)
            }
        }
        d.deserialize_map(V)
    }
}
