//! Strict JSON values and maps.
//!
//! `serde_json` silently keeps the last duplicate object key. The contract
//! rejects duplicate keys, so decoding first preserves entries and then
//! validates uniqueness with a local `serde_validate` implementation. A
//! post-deserialization validator alone cannot do this: by the time it runs,
//! the duplicate key has already been dropped.

use std::collections::BTreeSet;
use std::fmt;

use serde::de::{MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;
use serde_validate::StaticValidator;

/// A JSON value whose object keys are unique at every nesting level.
#[derive(Clone, PartialEq)]
pub struct StrictJson(Value);

impl StrictJson {
    pub fn new(value: Value) -> Self {
        Self(value)
    }

    pub fn as_value(&self) -> &Value {
        &self.0
    }

    pub fn into_value(self) -> Value {
        self.0
    }
}

impl Eq for StrictJson {}

impl fmt::Debug for StrictJson {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl From<Value> for StrictJson {
    fn from(value: Value) -> Self {
        Self(value)
    }
}

impl From<StrictJson> for Value {
    fn from(value: StrictJson) -> Self {
        value.0
    }
}

impl Serialize for StrictJson {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        self.0.serialize(s)
    }
}

impl<'de> Deserialize<'de> for StrictJson {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let raw =
            serde_validate::validate_static::<UniqueJsonKeys, RawJson, _>(d)?;
        Ok(Self(raw.into_value()))
    }
}

/// A parsed JSON value that preserves duplicate object entries for validation.
enum RawJson {
    Null,
    Bool(bool),
    Number(serde_json::Number),
    String(String),
    Array(Vec<RawJson>),
    Object(Vec<(String, RawJson)>),
}

impl RawJson {
    fn into_value(self) -> Value {
        match self {
            Self::Null => Value::Null,
            Self::Bool(value) => Value::Bool(value),
            Self::Number(value) => Value::Number(value),
            Self::String(value) => Value::String(value),
            Self::Array(items) => {
                Value::Array(items.into_iter().map(Self::into_value).collect())
            }
            Self::Object(entries) => Value::Object(
                entries
                    .into_iter()
                    .map(|(key, value)| (key, value.into_value()))
                    .collect(),
            ),
        }
    }
}

impl<'de> Deserialize<'de> for RawJson {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        d.deserialize_any(RawJsonVisitor)
    }
}

struct RawJsonVisitor;

impl<'de> Visitor<'de> for RawJsonVisitor {
    type Value = RawJson;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a JSON value")
    }

    fn visit_bool<E>(self, v: bool) -> Result<RawJson, E> {
        Ok(RawJson::Bool(v))
    }

    fn visit_i64<E>(self, v: i64) -> Result<RawJson, E> {
        Ok(RawJson::Number(v.into()))
    }

    fn visit_u64<E>(self, v: u64) -> Result<RawJson, E> {
        Ok(RawJson::Number(v.into()))
    }

    fn visit_f64<E: serde::de::Error>(self, v: f64) -> Result<RawJson, E> {
        if !v.is_finite() {
            return Err(E::custom("non-finite float"));
        }
        serde_json::Number::from_f64(v)
            .map(RawJson::Number)
            .ok_or_else(|| E::custom("non-finite float"))
    }

    fn visit_str<E>(self, v: &str) -> Result<RawJson, E> {
        Ok(RawJson::String(v.to_owned()))
    }

    fn visit_string<E>(self, v: String) -> Result<RawJson, E> {
        Ok(RawJson::String(v))
    }

    fn visit_none<E>(self) -> Result<RawJson, E> {
        Ok(RawJson::Null)
    }

    fn visit_unit<E>(self) -> Result<RawJson, E> {
        Ok(RawJson::Null)
    }

    fn visit_some<D: Deserializer<'de>>(
        self,
        d: D,
    ) -> Result<RawJson, D::Error> {
        d.deserialize_any(RawJsonVisitor)
    }

    fn visit_seq<A: SeqAccess<'de>>(
        self,
        mut seq: A,
    ) -> Result<RawJson, A::Error> {
        let mut out = Vec::new();
        while let Some(item) = seq.next_element::<RawJson>()? {
            out.push(item);
        }
        Ok(RawJson::Array(out))
    }

    fn visit_map<A: MapAccess<'de>>(
        self,
        mut map: A,
    ) -> Result<RawJson, A::Error> {
        let mut out = Vec::new();
        while let Some(key) = map.next_key::<String>()? {
            let value = map.next_value::<RawJson>()?;
            out.push((key, value));
        }
        Ok(RawJson::Object(out))
    }
}

