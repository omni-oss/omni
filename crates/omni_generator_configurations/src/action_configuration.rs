use std::path::PathBuf;

use crate::{
    Generator, OmniPath,
    validators::{
        validate_regex, validate_target_path, validate_umap_serde_json,
        validate_umap_target_path,
    },
};
use derive_more::PartialEq;
use derive_new::new;
use garde::Validate;
use maps::{Map, UnorderedMap};
use omni_capabilities::CapabilityPolicyConfig;
use omni_glob_config::GlobConfig;
use omni_serde_validators::tera_expr::validate_tera_expr;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use strum::{
    AsRefStr, Display, EnumCount, EnumDiscriminants, EnumIs, EnumIter,
    EnumString, IntoStaticStr, VariantArray,
};

#[derive(
    Deserialize, Serialize, JsonSchema, Clone, Debug, PartialEq, Validate, new,
)]
#[garde(allow_unvalidated)]
pub struct BaseActionConfiguration {
    /// Accepts a tera template that should evaluate to boolean that determines if the action should be executed.
    ///
    /// Available Context
    /// - `inputs`: A dictionary containing the values of the prompts that were asked previously.
    /// - `env`: A dictionary containing the environment variables available for the output directory.
    #[serde(
        default,
        deserialize_with = "validate_tera_expr::option::deserialize",
        skip_serializing_if = "Option::is_none"
    )]
    pub r#if: Option<String>,

    /// Accepts a tera template that should evaluate to a string that will be used as a name for the action.
    /// Should be unique within the same action group.
    ///
    /// Available Context
    /// - `inputs`: A dictionary containing the values of the prompts that were asked previously.
    /// - `env`: A dictionary containing the environment variables available for the output directory.
    #[serde(
        default,
        deserialize_with = "validate_tera_expr::option::deserialize",
        skip_serializing_if = "Option::is_none"
    )]
    pub name: Option<String>,

    /// Accepts a tera template that should evaluate to a string that will be used as a progress message.
    ///
    /// Available Context
    /// - `inputs`: A dictionary containing the values of the prompts that were asked previously.
    /// - `env`: A dictionary containing the environment variables available for the output directory.
    #[serde(
        default,
        deserialize_with = "validate_tera_expr::option::deserialize",
        skip_serializing_if = "Option::is_none"
    )]
    pub in_progress_message: Option<String>,

    /// Accepts a tera template that should evaluate to a string that will be used as a success message.
    ///
    /// Available Context
    /// - `inputs`: A dictionary containing the values of the prompts that were asked previously.
    /// - `env`: A dictionary containing the environment variables available for the output directory.
    #[serde(
        default,
        deserialize_with = "validate_tera_expr::option::deserialize",
        skip_serializing_if = "Option::is_none"
    )]
    pub success_message: Option<String>,

    /// Accepts a tera template that should evaluate to a string that will be used as a failure message.
    ///
    /// Available Context
    /// - `inputs`: A dictionary containing the values of the prompts that were asked previously.
    /// - `env`: A dictionary containing the environment variables available for the output directory.
    /// - `error`: A string containing the error message that was returned by the action.
    #[serde(
        default,
        deserialize_with = "validate_tera_expr::option::deserialize",
        skip_serializing_if = "Option::is_none"
    )]
    pub error_message: Option<String>,
}

#[derive(
    Deserialize, Serialize, JsonSchema, Clone, Debug, PartialEq, Validate, new,
)]
#[garde(allow_unvalidated)]
pub struct CommonAddConfiguration {
    /// How to handle overwriting existing files.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overwrite: Option<OverwriteConfiguration>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,

    #[serde(
        default,
        deserialize_with = "validate_umap_serde_json::deserialize"
    )]
    pub data: UnorderedMap<String, serde_json::Value>,

    // Whether to render the content as template before writing it to the file.
    #[new(into)]
    #[serde(default = "default_true")]
    pub render: bool,
}

#[derive(
    Deserialize, Serialize, JsonSchema, Clone, Debug, PartialEq, Validate, new,
)]
#[garde(allow_unvalidated)]
#[serde(deny_unknown_fields)]
pub struct BaseAddActionConfiguration {
    #[serde(flatten)]
    pub base: BaseActionConfiguration,

    #[serde(flatten, default)]
    pub common: CommonAddConfiguration,
}

#[derive(
    Deserialize, Serialize, JsonSchema, Clone, Debug, PartialEq, Validate, new,
)]
#[garde(allow_unvalidated)]
pub struct AddActionConfiguration {
    #[serde(flatten)]
    pub base: BaseAddActionConfiguration,

