//! Strict JSON values and maps.
//!
//! `serde_json` silently keeps the last duplicate object key. The contract
//! rejects duplicate keys, so decoding first preserves entries and then
//! validates uniqueness with a local `serde_validate` implementation. A
//! post-deserialization validator alone cannot do this: by the time it runs,
//! the duplicate key has already been dropped.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::marker::PhantomData;

use serde::de::{DeserializeOwned, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;
use serde_validate::{
    Adapter, Validate, declare_adapter, declare_generic_adapter,
};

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
        let raw = RawJson::deserialize(d)?;
        UniqueJsonKeys::validate(&raw).map_err(serde::de::Error::custom)?;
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

impl Validate<RawJson> for UniqueJsonKeys {
    fn validate(value: &RawJson) -> Result<(), String> {
        match value {
            RawJson::Array(items) => {
                for item in items {
                    Self::validate(item)?;
                }
            }
            RawJson::Object(entries) => {
                let mut seen = BTreeSet::new();
                for (key, value) in entries {
                    if !seen.insert(key.as_str()) {
                        return Err(format!("duplicate key `{key}`"));
                    }
                    Self::validate(value)?;
                }
            }
            _ => {}
        }
        Ok(())
    }
}

/// `serde(with)` adapter for a single arbitrary JSON value.
struct StrictJsonAdapter;

impl Adapter<Value> for StrictJsonAdapter {
    fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Value, D::Error> {
        Ok(StrictJson::deserialize(deserializer)?.into_value())
    }
}

declare_adapter!(
    module: strict_value,
    target: Value,
    adapter: StrictJsonAdapter,
);

pub use strict_value::option as strict_value_opt;

/// Deserializes a presence-wrapped optional map, rejecting duplicate keys.
///
/// Omission is handled by `#[serde(default)]` at the field. A present `null`
/// becomes `Presence::Value(None)` (clear); a present object becomes
/// `Presence::Value(Some(map))`. `StrictJson` catches duplicate keys before the
/// map is rebuilt, including in nested values.
pub fn presence_strict_map<'de, D, K, V>(
    deserializer: D,
) -> Result<config_utils::Presence<Option<BTreeMap<K, V>>>, D::Error>
where
    D: Deserializer<'de>,
    K: DeserializeOwned + Ord,
    V: DeserializeOwned,
{
    let Some(json) = Option::<StrictJson>::deserialize(deserializer)? else {
        return Ok(config_utils::Presence::Value(None));
    };
    let Value::Object(map) = json.into_value() else {
        return Err(serde::de::Error::custom("expected an object"));
    };
    let mut out = BTreeMap::new();
    for (key, value) in map {
        let key: K = serde_json::from_value(Value::String(key))
            .map_err(serde::de::Error::custom)?;
        let value: V =
            serde_json::from_value(value).map_err(serde::de::Error::custom)?;
        if out.contains_key(&key) {
            return Err(serde::de::Error::custom(
                "invalid entry: found duplicate key",
            ));
        }
        out.insert(key, value);
    }
    Ok(config_utils::Presence::Value(Some(out)))
}

/// `serde(with)` adapter for a map of arbitrary JSON values.
struct StrictJsonMapAdapter;

impl Adapter<BTreeMap<String, Value>> for StrictJsonMapAdapter {
    fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<BTreeMap<String, Value>, D::Error> {
        match StrictJson::deserialize(deserializer)?.into_value() {
            Value::Object(map) => Ok(map.into_iter().collect()),
            _ => Err(serde::de::Error::custom("expected an object")),
        }
    }
}

declare_adapter!(
    module: strict_value_map,
    target: BTreeMap<String, Value>,
    adapter: StrictJsonMapAdapter,
);

pub use strict_value_map::option as strict_value_map_opt;

/// A `BTreeMap` adapter that rejects duplicate keys.
struct UniqueMap<K, V>(PhantomData<(K, V)>);

impl<K, V> Adapter<BTreeMap<K, V>> for UniqueMap<K, V>
where
    K: DeserializeOwned + Ord,
    V: DeserializeOwned,
{
    fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<BTreeMap<K, V>, D::Error> {
        struct MapVisitor<K, V>(PhantomData<(K, V)>);

        impl<'de, K, V> Visitor<'de> for MapVisitor<K, V>
        where
            K: Deserialize<'de> + Ord,
            V: Deserialize<'de>,
        {
            type Value = BTreeMap<K, V>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a map")
            }

            fn visit_map<A: MapAccess<'de>>(
                self,
                mut map: A,
            ) -> Result<Self::Value, A::Error> {
                let mut out = BTreeMap::new();
                while let Some((key, value)) = map.next_entry::<K, V>()? {
                    if out.contains_key(&key) {
                        return Err(serde::de::Error::custom(
                            "invalid entry: found duplicate key",
                        ));
                    }
                    out.insert(key, value);
                }
                Ok(out)
            }
        }

        deserializer.deserialize_map(MapVisitor::<K, V>(PhantomData))
    }
}

declare_generic_adapter!(
    module: unique_map_adapter,
    generics: [K, V],
    target: BTreeMap<K, V>,
    adapter: UniqueMap<K, V>,
    bounds: {
        K: Ord + Serialize + DeserializeOwned,
        V: Serialize + DeserializeOwned,
    },
);

