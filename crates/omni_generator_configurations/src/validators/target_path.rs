use std::borrow::Borrow;

use maps::UnorderedMap;
use omni_serde_validators::tera_expr::validate_str;
use serde_validate::{Validate, declare_pipeline};

use crate::OmniPath;

#[derive(Debug, Clone, Copy, Default)]
pub struct TargetPathValidator;

impl<V: Borrow<OmniPath>> Validate<V> for TargetPathValidator {
    fn validate(value: &V) -> Result<(), String> {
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
        for value in value.borrow().values() {
            TargetPathValidator::validate(value)?;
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
    fn target_path_validates() {
        for value in ["foo/bar", "{{ value }}"] {
            assert!(
                TargetPathValidator::validate(&OmniPath::new(value)).is_ok()
            );
        }
        assert!(
            TargetPathValidator::validate(&OmniPath::new("/absolute")).is_err()
        );
    }

    #[test]
    fn umap_target_path_validates() {
        let mut map = UnorderedMap::default();
        assert!(UMapTargetPathValidator::validate(&map).is_ok());

        map.insert("a".to_string(), OmniPath::new("foo"));
        assert!(UMapTargetPathValidator::validate(&map).is_ok());

        map.insert("b".to_string(), OmniPath::new("/absolute"));
        assert!(UMapTargetPathValidator::validate(&map).is_err());
    }
}