    /// Provide a single template file to add, does not support glob patterns.
    #[new(into)]
    pub file: PathBuf,

    /// If provided, it will be stripped from the file names of the template files.
    /// If absent, use the generator's directory as the base path.
    #[new(into)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_path: Option<PathBuf>,

    /// Disregard the folder structure of the template files and flatten them into write them into a single directory.
    #[new(into)]
    #[serde(default)]
    pub flatten: bool,
}

#[derive(
    Deserialize, Serialize, JsonSchema, Clone, Debug, PartialEq, Validate, new,
)]
#[garde(allow_unvalidated)]
/// Use an single inline template and write it to a file.
pub struct AddContentActionConfiguration {
    #[serde(flatten)]
    pub base: BaseAddActionConfiguration,

    /// Accepts an inline tera template that will be evaluated to a string that will be used to produce the file.
    #[new(into)]
    #[serde(deserialize_with = "validate_tera_expr::deserialize")]
    pub content: String,

    /// The path of the file to write to. Will be resolved relative to the output directory.
    #[new(into)]
    pub output_path: PathBuf,
}

#[derive(
    Deserialize, Serialize, JsonSchema, Clone, Debug, PartialEq, Validate, new,
)]
#[garde(allow_unvalidated)]
pub struct AddManyActionConfiguration {
    #[serde(flatten)]
    pub base: BaseAddActionConfiguration,

    /// Template files to add, one of three forms: a single glob, a list of
    /// globs, or an object with `include` and `exclude` lists. The single and
    /// list forms are include-only. A file is added when it matches an
    /// `include` glob and no `exclude` glob; `exclude` always wins regardless
    /// of order. A leading `!` is a literal character.
    pub files: GlobConfig<PathBuf>,

    /// Disregard the folder structure of the template files and flatten them into write them into a single directory.
    #[serde(default)]
    pub flatten: bool,

    /// If provided, it will be stripped from the file names of the template files.
    /// If absent, use the generator's directory as the base path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_path: Option<PathBuf>,
}

#[derive(
    Deserialize, Serialize, JsonSchema, Clone, Debug, PartialEq, Validate, new,
)]
#[garde(allow_unvalidated)]
#[serde(deny_unknown_fields)]
pub struct RunGeneratorActionConfiguration {
    #[serde(flatten)]
    pub base: BaseActionConfiguration,

    #[serde(alias = "gen")]
    pub generator: String,

    #[serde(default)]
    pub input_values: InputValuesConfiguration,

    #[serde(default)]
    pub args: UnorderedMap<String, serde_json::Value>,

    /// Override the output directory for the generator. If relative, it will be resolved to the output directory of the calling generator.
    /// If not provided, defaults to the current output directory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[serde(deserialize_with = "validate_target_path::option::deserialize")]
    pub output_dir: Option<OmniPath>,

    /// Target directories to place the generated files.
    /// Overrides the targets in the generator configuration.
    #[serde(deserialize_with = "validate_umap_target_path::deserialize")]
    #[serde(default)]
    pub targets: UnorderedMap<String, OmniPath>,
}

#[derive(
    Deserialize, Serialize, JsonSchema, Clone, Debug, PartialEq, Validate, new,
)]
#[garde(allow_unvalidated)]
pub struct CommonModifyConfiguration {
    pub target: String,

    #[serde(
        default,
        deserialize_with = "validate_umap_serde_json::deserialize"
    )]
    pub data: UnorderedMap<String, serde_json::Value>,

    // Whether to render the content as template before writing it to the file.
    #[new(into)]
    #[serde(default = "default_true")]
    pub render: bool,
}

#[derive(
    Deserialize, Serialize, JsonSchema, Clone, Debug, PartialEq, Validate, new,
)]
#[garde(allow_unvalidated)]
#[serde(deny_unknown_fields)]
pub struct ModifyInlineContentEntry {
    #[serde(deserialize_with = "validate_regex::deserialize")]
    pub pattern: String,

    #[serde(deserialize_with = "validate_tera_expr::deserialize")]
    pub content: String,
}

#[derive(
    Deserialize, Serialize, JsonSchema, Clone, Debug, PartialEq, Validate, new,
)]
#[garde(allow_unvalidated)]
#[serde(deny_unknown_fields)]
pub struct ModifyFileContentEntry {
    #[serde(deserialize_with = "validate_regex::deserialize")]
    pub pattern: String,

    /// Content will be loaded from the file at the path specified.
    pub file: PathBuf,
}

#[derive(
    Deserialize, Serialize, JsonSchema, Clone, Debug, PartialEq, Validate, new,
)]
#[garde(allow_unvalidated)]
#[serde(deny_unknown_fields)]
pub struct ModifyActionConfiguration {
    #[serde(flatten)]
    pub base: BaseActionConfiguration,

