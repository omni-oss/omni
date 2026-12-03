//! Shared strict object buffering for closed unions and fixed records.

use std::collections::BTreeMap;
use std::fmt;

use serde::Deserializer;
use serde::de::{MapAccess, Visitor};

use crate::hook::OutputError;
use crate::json::StrictJson;
use crate::query::QueryError;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("invalid object: {reason:?}")]
pub struct DecodeError {
    pub reason: DecodeReason,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecodeReason {
    DuplicateKey(String),
    UnknownField(String),
    MissingTag,
    UnknownTag(String),
    MultipleTags { field: &'static str },
    DuplicateAlias { field: &'static str },
    DeclinedPayload,
    MissingProject,
    ExtraOutcomeTag,
    UntaggedOutcome,
    BothResponseKeys,
    WorkspaceResolutionWithoutRoot,
    NonWorkspaceResolutionCarriesRoot,
}

impl DecodeError {
    pub fn to_output_error(&self) -> OutputError {
        match &self.reason {
            DecodeReason::UnknownField(field) => OutputError::UnknownField {
                field: field.clone(),
            },
            DecodeReason::DuplicateKey(key) => {
                OutputError::DuplicateKey { key: key.clone() }
            }
            DecodeReason::DuplicateAlias { field } => {
                OutputError::DuplicateAlias {
                    field: (*field).to_string(),
                }
            }
            DecodeReason::DeclinedPayload => {
                OutputError::InvalidDeclinedPayload
            }
            DecodeReason::MissingProject => OutputError::MissingProject,
            DecodeReason::ExtraOutcomeTag => OutputError::ExtraOutcomeTag,
            DecodeReason::UntaggedOutcome => OutputError::UntaggedOutcome,
            DecodeReason::BothResponseKeys => OutputError::BothResponseKeys,
            DecodeReason::MultipleTags { field } => {
                OutputError::DuplicateAlias {
                    field: (*field).to_string(),
                }
            }
            DecodeReason::MissingTag => OutputError::MissingTag,
            DecodeReason::UnknownTag(tag) => {
                OutputError::UnknownTag { tag: tag.clone() }
            }
            DecodeReason::WorkspaceResolutionWithoutRoot => {
                OutputError::MissingProject
            }
            DecodeReason::NonWorkspaceResolutionCarriesRoot => {
                OutputError::UnknownField {
                    field: "project_root".into(),
                }
            }
        }
    }

    pub fn to_query_error(&self, _index: usize) -> QueryError {
        QueryError::invalid_query()
    }
}

#[derive(Debug, Clone, Default)]
pub struct StrictObject {
    fields: BTreeMap<String, StrictJson>,
    duplicate: Option<String>,
}

impl StrictObject {
    pub fn tag(&self, name: &str) -> Option<&StrictJson> {
        self.fields.get(name)
    }

    pub fn take(&mut self, key: &str) -> Option<StrictJson> {
        self.fields.remove(key)
    }

    pub fn reject_unknown(&self, allowed: &[&str]) -> Result<(), DecodeError> {
        if let Some(key) = &self.duplicate {
            return Err(DecodeError {
                reason: DecodeReason::DuplicateKey(key.clone()),
            });
        }
        for key in self.fields.keys() {
            if !allowed.contains(&key.as_str()) {
                return Err(DecodeError {
                    reason: DecodeReason::UnknownField(key.clone()),
                });
            }
        }
        Ok(())
    }
}

pub fn decode_strict<'de, D>(deserializer: D) -> Result<StrictObject, D::Error>
where
    D: Deserializer<'de>,
{
    struct V;
    impl<'de> Visitor<'de> for V {
        type Value = StrictObject;
        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a strict object")
        }
        fn visit_map<A: MapAccess<'de>>(
            self,
            mut map: A,
        ) -> Result<Self::Value, A::Error> {
            let mut out = StrictObject::default();
            while let Some(key) = map.next_key::<String>()? {
                if out.fields.contains_key(&key) {
                    out.duplicate = Some(key);
                    let _: StrictJson = map.next_value()?;
                    continue;
                }
                let value = map.next_value::<StrictJson>()?;
                out.fields.insert(key, value);
            }
            Ok(out)
        }
    }
    deserializer.deserialize_map(V)
}
