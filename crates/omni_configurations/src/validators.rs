use std::borrow::Borrow;
use std::marker::PhantomData;

use lazy_regex::{Lazy, Regex, regex};
use serde_validate::{StaticValidator, Validate, declare_pipeline};
use sets::unordered_set;

use crate::{
    PackProfile, ProjectionProfile, SourceConfig, SourceConfigProfile,
};

/// Compile-time label distinguishing source kinds in validation error messages.
pub trait SourceKindLabel {
    const LABEL: &'static str;
}

#[derive(Debug, Clone, Copy, Default)]
pub struct GeneratorLabel;
impl SourceKindLabel for GeneratorLabel {
    const LABEL: &'static str = "generator";
}

#[derive(Debug, Clone, Copy, Default)]
pub struct ToolLabel;
impl SourceKindLabel for ToolLabel {
    const LABEL: &'static str = "tool";
}

#[derive(Debug, Clone, Copy, Default)]
pub struct ProjectionLabel;
impl SourceKindLabel for ProjectionLabel {
    const LABEL: &'static str = "projection";
}

#[derive(Debug, Clone, Copy, Default)]
pub struct PackLabel;
impl SourceKindLabel for PackLabel {
    const LABEL: &'static str = "pack";
}

#[derive(Debug, Clone, Copy, Default)]
struct SourcesValidator<E, L>(PhantomData<(E, L)>);

impl<P, L, T> Validate<T> for SourcesValidator<P, L>
where
    P: SourceConfigProfile,
    T: Borrow<Vec<SourceConfig<P>>>,
    L: SourceKindLabel,
{
    fn validate(value: &T) -> Result<(), String> {
        Self::validate_static(value)
    }
}

impl<P, L, T> StaticValidator<T> for SourcesValidator<P, L>
where
    P: SourceConfigProfile,
    T: Borrow<Vec<SourceConfig<P>>>,
    L: SourceKindLabel,
{
    fn validate_static(value: &T) -> Result<(), String> {
        let value = value.borrow();
        let mut encountered_uri = unordered_set!();

        for item in value {
            match item {
                SourceConfig::Local(_) => {
                    // do nothing with local sources
                }
                SourceConfig::Git(git) => {
                    if !encountered_uri.insert(git.uri.as_str()) {
                        return Err(format!(
                            "Duplicate {label} source git uri found: {}\nEach {label} source git uri must be unique",
                            git.uri,
                            label = L::LABEL,
                        ));
                    }
                }
                SourceConfig::Registry(_) => {
                    // registry sources are never constructed today
                }
            }
        }

        Ok(())
    }
}

declare_pipeline!(
    module: validate_generator_sources,
    target: Vec<SourceConfig<()>>,
    stages: [SourcesValidator<(), GeneratorLabel>],
);

declare_pipeline!(
    module: validate_tool_sources,
    target: Vec<SourceConfig<()>>,
    stages: [SourcesValidator<(), ToolLabel>],
);

#[derive(Debug, Clone, Copy, Default)]
struct ProjectionSourcesValidator;

impl<T: Borrow<Vec<SourceConfig<ProjectionProfile>>>> Validate<T>
    for ProjectionSourcesValidator
{
    fn validate(value: &T) -> Result<(), String> {
        Self::validate_static(value)
    }
}

impl<T: Borrow<Vec<SourceConfig<ProjectionProfile>>>> StaticValidator<T>
    for ProjectionSourcesValidator
{
    fn validate_static(value: &T) -> Result<(), String> {
        let sources = value.borrow();

        // Reuse the shared git-uri dedup for projection sources.
        SourcesValidator::<ProjectionProfile, ProjectionLabel>::validate_static(
            sources,
        )?;

        let mut encountered_id = unordered_set!();
        for source in sources {
            let Some(id) = source.declared_id() else {
                continue;
            };

            if !encountered_id.insert(id) {
                return Err(format!(
                    "Duplicate projection source id found: {id}\nEach projection source id must be unique"
                ));
            }
        }

        Ok(())
    }
}

