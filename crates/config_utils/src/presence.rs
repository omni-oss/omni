/// Whether a layered field was omitted or explicitly declared.
///
/// `Absent` is an omitted field. `Value(T)` is a declaration, including
/// `Value(None)` for a nullable field that was explicitly set to `null`.
///
/// Derives follow `T`: `Copy`, `PartialOrd`/`Ord`, `Eq` and `Hash` are only
/// available when `T` is. No enclosing type in R10 needs `Hash`; `RetryLayer`
/// contains an `f64` and therefore is not `Eq`/`Hash`, which the derives respect.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Presence<T> {
    #[default]
    Absent,
    Value(T),
}

impl<T> Presence<T> {
    #[inline(always)]
    pub fn is_absent(&self) -> bool {
        matches!(self, Self::Absent)
    }

    #[inline(always)]
    pub fn is_present(&self) -> bool {
        matches!(self, Self::Value(_))
    }

    #[inline(always)]
    pub fn as_value(&self) -> Option<&T> {
        match self {
            Self::Absent => None,
            Self::Value(value) => Some(value),
        }
    }

    #[inline(always)]
    pub fn as_value_mut(&mut self) -> Option<&mut T> {
        match self {
            Self::Absent => None,
            Self::Value(value) => Some(value),
        }
    }

    #[inline(always)]
    pub fn into_value(self) -> Option<T> {
        match self {
            Self::Absent => None,
            Self::Value(value) => Some(value),
        }
    }

    #[inline(always)]
    pub fn unwrap_or(self, default: T) -> T {
        match self {
            Self::Absent => default,
            Self::Value(value) => value,
        }
    }
}

impl<T> Presence<Option<T>> {
    /// `Absent -> None`, `Value(None) -> Some(None)`,
    /// `Value(Some(value)) -> Some(Some(value))`.
    #[inline(always)]
    pub fn into_option(self) -> Option<Option<T>> {
        match self {
            Self::Absent => None,
            Self::Value(value) => Some(value),
        }
    }

    /// Whether this field declared a non-null value.
    #[inline(always)]
    pub fn declares_some(&self) -> bool {
        matches!(self, Self::Value(Some(_)))
    }
}

#[cfg(feature = "serde")]
impl<T> serde::Serialize for Presence<T>
where
    T: serde::Serialize,
{
    /// `Value` serializes normally. `Absent` returns an error: callers must use
    /// `skip_serializing_if = "Presence::is_absent"` at the field, so a missing
    /// skip fails loudly instead of silently emitting a `null` clear.
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        match self {
            Self::Absent => Err(serde::ser::Error::custom(
                "an absent presence must be skipped, not serialized",
            )),
            Self::Value(value) => value.serialize(serializer),
        }
    }
}

#[cfg(feature = "serde")]
impl<'de, T> serde::Deserialize<'de> for Presence<T>
where
    T: serde::Deserialize<'de>,
{
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        T::deserialize(deserializer).map(Self::Value)
    }
}

#[cfg(feature = "schemars")]
impl<T> schemars::JsonSchema for Presence<T>
where
    T: schemars::JsonSchema,
{
    fn schema_name() -> std::borrow::Cow<'static, str> {
        T::schema_name()
    }

    fn schema_id() -> std::borrow::Cow<'static, str> {
        T::schema_id()
    }

    fn json_schema(
        generator: &mut schemars::SchemaGenerator,
    ) -> schemars::Schema {
        T::json_schema(generator)
    }

    fn inline_schema() -> bool {
        T::inline_schema()
    }
}

/// Merge strategies for [`Presence`] fields.
use crate::merge::Merge;

/// An absent incoming field changes nothing. A present value merges into an
/// existing value with `T::merge` (which may replace recursively).
pub fn merge_present<T: Merge>(left: &mut Presence<T>, right: Presence<T>) {
    match right {
        Presence::Absent => {}
        Presence::Value(right) => match left {
            Presence::Absent => *left = Presence::Value(right),
            Presence::Value(left) => left.merge(right),
        },
    }
}

/// An absent field changes nothing; `Value(None)` clears; `Value(Some(v))`
/// merges into an existing value with `T::merge`.
pub fn merge_nullable<T: Merge>(
    left: &mut Presence<Option<T>>,
    right: Presence<Option<T>>,
) {
    match right {
        Presence::Absent => {}
        Presence::Value(None) => *left = Presence::Value(None),
        Presence::Value(Some(right)) => match left {
            Presence::Value(Some(left)) => left.merge(right),
            _ => *left = Presence::Value(Some(right)),
        },
    }
}

/// An absent incoming field changes nothing; any present value replaces the
/// existing declaration.
pub fn replace_present<T>(left: &mut Presence<T>, right: Presence<T>) {
    if let Presence::Value(right) = right {
        *left = Presence::Value(right);
    }
}

