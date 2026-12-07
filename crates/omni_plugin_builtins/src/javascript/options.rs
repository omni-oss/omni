//! Closed option records for `@omni/javascript`.

use std::collections::BTreeMap;

use omni_plugin::{ErrorKind, ProjectDiscoveryError};
use serde::Deserialize;
use serde_json::Value;

#[allow(dead_code)]
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct JsOptions {
    #[serde(default)]
    pub package_manager: Option<PackageManager>,
    #[serde(default)]
    pub scripts: Option<ScriptsOptions>,
    #[serde(default)]
    pub infer_project_edges: Option<bool>,
}

#[allow(dead_code)]
#[derive(Debug, Clone, Copy, Deserialize, strum::Display)]
#[serde(rename_all = "kebab-case")]
#[strum(serialize_all = "kebab-case")]
pub(crate) enum PackageManager {
    Npm,
    Yarn,
    Pnpm,
    Bun,
}

#[allow(dead_code)]
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ScriptsOptions {
    #[serde(default)]
    pub include: Option<AppendList>,
    #[serde(default)]
    pub exclude: Option<AppendList>,
}

#[allow(dead_code)]
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct AppendList {
    pub append: Vec<String>,
}

#[allow(clippy::result_large_err)]
pub(crate) fn parse(
    options: &BTreeMap<String, Value>,
) -> Result<JsOptions, ProjectDiscoveryError> {
    let value = Value::Object(options.clone().into_iter().collect());
    serde_json::from_value(value).map_err(|error| ProjectDiscoveryError {
        kind: ErrorKind::UnsupportedInput,
        message: format!("invalid `@omni/javascript` options: {error}"),
        root: None,
        path: None,
        detail: None,
        format: None,
        version: None,
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn valid_options_parse() {
        let options = BTreeMap::from([
            ("package_manager".to_owned(), json!("pnpm")),
            (
                "scripts".to_owned(),
                json!({"include": {"append": ["build"]}}),
            ),
            ("infer_project_edges".to_owned(), json!(false)),
        ]);
        let parsed = parse(&options).unwrap();
        assert!(matches!(parsed.package_manager, Some(PackageManager::Pnpm)));
        assert_eq!(parsed.infer_project_edges, Some(false));
    }

    #[test]
    fn unknown_options_operators_and_bad_managers_are_rejected() {
        for options in [
            BTreeMap::from([("unknown".to_owned(), json!(true))]),
            BTreeMap::from([(
                "scripts".to_owned(),
                json!({"include": {"replace": ["build"]}}),
            )]),
            BTreeMap::from([("package_manager".to_owned(), json!("deno"))]),
        ] {
            assert!(parse(&options).is_err(), "{options:?}");
        }
    }
}
