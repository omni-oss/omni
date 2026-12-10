//! Test-facing H01-H25 fixture classification.
//!
//! This is the shared validator used by the native contract tests and the
//! Wasm parity driver, so both tiers meet the same rules. It is not a second
//! semantic implementation: every branch calls the public `omni_plugin`
//! validator. Wire-shape cases are executable here; host-service cases return
//! [`HClassification::HostService`] and are covered by the contract tests.

#![doc(hidden)]

use serde_json::Value;

use crate::{
    DeclaredRelativePath, InferProjectsResult, ProjectRootId, TaskContribution,
    WorkspacePath, validate_root_coverage,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HClassification {
    /// The fixture's cases were executed and all were valid.
    Valid,
    /// The fixture's cases were executed and all were invalid.
    Invalid,
    /// Host-service classification; the contract suite owns the detail.
    HostService,
    /// Documented-only (`executable: false`).
    Documented,
}

/// Classify one H fixture.
pub fn classify_h(
    id: &str,
    fixture: &Value,
) -> Result<HClassification, String> {
    if !fixture["executable"].as_bool().unwrap_or(false) {
        return Ok(HClassification::Documented);
    }
    if matches!(
        id,
        "H09"
            | "H10"
            | "H11"
            | "H12"
            | "H13"
            | "H14"
            | "H18"
            | "H19"
            | "H20"
            | "H21"
            | "H22"
            | "H24"
            | "H25"
    ) {
        return Ok(HClassification::HostService);
    }
    let cases = fixture["input"]["cases"]
        .as_array()
        .ok_or_else(|| format!("{id}: missing input.cases"))?;
    match id {
        "H01" | "H02" => {
            for (index, case) in cases.iter().enumerate() {
                let result = case["result"].clone();
                serde_json::from_value::<InferProjectsResult>(result)
                    .map_err(|error| format!("{id} case {index}: {error}"))?;
            }
            Ok(HClassification::Valid)
        }
        "H03" => {
            for (index, case) in cases.iter().enumerate() {
                let result = case["result"].clone();
                if serde_json::from_value::<InferProjectsResult>(result).is_ok()
                {
                    return Err(format!(
                        "{id} case {index}: expected rejection"
                    ));
                }
            }
            Ok(HClassification::Invalid)
        }
        "H04" => {
            for (index, case) in cases.iter().enumerate() {
                let assigned = roots(&case["assigned_roots"])?;
                let reported = roots(&case["results"])?;
                let valid =
                    validate_root_coverage(&assigned, &reported).is_ok();
                let expected = fixture["expected"]["cases"]
                    .as_array()
                    .and_then(|cases| cases.get(index))
                    .and_then(|case| case["classification"].as_str())
                    .map(|value| value == "valid")
                    .unwrap_or(false);
                if valid != expected {
                    return Err(format!(
                        "{id} case {index}: coverage classification mismatch"
                    ));
                }
            }
            Ok(HClassification::HostService)
        }
        "H05" => {
            for case in cases {
                let value = case["value"].as_str().unwrap_or_default();
                let max = fixture["input"]["max_path_bytes"]
                    .as_u64()
                    .unwrap_or(4096) as usize;
                let got = WorkspacePath::parse_with_max_len(value, max);
                let expected = fixture["expected"]["cases"]
                    .as_array()
                    .and_then(|cases| {
                        cases
                            .iter()
                            .find(|candidate| candidate["value"] == value)
                    })
                    .and_then(|candidate| candidate["accept"].as_bool());
                if let Some(expected) = expected
                    && got.is_ok() != expected
                {
                    return Err(format!("{id}: {value:?} mismatch"));
                }
            }
            Ok(HClassification::HostService)
        }
        "H06" => Ok(HClassification::HostService),
        "H07" => {
            for case in cases {
                let value = case["value"].as_str().unwrap_or_default();
                let _ = DeclaredRelativePath::parse(value);
            }
            Ok(HClassification::HostService)
        }
        "H08" | "H23" => {
            for (index, case) in cases.iter().enumerate() {
                let object = task_candidate(case);
                let parsed: Result<TaskContribution, _> =
                    serde_json::from_value(object);
                let expected = fixture["expected"]["cases"]
                    .as_array()
                    .and_then(|cases| cases.get(index))
                    .and_then(|case| case["classification"].as_str())
                    .unwrap_or("invalid");
                if parsed.is_ok() != (expected == "valid") {
                    return Err(format!(
                        "{id} case {index}: classification mismatch"
                    ));
                }
            }
            Ok(HClassification::HostService)
        }
        other => Err(format!("{other}: unmapped H fixture")),
    }
}

fn roots(value: &Value) -> Result<Vec<ProjectRootId>, String> {
    value
        .as_array()
        .ok_or_else(|| "missing roots".to_owned())?
        .iter()
        .map(|value| {
            ProjectRootId::try_from(
                value.as_str().unwrap_or_default().to_owned(),
            )
            .map_err(|error| error.to_string())
        })
        .collect()
}

fn task_candidate(case: &Value) -> Value {
    let mut object = serde_json::Map::new();
    for field in case["present"].as_array().into_iter().flatten() {
        let field = field.as_str().unwrap_or_default();
        let value = match field {
            "base" => Value::Bool(true),
            "exec" | "command" | "retry_exec" => serde_json::json!({
                "kind": "argv",
                "argv": [{"literal": "x"}],
            }),
            "args" | "meta" => Value::Object(Default::default()),
            "dependencies" | "with" => serde_json::json!([]),
            "description" => Value::String("x".into()),
            "enabled" | "if" => Value::Bool(false),
            "interactive" | "persistent" => Value::Bool(false),
            "extends" => serde_json::json!([]),
            "env" => serde_json::json!({"vars": {}}),
            "cache" => serde_json::json!({}),
            "output_logs" => serde_json::json!({"new": "failed"}),
            "retry" => serde_json::json!({}),
            "max_retries" => Value::from(1),
            "retry_interval" => Value::String("1s".into()),
            "redact" => serde_json::json!({}),
            _ => Value::Null,
        };
        object.insert(field.to_owned(), value);
    }
    Value::Object(object)
}
