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

/// Deserializes a `BTreeMap` and rejects duplicate keys.
pub mod strict_map {
    use std::collections::{BTreeMap, BTreeSet};
    use std::fmt;
    use std::marker::PhantomData;

    use serde::de::{MapAccess, Visitor};
    use serde::{Deserialize, Deserializer};
    use serde_validate::StaticValidator;

    pub fn deserialize_opt<'de, D, K, V>(
        d: D,
    ) -> Result<Option<BTreeMap<K, V>>, D::Error>
    where
        D: Deserializer<'de>,
        K: Deserialize<'de> + Ord + fmt::Display,
        V: Deserialize<'de>,
    {
        deserialize(d).map(Some)
    }

    pub fn deserialize<'de, D, K, V>(d: D) -> Result<BTreeMap<K, V>, D::Error>
    where
        D: Deserializer<'de>,
        K: Deserialize<'de> + Ord + fmt::Display,
        V: Deserialize<'de>,
    {
        let entries = serde_validate::validate_static::<
            UniqueEntries<K>,
            Entries<K, V>,
            _,
        >(d)?;
        Ok(entries.0.into_iter().collect())
    }

    struct Entries<K, V>(Vec<(K, V)>);

    impl<'de, K, V> Deserialize<'de> for Entries<K, V>
    where
        K: Deserialize<'de>,
        V: Deserialize<'de>,
    {
        fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
            d.deserialize_map(EntriesVisitor(PhantomData))
        }
    }

    struct EntriesVisitor<K, V>(PhantomData<(K, V)>);

    impl<'de, K, V> Visitor<'de> for EntriesVisitor<K, V>
    where
        K: Deserialize<'de>,
        V: Deserialize<'de>,
    {
        type Value = Entries<K, V>;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a map")
        }

        fn visit_map<A: MapAccess<'de>>(
            self,
            mut map: A,
        ) -> Result<Self::Value, A::Error> {
            let mut out = Vec::new();
            while let Some(key) = map.next_key::<K>()? {
                out.push((key, map.next_value::<V>()?));
            }
            Ok(Entries(out))
        }
    }

    struct UniqueEntries<K>(PhantomData<K>);

    impl<K: Ord + fmt::Display, V> StaticValidator<Entries<K, V>>
        for UniqueEntries<K>
    {
        fn validate_static(value: &Entries<K, V>) -> Result<(), String> {
            let mut seen = BTreeSet::new();
            for (key, _) in &value.0 {
                if !seen.insert(key) {
                    return Err(format!("duplicate key `{key}`"));
                }
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_duplicate_keys_are_rejected() {
        let result: Result<StrictJson, _> =
            serde_json::from_str(r#"{"a":{"b":1,"b":2}}"#);
        assert!(result.is_err());
        let result: Result<StrictJson, _> =
            serde_json::from_str(r#"[{"a":1,"a":2}]"#);
        assert!(result.is_err());
    }

    #[test]
    fn unique_nested_keys_round_trip() {
        let value: StrictJson =
            serde_json::from_str(r#"{"a":{"b":[1,{"c":null}]}}"#).unwrap();
        assert_eq!(
            serde_json::to_string(&value).unwrap(),
            r#"{"a":{"b":[1,{"c":null}]}}"#
        );
    }
}