declare_pipeline!(
    module: validate_projection_sources,
    target: Vec<SourceConfig<ProjectionProfile>>,
    stages: [ProjectionSourcesValidator],
);

#[derive(Debug, Clone, Copy, Default)]
struct PackSourcesValidator;

impl<T: Borrow<Vec<SourceConfig<PackProfile>>>> Validate<T>
    for PackSourcesValidator
{
    fn validate(value: &T) -> Result<(), String> {
        Self::validate_static(value)
    }
}

impl<T: Borrow<Vec<SourceConfig<PackProfile>>>> StaticValidator<T>
    for PackSourcesValidator
{
    fn validate_static(value: &T) -> Result<(), String> {
        let sources = value.borrow();

        // Reuse the shared git-uri dedup for pack sources.
        SourcesValidator::<PackProfile, PackLabel>::validate_static(sources)?;

        let mut encountered_id = unordered_set!();
        for source in sources {
            let Some(id) = source.declared_id() else {
                continue;
            };

            if !encountered_id.insert(id) {
                return Err(format!(
                    "Duplicate pack source id found: {id}\nEach pack source id must be unique"
                ));
            }
        }

        Ok(())
    }
}

declare_pipeline!(
    module: validate_pack_sources,
    target: Vec<SourceConfig<PackProfile>>,
    stages: [PackSourcesValidator],
);

#[derive(Debug, Clone, Copy, Default)]
struct SourceNameValidator;

static SOURCE_NAME_REGEX: &Lazy<Regex> =
    regex!(r"^(?:@[a-zA-Z0-9._-]+/)?[a-zA-Z0-9._-]+$");

impl<T: Borrow<String>> Validate<T> for SourceNameValidator {
    fn validate(value: &T) -> Result<(), String> {
        Self::validate_static(value)
    }
}

impl<T: Borrow<String>> StaticValidator<T> for SourceNameValidator {
    fn validate_static(value: &T) -> Result<(), String> {
        let value = value.borrow();

        if !SOURCE_NAME_REGEX.is_match(value) {
            return Err(format!("Invalid source name format: {value}"));
        }

        Ok(())
    }
}

declare_pipeline!(
    module: validate_source_name,
    target: String,
    stages: [SourceNameValidator],
);

#[cfg(test)]
mod tests {
    use super::*;

    fn git_source(uri: &str) -> SourceConfig<()> {
        SourceConfig::Git(crate::GitSource {
            uri: uri.parse().unwrap(),
            rev: "main".to_owned(),
            base: (),
            extra: (),
        })
    }

    #[test]
    fn source_name_matches_validate_static() {
        for value in ["@org/name", "name", "", "bad name"] {
            let value = value.to_string();
            assert_eq!(
                SourceNameValidator::validate_static(&value),
                SourceNameValidator::validate(&value)
            );
        }
    }

    #[test]
    fn sources_match_validate_static() {
        let empty: Vec<SourceConfig<()>> = Vec::new();
        assert_eq!(
            SourcesValidator::<(), GeneratorLabel>::validate_static(&empty),
            SourcesValidator::<(), GeneratorLabel>::validate(&empty)
        );

        let duplicate = vec![
            git_source("https://example.com/repo"),
            git_source("https://example.com/repo"),
        ];
        assert_eq!(
            SourcesValidator::<(), GeneratorLabel>::validate_static(&duplicate),
            SourcesValidator::<(), GeneratorLabel>::validate(&duplicate)
        );
        assert!(
            SourcesValidator::<(), GeneratorLabel>::validate(&duplicate)
                .is_err()
        );
    }

    #[test]
    fn projection_and_pack_match_validate_static_on_empty() {
        let projection: Vec<SourceConfig<ProjectionProfile>> = Vec::new();
        assert_eq!(
            ProjectionSourcesValidator::validate_static(&projection),
            ProjectionSourcesValidator::validate(&projection)
        );

        let pack: Vec<SourceConfig<PackProfile>> = Vec::new();
        assert_eq!(
            PackSourcesValidator::validate_static(&pack),
            PackSourcesValidator::validate(&pack)
        );
    }
}
