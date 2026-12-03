use std::borrow::Borrow;
use std::collections::BTreeMap;
use std::marker::PhantomData;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_validate::{
    Adapter, Validate, declare_adapter, declare_generic_adapter,
    declare_generic_pipeline, declare_pipeline,
};

struct NonEmpty;

impl<T: Borrow<String>> Validate<T> for NonEmpty {
    fn validate(value: &T) -> Result<(), String> {
        if value.borrow().is_empty() {
            Err("cannot be empty".to_owned())
        } else {
            Ok(())
        }
    }
}

struct NoUnderscore;

impl<T: Borrow<String>> Validate<T> for NoUnderscore {
    fn validate(value: &T) -> Result<(), String> {
        if value.borrow().starts_with('_') {
            Err("must not start with underscore".to_owned())
        } else {
            Ok(())
        }
    }
}

struct FirstError;

impl Validate<String> for FirstError {
    fn validate(_: &String) -> Result<(), String> {
        Err("first".to_owned())
    }
}

struct SecondError;

impl Validate<String> for SecondError {
    fn validate(_: &String) -> Result<(), String> {
        Err("second".to_owned())
    }
}

struct PrefixAdapter;

impl Adapter<String> for PrefixAdapter {
    fn serialize<S>(value: &String, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(&format!("p:{value}"))
    }

    fn deserialize<'de, D>(deserializer: D) -> Result<String, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = String::deserialize(deserializer)?;
        Ok(value.strip_prefix("p:").unwrap_or(&value).to_owned())
    }
}

declare_pipeline!(
    module: validate_name,
    target: String,
    stages: [NonEmpty, NoUnderscore],
);

declare_pipeline!(
    module: short_name,
    target: String,
    stages: [FirstError, SecondError],
);

declare_pipeline!(
    module: compound_name,
    target: String,
    short_circuits: false,
    stages: [FirstError, SecondError],
);

declare_pipeline!(
    module: prefixed_name,
    target: String,
    adapter: PrefixAdapter,
    stages: [NonEmpty],
);

declare_pipeline!(
    module: prefixed_compound,
    target: String,
    adapter: PrefixAdapter,
    short_circuits: false,
    stages: [FirstError, SecondError],
);

declare_adapter!(
    module: prefixed_only,
    target: String,
    adapter: PrefixAdapter,
);

declare_generic_adapter!(
    module: unique_map_adapter,
    generics: [K, V],
    target: std::collections::BTreeMap<K, V>,
    adapter: serde_validate::UniqueMap<K, V>,
    bounds: {
        K: Ord + Serialize + DeserializeOwned,
        V: Serialize + DeserializeOwned,
    },
);

struct GenericStage<T>(PhantomData<T>);

impl<T: Borrow<String>> Validate<T> for GenericStage<T> {
    fn validate(value: &T) -> Result<(), String> {
        if value.borrow().is_empty() {
            Err("generic cannot be empty".to_owned())
        } else {
            Ok(())
        }
    }
}

declare_generic_pipeline!(
    module: borrowed_name,
    generics: [T],
    target: T,
    bounds: {
        T: Borrow<String> + Serialize + DeserializeOwned,
    },
    stages: [NonEmpty],
);

declare_generic_pipeline!(
    module: generic_stage,
    generics: [T],
    target: T,
    bounds: {
        T: Borrow<String> + Serialize + DeserializeOwned,
    },
    stages: [GenericStage<T>],
);

#[derive(Debug, Deserialize, Serialize, PartialEq)]
struct Visit {
    value: String,
}

declare_generic_pipeline!(
    module: visit_pipeline,
    generics: [Visit],
    target: Visit,
    bounds: {
        Visit: Serialize + DeserializeOwned,
    },
    stages: [],
);

declare_pipeline!(
    module: composed_name,
    target: String,
    stages: [validate_name::Validator, NoUnderscore],
);

struct FailingAdapter;

