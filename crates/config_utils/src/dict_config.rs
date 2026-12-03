use std::marker::PhantomData;

use maps::Map;
use strum::{EnumDiscriminants, EnumIs, IntoDiscriminant as _};

use crate::{AsInner, AsInnerMut, IntoInner, ToInner, merge::Merge};

/// What a profile wants the collection merge to do with one entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MergeDecision<T> {
    /// Keep the base value as it is. With no base entry this drops the entry.
    Keep,
    /// Replace an existing entry, or insert when there is no base entry.
    Replace(T),
    /// Remove an existing entry; with no base entry this drops the entry.
    Remove,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DuplicateKeyPolicy {
    /// Keep the last occurrence. This is the default and today's non-task behavior.
    LastWins,
    /// Reject before a value is parsed, using `duplicate_key_error`.
    Reject,
}

/// Customizes dictionary merge and deserialization behavior.
pub trait DictConfigProfile<T> {
    /// Default policy: replace an existing entry, otherwise insert the
    /// incoming value. Profiles with mergeable elements override this.
    fn merge_entry(
        _key: &str,
        _base: Option<&mut T>,
        incoming: T,
    ) -> MergeDecision<T> {
        MergeDecision::Replace(incoming)
    }

    /// Normalize the accumulated base before applying an incoming map.
    fn prepare_base(_map: &mut Map<String, T>) {}

    fn decode_key(key: String) -> Result<String, String> {
        Ok(key)
    }

    fn duplicate_key_policy() -> DuplicateKeyPolicy {
        DuplicateKeyPolicy::LastWins
    }

    fn duplicate_key_error(first: &str, key: &str, normalized: &str) -> String {
        format!("keys `{first}` and `{key}` both name `{normalized}`")
    }

    /// `siblings` are already formatted with backticks.
    fn envelope_error(operator: &str, siblings: &[String]) -> String {
        format!(
            "`{operator}` must be the only key of an operator object, found {} beside it",
            siblings.join(", ")
        )
    }

    /// Prefix a value deserialization error. `key` is the raw authored key.
    fn value_error_context(key: &str, error: String) -> String {
        format!("{key}: {error}")
    }

    #[cfg(feature = "schemars")]
    fn schema_fragment() -> &'static str {
        std::any::type_name::<Self>()
    }

    #[cfg(feature = "schemars")]
    fn schema_name() -> Option<std::borrow::Cow<'static, str>> {
        None
    }

    #[cfg(feature = "schemars")]
    fn schema(
        _generator: &mut schemars::SchemaGenerator,
    ) -> Option<schemars::Schema> {
        None
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DefaultDictConfigProfile;

impl<T: Merge> DictConfigProfile<T> for DefaultDictConfigProfile {
    fn merge_entry(
        _key: &str,
        base: Option<&mut T>,
        incoming: T,
    ) -> MergeDecision<T> {
        match base {
            Some(base) => {
                base.merge(incoming);
                MergeDecision::Keep
            }
            None => MergeDecision::Replace(incoming),
        }
    }
}

/// A replace-only dictionary profile for finalized values whose element does
/// not implement [`Merge`]. It is the eager counterpart of
/// [`DefaultDictConfigProfile`]: entries are replaced, never merged.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EagerDictConfigProfile;

impl<T> DictConfigProfile<T> for EagerDictConfigProfile {
    fn merge_entry(
        _key: &str,
        _base: Option<&mut T>,
        incoming: T,
    ) -> MergeDecision<T> {
        MergeDecision::Replace(incoming)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, EnumDiscriminants)]
#[strum_discriminants(name(DictConfigKind), vis(pub), derive(EnumIs))]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[cfg_attr(feature = "serde", serde(untagged))]
enum DictConfigRepr<T> {
    Value(Map<String, T>),
    Merge { merge: Map<String, T> },
    Replace { replace: Map<String, T> },
}

/// A dictionary configuration that keeps its `value` / `merge` / `replace`
/// operators and delegates entry merge policy to `P`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DictConfig<T, P = DefaultDictConfigProfile>
where
    P: DictConfigProfile<T>,
{
    repr: DictConfigRepr<T>,
    _profile: PhantomData<P>,
}

#[cfg(feature = "serde")]
impl<T, P> serde::Serialize for DictConfig<T, P>
where
    T: serde::Serialize,
    P: DictConfigProfile<T>,
{
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        self.repr.serialize(serializer)
    }
}

