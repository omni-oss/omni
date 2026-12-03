use std::borrow::Borrow;

use serde_validate::{StaticValidator, Validate, declare_pipeline};

#[derive(Debug, Copy, Clone, Default)]
pub struct NameValidator;

impl<V: Borrow<String>> Validate<V> for NameValidator {
    fn validate(value: &V) -> Result<(), String> {
        Self::validate_static(value)
    }
}

impl<V: Borrow<String>> StaticValidator<V> for NameValidator {
    fn validate_static(value: &V) -> Result<(), String> {
        if value.borrow().is_empty() {
            return Err("cannot be empty".to_string());
        }

        let mut chars = value.borrow().chars();

        let first_char = chars.next().unwrap();

        if !(first_char.is_ascii_alphabetic() || first_char == '_') {
            return Err("must start with a letter".to_string());
        }

        if chars.any(|c| !c.is_ascii_alphanumeric() && c != '_') {
            return Err("must contain only letters, numbers and underscores"
                .to_string());
        }

        Ok(())
    }
}

declare_pipeline!(
    module: validate_name,
    target: String,
    stages: [NameValidator],
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_validate_name() {
        let validate = NameValidator::validate_static;

        assert!(validate(&"hello".to_string()).is_ok());
        assert!(validate(&"hello_world".to_string()).is_ok());
        assert!(validate(&"HelloWorld".to_string()).is_ok());
        assert!(validate(&"_hello".to_string()).is_ok());
        assert!(validate(&"hello_".to_string()).is_ok());
        assert!(validate(&"hello_123".to_string()).is_ok());

        assert!(validate(&"".to_string()).is_err());
        assert!(validate(&"123".to_string()).is_err());
        assert!(validate(&"hello world".to_string()).is_err());
        assert!(validate(&"hello-world".to_string()).is_err());
        assert!(validate(&"hello world!".to_string()).is_err());
    }

    #[test]
    fn validate_matches_validate_static() {
        for value in ["hello", "hello_world", "", "123", "hello-world"] {
            let value = value.to_string();
            assert_eq!(
                NameValidator::validate_static(&value),
                NameValidator::validate(&value)
            );
        }
    }
}
