use std::marker::PhantomData;

use strum::{EnumDiscriminants, EnumIs, IntoDiscriminant as _};

use crate::{
    AsInner, AsInnerMut, IntoInner, MergeDecision, ToInner, merge::Merge,
};

/// Customizes how a list's positional `merge` combines elements.
pub trait ListConfigProfile<T> {
    /// Default policy: replace the paired lower element. Profiles with
    /// mergeable elements override this.
    fn merge_item(_base: &mut T, incoming: T) -> MergeDecision<T> {
        MergeDecision::Replace(incoming)
    }

    /// Whether `merge_item` can return `Remove`. Default profiles cannot, so
    /// positional merges stay in place.
    fn removes_items() -> bool {
        false
    }

    #[cfg(feature = "schemars")]
    fn schema_name() -> Option<std::borrow::Cow<'static, str>> {
        None
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DefaultListConfigProfile;

impl<T: Merge> ListConfigProfile<T> for DefaultListConfigProfile {
    fn merge_item(base: &mut T, incoming: T) -> MergeDecision<T> {
        base.merge(incoming);
        MergeDecision::Keep
    }
}

/// A replace-only list profile for finalized values whose element does not
/// implement [`Merge`]. A positional `merge` replaces the paired element.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EagerListConfigProfile;

impl<T> ListConfigProfile<T> for EagerListConfigProfile {
    fn merge_item(_base: &mut T, incoming: T) -> MergeDecision<T> {
        MergeDecision::Replace(incoming)
    }
}

#[derive(
    Debug, Clone, Hash, PartialEq, Eq, PartialOrd, Ord, EnumDiscriminants,
)]
#[strum_discriminants(name(ListConfigKind), vis(pub), derive(EnumIs))]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[cfg_attr(feature = "serde", serde(untagged))]
enum ListConfigRepr<T> {
    Value(Vec<T>),
    Merge { merge: Vec<T> },
    Append { append: Vec<T> },
    Prepend { prepend: Vec<T> },
    Replace { replace: Vec<T> },
}

/// A list configuration that keeps its `value` / `merge` / `append` /
/// `prepend` / `replace` operators and delegates merge policy to `P`.
#[derive(Debug, Clone, Hash, PartialEq, Eq, PartialOrd, Ord)]
pub struct ListConfig<T, P = DefaultListConfigProfile>
where
    P: ListConfigProfile<T>,
{
    repr: ListConfigRepr<T>,
    _profile: PhantomData<P>,
}

#[cfg(feature = "serde")]
impl<'a, T, P> serde::Deserialize<'a> for ListConfig<T, P>
where
    T: for<'de> serde::Deserialize<'de>,
    P: ListConfigProfile<T>,
{
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'a>,
    {
        serde_untagged::UntaggedEnumVisitor::new()
            .seq(|s| {
                s.deserialize()
                    .map(|value| ListConfig::value_with_profile(value))
            })
            .map(|m| {
                let value: serde_json::Value = m.deserialize()?;

                if value.is_object() && value["merge"].is_array() {
                    crate::envelope::ensure_sole_operator(&value, "merge")
                        .map_err(serde::de::Error::custom)?;
                    Ok(ListConfig::merge_with_profile(
                        serde_path_to_error::deserialize(
                            value["merge"].clone(),
                        )
                        .map_err(serde::de::Error::custom)?,
                    ))
                } else if value.is_object() && value["replace"].is_array() {
                    crate::envelope::ensure_sole_operator(&value, "replace")
                        .map_err(serde::de::Error::custom)?;
                    Ok(ListConfig::replace_with_profile(
                        serde_path_to_error::deserialize(
                            value["replace"].clone(),
                        )
                        .map_err(serde::de::Error::custom)?,
                    ))
                } else if value.is_object() && value["append"].is_array() {
                    crate::envelope::ensure_sole_operator(&value, "append")
                        .map_err(serde::de::Error::custom)?;
                    Ok(ListConfig::append_with_profile(
                        serde_path_to_error::deserialize(
                            value["append"].clone(),
                        )
                        .map_err(serde::de::Error::custom)?,
                    ))
                } else if value.is_object() && value["prepend"].is_array() {
                    crate::envelope::ensure_sole_operator(&value, "prepend")
                        .map_err(serde::de::Error::custom)?;
                    Ok(ListConfig::prepend_with_profile(
                        serde_path_to_error::deserialize(
                            value["prepend"].clone(),
                        )
                        .map_err(serde::de::Error::custom)?,
                    ))
                } else {
                    Ok(ListConfig::value_with_profile(
                        serde_path_to_error::deserialize(value)
                            .map_err(serde::de::Error::custom)?,
                    ))
                }
            })
            .deserialize(deserializer)
    }
}