    #[serde(flatten)]
    pub common: CommonModifyConfiguration,

    pub entries: Vec<ModifyFileContentEntry>,
}

#[derive(
    Deserialize, Serialize, JsonSchema, Clone, Debug, PartialEq, Validate, new,
)]
#[garde(allow_unvalidated)]
#[serde(deny_unknown_fields)]
pub struct ModifyContentActionConfiguration {
    #[serde(flatten)]
    pub base: BaseActionConfiguration,

    #[serde(flatten)]
    pub common: CommonModifyConfiguration,

    pub entries: Vec<ModifyInlineContentEntry>,
}

#[derive(
    Deserialize, Serialize, JsonSchema, Clone, Debug, PartialEq, Validate, new,
)]
#[garde(allow_unvalidated)]
pub struct CommonInsertConfiguration {
    #[serde(default = "default_separator")]
    pub separator: String,

    #[serde(default = "default_unique")]
    pub unique: bool,

    #[serde(
        default,
        deserialize_with = "validate_umap_serde_json::deserialize"
    )]
    pub data: UnorderedMap<String, serde_json::Value>,

    pub target: String,

    // Whether to render the content as template before writing it to the file.
    #[new(into)]
    #[serde(default = "default_true")]
    pub render: bool,
}

fn default_separator() -> String {
    "\n".to_string()
}

fn default_unique() -> bool {
    true
}

#[derive(
    Deserialize, Serialize, JsonSchema, Clone, Debug, PartialEq, Validate, new,
)]
#[garde(allow_unvalidated)]
#[serde(deny_unknown_fields)]
pub struct AppendActionConfiguration {
    #[serde(flatten)]
    pub base: BaseActionConfiguration,

    #[serde(flatten)]
    pub common: CommonInsertConfiguration,

    pub entries: Vec<InsertFileContentEntry>,
}

#[derive(
    Deserialize, Serialize, JsonSchema, Clone, Debug, PartialEq, Validate, new,
)]
#[garde(allow_unvalidated)]
#[serde(deny_unknown_fields)]
pub struct InsertInlineContentEntry {
    #[serde(deserialize_with = "validate_regex::deserialize")]
    pub pattern: String,

    #[serde(deserialize_with = "validate_tera_expr::deserialize")]
    pub content: String,
}

#[derive(
    Deserialize, Serialize, JsonSchema, Clone, Debug, PartialEq, Validate, new,
)]
#[garde(allow_unvalidated)]
#[serde(deny_unknown_fields)]
pub struct InsertFileContentEntry {
    #[serde(deserialize_with = "validate_regex::deserialize")]
    pub pattern: String,

    /// Content will be loaded from the file at the path specified.
    pub file: PathBuf,
}

#[derive(
    Deserialize, Serialize, JsonSchema, Clone, Debug, PartialEq, Validate, new,
)]
#[garde(allow_unvalidated)]
#[serde(deny_unknown_fields)]
pub struct AppendContentActionConfiguration {
    #[serde(flatten)]
    pub base: BaseActionConfiguration,

    #[serde(flatten)]
    pub common: CommonInsertConfiguration,

    pub entries: Vec<InsertInlineContentEntry>,
}

#[derive(
    Deserialize, Serialize, JsonSchema, Clone, Debug, PartialEq, Validate, new,
)]
#[garde(allow_unvalidated)]
#[serde(deny_unknown_fields)]
pub struct PrependActionConfiguration {
    #[serde(flatten)]
    pub base: BaseActionConfiguration,

    #[serde(flatten)]
    pub common: CommonInsertConfiguration,

    pub entries: Vec<InsertFileContentEntry>,
}

#[derive(
    Deserialize, Serialize, JsonSchema, Clone, Debug, PartialEq, Validate, new,
)]
#[garde(allow_unvalidated)]
#[serde(deny_unknown_fields)]
pub struct PrependContentActionConfiguration {
    #[serde(flatten)]
    pub base: BaseActionConfiguration,

    #[serde(flatten)]
    pub common: CommonInsertConfiguration,

    pub entries: Vec<InsertInlineContentEntry>,
}

fn default_true() -> bool {
    true
}

#[derive(
    Deserialize, Serialize, JsonSchema, Clone, Debug, PartialEq, Validate, new,
)]
#[garde(allow_unvalidated)]
pub struct CommonRunCustomActionConfiguration {
    /// By default, running this type of action is not supported in dry run mode.
    /// If set to true, this action will be run even in dry run mode.
    #[serde(default)]
    pub supports_dry_run: bool,

