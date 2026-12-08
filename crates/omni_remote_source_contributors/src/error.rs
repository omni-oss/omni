use omni_input_view::InputError;
use omni_plugin_configurations::ManifestValidationError;
use strum::{EnumDiscriminants, IntoDiscriminant as _};

omni_codes::prefixes!("plugin_source");

/// A plugin source resolution or artifact-capture failure.
#[derive(Debug, thiserror::Error, omni_diagnostic::Diagnostic)]
#[error(transparent)]
#[diagnostic(forward)]
pub struct PluginSourceError(pub(crate) PluginSourceErrorInner);

impl PluginSourceError {
    pub(crate) fn new(inner: PluginSourceErrorInner) -> Self {
        Self(inner)
    }

    pub fn kind(&self) -> PluginSourceErrorKind {
        self.0.discriminant()
    }
}

impl<T: Into<PluginSourceErrorInner>> From<T> for PluginSourceError {
    fn from(inner: T) -> Self {
        Self(inner.into())
    }
}

#[derive(
    Debug, thiserror::Error, EnumDiscriminants, omni_diagnostic::Diagnostic,
)]
#[strum_discriminants(name(PluginSourceErrorKind), vis(pub))]
pub(crate) enum PluginSourceErrorInner {
    #[error("plugin source configuration is invalid: {message}")]
    #[diagnostic(
        code = "plugin_source.invalid_configuration",
        hint = "fix the `plugins` entry or its manifest"
    )]
    InvalidConfiguration { message: String },

    #[error(
        "plugin activation {activation} ({locator}) has no supported `plugin.omni.*` manifest in {root}"
    )]
    #[diagnostic(
        code = "plugin_source.manifest_missing",
        hint = "add exactly one plugin.omni.yml, .yaml, .json or .toml file in the selected artifact directory"
    )]
    ManifestMissing {
        activation: String,
        locator: String,
        root: String,
    },

    #[error(
        "plugin activation {activation} ({locator}) has more than one `plugin.omni.*` manifest in {root}: {manifests:?}"
    )]
    #[diagnostic(
        code = "plugin_source.manifest_ambiguous",
        hint = "keep exactly one plugin.omni.* manifest in the selected artifact directory"
    )]
    ManifestAmbiguous {
        activation: String,
        locator: String,
        root: String,
        manifests: Vec<String>,
    },

    #[error("cannot parse plugin manifest {path}: {message}")]
    #[diagnostic(
        code = "plugin_source.manifest_parse",
        hint = "fix the manifest syntax; the selected format is inferred from its extension"
    )]
    ManifestParse { path: String, message: String },

    #[error("plugin manifest {path} is invalid: {source}")]
    #[diagnostic(
        code = "plugin_source.manifest_invalid",
        hint = "fix the manifest declarations named in the error"
    )]
    ManifestInvalid {
        path: String,
        #[source]
        source: ManifestValidationError,
    },

    #[error(
        "plugin activation {activation} ({locator}) declares entry {entry}, which is missing from {root}"
    )]
    #[diagnostic(
        code = "plugin_source.entry_missing",
        hint = "add the declared entry file inside the artifact directory"
    )]
    EntryMissing {
        activation: String,
        locator: String,
        entry: String,
        root: String,
    },

    #[error("plugin {field} path {value:?} is not artifact-relative")]
    #[diagnostic(
        code = "plugin_source.path_escapes",
        hint = "use a relative path without `..`, backslashes, a drive prefix or a leading `/`"
    )]
    PathEscapes { field: String, value: String },

    #[error(
        "duplicate enabled plugin effective id `{id}`: {first} and {second}"
    )]
    #[diagnostic(
        code = "plugin_source.duplicate_id",
        hint = "give one activation a distinct explicit `id`"
    )]
    DuplicateId {
        id: String,
        first: String,
        second: String,
    },

    #[error("plugin source limits are too small: {message}")]
    #[diagnostic(
        code = "plugin_source.limits_too_small",
        hint = "raise the workspace `containment.limits.fs.read` values used for plugin source capture"
    )]
    LimitsTooSmall { message: String },

    #[error(
        "workspace enables {count} git plugin sources, above the limit of {max}"
    )]
    #[diagnostic(
        code = "plugin_source.too_many_sources",
        hint = "disable some `plugins` entries or split the workspace"
    )]
    TooManySources { count: usize, max: usize },

    #[error(
        "cannot materialize plugin source {locator} for {activation}: {source}"
    )]
    #[diagnostic(
        code = "plugin_source.materialize",
        hint = "check the source is reachable, or run `omni remote-sources install --plugins` while online to prefetch it"
    )]
    Materialize {
        activation: String,
        locator: String,
        #[source]
        source: omni_remote_source::error::Error,
    },

    #[error("{message}")]
    #[diagnostic(
        code = "plugin_source.not_installed",
        hint = "run `omni remote-sources install --plugins`"
    )]
    NotInstalled { message: String },

    #[error(
        "cannot capture plugin artifact {activation} ({locator}) at {root}: {source}"
    )]
    #[diagnostic(delegate = source)]
    Capture {
        activation: String,
        locator: String,
        root: String,
        #[source]
        source: InputError,
    },

    #[error("plugin artifact shape is invalid: {message}")]
    #[diagnostic(
        code = "plugin_source.invalid_artifact",
        hint = "fix the manifest entry or the captured module set"
    )]
    InvalidArtifact { message: String },
}

#[cfg(test)]
mod tests {
    use super::*;
    use omni_diagnostic::find;

    #[test]
    fn manifest_errors_use_the_plugin_source_code() {
        let error =
            PluginSourceError::new(PluginSourceErrorInner::ManifestMissing {
                activation: "plugins[0]".into(),
                locator: "local ./plugin".into(),
                root: "/ws/plugin".into(),
            });
        let report = eyre::Report::new(error);
        let diagnostic = find(&report).expect("diagnostic");
        assert_eq!(diagnostic.code(), "plugin_source.manifest_missing");
    }

    #[test]
    fn capture_errors_keep_the_input_view_code_and_wrapper_context() {
        let error = PluginSourceError::new(PluginSourceErrorInner::Capture {
            activation: "plugins[0]".into(),
            locator: "local ./plugin".into(),
            root: "/ws/plugin".into(),
            source: omni_input_view::InputError::ContainmentUnsupported,
        });
        let report = eyre::Report::new(error);
        let diagnostic = find(&report).expect("diagnostic");
        assert_eq!(diagnostic.code(), "input_view.containment_unsupported");
        let text = report.to_string();
        assert!(text.contains("plugins[0]"), "{text}");
        assert!(text.contains("local ./plugin"), "{text}");
    }
}