#[cfg(feature = "serde")]
impl<'de, T, P> serde::Deserialize<'de> for DictConfig<T, P>
where
    T: serde::de::DeserializeOwned,
    P: DictConfigProfile<T>,
{
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        struct DictConfigVisitor<T, P> {
            _marker: PhantomData<(T, P)>,
        }

        impl<'de, T, P> serde::de::Visitor<'de> for DictConfigVisitor<T, P>
        where
            T: serde::de::DeserializeOwned,
            P: DictConfigProfile<T>,
        {
            type Value = DictConfig<T, P>;

            fn expecting(
                &self,
                formatter: &mut std::fmt::Formatter,
            ) -> std::fmt::Result {
                formatter.write_str("a map of configuration values")
            }

            fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
            where
                A: serde::de::MapAccess<'de>,
            {
                let mut entries = Vec::new();
                while let Some(key) = map.next_key::<String>()? {
                    let value = map.next_value::<RawValue>()?;
                    entries.push((key, value));
                }
                parse_dict_config(entries).map_err(serde::de::Error::custom)
            }
        }

        deserializer.deserialize_map(DictConfigVisitor {
            _marker: PhantomData,
        })
    }
}

#[cfg(feature = "schemars")]
impl<T, P> schemars::JsonSchema for DictConfig<T, P>
where
    T: schemars::JsonSchema,
    P: DictConfigProfile<T>,
{
    fn schema_name() -> std::borrow::Cow<'static, str> {
        P::schema_name().unwrap_or_else(|| {
            format!(
                "DictConfigOf{}",
                <T as schemars::JsonSchema>::schema_name()
            )
            .into()
        })
    }

    fn schema_id() -> std::borrow::Cow<'static, str> {
        format!(
            "{}<{},{}>",
            <Self as schemars::JsonSchema>::schema_name(),
            <T as schemars::JsonSchema>::schema_id(),
            P::schema_fragment()
        )
        .into()
    }

    fn json_schema(
        generator: &mut schemars::SchemaGenerator,
    ) -> schemars::Schema {
        P::schema(generator).unwrap_or_else(|| {
            <DictConfigRepr<T> as schemars::JsonSchema>::json_schema(generator)
        })
    }
}

#[cfg(feature = "serde")]
/// A deserialized value that keeps object insertion order.
#[derive(Debug, Clone)]
enum RawValue {
    Null,
    Bool(bool),
    Number(serde_json::Number),
    String(String),
    Array(Vec<RawValue>),
    Object(Vec<(String, RawValue)>),
}

#[cfg(feature = "serde")]
impl RawValue {
    fn into_json(self) -> serde_json::Value {
        match self {
            RawValue::Null => serde_json::Value::Null,
            RawValue::Bool(value) => serde_json::Value::Bool(value),
            RawValue::Number(value) => serde_json::Value::Number(value),
            RawValue::String(value) => serde_json::Value::String(value),
            RawValue::Array(values) => serde_json::Value::Array(
                values.into_iter().map(RawValue::into_json).collect(),
            ),
            RawValue::Object(entries) => serde_json::Value::Object(
                entries
                    .into_iter()
                    .map(|(key, value)| (key, value.into_json()))
                    .collect(),
            ),
        }
    }
}

#[cfg(feature = "serde")]
impl<'de> serde::Deserialize<'de> for RawValue {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        struct RawValueVisitor;

        impl<'de> serde::de::Visitor<'de> for RawValueVisitor {
            type Value = RawValue;

            fn expecting(
                &self,
                formatter: &mut std::fmt::Formatter,
            ) -> std::fmt::Result {
                formatter.write_str("any configuration value")
            }