/// An absent incoming field changes nothing; `Value(None)` clears and a
/// present value replaces the existing declaration.
pub fn replace_nullable<T>(
    left: &mut Presence<Option<T>>,
    right: Presence<Option<T>>,
) {
    if let Presence::Value(right) = right {
        *left = Presence::Value(right);
    }
}

/// Alias for [`replace_present`], for declarations whose whole value is
/// replaced rather than merged.
pub fn replace_declaration<T>(left: &mut Presence<T>, right: Presence<T>) {
    replace_present(left, right);
}

#[cfg(all(test, feature = "serde", feature = "schemars"))]
mod tests {
    use super::*;
    use schemars::JsonSchema;

    fn json<T: serde::de::DeserializeOwned + serde::Serialize>(
        value: &str,
    ) -> serde_json::Value {
        let value: T = serde_json::from_str(value).unwrap();
        serde_json::to_value(value).unwrap()
    }

    #[test]
    fn missing_value_and_null_are_distinct() {
        let err = serde_json::from_str::<Presence<String>>("null").unwrap_err();
        assert!(err.to_string().contains("null"), "{err}");

        let value: Presence<String> = serde_json::from_str("\"x\"").unwrap();
        assert_eq!(value, Presence::Value("x".to_owned()));

        assert_eq!(Presence::<String>::default(), Presence::Absent);
    }

    #[test]
    fn nullable_presence_distinguishes_missing_null_and_value() {
        let absent: Presence<Option<String>> =
            serde_json::from_str("null").unwrap();
        assert_eq!(absent, Presence::Value(None));

        let value: Presence<Option<String>> =
            serde_json::from_str("\"x\"").unwrap();
        assert_eq!(value, Presence::Value(Some("x".to_owned())));
    }

    #[test]
    fn serialization_skips_absent_and_emits_null_for_none() {
        #[derive(serde::Serialize)]
        struct Holder {
            #[serde(skip_serializing_if = "Presence::is_absent")]
            field: Presence<Option<String>>,
        }

        assert_eq!(
            serde_json::to_string(&Holder {
                field: Presence::Absent
            })
            .unwrap(),
            "{}"
        );
        assert_eq!(
            serde_json::to_string(&Holder {
                field: Presence::Value(None)
            })
            .unwrap(),
            r#"{"field":null}"#
        );
        assert_eq!(
            serde_json::to_string(&Holder {
                field: Presence::Value(Some("x".to_owned()))
            })
            .unwrap(),
            r#"{"field":"x"}"#
        );
    }

    #[test]
    fn serializing_an_unskipped_absent_value_fails_loudly() {
        let error = serde_json::to_string(&Presence::<String>::Absent)
            .unwrap_err()
            .to_string();
        assert!(error.contains("absent presence"), "{error}");
    }

    #[test]
    fn schema_forwarding_does_not_create_an_extra_definition() {
        #[derive(JsonSchema)]
        #[allow(dead_code)]
        struct Holder {
            #[schemars(required)]
            field: Presence<String>,
        }

        let schema =
            serde_json::to_value(schemars::schema_for!(Holder)).unwrap();
        assert_eq!(
            schema["properties"]["field"],
            serde_json::json!({"type": "string"})
        );
        assert!(
            schema.get("$defs").is_none()
                || !schema["$defs"]
                    .as_object()
                    .unwrap()
                    .keys()
                    .any(|name| name.starts_with("Presence")),
            "{schema}"
        );
    }

    #[test]
    fn into_value_and_into_option() {
        assert_eq!(Presence::<String>::Absent.into_value(), None);
        assert_eq!(
            Presence::Value("x".to_owned()).into_value(),
            Some("x".to_owned())
        );

        assert_eq!(Presence::<Option<String>>::Absent.into_option(), None);
        assert_eq!(
            Presence::<Option<String>>::Value(None).into_option(),
            Some(None)
        );
        assert_eq!(
            Presence::<Option<String>>::Value(Some("x".to_owned()))
                .into_option(),
            Some(Some("x".to_owned()))
        );
        assert!(
            Presence::<Option<String>>::Value(Some("x".to_owned()))
                .declares_some()
        );
        assert!(!Presence::<Option<String>>::Value(None).declares_some());
    }

    #[test]
    fn merge_helpers_follow_presence() {
        let mut value = Presence::Value(1);
        replace_present(&mut value, Presence::Absent);
        assert_eq!(value, Presence::Value(1));
        replace_present(&mut value, Presence::Value(2));
        assert_eq!(value, Presence::Value(2));

        let mut nullable = Presence::Value(Some(1));
        replace_nullable(&mut nullable, Presence::Absent);
        assert_eq!(nullable, Presence::Value(Some(1)));
        replace_nullable(&mut nullable, Presence::Value(None));
        assert_eq!(nullable, Presence::Value(None));
        replace_nullable(&mut nullable, Presence::Value(Some(3)));
        assert_eq!(nullable, Presence::Value(Some(3)));

        assert_eq!(
            json::<Presence<Option<String>>>("null"),
            serde_json::Value::Null
        );
    }
}
