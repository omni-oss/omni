use std::borrow::Borrow;

use serde_validate::{Validate, declare_pipeline};

#[derive(Debug, Clone, Copy, Default)]
pub struct RegexValidator;

impl<V: Borrow<String>> Validate<V> for RegexValidator {
    fn validate(value: &V) -> Result<(), String> {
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
    fn validates_regex() {
        for value in ["^a+$", ".*"] {
            assert!(RegexValidator::validate(&value.to_string()).is_ok());
        }
        assert!(RegexValidator::validate(&"[".to_string()).is_err());
    }
}