            fn visit_bool<E>(self, value: bool) -> Result<RawValue, E> {
                Ok(RawValue::Bool(value))
            }

            fn visit_i64<E>(self, value: i64) -> Result<RawValue, E> {
                Ok(RawValue::Number(value.into()))
            }

            fn visit_u64<E>(self, value: u64) -> Result<RawValue, E> {
                Ok(RawValue::Number(value.into()))
            }

            fn visit_f64<E>(self, value: f64) -> Result<RawValue, E> {
                Ok(serde_json::Number::from_f64(value)
                    .map(RawValue::Number)
                    .unwrap_or(RawValue::Null))
            }

            fn visit_str<E>(self, value: &str) -> Result<RawValue, E> {
                Ok(RawValue::String(value.to_owned()))
            }

            fn visit_string<E>(self, value: String) -> Result<RawValue, E> {
                Ok(RawValue::String(value))
            }

            fn visit_unit<E>(self) -> Result<RawValue, E> {
                Ok(RawValue::Null)
            }

            fn visit_none<E>(self) -> Result<RawValue, E> {
                Ok(RawValue::Null)
            }

            fn visit_some<D>(
                self,
                deserializer: D,
            ) -> Result<RawValue, D::Error>
            where
                D: serde::Deserializer<'de>,
            {
                <RawValue as serde::Deserialize>::deserialize(deserializer)
            }

            fn visit_seq<A>(self, mut sequence: A) -> Result<RawValue, A::Error>
            where
                A: serde::de::SeqAccess<'de>,
            {
                let mut values = Vec::new();
                while let Some(value) = sequence.next_element::<RawValue>()? {
                    values.push(value);
                }
                Ok(RawValue::Array(values))
            }

            fn visit_map<A>(self, mut map: A) -> Result<RawValue, A::Error>
            where
                A: serde::de::MapAccess<'de>,
            {
                let mut entries = Vec::new();
                while let Some(key) = map.next_key::<String>()? {
                    let value = map.next_value::<RawValue>()?;
                    entries.push((key, value));
                }
                Ok(RawValue::Object(entries))
            }
        }

        deserializer.deserialize_any(RawValueVisitor)
    }
}

#[cfg(feature = "serde")]
fn last_wins_raw_entries(
    entries: Vec<(String, RawValue)>,
) -> Vec<(String, RawValue)> {
    let mut positions: Map<String, usize> = Map::default();
    let mut kept: Vec<Option<(String, RawValue)>> = Vec::new();
    for (key, value) in entries {
        if let Some(&index) = positions.get(&key) {
            kept[index] = Some((key, value));
        } else {
            positions.insert(key.clone(), kept.len());
            kept.push(Some((key, value)));
        }
    }
    kept.into_iter().flatten().collect()
}

#[cfg(feature = "serde")]
fn parse_dict_config<T, P>(
    mut entries: Vec<(String, RawValue)>,
) -> Result<DictConfig<T, P>, String>
where
    T: serde::de::DeserializeOwned,
    P: DictConfigProfile<T>,
{
    if matches!(P::duplicate_key_policy(), DuplicateKeyPolicy::LastWins) {
        entries = last_wins_raw_entries(entries);
    }
    for operator in ["merge", "replace"] {
        let operator_index = entries.iter().position(|(key, value)| {
            key == operator && matches!(value, RawValue::Object(_))
        });
        let Some(operator_index) = operator_index else {
            continue;
        };
        let siblings = entries
            .iter()
            .enumerate()
            .filter(|(index, _)| *index != operator_index)
            .map(|(_, (key, _))| format!("`{key}`"))
            .collect::<Vec<_>>();
        if !siblings.is_empty() {
            return Err(P::envelope_error(operator, &siblings));
        }
        let (_, RawValue::Object(inner)) = entries.remove(operator_index)
        else {
            unreachable!("the operator value is an object")
        };
        let map = parse_dict_entries::<T, P>(inner)?;
        return Ok(DictConfig {
            repr: if operator == "merge" {
                DictConfigRepr::Merge { merge: map }
            } else {
                DictConfigRepr::Replace { replace: map }
            },
            _profile: PhantomData,
        });
    }

    let map = parse_dict_entries::<T, P>(entries)?;
    Ok(DictConfig {
        repr: DictConfigRepr::Value(map),
        _profile: PhantomData,
    })
}