/// Deserializes a `BTreeMap` and rejects duplicate keys.
pub mod strict_map {
    use std::collections::BTreeMap;

    use serde::Deserializer;
    use serde::de::DeserializeOwned;
    use serde_validate::Adapter;

    use super::UniqueMap;

    pub use super::unique_map_adapter::{option, serialize};

    pub fn deserialize<'de, D, K, V>(
        deserializer: D,
    ) -> Result<BTreeMap<K, V>, D::Error>
    where
        D: Deserializer<'de>,
        K: DeserializeOwned + Ord,
        V: DeserializeOwned,
    {
        <UniqueMap<K, V> as Adapter<BTreeMap<K, V>>>::deserialize(deserializer)
    }

    pub fn deserialize_opt<'de, D, K, V>(
        deserializer: D,
    ) -> Result<Option<BTreeMap<K, V>>, D::Error>
    where
        D: Deserializer<'de>,
        K: DeserializeOwned + Ord,
        V: DeserializeOwned,
    {
        deserialize(deserializer).map(Some)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[allow(dead_code)]
    #[derive(Debug, Deserialize)]
    struct StrictValueHolder {
        #[serde(with = "strict_value")]
        value: Value,
    }

    #[allow(dead_code)]
    #[derive(Debug, Deserialize)]
    struct StrictValueMapHolder {
        #[serde(with = "strict_value_map")]
        map: BTreeMap<String, Value>,
    }

    #[allow(dead_code)]
    #[derive(Debug, Deserialize)]
    struct OptionalStrictMapHolder {
        #[serde(default, deserialize_with = "strict_map::deserialize_opt")]
        map: Option<BTreeMap<String, String>>,
    }

    #[allow(dead_code)]
    #[derive(Debug, Deserialize)]
    struct RequiredStrictMapHolder {
        #[serde(deserialize_with = "strict_map::deserialize")]
        map: BTreeMap<String, String>,
    }

    #[derive(Debug, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
    struct DeserializeOnlyKey(String);

    #[derive(Debug, Deserialize)]
    struct DeserializeOnlyValue {}

    #[allow(dead_code)]
    #[derive(Debug, Deserialize)]
    struct DeserializeOnlyMapHolder {
        #[serde(default, deserialize_with = "strict_map::deserialize_opt")]
        map: Option<BTreeMap<DeserializeOnlyKey, DeserializeOnlyValue>>,
    }

    #[allow(dead_code)]
    #[derive(Debug, Deserialize)]
    struct RequiredDeserializeOnlyMapHolder {
        #[serde(deserialize_with = "strict_map::deserialize")]
        map: BTreeMap<DeserializeOnlyKey, DeserializeOnlyValue>,
    }

    #[test]
    fn strict_json_rejects_nested_duplicates() {
        assert!(
            serde_json::from_str::<StrictJson>(r#"{"a":{"b":1,"b":2}}"#)
                .is_err()
        );
        assert!(serde_json::from_str::<StrictJson>(r#"{"a":{"b":1}}"#).is_ok());
    }

    #[test]
    fn strict_value_map_requires_an_object() {
        let error =
            serde_json::from_str::<StrictValueMapHolder>(r#"{"map":[]}"#)
                .unwrap_err()
                .to_string();
        assert!(error.contains("expected an object"), "{error}");
    }

    #[test]
    fn strict_value_rejects_nested_duplicates() {
        assert!(
            serde_json::from_str::<StrictValueHolder>(
                r#"{"value":{"a":{"b":1,"b":2}}}"#
            )
            .is_err()
        );
    }

    #[test]
    fn strict_map_reports_exact_duplicate_and_non_object() {
        let error = serde_json::from_str::<RequiredStrictMapHolder>(
            r#"{"map":{"a":"1","a":"2"}}"#,
        )
        .unwrap_err()
        .to_string();
        assert!(
            error.contains("invalid entry: found duplicate key"),
            "{error}"
        );

        let error =
            serde_json::from_str::<RequiredStrictMapHolder>(r#"{"map":[]}"#)
                .unwrap_err()
                .to_string();
        assert!(error.contains("expected a map"), "{error}");
    }

    #[test]
    fn strict_map_accepts_deserialize_only_types() {
        let value: DeserializeOnlyMapHolder =
            serde_json::from_str(r#"{"map":{"a":{}}}"#).unwrap();
        let map = value.map.unwrap();
        assert_eq!(map.len(), 1);
        assert_eq!(map.keys().next().unwrap().0, "a");

        let value: RequiredDeserializeOnlyMapHolder =
            serde_json::from_str(r#"{"map":{"b":{}}}"#).unwrap();
        assert_eq!(value.map.len(), 1);
        assert_eq!(value.map.keys().next().unwrap().0, "b");
    }

    #[test]
    fn strict_map_deserialize_opt_rejects_null() {
        let error =
            serde_json::from_str::<OptionalStrictMapHolder>(r#"{"map":null}"#)
                .unwrap_err()
                .to_string();
        assert!(error.contains("invalid type: null"), "{error}");
    }
}