    /// Will be used as the working directory for the action execution.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,

    /// Additional environment variables to expose to the script/command.
    #[serde(default)]
    pub env: Map<String, String>,

    /// Show stdout and stderr from the action.
    #[serde(default = "default_true")]
    pub show_output: bool,
}

#[derive(
    Deserialize, Serialize, JsonSchema, Clone, Debug, PartialEq, Validate, new,
)]
#[garde(allow_unvalidated)]
#[serde(deny_unknown_fields)]
pub struct RunCommandActionConfiguration {
    #[serde(flatten)]
    pub base: BaseActionConfiguration,

    /// The command to run.
    #[serde(deserialize_with = "validate_tera_expr::deserialize")]
    pub command: String,

    #[serde(flatten)]
    pub common: CommonRunCustomActionConfiguration,
}

#[derive(
    Deserialize, Serialize, JsonSchema, Clone, Debug, PartialEq, Validate, new,
)]
#[garde(allow_unvalidated)]
#[serde(deny_unknown_fields)]
/// Transform a single file's contents by piping them through a command,
/// replacing the file's contents with the command's standard output.
pub struct TransformActionConfiguration {
    #[serde(flatten)]
    pub base: BaseActionConfiguration,

    /// The command to transform the file with. The file's current contents are
    /// written to the command's standard input, and its standard output (when
    /// the command exits successfully) becomes the file's new contents.
    /// The path of the file being processed is exposed to the command via the
    /// `FILEPATH` environment variable.
    #[serde(deserialize_with = "validate_tera_expr::deserialize")]
    pub command: String,

    /// The file whose contents should be transformed. Does not support glob
    /// patterns. Resolved relative to the output directory.
    #[new(into)]
    pub file: PathBuf,

    #[serde(flatten)]
    pub common: CommonRunCustomActionConfiguration,
}

#[derive(
    Deserialize, Serialize, JsonSchema, Clone, Debug, PartialEq, Validate, new,
)]
#[garde(allow_unvalidated)]
#[serde(deny_unknown_fields)]
/// Transform the contents of every file matching a set of glob patterns by
/// piping them through a command, replacing each matched file's contents with
/// the command's standard output.
pub struct TransformManyActionConfiguration {
    #[serde(flatten)]
    pub base: BaseActionConfiguration,

    /// The command to transform each file with. Each file's current contents
    /// are written to the command's standard input, and its standard output
    /// (when the command exits successfully) becomes that file's new contents.
    /// The path of the file being processed is exposed to the command via the
    /// `FILEPATH` environment variable.
    #[serde(deserialize_with = "validate_tera_expr::deserialize")]
    pub command: String,

    /// Globs matched against the files that have pending writes in the current
    /// generation, resolved relative to the output directory. One of three
    /// forms: a single glob, a list of globs, or an object with `include` and
    /// `exclude` lists. The single and list forms are include-only. A file is
    /// transformed when it matches an `include` glob and no `exclude` glob;
    /// `exclude` always wins regardless of order. A leading `!` is a literal
    /// character.
    pub files: GlobConfig<PathBuf>,

    #[serde(flatten)]
    pub common: CommonRunCustomActionConfiguration,
}

#[derive(
    Deserialize, Serialize, JsonSchema, Clone, Debug, PartialEq, Validate, new,
)]
#[garde(allow_unvalidated)]
#[serde(deny_unknown_fields)]
pub struct RunJavaScriptActionConfiguration {
    #[serde(flatten)]
    pub base: BaseActionConfiguration,

    /// Arbitrary data passed to the script. String values (recursively) are
    /// rendered against the generator's template context before being sent.
    #[serde(default)]
    pub data: serde_json::Value,

    #[serde(default)]
    pub runtime: JsRuntimeOption,

    /// The path of the file to run.
    pub script: PathBuf,

    /// Action-level capability policy for this script (`{ rules, strictness }`).
    /// The `rules` are folded into the cascade *after* the workspace floor and
    /// the generator's own rules, so they can only further narrow authority for
    /// this one action (deny-dominant). The action's `strictness` combines
    /// most-severe with the enclosing workspace/generator stances.
    #[serde(default)]
    pub capabilities: CapabilityPolicyConfig<Generator>,
}

