use std::borrow::Borrow;

use maps::UnorderedMap;
use serde_validate::{Validate, declare_pipeline};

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
        for value in value.borrow().values() {
            TeraExprValidator::validate(value)?;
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
    use super::*;

    #[test]
    fn test_tera_expr_validator() {
        let validate = TeraExprValidator::validate;

        assert!(validate(&"true".to_string()).is_ok());
        assert!(validate(&"{{ value }}".to_string()).is_ok());
        assert!(validate(&"{ value }".to_string()).is_ok());

        assert!(validate(&"{{ value".to_string()).is_err());
        assert!(validate(&"{{ value }".to_string()).is_err());
    }

    #[test]
    fn test_umap_tera_expr_validator() {
        let mut map = UnorderedMap::default();
        assert!(UMapTeraExprValidator::validate(&map).is_ok());

        map.insert("a".to_string(), "true".to_string());
        assert!(UMapTeraExprValidator::validate(&map).is_ok());

        map.insert("b".to_string(), "{{ value".to_string());
        assert!(UMapTeraExprValidator::validate(&map).is_err());
    }
}