#[cfg(feature = "serde")]
impl<T, P> serde::Serialize for ListConfig<T, P>
where
    T: serde::Serialize,
    P: ListConfigProfile<T>,
{
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        self.repr.serialize(serializer)
    }
}

#[cfg(feature = "schemars")]
impl<T, P> schemars::JsonSchema for ListConfig<T, P>
where
    T: schemars::JsonSchema,
    P: ListConfigProfile<T>,
{
    fn schema_name() -> std::borrow::Cow<'static, str> {
        P::schema_name().unwrap_or_else(|| {
            format!(
                "ListConfigOf{}",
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
            std::any::type_name::<P>()
        )
        .into()
    }

    fn json_schema(
        generator: &mut schemars::SchemaGenerator,
    ) -> schemars::Schema {
        <ListConfigRepr<T> as schemars::JsonSchema>::json_schema(generator)
    }
}

impl<T: Merge> Default for ListConfig<T, DefaultListConfigProfile> {
    fn default() -> Self {
        Self::value_with_profile(Vec::new())
    }
}

impl<T> Default for ListConfig<T, EagerListConfigProfile> {
    fn default() -> Self {
        Self::value_with_profile(Vec::new())
    }
}

impl<T, P: ListConfigProfile<T>> ListConfig<T, P> {
    pub fn value_with_profile(value: Vec<T>) -> Self {
        Self {
            repr: ListConfigRepr::Value(value),
            _profile: PhantomData,
        }
    }
    pub fn merge_with_profile(merge: Vec<T>) -> Self {
        Self {
            repr: ListConfigRepr::Merge { merge },
            _profile: PhantomData,
        }
    }

    pub fn append_with_profile(append: Vec<T>) -> Self {
        Self {
            repr: ListConfigRepr::Append { append },
            _profile: PhantomData,
        }
    }

    pub fn prepend_with_profile(prepend: Vec<T>) -> Self {
        Self {
            repr: ListConfigRepr::Prepend { prepend },
            _profile: PhantomData,
        }
    }

    pub fn replace_with_profile(replace: Vec<T>) -> Self {
        Self {
            repr: ListConfigRepr::Replace { replace },
            _profile: PhantomData,
        }
    }
}

impl<T: Merge> ListConfig<T, DefaultListConfigProfile> {
    #[inline(always)]
    pub fn value(value: Vec<T>) -> Self {
        Self::value_with_profile(value)
    }

    #[inline(always)]
    pub fn merge(merge: Vec<T>) -> Self {
        Self::merge_with_profile(merge)
    }

    #[inline(always)]
    pub fn append(append: Vec<T>) -> Self {
        Self::append_with_profile(append)
    }

    #[inline(always)]
    pub fn prepend(prepend: Vec<T>) -> Self {
        Self::prepend_with_profile(prepend)
    }

    #[inline(always)]
    pub fn replace(replace: Vec<T>) -> Self {
        Self::replace_with_profile(replace)
    }
}

impl<T> ListConfig<T, EagerListConfigProfile> {
    #[inline(always)]
    pub fn eager_value(value: Vec<T>) -> Self {
        Self::value_with_profile(value)
    }

    #[inline(always)]
    pub fn eager_merge(merge: Vec<T>) -> Self {
        Self::merge_with_profile(merge)
    }

    #[inline(always)]
    pub fn eager_append(append: Vec<T>) -> Self {
        Self::append_with_profile(append)
    }

    #[inline(always)]
    pub fn eager_prepend(prepend: Vec<T>) -> Self {
        Self::prepend_with_profile(prepend)
    }

    #[inline(always)]
    pub fn eager_replace(replace: Vec<T>) -> Self {
        Self::replace_with_profile(replace)
    }
}

impl<T, P: ListConfigProfile<T>> ListConfig<T, P> {
    pub fn as_vec(&self) -> &Vec<T> {
        match &self.repr {
            ListConfigRepr::Value(items) => items,
            ListConfigRepr::Merge { merge } => merge,
            ListConfigRepr::Replace { replace } => replace,
            ListConfigRepr::Append { append } => append,
            ListConfigRepr::Prepend { prepend } => prepend,
        }
    }

    pub fn as_vec_mut(&mut self) -> &mut Vec<T> {
        match &mut self.repr {
            ListConfigRepr::Value(items) => items,
            ListConfigRepr::Merge { merge } => merge,
            ListConfigRepr::Replace { replace } => replace,
            ListConfigRepr::Append { append } => append,
            ListConfigRepr::Prepend { prepend } => prepend,
        }
    }

    pub fn into_vec(self) -> Vec<T> {
        match self.repr {
            ListConfigRepr::Value(items) => items,
            ListConfigRepr::Merge { merge } => merge,
            ListConfigRepr::Replace { replace } => replace,
            ListConfigRepr::Append { append } => append,
            ListConfigRepr::Prepend { prepend } => prepend,
        }
    }

    pub fn to_vec(&self) -> Vec<T>
    where
        T: Clone,
    {
        self.as_vec().clone()
    }

    pub fn kind(&self) -> ListConfigKind {
        self.repr.discriminant()
    }

    pub fn is_value(&self) -> bool {
        self.kind().is_value()
    }

    pub fn is_merge(&self) -> bool {
        self.kind().is_merge()
    }

    pub fn is_append(&self) -> bool {
        self.kind().is_append()
    }

    pub fn is_prepend(&self) -> bool {
        self.kind().is_prepend()
    }

    pub fn is_replace(&self) -> bool {
        self.kind().is_replace()
    }
}

impl<TInner, TWrapper: ToInner<Inner = TInner>, P: ListConfigProfile<TWrapper>>
    ListConfig<TWrapper, P>
{
    pub fn to_vec_inner(&self) -> Vec<TInner> {
        self.as_vec()
            .iter()
            .map(|wrapper| wrapper.to_inner())
            .collect()
    }
}

impl<
    TInner,
    TWrapper: IntoInner<Inner = TInner>,
    P: ListConfigProfile<TWrapper>,
> ListConfig<TWrapper, P>
{
    pub fn into_vec_inner(self) -> Vec<TInner> {
        self.into_vec()
            .into_iter()
            .map(|wrapper| wrapper.into_inner())
            .collect()
    }
}

impl<TInner, TWrapper: AsInner<Inner = TInner>, P: ListConfigProfile<TWrapper>>
    ListConfig<TWrapper, P>
{
    pub fn to_vec_as_inner(&self) -> Vec<&TInner> {
        self.as_vec()
            .iter()
            .map(|wrapper| wrapper.as_inner())
            .collect()
    }
}

impl<
    TInner,
    TWrapper: AsInnerMut<Inner = TInner>,
    P: ListConfigProfile<TWrapper>,
> ListConfig<TWrapper, P>
{
    pub fn to_vec_as_inner_mut(&mut self) -> Vec<&mut TInner> {
        self.as_vec_mut()
            .iter_mut()
            .map(|wrapper| wrapper.as_inner_mut())
            .collect()
    }
}

impl<TInner, TWrapper: ToInner<Inner = TInner>, P: ListConfigProfile<TWrapper>>
    ListConfig<TWrapper, P>
{
    pub fn to_vec_to_inner(&self) -> Vec<TInner> {
        self.as_vec()
            .iter()
            .map(|wrapper| wrapper.to_inner())
            .collect()
    }
}

impl<T, P: ListConfigProfile<T>> Merge for ListConfig<T, P> {
    fn merge(&mut self, other: Self) {
        match other.repr {
            ListConfigRepr::Value(items) => {
                self.repr = ListConfigRepr::Value(items);
            }
            ListConfigRepr::Replace { replace } => {
                self.repr = ListConfigRepr::Replace { replace };
            }
            ListConfigRepr::Merge { merge: other_items } => {
                if P::removes_items() {
                    let base = std::mem::take(self.as_vec_mut());
                    let mut other_items = other_items.into_iter();
                    let mut merged = Vec::new();
                    for mut item in base {
                        match other_items.next() {
                            Some(incoming) => {
                                match P::merge_item(&mut item, incoming) {
                                    MergeDecision::Keep => merged.push(item),
                                    MergeDecision::Replace(value) => {
                                        merged.push(value)
                                    }
                                    MergeDecision::Remove => {}
                                }
                            }
                            None => merged.push(item),
                        }
                    }
                    self.repr = ListConfigRepr::Merge { merge: merged };
                } else {
                    let mut other_items = other_items.into_iter();
                    for item in self.as_vec_mut() {
                        let Some(incoming) = other_items.next() else {
                            break;
                        };
                        if let MergeDecision::Replace(value) =
                            P::merge_item(item, incoming)
                        {
                            *item = value;
                        }
                    }
                    self.repr = ListConfigRepr::Merge {
                        merge: std::mem::take(self.as_vec_mut()),
                    };
                }
            }
            ListConfigRepr::Append { append } => {
                let mut current = std::mem::take(self.as_vec_mut());
                current.extend(append);
                self.repr = ListConfigRepr::Append { append: current };
            }
            ListConfigRepr::Prepend { prepend } => {
                let mut current = prepend;
                current.append(self.as_vec_mut());
                self.repr = ListConfigRepr::Prepend { prepend: current };
            }
        }
    }
}

impl<T, P: ListConfigProfile<T>> IntoIterator for ListConfig<T, P> {
    type Item = T;
    type IntoIter = std::vec::IntoIter<T>;

    fn into_iter(self) -> Self::IntoIter {
        self.into_vec().into_iter()
    }
}

impl<T, P: ListConfigProfile<T>> ListConfig<T, P> {
    pub fn iter(&'_ self) -> std::slice::Iter<'_, T> {
        self.as_vec().iter()
    }

    pub fn iter_mut(&'_ mut self) -> std::slice::IterMut<'_, T> {
        self.as_vec_mut().iter_mut()
    }
}

#[cfg(feature = "validator-garde")]
impl<T, P> garde::Validate for ListConfig<T, P>
where
    T: garde::Validate,
    P: ListConfigProfile<T>,
{
    type Context = T::Context;

    fn validate_into(
        &self,
        ctx: &Self::Context,
        mut parent: &mut dyn FnMut() -> garde::Path,
        report: &mut garde::Report,
    ) {
        for (idx, value) in self.as_vec().iter().enumerate() {
            let mut path = garde::util::nested_path!(parent, idx);
            value.validate_into(ctx, &mut path, report);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Replace;

    fn replace<T>(t: T) -> Replace<T> {
        Replace::new(t)
    }

    macro_rules! vec_replace {
        [$($t:expr),*$(,)?] => {
            vec![$(replace($t)),*]
        };
    }

    #[test]
    fn test_value() {
        let mut a = ListConfig::value(vec_replace![1, 2, 3]);
        let b = ListConfig::value(vec_replace![4, 5, 6]);
        a.merge(b);
        assert!(a.is_value());
        assert_eq!(a.to_vec_inner(), vec![4, 5, 6]);
    }

    #[test]
    fn test_append_and_prepend() {
        let mut a = ListConfig::value(vec_replace![2, 3]);
        a.merge(ListConfig::prepend(vec_replace![1]));
        assert!(a.is_prepend());
        assert_eq!(a.to_vec_inner(), vec![1, 2, 3]);

        let mut a = ListConfig::value(vec_replace![1, 2]);
        a.merge(ListConfig::append(vec_replace![3]));
        assert!(a.is_append());
        assert_eq!(a.to_vec_inner(), vec![1, 2, 3]);
    }

    #[test]
    fn test_merge() {
        let mut a = ListConfig::merge(vec_replace![1, 2, 3]);
        let b = ListConfig::merge(vec_replace![4, 5]);
        a.merge(b);
        assert!(a.is_merge());
        assert_eq!(a.to_vec_inner(), vec![4, 5, 3]);
    }

    #[test]
    fn test_replace() {
        let mut a = ListConfig::replace(vec_replace![1, 2, 3]);
        let b = ListConfig::value(vec_replace![4, 5, 6]);
        a.merge(b);
        assert!(a.is_value());
        assert_eq!(a.to_vec_inner(), vec![4, 5, 6]);
    }

    #[derive(
        Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash,
    )]
    struct RemoveProfile;

    impl ListConfigProfile<Replace<i32>> for RemoveProfile {
        fn merge_item(
            _base: &mut Replace<i32>,
            _incoming: Replace<i32>,
        ) -> MergeDecision<Replace<i32>> {
            MergeDecision::Remove
        }

        fn removes_items() -> bool {
            true
        }
    }

    #[test]
    fn a_custom_profile_can_remove_an_element() {
        let mut a: ListConfig<Replace<i32>, RemoveProfile> =
            ListConfig::merge_with_profile(vec_replace![1, 2, 3]);
        let b: ListConfig<Replace<i32>, RemoveProfile> =
            ListConfig::merge_with_profile(vec_replace![4, 5]);
        a.merge(b);
        assert!(a.is_merge());
        assert_eq!(a.to_vec_inner(), vec![3]);
    }

    #[test]
    fn serde_keeps_envelope_strictness() {
        assert!(
            serde_json::from_str::<ListConfig<Replace<i32>>>(
                r#"{"append": [], "replace": [1]}"#
            )
            .is_err()
        );
    }

    #[test]
    fn eager_profile_defaults_without_merge() {
        #[derive(Debug, Clone, Default, PartialEq, Eq)]
        struct NotMerge(i32);

        let empty: ListConfig<NotMerge, EagerListConfigProfile> =
            ListConfig::default();
        assert!(empty.as_vec().is_empty());

        let mut merged: ListConfig<NotMerge, EagerListConfigProfile> =
            ListConfig::eager_value(vec![NotMerge(1)]);
        merged.merge(ListConfig::eager_merge(vec![NotMerge(2)]));
        assert_eq!(merged.as_vec(), &[NotMerge(2)]);
    }

    #[cfg(feature = "schemars")]
    #[test]
    fn schema_names_use_the_element_name() {
        use schemars::JsonSchema;

        let name = <ListConfig<Replace<String>> as JsonSchema>::schema_name();
        assert!(name.starts_with("ListConfigOf"), "{name}");
        let eager =
            <ListConfig<Replace<String>, EagerListConfigProfile> as JsonSchema>::schema_name();
        assert_eq!(name, eager);
    }
}

#[cfg(all(test, feature = "serde", feature = "schemars"))]
mod serde_schema_tests {
    use super::*;
    use crate::Replace;

    #[test]
    fn list_serde_round_trips_an_append_envelope() {
        let value = ListConfig::<Replace<i32>>::append(vec![Replace::new(1)]);
        let json = serde_json::to_string(&value).unwrap();
        assert_eq!(
            serde_json::from_str::<ListConfig<Replace<i32>>>(&json).unwrap(),
            value
        );
    }

    #[test]
    fn list_schema_keeps_its_name() {
        let schema = serde_json::to_value(schemars::schema_for!(
            ListConfig<Replace<i32>>
        ))
        .unwrap();
        assert!(schema.is_object(), "{schema}");
        assert!(schema.get("$defs").is_some() || schema.get("anyOf").is_some());
    }
}
