use std::borrow::Borrow;

use serde_validate::{StaticValidator, Validate, declare_pipeline};

#[derive(Debug, Clone, Copy, Default)]
pub struct RegexValidator;

impl<V: Borrow<String>> Validate<V> for RegexValidator {
    fn validate(value: &V) -> Result<(), String> {
        Self::validate_static(value)
    }
}

impl<V: Borrow<String>> StaticValidator<V> for RegexValidator {
    fn validate_static(value: &V) -> Result<(), String> {
        if let Err(error) = regex::Regex::new(value.borrow()) {
            return Err(error.to_string());
        }

        Ok(())
    }
}

declare_pipeline!(
    module: validate_regex,
    target: String,
    stages: [RegexValidator],
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_matches_validate_static() {
        for value in ["^a+$", "[", ".*"] {
            let value = value.to_string();
            assert_eq!(
                RegexValidator::validate_static(&value),
                RegexValidator::validate(&value)
            );
        }
    }
}