#[cfg(feature = "serde")]
fn parse_dict_entries<T, P>(
    entries: Vec<(String, RawValue)>,
) -> Result<Map<String, T>, String>
where
    T: serde::de::DeserializeOwned,
    P: DictConfigProfile<T>,
{
    let mut result: Map<String, T> = Map::default();
    match P::duplicate_key_policy() {
        DuplicateKeyPolicy::Reject => {
            let mut seen: Map<String, String> = Map::default();
            for (raw_key, value) in entries {
                let key = P::decode_key(raw_key.clone())?;
                if let Some(first) = seen.get(&key) {
                    return Err(P::duplicate_key_error(first, &raw_key, &key));
                }
                seen.insert(key.clone(), raw_key.clone());
                let value = deserialize_value::<T, P>(&raw_key, value)?;
                result.insert(key, value);
            }
        }
        DuplicateKeyPolicy::LastWins => {
            let mut seen: Map<String, usize> = Map::default();
            let mut kept: Vec<Option<(String, String, RawValue)>> = Vec::new();
            for (raw_key, value) in entries {
                let key = P::decode_key(raw_key.clone())?;
                if let Some(&index) = seen.get(&key) {
                    kept[index] = Some((key, raw_key, value));
                } else {
                    seen.insert(key.clone(), kept.len());
                    kept.push(Some((key, raw_key, value)));
                }
            }
            for (key, raw_key, value) in kept.into_iter().flatten() {
                let value = deserialize_value::<T, P>(&raw_key, value)?;
                result.insert(key, value);
            }
        }
    }
    Ok(result)
}

#[cfg(feature = "serde")]
fn deserialize_value<T, P>(raw_key: &str, value: RawValue) -> Result<T, String>
where
    T: serde::de::DeserializeOwned,
    P: DictConfigProfile<T>,
{
    serde_path_to_error::deserialize(value.into_json())
        .map_err(|error| P::value_error_context(raw_key, error.to_string()))
}

impl<T: Merge> Default for DictConfig<T, DefaultDictConfigProfile> {
    #[inline(always)]
    fn default() -> Self {
        Self::value_with_profile(maps::map![])
    }
}

impl<T> Default for DictConfig<T, EagerDictConfigProfile> {
    #[inline(always)]
    fn default() -> Self {
        Self::value_with_profile(maps::map![])
    }
}

impl<T, P: DictConfigProfile<T>> DictConfig<T, P> {
    #[inline(always)]
    pub fn value_with_profile(value: Map<String, T>) -> Self {
        Self {
            repr: DictConfigRepr::Value(value),
            _profile: PhantomData,
        }
    }

    #[inline(always)]
    pub fn merge_with_profile(merge: Map<String, T>) -> Self {
        Self {
            repr: DictConfigRepr::Merge { merge },
            _profile: PhantomData,
        }
    }

    #[inline(always)]
    pub fn replace_with_profile(replace: Map<String, T>) -> Self {
        Self {
            repr: DictConfigRepr::Replace { replace },
            _profile: PhantomData,
        }
    }
}

impl<T: Merge> DictConfig<T, DefaultDictConfigProfile> {
    #[inline(always)]
    pub fn value(value: Map<String, T>) -> Self {
        Self::value_with_profile(value)
    }

    #[inline(always)]
    pub fn merge(merge: Map<String, T>) -> Self {
        Self::merge_with_profile(merge)
    }

    #[inline(always)]
    pub fn replace(replace: Map<String, T>) -> Self {
        Self::replace_with_profile(replace)
    }
}

impl<T> DictConfig<T, EagerDictConfigProfile> {
    #[inline(always)]
    pub fn eager_value(value: Map<String, T>) -> Self {
        Self::value_with_profile(value)
    }

    #[inline(always)]
    pub fn eager_merge(merge: Map<String, T>) -> Self {
        Self::merge_with_profile(merge)
    }

