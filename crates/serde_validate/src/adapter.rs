use std::fmt;
use std::marker::PhantomData;

use serde::de::Visitor;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// The low-level stage: deserialize a value, optionally checking raw input.
///
/// Most callers implement [`crate::Validate`] instead; the blanket impl in this
/// module makes every `Validate<T>` an `Adapter<T>`.
pub trait Adapter<T> {
    fn serialize<S>(value: &T, serializer: S) -> Result<S::Ok, S::Error>
    where
        T: Serialize,
        S: Serializer,
    {
        value.serialize(serializer)
    }

    fn deserialize<'de, D>(deserializer: D) -> Result<T, D::Error>
    where
        D: Deserializer<'de>;
}

impl<T, V> Adapter<T> for V
where
    V: crate::Validate<T>,
    T: for<'de> Deserialize<'de>,
{
    fn deserialize<'de, D>(deserializer: D) -> Result<T, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = T::deserialize(deserializer)?;
        V::validate(&value).map_err(serde::de::Error::custom)?;
        Ok(value)
    }
}

/// `Adapter` for an optional target.
///
/// `None` skips the inner adapter; `Some` delegates to it. Serialization also
/// delegates, so a custom adapter's serialization is not bypassed.
pub struct OptionAdapter<A>(PhantomData<A>);

impl<T: Serialize, A: Adapter<T>> Adapter<Option<T>> for OptionAdapter<A> {
    fn serialize<S>(value: &Option<T>, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        struct AdaptedValue<'a, A, T>(&'a T, PhantomData<A>);

        impl<T: Serialize, A: Adapter<T>> Serialize for AdaptedValue<'_, A, T> {
            fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
            where
                S: Serializer,
            {
                A::serialize(self.0, serializer)
            }
        }

        match value {
            Some(value) => serializer
                .serialize_some(&AdaptedValue::<A, T>(value, PhantomData)),
            None => serializer.serialize_none(),
        }
    }

    fn deserialize<'de, D>(deserializer: D) -> Result<Option<T>, D::Error>
    where
        D: Deserializer<'de>,
    {
        struct OptionVisitor<A, T>(PhantomData<(A, T)>);

        impl<'de, T, A: Adapter<T>> Visitor<'de> for OptionVisitor<A, T> {
            type Value = Option<T>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("option")
            }

            fn visit_none<E>(self) -> Result<Self::Value, E> {
                Ok(None)
            }

            fn visit_unit<E>(self) -> Result<Self::Value, E> {
                Ok(None)
            }

            fn visit_some<D>(
                self,
                deserializer: D,
            ) -> Result<Self::Value, D::Error>
            where
                D: Deserializer<'de>,
            {
                A::deserialize(deserializer).map(Some)
            }
        }

        deserializer.deserialize_option(OptionVisitor::<A, T>(PhantomData))
    }
}
