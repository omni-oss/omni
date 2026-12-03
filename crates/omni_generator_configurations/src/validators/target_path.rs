#![allow(unused)]

use maps::UnorderedMap;
use omni_serde_validators::tera_expr::{TeraExprValidator, validate_str};
use serde_validate::{StaticValidator, Validate, declare_pipeline};
use std::{borrow::Borrow, path::PathBuf};

use crate::OmniPath;

#[derive(Debug, Clone, Copy, Default)]
pub struct TargetPathValidator;

impl<V: Borrow<OmniPath>> Validate<V> for TargetPathValidator {
    fn validate(value: &V) -> Result<(), String> {
        Self::validate_static(value)
    }
}

impl<V: Borrow<OmniPath>> StaticValidator<V> for TargetPathValidator {
    fn validate_static(value: &V) -> Result<(), String> {
        let value_str = value.borrow().unresolved_path().to_string_lossy();
        validate_str(&value_str)?;

        if value.borrow().unresolved_path().is_absolute() {
            return Err("path should not be absolute".to_string());
        }

        Ok(())
    }
}

declare_pipeline!(
    module: validate_target_path,
    target: OmniPath,
    stages: [TargetPathValidator],
);

#[derive(Debug, Clone, Copy, Default)]
pub struct UMapTargetPathValidator;

impl<V: Borrow<UnorderedMap<String, OmniPath>>> Validate<V>
    for UMapTargetPathValidator
{
    fn validate(value: &V) -> Result<(), String> {
        Self::validate_static(value)
    }
}

impl<V: Borrow<UnorderedMap<String, OmniPath>>> StaticValidator<V>
    for UMapTargetPathValidator
{
    fn validate_static(value: &V) -> Result<(), String> {
        for value in value.borrow().values() {
            TargetPathValidator::validate_static(value)?;
        }
        Ok(())
    }
}

declare_pipeline!(
    module: validate_umap_target_path,
    target: UnorderedMap<String, OmniPath>,
    stages: [UMapTargetPathValidator],
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn target_path_matches_validate_static() {
        for value in ["foo/bar", "/absolute", "{{ value }}"] {
            let value = OmniPath::new(value);
            assert_eq!(
                TargetPathValidator::validate_static(&value),
                TargetPathValidator::validate(&value)
            );
        }
    }

    #[test]
    fn umap_target_path_matches_validate_static() {
        let mut map = UnorderedMap::default();
        assert_eq!(
            UMapTargetPathValidator::validate_static(&map),
            UMapTargetPathValidator::validate(&map)
        );

        map.insert("a".to_string(), OmniPath::new("foo"));
        assert_eq!(
            UMapTargetPathValidator::validate_static(&map),
            UMapTargetPathValidator::validate(&map)
        );
    }
}