    #[inline(always)]
    pub fn eager_replace(replace: Map<String, T>) -> Self {
        Self::replace_with_profile(replace)
    }
}

impl<T, P: DictConfigProfile<T>> DictConfig<T, P> {
    #[inline(always)]
    pub fn as_map(&self) -> &Map<String, T> {
        match &self.repr {
            DictConfigRepr::Value(items) => items,
            DictConfigRepr::Merge { merge } => merge,
            DictConfigRepr::Replace { replace } => replace,
        }
    }

    #[inline(always)]
    pub fn as_map_mut(&mut self) -> &mut Map<String, T> {
        match &mut self.repr {
            DictConfigRepr::Value(items) => items,
            DictConfigRepr::Merge { merge } => merge,
            DictConfigRepr::Replace { replace } => replace,
        }
    }

    #[inline(always)]
    pub fn into_map(self) -> Map<String, T> {
        match self.repr {
            DictConfigRepr::Value(items) => items,
            DictConfigRepr::Merge { merge } => merge,
            DictConfigRepr::Replace { replace } => replace,
        }
    }

    #[inline(always)]
    pub fn kind(&self) -> DictConfigKind {
        self.repr.discriminant()
    }

    /// Whether the dictionary serializes as an empty configuration.
    ///
    /// This is true for an empty value or `merge` map but never for a
    /// `replace: {}` form, whose operator is meaningful and must be emitted.
    #[inline(always)]
    pub fn is_empty(&self) -> bool {
        match &self.repr {
            DictConfigRepr::Value(items) => items.is_empty(),
            DictConfigRepr::Merge { merge } => merge.is_empty(),
            DictConfigRepr::Replace { .. } => false,
        }
    }

    #[inline(always)]
    pub fn is_value(&self) -> bool {
        self.kind().is_value()
    }

    #[inline(always)]
    pub fn is_merge(&self) -> bool {
        self.kind().is_merge()
    }

    #[inline(always)]
    pub fn is_replace(&self) -> bool {
        self.kind().is_replace()
    }

    #[inline(always)]
    pub fn to_map(&self) -> Map<String, T>
    where
        T: Clone,
    {
        self.as_map().clone()
    }
}

impl<TInner, TWrapper: ToInner<Inner = TInner>, P: DictConfigProfile<TWrapper>>
    DictConfig<TWrapper, P>
{
    pub fn to_map_inner(&self) -> Map<String, TInner> {
        self.as_map()
            .iter()
            .map(|(k, v)| (k.clone(), v.to_inner()))
            .collect()
    }
}

impl<
    TInner,
    TWrapper: IntoInner<Inner = TInner>,
    P: DictConfigProfile<TWrapper>,
> DictConfig<TWrapper, P>
{
    pub fn into_map_inner(self) -> Map<String, TInner> {
        self.into_map()
            .into_iter()
            .map(|(k, v)| (k, v.into_inner()))
            .collect()
    }
}

impl<TInner, TWrapper: AsInner<Inner = TInner>, P: DictConfigProfile<TWrapper>>
    DictConfig<TWrapper, P>
{
    pub fn to_map_as_inner(&self) -> Map<String, &TInner> {
        self.as_map()
            .iter()
            .map(|(k, v)| (k.clone(), v.as_inner()))
            .collect()
    }
}

impl<
    TInner,
    TWrapper: AsInnerMut<Inner = TInner>,
    P: DictConfigProfile<TWrapper>,
> DictConfig<TWrapper, P>
{
    pub fn to_map_as_inner_mut(&mut self) -> Map<String, &mut TInner> {
        self.as_map_mut()
            .iter_mut()
            .map(|(k, v)| (k.clone(), v.as_inner_mut()))
            .collect()
    }
}

impl<TInner, TWrapper: ToInner<Inner = TInner>, P: DictConfigProfile<TWrapper>>
    DictConfig<TWrapper, P>
{
    pub fn to_map_to_inner(&self) -> Map<String, TInner> {
        self.as_map()
            .iter()
            .map(|(k, v)| (k.clone(), v.to_inner()))
            .collect()
    }
}