/// Which JavaScript runtime to launch a generator's script with.
///
/// **Only [`Deno`](Self::Deno) is currently fully supported, and it is the
/// recommended choice on every platform.** Deno is the sole runtime whose
/// sandboxing — filesystem, network, environment, and child-process
/// confinement — omni can enforce safely and consistently across Linux, macOS,
/// and Windows today. [`Auto`](Self::Auto) (the default) probes `PATH` and
/// prefers Deno.
///
/// `node` and `bun` are still accepted for compatibility, but they are
/// **experimental and discouraged**: their confinement is incomplete or
/// platform-dependent (native permission flags are missing or partial, and
/// several OS-level floors are not yet available for them). Forcing either
/// runtime emits a warning at run time. They are deliberately omitted from the
/// JSON schema so editors do not suggest them, but the values remain valid if
/// you explicitly opt in.
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    Default,
    Deserialize,
    Serialize,
    JsonSchema,
)]
#[serde(rename_all = "kebab-case")]
pub enum JsRuntimeOption {
    /// The Deno runtime — the recommended, fully-confined runtime on all
    /// platforms.
    Deno,
    /// The Node.js runtime. **Experimental and discouraged:** confinement is
    /// incomplete on some platforms, so forcing it emits a warning. Hidden
    /// from the JSON schema; still accepted if set explicitly.
    #[schemars(skip)]
    Node,
    /// The Bun runtime. **Experimental and discouraged:** it has no native
    /// permission model and runs largely unconfined, so forcing it emits a
    /// warning. Hidden from the JSON schema; still accepted if set explicitly.
    #[schemars(skip)]
    Bun,
    /// Auto-detect a supported runtime on `PATH`, preferring Deno.
    #[default]
    Auto,
}

#[derive(
    Deserialize,
    Serialize,
    JsonSchema,
    Clone,
    Debug,
    PartialEq,
    Validate,
    new,
    Default,
)]
#[garde(allow_unvalidated)]
#[serde(deny_unknown_fields)]
pub struct InputValuesConfiguration {
    #[serde(default)]
    pub forward: ForwardInputValuesConfiguration,
    #[serde(default)]
    pub values: UnorderedMap<String, InputValue>,
}

#[derive(
    Deserialize, Serialize, JsonSchema, Clone, Debug, PartialEq, Validate, new,
)]
#[garde(allow_unvalidated)]
#[serde(untagged)]
pub enum InputValue {
    Integer(i64),
    Float(f64),
    Boolean(bool),
    String(String),
    List(Vec<InputValue>),
}

#[derive(
    Deserialize, Serialize, JsonSchema, Clone, Debug, PartialEq, Validate, new,
)]
#[garde(allow_unvalidated)]
#[serde(untagged)]
pub enum ForwardInputValuesConfiguration {
    ForAll(ForAllInputValuesConfiguration),
    Selected(Vec<String>),
}

impl Default for ForwardInputValuesConfiguration {
    fn default() -> Self {
        ForwardInputValuesConfiguration::ForAll(
            ForAllInputValuesConfiguration::None,
        )
    }
}

#[derive(
    Deserialize,
    Serialize,
    JsonSchema,
    Clone,
    Debug,
    PartialEq,
    Validate,
    new,
    Default,
)]
#[serde(rename_all = "kebab-case")]
#[garde(allow_unvalidated)]
pub enum ForAllInputValuesConfiguration {
    All,
    #[default]
    None,
}

#[derive(
    Deserialize,
    Serialize,
    JsonSchema,
    Clone,
    Debug,
    PartialEq,
    Validate,
    EnumDiscriminants,
    new,
)]
#[garde(allow_unvalidated)]
#[serde(rename_all = "kebab-case")]
#[serde(tag = "type")]
#[strum_discriminants(
    vis(pub),
    name(ActionConfigurationType),
    derive(
        Display,
        Serialize,
        Deserialize,
        JsonSchema,
        PartialOrd,
        Hash,
        Ord,
        EnumString,
        AsRefStr,
        IntoStaticStr,
    ),
    serde(rename_all = "kebab-case")
)]
pub enum ActionConfiguration {
    /// Add a single file specified by a template file
    #[strum_discriminants(strum(serialize = "add"))]
    Add {
        #[serde(flatten)]
        action: AddActionConfiguration,
    },

    /// Add a single file specified by an inline template in the configuration
    #[strum_discriminants(strum(serialize = "add-content"))]
    AddContent {
        #[serde(flatten)]
        action: AddContentActionConfiguration,
    },

    /// Add multiple files specified by a list of template files, accepts glob patterns
    #[strum_discriminants(strum(serialize = "add-many"))]
    AddMany {
        #[serde(flatten)]
        action: AddManyActionConfiguration,
    },

    /// Run a generator
    #[strum_discriminants(strum(serialize = "run-generator"))]
    RunGenerator {
        #[serde(flatten)]
        action: RunGeneratorActionConfiguration,
    },