impl Adapter<String> for FailingAdapter {
    fn deserialize<'de, D>(deserializer: D) -> Result<String, D::Error>
    where
        D: Deserializer<'de>,
    {
        let _ = String::deserialize(deserializer)?;
        Err(serde::de::Error::custom("adapter failed"))
    }
}

declare_pipeline!(
    module: failing_adapter,
    target: String,
    adapter: FailingAdapter,
    stages: [FirstError],
);

declare_pipeline!(
    module: composed_adapter,
    target: String,
    adapter: prefixed_only::Validator,
    stages: [NonEmpty],
);

struct AlwaysFirst;

impl<T> Validate<T> for AlwaysFirst {
    fn validate(_: &T) -> Result<(), String> {
        Err("first".to_owned())
    }
}

struct AlwaysSecond;

impl<T> Validate<T> for AlwaysSecond {
    fn validate(_: &T) -> Result<(), String> {
        Err("second".to_owned())
    }
}

declare_generic_pipeline!(
    module: generic_compound,
    generics: [T],
    target: T,
    bounds: {
        T: Serialize + DeserializeOwned,
    },
    short_circuits: false,
    stages: [AlwaysFirst, AlwaysSecond],
);

declare_generic_pipeline!(
    module: result_generic,
    generics: [Result],
    target: Result,
    bounds: {
        Result: Serialize + DeserializeOwned,
    },
    stages: [],
);

declare_generic_pipeline!(
    module: e_generic,
    generics: [E],
    target: E,
    bounds: {
        E: Serialize + DeserializeOwned,
    },
    stages: [],
);

#[derive(Debug)]
struct Marker;

#[derive(Debug, Serialize, Deserialize)]
#[serde(bound = "")]
struct Wrapper<P> {
    value: String,
    #[serde(skip)]
    marker: PhantomData<P>,
}

struct WrapperStage<P>(PhantomData<P>);

impl<P, T: Borrow<Vec<Wrapper<P>>>> Validate<T> for WrapperStage<P> {
    fn validate(value: &T) -> Result<(), String> {
        if value.borrow().is_empty() {
            Err("wrappers cannot be empty".to_owned())
        } else {
            Ok(())
        }
    }
}

declare_generic_pipeline!(
    module: wrappers,
    generics: [P],
    target: Vec<Wrapper<P>>,
    bounds: {},
    stages: [WrapperStage<P>],
);

struct MapNonEmpty;

impl<K, V> Validate<BTreeMap<K, V>> for MapNonEmpty {
    fn validate(value: &BTreeMap<K, V>) -> Result<(), String> {
        if value.is_empty() {
            Err("map cannot be empty".to_owned())
        } else {
            Ok(())
        }
    }
}

declare_generic_pipeline!(
    module: unique_map_pipeline,
    generics: [K, V],
    target: std::collections::BTreeMap<K, V>,
    adapter: serde_validate::UniqueMap<K, V>,
    bounds: {
        K: Ord + Serialize + DeserializeOwned,
        V: Serialize + DeserializeOwned,
    },
    stages: [MapNonEmpty],
);

struct MapFirstError;

impl<K, V> Validate<BTreeMap<K, V>> for MapFirstError {
    fn validate(_: &BTreeMap<K, V>) -> Result<(), String> {
        Err("map first".to_owned())
    }
}

struct MapSecondError;

impl<K, V> Validate<BTreeMap<K, V>> for MapSecondError {
    fn validate(_: &BTreeMap<K, V>) -> Result<(), String> {
        Err("map second".to_owned())
    }
}

declare_generic_pipeline!(
    module: unique_map_compound,
    generics: [K, V],
    target: std::collections::BTreeMap<K, V>,
    adapter: serde_validate::UniqueMap<K, V>,
    bounds: {
        K: Ord + Serialize + DeserializeOwned,
        V: Serialize + DeserializeOwned,
    },
    short_circuits: false,
    stages: [MapFirstError, MapSecondError],
);