struct UniqueJsonKeys;

impl StaticValidator<RawJson> for UniqueJsonKeys {
    fn validate_static(value: &RawJson) -> Result<(), String> {
        match value {
            RawJson::Array(items) => {
                for item in items {
                    Self::validate_static(item)?;
                }
            }
            RawJson::Object(entries) => {
                let mut seen = BTreeSet::new();
                for (key, value) in entries {
                    if !seen.insert(key.as_str()) {
                        return Err(format!("duplicate key `{key}`"));
                    }
                    Self::validate_static(value)?;
                }
            }
            _ => {}
        }
        Ok(())
    }
}

/// `serde(with)` adapter for a single arbitrary JSON value.
pub mod strict_value {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    use serde_json::Value;

    use super::StrictJson;

    pub fn serialize<S: Serializer>(
        value: &Value,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        value.serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Value, D::Error> {
        Ok(StrictJson::deserialize(deserializer)?.into_value())
    }
}

/// `serde(with)` adapter for an optional arbitrary JSON value.
pub mod strict_value_opt {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    use serde_json::Value;

    use super::StrictJson;

    pub fn serialize<S: Serializer>(
        value: &Option<Value>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        value.serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<Value>, D::Error> {
        Ok(Option::<StrictJson>::deserialize(deserializer)?
            .map(StrictJson::into_value))
    }
}

/// `serde(with)` adapter for a map of arbitrary JSON values.
pub mod strict_value_map {
    use std::collections::BTreeMap;

    use serde::de::Error as _;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    use serde_json::Value;

    use super::StrictJson;

    pub fn serialize<S: Serializer>(
        value: &BTreeMap<String, Value>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        value.serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<BTreeMap<String, Value>, D::Error> {
        match StrictJson::deserialize(deserializer)?.into_value() {
            Value::Object(map) => Ok(map.into_iter().collect()),
            _ => Err(D::Error::custom("expected an object")),
        }
    }
}

/// `serde(with)` adapter for an optional map of arbitrary JSON values.
pub mod strict_value_map_opt {
    use std::collections::BTreeMap;

    use serde::de::Error as _;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    use serde_json::Value;

    use super::StrictJson;

    pub fn serialize<S: Serializer>(
        value: &Option<BTreeMap<String, Value>>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        value.serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<BTreeMap<String, Value>>, D::Error> {
        Option::<StrictJson>::deserialize(deserializer)?
            .map(|value| match value.into_value() {
                Value::Object(map) => Ok(map.into_iter().collect()),
                _ => Err(D::Error::custom("expected an object")),
            })
            .transpose()
    }
}

/// Deserializes a `BTreeMap` and rejects duplicate keys.
pub mod strict_map {
    use std::collections::BTreeMap;
    use std::fmt;
    use std::hash::Hash;

    use serde::{Deserialize, Deserializer};

    pub fn deserialize_opt<'de, D, K, V>(
        d: D,
    ) -> Result<Option<BTreeMap<K, V>>, D::Error>
    where
        D: Deserializer<'de>,
        K: Deserialize<'de> + Ord + Hash + fmt::Display,
        V: Deserialize<'de>,
    {
        deserialize(d).map(Some)
    }

    pub fn deserialize<'de, D, K, V>(d: D) -> Result<BTreeMap<K, V>, D::Error>
    where
        D: Deserializer<'de>,
        K: Deserialize<'de> + Ord + Hash + fmt::Display,
        V: Deserialize<'de>,
    {
        serde_with::rust::maps_duplicate_key_is_error::deserialize(d)
    }
}