impl<T, P: DictConfigProfile<T>> Merge for DictConfig<T, P> {
    fn merge(&mut self, other: Self) {
        match other.repr {
            DictConfigRepr::Replace { replace } => {
                let mut resolved = Map::default();
                for (key, incoming) in replace {
                    match P::merge_entry(&key, None, incoming) {
                        MergeDecision::Keep => {}
                        MergeDecision::Replace(value) => {
                            resolved.insert(key, value);
                        }
                        MergeDecision::Remove => {}
                    }
                }
                self.repr = DictConfigRepr::Replace { replace: resolved };
            }
            DictConfigRepr::Value(map) => {
                self.merge_map(map, false);
            }
            DictConfigRepr::Merge { merge } => {
                self.merge_map(merge, true);
            }
        }
    }
}

impl<T, P: DictConfigProfile<T>> DictConfig<T, P> {
    fn merge_map(&mut self, map: Map<String, T>, incoming_is_merge: bool) {
        P::prepare_base(self.as_map_mut());
        for (key, incoming) in map {
            match P::merge_entry(
                &key,
                self.as_map_mut().get_mut(&key),
                incoming,
            ) {
                MergeDecision::Keep => {}
                MergeDecision::Replace(value) => {
                    self.as_map_mut().insert(key, value);
                }
                MergeDecision::Remove => {
                    self.as_map_mut().shift_remove(&key);
                }
            }
        }
        let merged = std::mem::take(self.as_map_mut());
        self.repr = if incoming_is_merge {
            DictConfigRepr::Merge { merge: merged }
        } else {
            DictConfigRepr::Value(merged)
        };
    }
}

impl<T, P: DictConfigProfile<T>> IntoIterator for DictConfig<T, P> {
    type Item = (String, T);
    type IntoIter = maps::map::IntoIter<String, T>;

    fn into_iter(self) -> Self::IntoIter {
        self.into_map().into_iter()
    }
}