    /// Replace a text using a tera template
    #[strum_discriminants(strum(serialize = "modify"))]
    Modify {
        #[serde(flatten)]
        action: ModifyActionConfiguration,
    },

    /// Replace a text using a tera template
    #[strum_discriminants(strum(serialize = "modify-content"))]
    ModifyContent {
        #[serde(flatten)]
        action: ModifyContentActionConfiguration,
    },

    /// Append a text rendered from a tera template loaded from a file after a line matching a regex pattern
    #[strum_discriminants(strum(serialize = "append"))]
    Append {
        #[serde(flatten)]
        action: AppendActionConfiguration,
    },

    /// Append a text rendered from a tera template after a line matching a regex pattern
    #[strum_discriminants(strum(serialize = "append-content"))]
    AppendContent {
        #[serde(flatten)]
        action: AppendContentActionConfiguration,
    },

    /// Prepend a text rendered from a tera template loaded from a file before a line matching a regex pattern
    #[strum_discriminants(strum(serialize = "prepend"))]
    Prepend {
        #[serde(flatten)]
        action: PrependActionConfiguration,
    },

    /// Prepend a text rendered from a tera template before a line matching a regex pattern
    #[strum_discriminants(strum(serialize = "prepend-content"))]
    PrependContent {
        #[serde(flatten)]
        action: PrependContentActionConfiguration,
    },

    /// Transform a single file's contents by piping them through a command,
    /// replacing the file with the command's standard output.
    #[strum_discriminants(strum(serialize = "transform"))]
    Transform {
        #[serde(flatten)]
        action: TransformActionConfiguration,
    },

    /// Transform the contents of every file matching a set of glob patterns by
    /// piping them through a command, replacing each file with the command's
    /// standard output.
    #[strum_discriminants(strum(serialize = "transform-many"))]
    TransformMany {
        #[serde(flatten)]
        action: TransformManyActionConfiguration,
    },

    /// Run a custom command
    /// Hidden for now since it's not fully implemented.
    #[serde(skip)]
    #[strum_discriminants(strum(serialize = "run-command"))]
    RunCommand {
        #[serde(flatten)]
        action: RunCommandActionConfiguration,
    },

    /// Run a custom JavaScript program against the generator's transactional
    /// file system via the bridge service runner.
    #[strum_discriminants(strum(serialize = "run-javascript"))]
    #[serde(rename = "run-javascript", alias = "run-js")]
    RunJavaScript {
        #[serde(flatten)]
        action: RunJavaScriptActionConfiguration,
    },
}

impl ActionConfiguration {
    /// Returns the [`BaseActionConfiguration`] shared by every action variant,
    /// transparently reaching through the extra nesting that the `add*`
    /// variants introduce via [`BaseAddActionConfiguration`].
    pub fn base(&self) -> &BaseActionConfiguration {
        match self {
            ActionConfiguration::Add { action } => &action.base.base,
            ActionConfiguration::AddContent { action } => &action.base.base,
            ActionConfiguration::AddMany { action } => &action.base.base,
            ActionConfiguration::RunGenerator { action } => &action.base,
            ActionConfiguration::Modify { action } => &action.base,
            ActionConfiguration::ModifyContent { action } => &action.base,
            ActionConfiguration::Append { action } => &action.base,
            ActionConfiguration::AppendContent { action } => &action.base,
            ActionConfiguration::Prepend { action } => &action.base,
            ActionConfiguration::PrependContent { action } => &action.base,
            ActionConfiguration::Transform { action } => &action.base,
            ActionConfiguration::TransformMany { action } => &action.base,
            ActionConfiguration::RunCommand { action } => &action.base,
            ActionConfiguration::RunJavaScript { action } => &action.base,
        }
    }
}

#[derive(
    Deserialize,
    Serialize,
    JsonSchema,
    Clone,
    Debug,
    PartialEq,
    Validate,
    Default,
    EnumIs,
    Copy,
    Display,
    EnumIter,
    EnumString,
    EnumCount,
    VariantArray,
)]
#[serde(rename_all = "kebab-case")]
pub enum OverwriteConfiguration {
    /// Prompt the user to confirm overwriting existing files.
    #[default]
    #[strum(serialize = "prompt")]
    Prompt,

    /// Always overwrite existing files.
    #[strum(serialize = "always")]
    Always,