#[derive(Debug, Deserialize, Serialize, PartialEq)]
struct NameConfig {
    #[serde(with = "validate_name")]
    name: String,
    #[serde(default, with = "validate_name::option")]
    alias: Option<String>,
}

#[allow(dead_code)]
mod result_alias {
    #[allow(dead_code)]
    type Result<T> = std::result::Result<T, ()>;

    struct AliasValidator;

    impl serde_validate::Validate<String> for AliasValidator {
        fn validate(value: &String) -> std::result::Result<(), String> {
            if value.is_empty() {
                Err("empty".to_owned())
            } else {
                Ok(())
            }
        }
    }

    serde_validate::declare_pipeline!(
        module: alias_pipeline,
        target: String,
        stages: [AliasValidator],
    );

    #[derive(serde::Deserialize)]
    struct AliasHolder {
        #[serde(with = "alias_pipeline")]
        value: String,
    }

    #[test]
    fn alias_does_not_capture_generated_result() {
        let value: AliasHolder =
            serde_json::from_str(r#"{"value":"ok"}"#).unwrap();
        assert_eq!(value.value, "ok");
    }
}

#[allow(dead_code)]
#[derive(Debug, Deserialize)]
struct ShortConfig {
    #[serde(with = "short_name")]
    name: String,
}

#[allow(dead_code)]
#[derive(Debug, Deserialize)]
struct CompoundConfig {
    #[serde(with = "compound_name")]
    name: String,
}

#[derive(Debug, Deserialize, Serialize, PartialEq)]
struct PrefixedConfig {
    #[serde(with = "prefixed_name")]
    name: String,
    #[serde(default, with = "prefixed_name::option")]
    alias: Option<String>,
}

#[derive(Debug, Deserialize, Serialize, PartialEq)]
struct MapConfig {
    #[serde(with = "unique_map_adapter")]
    map: BTreeMap<String, String>,
    #[serde(default, with = "unique_map_adapter::option")]
    maybe: Option<BTreeMap<String, String>>,
}

#[derive(Debug, Deserialize)]
struct OptionalMapConfig {
    #[serde(
        default,
        deserialize_with = "serde_validate::unique_map::deserialize_opt"
    )]
    map: Option<BTreeMap<String, String>>,
}

#[allow(dead_code)]
#[derive(Debug, Deserialize, Serialize)]
struct UniqueMapModuleConfig {
    #[serde(with = "serde_validate::unique_map")]
    map: BTreeMap<String, String>,
}

#[derive(Debug, Deserialize)]
struct UniqueMapOptionModuleConfig {
    #[serde(default, with = "serde_validate::unique_map::option")]
    map: Option<BTreeMap<String, String>>,
}

#[derive(Debug, Deserialize, Serialize, PartialEq)]
struct BorrowedConfig {
    #[serde(with = "borrowed_name")]
    name: String,
}

#[allow(dead_code)]
#[derive(Debug, Deserialize)]
struct GenericStageConfig {
    #[serde(with = "generic_stage")]
    name: String,
}

#[derive(Debug, Deserialize, Serialize, PartialEq)]
struct VisitHolder {
    #[serde(with = "visit_pipeline")]
    value: Visit,
}

#[allow(dead_code)]
#[derive(Debug, Deserialize)]
struct ComposedConfig {
    #[serde(with = "composed_name")]
    name: String,
}

#[allow(dead_code)]
#[derive(Debug, Deserialize)]
struct FailingAdapterConfig {
    #[serde(with = "failing_adapter")]
    name: String,
}

#[derive(Debug, Deserialize, Serialize, PartialEq)]
struct NumericMapConfig {
    #[serde(with = "unique_map_adapter")]
    map: BTreeMap<u8, String>,
}

#[allow(dead_code)]
#[derive(Debug, Deserialize)]
struct ComposedAdapterConfig {
    #[serde(with = "composed_adapter")]
    name: String,
}

