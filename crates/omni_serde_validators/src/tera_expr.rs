use std::borrow::Borrow;

use maps::UnorderedMap;
use serde_validate::{StaticValidator, Validate, declare_pipeline};

#[derive(Debug, Clone, Copy, Default)]
pub struct TeraExprValidator;

pub fn validate_str<V: Borrow<str>>(value: &V) -> Result<(), String> {
    let value = value.borrow();
    let result = omni_tera::one_off(
        value,
        "__validate_template__",
        &omni_tera::Context::default(),
    );

    if let Err(error) = result
        && let omni_tera::ErrorKind::SyntaxError(error) = error.kind()
    {
        tracing::error!(
            expr = value,
            span = %error.span(),
            error = error.message(),
            "tera_syntax_error"
        );
        return Err(format!(
            "tera syntax error in '{}' {}: {}",
            value,
            error.span(),
            error.message(),
        ));
    }

    Ok(())
}

#[inline(always)]
pub fn validate_string<V: Borrow<String>>(value: &V) -> Result<(), String> {
    validate_str(value.borrow())
}

impl<V: Borrow<String>> Validate<V> for TeraExprValidator {
    fn validate(value: &V) -> Result<(), String> {
        Self::validate_static(value)
    }
}

impl<V: Borrow<String>> StaticValidator<V> for TeraExprValidator {
    fn validate_static(value: &V) -> Result<(), String> {
        validate_string(value)?;

        Ok(())
    }
}

declare_pipeline!(
    module: validate_tera_expr,
    target: String,
    stages: [TeraExprValidator],
);

#[derive(Debug, Clone, Copy, Default)]
pub struct UMapTeraExprValidator;

impl<V: Borrow<UnorderedMap<String, String>>> Validate<V>
    for UMapTeraExprValidator
{
    fn validate(value: &V) -> Result<(), String> {
        Self::validate_static(value)
    }
}

impl<V: Borrow<UnorderedMap<String, String>>> StaticValidator<V>
    for UMapTeraExprValidator
{
    fn validate_static(value: &V) -> Result<(), String> {
        for value in value.borrow().values() {
            TeraExprValidator::validate_static(value)?;
        }

        Ok(())
    }
}

declare_pipeline!(
    module: validate_umap_tera_expr,
    target: UnorderedMap<String, String>,
    stages: [UMapTeraExprValidator],
);

#[cfg(test)]
mod test {
    use serde_validate::StaticValidator;

    use super::*;

    #[test]
    fn test_tera_expr_validator() {
        let validate = TeraExprValidator::validate_static;

        assert!(validate(&"true".to_string()).is_ok());
        assert!(validate(&"{{ value }}".to_string()).is_ok());
        assert!(validate(&"{ value }".to_string()).is_ok());

        assert!(validate(&"{{ value".to_string()).is_err());
        assert!(validate(&"{{ value }".to_string()).is_err());
    }

    #[test]
    fn validate_matches_validate_static() {
        for value in ["true", "{{ value }}", "{ value }", "{{ value"] {
            let value = value.to_string();
            assert_eq!(
                TeraExprValidator::validate_static(&value),
                TeraExprValidator::validate(&value)
            );
        }
    }

    #[test]
    fn umap_validate_matches_validate_static() {
        let mut map = UnorderedMap::default();
        assert_eq!(
            UMapTeraExprValidator::validate_static(&map),
            UMapTeraExprValidator::validate(&map)
        );

        map.insert("a".to_string(), "true".to_string());
        assert_eq!(
            UMapTeraExprValidator::validate_static(&map),
            UMapTeraExprValidator::validate(&map)
        );

        map.insert("b".to_string(), "{{ value".to_string());
        assert_eq!(
            UMapTeraExprValidator::validate_static(&map),
            UMapTeraExprValidator::validate(&map)
        );
    }
}