    /// Never overwrite existing files.
    #[strum(serialize = "never")]
    Never,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Regression test: `add*` actions must accept the fields that come from
    /// the deeply-flattened `CommonAddConfiguration` (`target`, `overwrite`,
    /// `data`, `render`). These were wrongly rejected while
    /// `deny_unknown_fields` sat on the leaf structs, because serde only
    /// expands `flatten` one level when building the known-field set.
    #[test]
    fn add_content_accepts_common_fields() {
        let json = r#"{
            "type": "add-content",
            "content": "hello",
            "output_path": "out.txt",
            "target": "my-target",
            "overwrite": "always",
            "render": false,
            "data": { "a": 1 }
        }"#;

        let action: ActionConfiguration = serde_json::from_str(json)
            .expect("add-content should accept common add fields");

        match action {
            ActionConfiguration::AddContent { action } => {
                assert_eq!(action.output_path, PathBuf::from("out.txt"));
                assert_eq!(
                    action.base.common.target.as_deref(),
                    Some("my-target")
                );
                assert_eq!(
                    action.base.common.overwrite,
                    Some(OverwriteConfiguration::Always)
                );
                assert!(!action.base.common.render);
            }
            other => panic!("unexpected variant: {other:?}"),
        }
    }

    /// Strict validation must still reject genuinely unknown fields.
    #[test]
    fn add_content_rejects_unknown_fields() {
        let json = r#"{
            "type": "add-content",
            "content": "hello",
            "output_path": "out.txt",
            "totally_bogus": true
        }"#;

        let result: Result<ActionConfiguration, _> = serde_json::from_str(json);
        assert!(
            result.is_err(),
            "unknown field should be rejected, got: {result:?}"
        );
    }

    /// The `add` variant reaches `BaseActionConfiguration` (`if`, `name`) and
    /// `CommonAddConfiguration` (`target`, `overwrite`) through TWO flatten
    /// hops: `AddActionConfiguration` -> `BaseAddActionConfiguration` -> those
    /// leaf structs. All must be accepted.
    #[test]
    fn add_accepts_deeply_nested_base_and_common_fields() {
        let json = r#"{
            "type": "add",
            "file": "template.txt",
            "name": "scaffold",
            "if": "true",
            "target": "src",
            "overwrite": "never"
        }"#;

        let action: ActionConfiguration =
            serde_json::from_str(json).expect("add should parse");

        match action {
            ActionConfiguration::Add { action } => {
                assert_eq!(action.file, PathBuf::from("template.txt"));
                assert_eq!(action.base.base.name.as_deref(), Some("scaffold"));
                assert!(action.base.base.r#if.is_some());
                assert_eq!(action.base.common.target.as_deref(), Some("src"));
                assert_eq!(
                    action.base.common.overwrite,
                    Some(OverwriteConfiguration::Never)
                );
            }
            other => panic!("unexpected variant: {other:?}"),
        }
    }

    #[test]
    fn add_rejects_unknown_field() {
        let json = r#"{"type":"add","file":"t.txt","bogus":true}"#;
        let result: Result<ActionConfiguration, _> = serde_json::from_str(json);
        assert!(
            result.is_err(),
            "unknown field should be rejected, got: {result:?}"
        );
    }

    /// `modify` uses the single-level two-flatten shape
    /// (`BaseActionConfiguration` + `CommonModifyConfiguration`). Flattened
    /// fields must be accepted and unknown keys rejected.
    #[test]
    fn modify_accepts_flattened_fields_and_rejects_unknown() {
        let json = r#"{
            "type": "modify",
            "name": "tweak",
            "target": "src/main.rs",
            "entries": [{"pattern": "foo", "file": "bar.txt"}]
        }"#;
        let action: ActionConfiguration =
            serde_json::from_str(json).expect("modify should parse");
        let ActionConfiguration::Modify { action } = action else {
            panic!("expected Modify variant")
        };
        assert_eq!(action.base.name.as_deref(), Some("tweak"));
        assert_eq!(action.common.target, "src/main.rs");
        assert_eq!(action.entries.len(), 1);

        let bad = r#"{"type":"modify","target":"x","entries":[],"bogus":1}"#;
        let result: Result<ActionConfiguration, _> = serde_json::from_str(bad);
        assert!(
            result.is_err(),
            "unknown field should be rejected, got: {result:?}"
        );
    }

    /// `InputValuesConfiguration` is `#[serde(deny_unknown_fields)]`; an unknown
    /// key nested inside `input_values` must be rejected.
    #[test]
    fn run_generator_input_values_rejects_unknown_field() {
        let json = r#"{"type":"run-generator","generator":"g","input_values":{"bogus":1}}"#;
        let result: Result<ActionConfiguration, _> = serde_json::from_str(json);
        assert!(
            result.is_err(),
            "unknown input_values field should be rejected, got: {result:?}"
        );
    }

    /// Minimal-valid JSON for every deserializable action variant, each
    /// additionally carrying a flattened `BaseActionConfiguration` field
    /// (`name`) plus, where applicable, a field from the variant's flattened
    /// `Common*` config. The `run-command` variant is `#[serde(skip)]` and so
    /// cannot be deserialized through the enum — it is intentionally omitted.
    const VALID_VARIANT_CASES: &[&str] = &[
        r#"{"type":"add","file":"t.txt","name":"n","target":"x"}"#,
        r#"{"type":"add-content","content":"c","output_path":"o.txt","name":"n","overwrite":"never"}"#,
        r#"{"type":"add-many","files":["a.txt"],"name":"n","target":"x"}"#,
        r#"{"type":"run-generator","generator":"g","name":"n"}"#,
        r#"{"type":"modify","target":"t","entries":[],"name":"n","render":false}"#,
        r#"{"type":"modify-content","target":"t","entries":[],"name":"n","render":false}"#,
        r#"{"type":"append","target":"t","entries":[],"name":"n","separator":","}"#,
        r#"{"type":"append-content","target":"t","entries":[],"name":"n","separator":","}"#,
        r#"{"type":"prepend","target":"t","entries":[],"name":"n","separator":","}"#,
        r#"{"type":"prepend-content","target":"t","entries":[],"name":"n","separator":","}"#,
        r#"{"type":"transform","command":"cmd","file":"f.txt","name":"n","show_output":false}"#,
        r#"{"type":"transform-many","command":"cmd","files":["*.txt"],"name":"n","show_output":false}"#,
        r#"{"type":"run-javascript","script":"s.js","name":"n"}"#,
    ];

    /// Every action variant flattens `BaseActionConfiguration` (directly, or
    /// through `BaseAddActionConfiguration` for the `add*` family). The
    /// flattened `name` — and any flattened `Common*` field in the case — must
    /// be accepted rather than rejected by `deny_unknown_fields`.
    #[test]
    fn all_variants_accept_flattened_fields() {
        for json in VALID_VARIANT_CASES {
            let action: ActionConfiguration = serde_json::from_str(json)
                .unwrap_or_else(|e| panic!("{json} should parse: {e}"));
            assert_eq!(
                action.base().name.as_deref(),
                Some("n"),
                "flattened `name` not respected for {json}"
            );
        }
    }

    /// Every deserializable action variant is `#[serde(deny_unknown_fields)]`
    /// (via `BaseAddActionConfiguration` for the `add*` family), so an
    /// unrecognized key must be rejected regardless of which variant, and
    /// regardless of how deeply the recognized fields are flattened.
    #[test]
    fn all_variants_reject_unknown_field() {
        for base in VALID_VARIANT_CASES {
            // Splice a bogus key into the otherwise-valid object.
            let json = base.replacen('{', r#"{"totally_bogus":true,"#, 1);
            let result: Result<ActionConfiguration, _> =
                serde_json::from_str(&json);
            assert!(
                result.is_err(),
                "unknown field should be rejected for {json}"
            );
        }
    }

    /// Only `deno` and `auto` are advertised in the JSON schema; the
    /// experimental `node`/`bun` variants are `#[schemars(skip)]` so editors
    /// do not suggest them, even though they remain valid serde values.
    #[test]
    fn js_runtime_schema_hides_node_and_bun() {
        let schema = schemars::schema_for!(JsRuntimeOption);
        let value = serde_json::to_value(&schema).unwrap();
        // Collect the `const` value advertised by each `oneOf` subschema.
        let consts: Vec<String> = value["oneOf"]
            .as_array()
            .expect("schema should be a `oneOf` of string consts")
            .iter()
            .filter_map(|s| s["const"].as_str().map(str::to_owned))
            .collect();
        assert_eq!(
            consts,
            vec!["deno".to_string(), "auto".to_string()],
            "schema must advertise only `deno` and `auto`"
        );
    }

    /// The hidden variants stay deserializable so users can still force them.
    #[test]
    fn js_runtime_still_deserializes_hidden_variants() {
        assert_eq!(
            serde_json::from_str::<JsRuntimeOption>("\"deno\"").unwrap(),
            JsRuntimeOption::Deno
        );
        assert_eq!(
            serde_json::from_str::<JsRuntimeOption>("\"node\"").unwrap(),
            JsRuntimeOption::Node
        );
        assert_eq!(
            serde_json::from_str::<JsRuntimeOption>("\"bun\"").unwrap(),
            JsRuntimeOption::Bun
        );
        assert_eq!(
            serde_json::from_str::<JsRuntimeOption>("\"auto\"").unwrap(),
            JsRuntimeOption::Auto
        );
    }
}
