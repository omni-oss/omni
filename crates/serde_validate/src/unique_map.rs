//! A `BTreeMap` adapter that rejects duplicate keys.
//!
//! `serde_json` and other formats keep the last duplicate object key by
//! default. This adapter consumes `MapAccess` directly so it can reject a
//! duplicate before the map overwrites the first value.

use std::collections::BTreeMap;
use std::fmt;
use std::marker::PhantomData;

use serde::de::{DeserializeOwned, MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::{Adapter, OptionAdapter};

/// A `BTreeMap` adapter that rejects duplicate keys.
///
/// Keys are owned; this is sufficient for the current plugin maps. Borrowed
/// keys need a separate generic function with a `Deserialize<'de>` bound.
pub struct UniqueMap<K, V>(PhantomData<(K, V)>);

impl<K, V> Adapter<BTreeMap<K, V>> for UniqueMap<K, V>
where
    K: DeserializeOwned + Ord,
    V: DeserializeOwned,
{
    fn deserialize<'de, D>(deserializer: D) -> Result<BTreeMap<K, V>, D::Error>
    where
        D: Deserializer<'de>,
    {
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

            fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
            where
                A: MapAccess<'de>,
            {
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

/// Serialize a map normally; duplicate detection is deserialization-only.
pub fn serialize<S, K, V>(
    value: &BTreeMap<K, V>,
    serializer: S,
) -> Result<S::Ok, S::Error>
where
    S: Serializer,
    K: Serialize,
    V: Serialize,
{
    value.serialize(serializer)
}

/// Deserialize a map, rejecting a duplicate key with
/// `invalid entry: found duplicate key`.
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

/// Compatibility entry point for `deserialize_with` fields that reject `null`.
///
/// `null` fails rather than becoming `None`; use [`option`] for normal
/// optional semantics.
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

/// Normal optional-map semantics: `null` maps to `None`.
pub mod option {
    use super::*;

    pub fn serialize<S, K, V>(
        value: &Option<BTreeMap<K, V>>,
        serializer: S,
    ) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
        K: Ord + Serialize + DeserializeOwned,
        V: Serialize + DeserializeOwned,
    {
        <OptionAdapter<UniqueMap<K, V>> as Adapter<Option<BTreeMap<K, V>>>>::serialize(
            value, serializer,
        )
    }

    pub fn deserialize<'de, D, K, V>(
        deserializer: D,
    ) -> Result<Option<BTreeMap<K, V>>, D::Error>
    where
        D: Deserializer<'de>,
        K: DeserializeOwned + Ord + Serialize,
        V: DeserializeOwned + Serialize,
    {
        <OptionAdapter<UniqueMap<K, V>> as Adapter<Option<BTreeMap<K, V>>>>::deserialize(
            deserializer,
        )
    }
}
