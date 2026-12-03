#![allow(unused)]

use maps::UnorderedMap;
use omni_serde_validators::tera_expr::TeraExprValidator;
use serde_validate::{StaticValidator, Validate, declare_pipeline};
use std::{borrow::Borrow, path::PathBuf};

#[derive(Debug, Clone, Copy, Default)]
pub struct SerdeJsonValidator;

impl<V: Borrow<serde_json::Value>> Validate<V> for SerdeJsonValidator {
    fn validate(value: &V) -> Result<(), String> {
        Self::validate_static(value)
    }
}

impl<V: Borrow<serde_json::Value>> StaticValidator<V> for SerdeJsonValidator {
    fn validate_static(value: &V) -> Result<(), String> {
        match value.borrow() {
            serde_json::Value::String(s) => {
                TeraExprValidator::validate_static(s)?
            }
            serde_json::Value::Array(values) => {
                for (index, value) in values.iter().enumerate() {
                    Self::validate_static(value).map_err(|e| {
                        format!("value at index {} is invalid: {}", index, e)
                    })?;
                }
            }
            serde_json::Value::Object(map) => {
                for (key, value) in map {
                    Self::validate_static(value).map_err(|e| {
                        format!("value for key {} is invalid: {}", key, e)
                    })?;
                }
            }
            _ => {
                // only strings, arrays of strings and objects with string values should be validated
            }
        }

        Ok(())
    }
}

declare_pipeline!(
    module: validate_serde_json,
    target: serde_json::Value,
    stages: [SerdeJsonValidator],
);

#[derive(Debug, Clone, Copy, Default)]
pub struct UmapSerdeJsonValidator;

impl<V: Borrow<UnorderedMap<String, serde_json::Value>>> Validate<V>
    for UmapSerdeJsonValidator
{
    fn validate(value: &V) -> Result<(), String> {
        Self::validate_static(value)
    }
}

impl<V: Borrow<UnorderedMap<String, serde_json::Value>>> StaticValidator<V>
    for UmapSerdeJsonValidator
{
    fn validate_static(value: &V) -> Result<(), String> {
        for (key, value) in value.borrow().iter() {
            SerdeJsonValidator::validate_static(value).map_err(|e| {
                format!("value for key {} is invalid: {}", key, e)
            })?;
        }

        Ok(())
    }
}

declare_pipeline!(
    module: validate_umap_serde_json,
    target: UnorderedMap<String, serde_json::Value>,
    stages: [UmapSerdeJsonValidator],
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serde_json_matches_validate_static() {
        for value in [
            serde_json::json!("true"),
            serde_json::json!("{{ value"),
            serde_json::json!(["true", "{{ value"]),
            serde_json::json!({"a": "true"}),
        ] {
            assert_eq!(
                SerdeJsonValidator::validate_static(&value),
                SerdeJsonValidator::validate(&value)
            );
        }
    }

    #[test]
    fn umap_serde_json_matches_validate_static() {
        let mut map = UnorderedMap::default();
        assert_eq!(
            UmapSerdeJsonValidator::validate_static(&map),
            UmapSerdeJsonValidator::validate(&map)
        );

        map.insert("a".to_string(), serde_json::json!("true"));
        assert_eq!(
            UmapSerdeJsonValidator::validate_static(&map),
            UmapSerdeJsonValidator::validate(&map)
        );

        map.insert("b".to_string(), serde_json::json!("{{ value"));
        assert_eq!(
            UmapSerdeJsonValidator::validate_static(&map),
            UmapSerdeJsonValidator::validate(&map)
        );
    }
}
