use std::borrow::Borrow;

use maps::UnorderedMap;
use omni_serde_validators::tera_expr::TeraExprValidator;
use serde_validate::{Validate, declare_pipeline};

#[derive(Debug, Clone, Copy, Default)]
pub struct SerdeJsonValidator;

impl<V: Borrow<serde_json::Value>> Validate<V> for SerdeJsonValidator {
    fn validate(value: &V) -> Result<(), String> {
        match value.borrow() {
            serde_json::Value::String(s) => TeraExprValidator::validate(s)?,
            serde_json::Value::Array(values) => {
                for (index, value) in values.iter().enumerate() {
                    Self::validate(value).map_err(|e| {
                        format!("value at index {} is invalid: {}", index, e)
                    })?;
                }
            }
            serde_json::Value::Object(map) => {
                for (key, value) in map {
                    Self::validate(value).map_err(|e| {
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
        for (key, value) in value.borrow().iter() {
            SerdeJsonValidator::validate(value).map_err(|e| {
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
    fn serde_json_validates() {
        for value in [
            serde_json::json!("true"),
            serde_json::json!(["true"]),
            serde_json::json!({"a": "true"}),
        ] {
            assert!(SerdeJsonValidator::validate(&value).is_ok());
        }
        assert!(
            SerdeJsonValidator::validate(&serde_json::json!("{{ value"))
                .is_err()
        );
    }

    #[test]
    fn umap_serde_json_validates() {
        let mut map = UnorderedMap::default();
        assert!(UmapSerdeJsonValidator::validate(&map).is_ok());

        map.insert("a".to_string(), serde_json::json!("true"));
        assert!(UmapSerdeJsonValidator::validate(&map).is_ok());

        map.insert("b".to_string(), serde_json::json!("{{ value"));
        assert!(UmapSerdeJsonValidator::validate(&map).is_err());
    }
}