#[allow(dead_code)]
#[derive(Debug, Deserialize)]
struct GenericCompoundConfig {
    #[serde(with = "generic_compound")]
    value: String,
}

#[allow(dead_code)]
#[derive(Debug, Deserialize)]
struct ResultGenericConfig {
    #[serde(with = "result_generic")]
    value: Visit,
}

#[allow(dead_code)]
#[derive(Debug, Deserialize)]
struct EGenericConfig {
    #[serde(with = "e_generic")]
    value: Visit,
}

#[allow(dead_code)]
#[derive(Debug, Deserialize)]
struct WrapperConfig {
    #[serde(with = "wrappers")]
    values: Vec<Wrapper<Marker>>,
}

#[derive(Debug, Deserialize)]
struct GenericMapPipelineConfig {
    #[serde(with = "unique_map_pipeline")]
    map: BTreeMap<String, String>,
}

#[allow(dead_code)]
#[derive(Debug, Deserialize)]
struct PrefixedCompoundConfig {
    #[serde(with = "prefixed_compound")]
    name: String,
}

#[allow(dead_code)]
#[derive(Debug, Deserialize)]
struct GenericMapCompoundConfig {
    #[serde(with = "unique_map_compound")]
    map: BTreeMap<String, String>,
}

#[test]
fn value_pipeline_accepts_and_rejects() {
    let config: NameConfig =
        serde_json::from_str(r#"{"name":"web","alias":null}"#).unwrap();
    assert_eq!(config.name, "web");
    assert!(config.alias.is_none());

    let error = serde_json::from_str::<NameConfig>(r#"{"name":""}"#)
        .unwrap_err()
        .to_string();
    assert!(error.contains("cannot be empty"), "{error}");

    let error = serde_json::from_str::<NameConfig>(r#"{"name":"_web"}"#)
        .unwrap_err()
        .to_string();
    assert!(error.contains("must not start with underscore"), "{error}");
}

#[test]
fn option_module_validates_some_and_skips_none() {
    let config: NameConfig =
        serde_json::from_str(r#"{"name":"web","alias":"ok"}"#).unwrap();
    assert_eq!(config.alias.as_deref(), Some("ok"));

    let error =
        serde_json::from_str::<NameConfig>(r#"{"name":"web","alias":""}"#)
            .unwrap_err()
            .to_string();
    assert!(error.contains("cannot be empty"), "{error}");
}

#[test]
fn short_circuit_returns_first_error() {
    let error = serde_json::from_str::<ShortConfig>(r#"{"name":"x"}"#)
        .unwrap_err()
        .to_string();
    assert!(error.contains("first"), "{error}");
    assert!(!error.contains("second"), "{error}");
}

#[test]
fn compound_joins_all_errors() {
    let error = serde_json::from_str::<CompoundConfig>(r#"{"name":"x"}"#)
        .unwrap_err()
        .to_string();
    assert!(error.contains("first; second"), "{error}");
}

#[test]
fn adapter_serializes_and_deserializes() {
    let config = PrefixedConfig {
        name: "web".to_owned(),
        alias: Some("ok".to_owned()),
    };
    let json = serde_json::to_string(&config).unwrap();
    assert!(json.contains(r#""name":"p:web""#), "{json}");
    assert!(json.contains(r#""alias":"p:ok""#), "{json}");

    let decoded: PrefixedConfig =
        serde_json::from_str(r#"{"name":"p:web","alias":"p:ok"}"#).unwrap();
    assert_eq!(decoded, config);

    let error =
        serde_json::from_str::<PrefixedConfig>(r#"{"name":"p:","alias":null}"#)
            .unwrap_err()
            .to_string();
    assert!(error.contains("cannot be empty"), "{error}");
}

#[test]
fn adapter_without_stages_works() {
    #[derive(Debug, Deserialize)]
    struct Only {
        #[serde(with = "prefixed_only")]
        value: String,
    }

    let value: Only = serde_json::from_str(r#"{"value":"p:x"}"#).unwrap();
    assert_eq!(value.value, "x");
}

#[test]
fn unique_map_rejects_duplicates_and_handles_options() {
    let error = serde_json::from_str::<MapConfig>(
        r#"{"map":{"a":"1","a":"2"},"maybe":null}"#,
    )
    .unwrap_err()
    .to_string();
    assert!(
        error.contains("invalid entry: found duplicate key"),
        "{error}"
    );

    let config: MapConfig =
        serde_json::from_str(r#"{"map":{"a":"1"},"maybe":null}"#).unwrap();
    assert_eq!(config.map["a"], "1");
    assert!(config.maybe.is_none());

    let config: MapConfig =
        serde_json::from_str(r#"{"map":{"a":"1"},"maybe":{"b":"2"}}"#).unwrap();
    assert_eq!(config.maybe.unwrap()["b"], "2");
}

#[test]
fn unique_map_deserialize_opt_rejects_null() {
    let error = serde_json::from_str::<OptionalMapConfig>(r#"{"map":null}"#)
        .unwrap_err()
        .to_string();
    assert!(error.contains("invalid type: null"), "{error}");

    let config: OptionalMapConfig =
        serde_json::from_str(r#"{"map":{"a":"1"}}"#).unwrap();
    assert_eq!(config.map.unwrap()["a"], "1");

    let config: OptionalMapConfig = serde_json::from_str(r#"{}"#).unwrap();
    assert!(config.map.is_none());
}

#[test]
fn unique_map_module_functions_and_option() {
    let error = serde_json::from_str::<UniqueMapModuleConfig>(
        r#"{"map":{"a":"1","a":"2"}}"#,
    )
    .unwrap_err()
    .to_string();
    assert!(
        error.contains("invalid entry: found duplicate key"),
        "{error}"
    );

    let config: UniqueMapOptionModuleConfig =
        serde_json::from_str(r#"{"map":null}"#).unwrap();
    assert!(config.map.is_none());

    let config: UniqueMapOptionModuleConfig =
        serde_json::from_str(r#"{"map":{"a":"1"}}"#).unwrap();
    assert_eq!(config.map.unwrap()["a"], "1");

    let error =
        serde_json::from_str::<UniqueMapModuleConfig>(r#"{"map":null}"#)
            .unwrap_err()
            .to_string();
    assert!(error.contains("expected a map"), "{error}");

    let config = UniqueMapModuleConfig {
        map: BTreeMap::from([("a".to_owned(), "1".to_owned())]),
    };
    assert_eq!(
        serde_json::to_string(&config).unwrap(),
        r#"{"map":{"a":"1"}}"#
    );
}

#[test]
fn generic_pipeline_infers_target() {
    let config: BorrowedConfig =
        serde_json::from_str(r#"{"name":"web"}"#).unwrap();
    assert_eq!(config.name, "web");

    let error = serde_json::from_str::<BorrowedConfig>(r#"{"name":""}"#)
        .unwrap_err()
        .to_string();
    assert!(error.contains("cannot be empty"), "{error}");
}

#[test]
fn adapter_pipeline_compound_joins_errors() {
    let error =
        serde_json::from_str::<PrefixedCompoundConfig>(r#"{"name":"p:x"}"#)
            .unwrap_err()
            .to_string();
    assert!(error.contains("first; second"), "{error}");
}

#[test]
fn generic_adapter_pipeline_compound_joins_errors() {
    let error = serde_json::from_str::<GenericMapCompoundConfig>(
        r#"{"map":{"a":"1"}}"#,
    )
    .unwrap_err()
    .to_string();
    assert!(error.contains("map first; map second"), "{error}");
}

#[test]
fn generic_adapter_pipeline_runs_adapter_and_stage() {
    let error = serde_json::from_str::<GenericMapPipelineConfig>(
        r#"{"map":{"a":"1","a":"2"}}"#,
    )
    .unwrap_err()
    .to_string();
    assert!(
        error.contains("invalid entry: found duplicate key"),
        "{error}"
    );

    let error =
        serde_json::from_str::<GenericMapPipelineConfig>(r#"{"map":{}}"#)
            .unwrap_err()
            .to_string();
    assert!(error.contains("map cannot be empty"), "{error}");

    let config: GenericMapPipelineConfig =
        serde_json::from_str(r#"{"map":{"a":"1"}}"#).unwrap();
    assert_eq!(config.map["a"], "1");
}

#[test]
fn generic_stage_type_and_visit_generic_work() {
    let error = serde_json::from_str::<GenericStageConfig>(r#"{"name":""}"#)
        .unwrap_err()
        .to_string();
    assert!(error.contains("generic cannot be empty"), "{error}");

    let value: VisitHolder =
        serde_json::from_str(r#"{"value":{"value":"ok"}}"#).unwrap();
    assert_eq!(value.value.value, "ok");
}

#[test]
fn value_pipeline_composes_as_a_stage() {
    let error = serde_json::from_str::<ComposedConfig>(r#"{"name":""}"#)
        .unwrap_err()
        .to_string();
    assert!(error.contains("cannot be empty"), "{error}");

    let error = serde_json::from_str::<ComposedConfig>(r#"{"name":"_x"}"#)
        .unwrap_err()
        .to_string();
    assert!(error.contains("must not start with underscore"), "{error}");
}

#[test]
fn adapter_failure_is_immediate() {
    let error = serde_json::from_str::<FailingAdapterConfig>(r#"{"name":"x"}"#)
        .unwrap_err()
        .to_string();
    assert!(error.contains("adapter failed"), "{error}");
    assert!(!error.contains("first"), "{error}");
}

#[test]
fn second_generic_map_instantiation_works() {
    let config: NumericMapConfig =
        serde_json::from_str(r#"{"map":{"1":"one"}}"#).unwrap();
    assert_eq!(config.map[&1], "one");

    let error = serde_json::from_str::<NumericMapConfig>(
        r#"{"map":{"1":"one","1":"two"}}"#,
    )
    .unwrap_err()
    .to_string();
    assert!(
        error.contains("invalid entry: found duplicate key"),
        "{error}"
    );
}

#[test]
fn adapter_pipeline_composes_positive() {
    let value: ComposedAdapterConfig =
        serde_json::from_str(r#"{"name":"p:x"}"#).unwrap();
    assert_eq!(value.name, "x");
}

#[test]
fn generic_value_pipeline_compound_works() {
    let error =
        serde_json::from_str::<GenericCompoundConfig>(r#"{"value":"x"}"#)
            .unwrap_err()
            .to_string();
    assert!(error.contains("first; second"), "{error}");
}

#[test]
fn result_and_e_generic_names_work() {
    let value: ResultGenericConfig =
        serde_json::from_str(r#"{"value":{"value":"ok"}}"#).unwrap();
    assert_eq!(value.value.value, "ok");

    let value: EGenericConfig =
        serde_json::from_str(r#"{"value":{"value":"ok"}}"#).unwrap();
    assert_eq!(value.value.value, "ok");
}

#[test]
fn target_parameterized_stage_works() {
    let value: WrapperConfig =
        serde_json::from_str(r#"{"values":[{"value":"ok"}]}"#).unwrap();
    assert_eq!(value.values.len(), 1);
    assert_eq!(value.values[0].value, "ok");

    let error = serde_json::from_str::<WrapperConfig>(r#"{"values":[]}"#)
        .unwrap_err()
        .to_string();
    assert!(error.contains("wrappers cannot be empty"), "{error}");
}

#[test]
fn value_pipeline_serialization_is_identity() {
    let config = NameConfig {
        name: "web".to_owned(),
        alias: None,
    };
    let json = serde_json::to_string(&config).unwrap();
    assert_eq!(json, r#"{"name":"web","alias":null}"#);
}
