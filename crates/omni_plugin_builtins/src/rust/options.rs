//! Closed option records for `@omni/rust`.

use std::collections::BTreeMap;

use omni_plugin::{ErrorKind, ProjectDiscoveryError};
use serde::Deserialize;
use serde_json::Value;

#[allow(dead_code)]
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RustOptions {
    #[serde(default)]
    pub tasks: Option<TasksOptions>,
    #[serde(default)]
    pub infer_project_edges: Option<bool>,
}

#[allow(dead_code)]
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TasksOptions {
    pub append: Vec<RustTask>,
}

#[allow(dead_code)]
#[derive(Debug, Clone, Copy, Deserialize, strum::Display)]
#[serde(rename_all = "kebab-case")]
#[strum(serialize_all = "kebab-case")]
pub(crate) enum RustTask {
    Build,
    Check,
    Test,
}

#[allow(clippy::result_large_err)]
pub(crate) fn parse(
    options: &BTreeMap<String, Value>,
) -> Result<RustOptions, ProjectDiscoveryError> {
    let value = Value::Object(options.clone().into_iter().collect());
    serde_json::from_value(value).map_err(|error| ProjectDiscoveryError {
        kind: ErrorKind::UnsupportedInput,
        message: format!("invalid `@omni/rust` options: {error}"),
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
            ("tasks".to_owned(), json!({"append": ["build", "test"]})),
            ("infer_project_edges".to_owned(), json!(false)),
        ]);
        let parsed = parse(&options).unwrap();
        assert_eq!(parsed.infer_project_edges, Some(false));
        assert_eq!(parsed.tasks.unwrap().append.len(), 2);
    }

    #[test]
    fn unknown_tasks_and_operators_are_rejected() {
        for options in [
            BTreeMap::from([("unknown".to_owned(), json!(true))]),
            BTreeMap::from([(
                "tasks".to_owned(),
                json!({"append": ["clippy"]}),
            )]),
            BTreeMap::from([(
                "tasks".to_owned(),
                json!({"replace": ["build"]}),
            )]),
        ] {
            assert!(parse(&options).is_err(), "{options:?}");
        }
    }
}