impl<T, P: DictConfigProfile<T>> DictConfig<T, P> {
    pub fn iter(&'_ self) -> maps::map::Iter<'_, String, T> {
        self.as_map().iter()
    }

    pub fn values(&'_ self) -> maps::map::Values<'_, String, T> {
        self.as_map().values()
    }

    pub fn keys(&'_ self) -> maps::map::Keys<'_, String, T> {
        self.as_map().keys()
    }

    pub fn iter_mut(&'_ mut self) -> maps::map::IterMut<'_, String, T> {
        self.as_map_mut().iter_mut()
    }

    pub fn values_mut(&'_ mut self) -> maps::map::ValuesMut<'_, String, T> {
        self.as_map_mut().values_mut()
    }
}

#[cfg(feature = "validator-garde")]
impl<T, P> garde::Validate for DictConfig<T, P>
where
    T: garde::Validate,
    P: DictConfigProfile<T>,
{
    type Context = T::Context;

    fn validate_into(
        &self,
        ctx: &Self::Context,
        mut parent: &mut dyn FnMut() -> garde::Path,
        report: &mut garde::Report,
    ) {
        for (key, value) in self.as_map() {
            let mut path = garde::util::nested_path!(parent, key);
            value.validate_into(ctx, &mut path, report);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Replace;

    use super::DictConfig;

    fn replace<T>(t: T) -> Replace<T> {
        Replace::new(t)
    }

    macro_rules! map {
        [$($key:expr => $value:expr),*$(,)?] => {
            maps::map!($($key.to_string() => $value),*)
        };
    }

    macro_rules! map_replace {
        [$($key:expr => $value:expr),*$(,)?] => {
            map![$($key => replace($value)),*]
        };
    }

    #[test]
    fn test_replace() {
        let mut a = DictConfig::value(map_replace![
            "foo" => 3,
            "bar" => 2
        ]);
        let b = DictConfig::replace(map_replace!("foo" => 1));

        a.merge(b);

        assert_eq!(a.to_map_inner(), map!["foo" => 1]);
        assert!(a.is_replace());
    }

    #[test]
    fn test_merge() {
        let mut a = DictConfig::value(map_replace![
            "foo" => 3,
            "bar" => 2
        ]);
        let b = DictConfig::merge(map_replace!("foo" => 1));

        a.merge(b);

        assert_eq!(a.to_map_inner(), map!["foo" => 1, "bar" => 2]);
        assert!(a.is_merge());
    }

    #[test]
    fn test_value() {
        let mut a = DictConfig::value(map_replace![
            "foo" => 3,
            "bar" => 2
        ]);
        let b = DictConfig::value(map_replace!("foo" => 1));

        a.merge(b);

        assert_eq!(a.to_map_inner(), map!["foo" => 1, "bar" => 2]);
        assert!(a.is_value());
    }

    #[test]
    fn test_copy_other_discriminant() {
        let mut a = DictConfig::value(map_replace!["a" => 1]);
        let b = DictConfig::merge(map_replace![]);
        let c = DictConfig::value(map_replace![]);
        let d = DictConfig::replace(map_replace!["a" => 1]);

        a.merge(b);
        assert!(a.is_merge());
        a.merge(c);
        assert!(a.is_value());
        a.merge(d);
        assert!(a.is_replace());
    }

    #[derive(
        Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash,
    )]
    struct RemoveProfile;

    impl DictConfigProfile<Replace<i32>> for RemoveProfile {
        fn merge_entry(
            key: &str,
            base: Option<&mut Replace<i32>>,
            incoming: Replace<i32>,
        ) -> MergeDecision<Replace<i32>> {
            if key == "drop" {
                MergeDecision::Remove
            } else {
                match base {
                    Some(base) => {
                        base.merge(incoming);
                        MergeDecision::Keep
                    }
                    None => MergeDecision::Replace(incoming),
                }
            }
        }
    }

    #[test]
    fn a_custom_profile_can_remove_an_entry() {
        let mut a: DictConfig<Replace<i32>, RemoveProfile> =
            DictConfig::value_with_profile(
                map_replace!["keep" => 1, "drop" => 2],
            );
        let b: DictConfig<Replace<i32>, RemoveProfile> =
            DictConfig::value_with_profile(map_replace!["drop" => 3]);

        a.merge(b);

        assert_eq!(a.to_map_inner(), map!["keep" => 1]);
    }

    #[derive(
        Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash,
    )]
    struct TaskLikeProfile;

    impl DictConfigProfile<Replace<i32>> for TaskLikeProfile {
        fn merge_entry(
            _key: &str,
            base: Option<&mut Replace<i32>>,
            incoming: Replace<i32>,
        ) -> MergeDecision<Replace<i32>> {
            match base {
                Some(base) => {
                    base.merge(incoming);
                    MergeDecision::Keep
                }
                None => MergeDecision::Replace(incoming),
            }
        }

        fn decode_key(key: String) -> Result<String, String> {
            Ok(key.trim_start_matches("task-").to_owned())
        }

        fn duplicate_key_policy() -> DuplicateKeyPolicy {
            DuplicateKeyPolicy::Reject
        }

        fn duplicate_key_error(
            first: &str,
            key: &str,
            normalized: &str,
        ) -> String {
            format!("task keys `{first}` and `{key}` both name `{normalized}`")
        }

        fn envelope_error(operator: &str, siblings: &[String]) -> String {
            format!(
                "`{operator}` is a tasks operator, not a task beside {}",
                siblings.join(", ")
            )
        }

        fn value_error_context(key: &str, error: String) -> String {
            format!("task `{key}`: {error}")
        }
    }

    type TaskLike = DictConfig<Replace<i32>, TaskLikeProfile>;

    #[test]
    fn a_profile_decodes_keys_and_rejects_duplicates() {
        let value: TaskLike =
            serde_json::from_str(r#"{"task-a": 1, "b": 2}"#).unwrap();
        assert_eq!(value.to_map_inner(), map!["a" => 1, "b" => 2]);

        let error =
            serde_json::from_str::<TaskLike>(r#"{"task-a": 1, "a": 2}"#)
                .unwrap_err()
                .to_string();
        assert!(error.contains("task keys"), "{error}");
    }

    #[test]
    fn a_profile_keeps_authored_order_and_custom_envelope_errors() {
        let value: TaskLike =
            serde_json::from_str(r#"{"z": 1, "a": 2}"#).unwrap();
        let keys = value.as_map().keys().cloned().collect::<Vec<_>>();
        assert_eq!(keys, ["z", "a"]);

        let error = serde_json::from_str::<TaskLike>(
            r#"{"merge": {"a": 1}, "hidden": 2}"#,
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("tasks operator"), "{error}");
        assert!(error.contains("`hidden`"), "{error}");
    }

    #[test]
    fn last_wins_collapses_duplicate_operator_keys_before_envelope_checks() {
        let value: DictConfig<Replace<String>> = serde_json::from_str(
            r#"{"replace": "literal", "replace": {"B": "new"}}"#,
        )
        .unwrap();
        assert!(value.is_replace());
        assert_eq!(value.to_map_inner(), map!["B" => "new"]);
    }

    #[test]
    fn non_task_value_errors_keep_the_authored_key() {
        let error = serde_json::from_str::<DictConfig<Replace<String>>>(
            r#"{"FOO": 1}"#,
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("FOO"), "{error}");
    }

    #[test]
    fn non_task_duplicates_last_win() {
        let value: DictConfig<Replace<i32>> =
            serde_json::from_str(r#"{"a": 1, "a": 2}"#).unwrap();
        assert_eq!(value.to_map_inner(), map!["a" => 2]);
    }

    #[test]
    fn a_literal_operator_key_is_a_normal_entry() {
        let value: DictConfig<Replace<String>> =
            serde_json::from_str(r#"{"merge": "x"}"#).unwrap();
        assert!(value.is_value());
        assert_eq!(value.to_map_inner()["merge"], "x".to_string());
    }

    #[test]
    fn default_behavior_is_unchanged() {
        let mut a = DictConfig::<Replace<i32>>::default();
        a.merge(DictConfig::merge(map_replace!["a" => 1]));
        assert!(a.is_merge());
        assert_eq!(a.to_map_inner(), map!["a" => 1]);
    }

    #[cfg(feature = "schemars")]
    #[test]
    fn schema_names_are_deterministic_per_element_and_profile() {
        use schemars::JsonSchema;

        let default_name =
            <DictConfig<Replace<String>> as JsonSchema>::schema_name();
        let eager_name =
            <DictConfig<Replace<String>, EagerDictConfigProfile> as JsonSchema>::schema_name();
        assert!(default_name.starts_with("DictConfigOf"), "{default_name}");
        assert_eq!(default_name, eager_name);
        assert_ne!(
            <DictConfig<Replace<String>> as JsonSchema>::schema_id(),
            <DictConfig<Replace<String>, EagerDictConfigProfile> as JsonSchema>::schema_id()
        );
    }

    #[test]
    fn eager_profile_defaults_without_merge() {
        #[derive(Debug, Clone, Default, PartialEq, Eq)]
        struct NotMerge {
            value: i32,
        }

        let empty: DictConfig<NotMerge, EagerDictConfigProfile> =
            DictConfig::default();
        assert!(empty.is_empty());
        assert!(empty.is_value());

        let mut merged: DictConfig<NotMerge, EagerDictConfigProfile> =
            DictConfig::eager_value(maps::Map::default());
        merged.merge(DictConfig::eager_value(maps::map![
            "a".to_string() => NotMerge { value: 1 }
        ]));
        assert_eq!(merged.as_map()["a"], NotMerge { value: 1 });
    }

    #[test]
    fn is_empty_never_treats_replace_as_empty() {
        let value: DictConfig<Replace<String>> =
            DictConfig::value(maps::Map::default());
        assert!(value.is_empty());
        let replace: DictConfig<Replace<String>> =
            DictConfig::replace(maps::Map::default());
        assert!(!replace.is_empty());
    }
}
