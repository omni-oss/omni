//! Opaque host-owned state partitions.

use std::collections::BTreeMap;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::limits::{LimitId, LimitProblem, LimitViolation, Limits};
use crate::path::ProjectRootId;

pub mod base64_bytes {
    use super::*;

    pub fn serialize<S: Serializer>(
        bytes: &[u8],
        s: S,
    ) -> Result<S::Ok, S::Error> {
        s.serialize_str(&STANDARD.encode(bytes))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        d: D,
    ) -> Result<Vec<u8>, D::Error> {
        let s = String::deserialize(d)?;
        STANDARD.decode(s).map_err(|e| {
            serde::de::Error::custom(format!("invalid base64: {e}"))
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StateValue {
    pub version: u32,
    #[serde(with = "base64_bytes")]
    pub bytes: Vec<u8>,
}

impl StateValue {
    pub fn validate(&self, limits: &Limits) -> Result<(), LimitProblem> {
        let max = limits
            .require(LimitId::MaxStateBytes)
            .map_err(LimitProblem::from)?;
        let len = self.bytes.len() as u64;
        if len > max {
            Err(LimitProblem::Exceeded(LimitViolation {
                limit: LimitId::MaxStateBytes,
                configured: max,
                observed: len,
            }))
        } else {
            Ok(())
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum StateUpdate {
    Keep {},
    Replace(StateValue),
    Clear {},
}

impl Default for StateUpdate {
    fn default() -> Self {
        Self::Keep {}
    }
}

impl StateUpdate {
    pub fn is_keep(&self) -> bool {
        matches!(self, Self::Keep {})
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StateSnapshot {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<StateValue>,
    #[serde(
        default,
        deserialize_with = "crate::json::strict_map::deserialize"
    )]
    pub roots: BTreeMap<ProjectRootId, StateValue>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_update_shape() {
        let keep: StateUpdate = serde_json::from_str(r#"{"keep":{}}"#).unwrap();
        assert!(keep.is_keep());
        let clear: StateUpdate =
            serde_json::from_str(r#"{"clear":{}}"#).unwrap();
        assert_eq!(clear, StateUpdate::Clear {});
        let replace: StateUpdate =
            serde_json::from_str(r#"{"replace":{"version":1,"bytes":""}}"#)
                .unwrap();
        assert_eq!(
            replace,
            StateUpdate::Replace(StateValue {
                version: 1,
                bytes: vec![]
            })
        );
        assert_eq!(
            serde_json::to_string(&StateUpdate::Keep {}).unwrap(),
            r#"{"keep":{}}"#
        );
    }
}
