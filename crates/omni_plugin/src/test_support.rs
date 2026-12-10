//! Test-facing H01-H25 fixture classification.
//!
//! This is the shared validator used by the native contract tests and the
//! Wasm parity driver, so both tiers meet the same rules. It is not a second
//! semantic implementation: every branch calls the public `omni_plugin`
//! validator. Wire-shape cases are executable here; host-service cases return
//! [`HClassification::HostService`] and are covered by the contract tests.
//!
//! It also holds the tier-parametric conformance driver: the case-kind table,
//! the fixture loader, the per-tier outcome model and the comparator. A tier
//! implements [`ConformanceTier`] and every tier runs the same cases.

#![doc(hidden)]

use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;

use serde_json::Value;

use crate::*;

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

/// How one H fixture is exercised by the conformance driver.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaseKind {
    /// The input is a candidate that crosses the tier boundary, then the
    /// shared byte decode and validators judge it.
    OutputSide,
    /// A scripted guest-initiated request sequence judged by host
    /// classification, with the host answering from the fixture input.
    RequestSide,
    /// Host arithmetic and grammar with no guest payload; run once per tier
    /// with the same inputs. Host classification, not tier parity.
    HostOnly,
    /// `executable: false`; asserted by reading the fixture flag.
    Documented,
}

/// The single assignment of every H fixture id to a [`CaseKind`].
pub const CASE_KINDS: &[(&str, CaseKind)] = &[
    ("H01", CaseKind::OutputSide),
    ("H02", CaseKind::OutputSide),
    ("H03", CaseKind::OutputSide),
    ("H04", CaseKind::HostOnly),
    ("H05", CaseKind::HostOnly),
    ("H06", CaseKind::HostOnly),
    ("H07", CaseKind::HostOnly),
    ("H08", CaseKind::OutputSide),
    ("H09", CaseKind::RequestSide),
    ("H10", CaseKind::RequestSide),
    ("H11", CaseKind::RequestSide),
    ("H12", CaseKind::RequestSide),
    ("H13", CaseKind::RequestSide),
    ("H14", CaseKind::RequestSide),
    ("H15", CaseKind::Documented),
    ("H16", CaseKind::Documented),
    ("H17", CaseKind::Documented),
    ("H18", CaseKind::RequestSide),
    ("H19", CaseKind::RequestSide),
    ("H20", CaseKind::RequestSide),
    ("H21", CaseKind::RequestSide),
    ("H22", CaseKind::HostOnly),
    ("H23", CaseKind::OutputSide),
    ("H24", CaseKind::RequestSide),
    ("H25", CaseKind::HostOnly),
];

pub fn case_kind(id: &str) -> Option<CaseKind> {
    CASE_KINDS
        .iter()
        .find(|(candidate, _)| *candidate == id)
        .map(|(_, kind)| *kind)
}

pub fn fixture_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(
        "../../docs/rfc/0024-tiered-project-discovery-plugins/contract/fixtures",
    )
}

/// Load `<family>/<id>.json` from the contract fixtures. `family` is `h`,
/// `javascript` or `cargo`.
pub fn load_fixture(family: &str, id: &str) -> Value {
    let path = fixture_root().join(family).join(format!("{id}.json"));
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("{}: {error}", path.display()));
    serde_json::from_str(&text)
        .unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

pub fn load_h(id: &str) -> Value {
    load_fixture("h", id)
}

/// Classification of one case. `HostService` marks request-side and host-only
/// cases, whose detail is the host's label in [`CaseOutcome::error_kind`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Classification {
    Valid,
    Invalid,
    HostService,
    Documented,
}

/// Where a result came from. Present on every outcome and tier-tagged, so it
/// is checked for presence but never compared across tiers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Provenance {
    pub tier: String,
    pub activation_id: String,
    pub root: String,
    pub case_id: String,
}

/// Runtime and artifact identity. Reported separately, asserted present and
/// well formed, never compared across tiers.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RuntimeIdentity {
    pub component_digest: Option<String>,
    pub engine_fingerprint: Option<String>,
    pub build_identity: Option<String>,
}

impl RuntimeIdentity {
    pub fn check_well_formed(&self) -> Result<(), String> {
        let any = self.component_digest.is_some()
            || self.engine_fingerprint.is_some()
            || self.build_identity.is_some();
        if !any {
            return Err("runtime identity is empty".into());
        }
        for (name, value) in [
            ("component_digest", &self.component_digest),
            ("engine_fingerprint", &self.engine_fingerprint),
            ("build_identity", &self.build_identity),
        ] {
            if value.as_ref().is_some_and(|value| value.trim().is_empty()) {
                return Err(format!("{name} is blank"));
            }
        }
        if let Some(digest) = &self.component_digest
            && !(digest.len() == 64
                && digest.chars().all(|c| c.is_ascii_hexdigit()))
        {
            return Err(format!(
                "component_digest is not a BLAKE3 hex: {digest}"
            ));
        }
        Ok(())
    }
}

/// The result of one case on one tier.
#[derive(Debug, Clone, PartialEq)]
pub struct CaseOutcome {
    /// Validated logical result, or the host's computed answer.
    pub logical: Value,
    pub classification: Classification,
    /// Error kind or host label on rejection or classification.
    pub error_kind: Option<String>,
    pub limit_id: Option<String>,
    pub provenance: Provenance,
}

impl CaseOutcome {
    fn equal_logically(&self, other: &Self) -> bool {
        self.logical == other.logical
            && self.classification == other.classification
            && self.error_kind == other.error_kind
            && self.limit_id == other.limit_id
    }
}

/// What a runtime tier must provide. The driver supplies the cases and the
/// validators; a tier only moves candidates across its boundary.
pub trait ConformanceTier {
    fn name(&self) -> &str;
    fn identity(&self) -> RuntimeIdentity;
    /// Move one output-side candidate (compact JSON) across the tier's
    /// boundary and return the raw JSON the host receives.
    fn transport(
        &mut self,
        id: &str,
        case_index: usize,
        candidate: &str,
    ) -> Result<String, String>;
    /// Run the committed guest's fixed discovery policy for `root`.
    fn guest_policy(
        &mut self,
        root: &str,
        declined: bool,
    ) -> Result<Value, String>;
}

#[derive(Debug, Clone)]
pub struct TierReport {
    pub tier: String,
    pub identity: RuntimeIdentity,
    /// Outcomes by case key: a fixture id, or `<id>/guest-policy`.
    pub cases: BTreeMap<String, Vec<CaseOutcome>>,
}

/// Run every H fixture through `tier`. Each outcome is also checked against
/// the fixture's own `expected` block.
pub fn run_tier(tier: &mut dyn ConformanceTier) -> Result<TierReport, String> {
    let mut cases = BTreeMap::new();
    for (id, kind) in CASE_KINDS {
        let fixture = load_h(id);
        let executable = fixture["executable"].as_bool().unwrap_or(false);
        if (*kind == CaseKind::Documented) == executable {
            return Err(format!(
                "{id}: kind {kind:?} disagrees with executable={executable}"
            ));
        }
        let outcomes = match kind {
            CaseKind::Documented => vec![outcome(
                tier.name(),
                id,
                0,
                ".",
                Value::Null,
                Classification::Documented,
                None,
            )],
            CaseKind::OutputSide => run_output_side(tier, id, &fixture)?,
            CaseKind::RequestSide | CaseKind::HostOnly => {
                run_host_side(tier.name(), id, &fixture)?
            }
        };
        check_expected(id, *kind, &fixture, &outcomes)?;
        cases.insert((*id).to_owned(), outcomes);
    }
    for id in ["H01", "H02"] {
        let declined = id == "H02";
        let mut outcomes = Vec::new();
        for (index, root) in [".", "packages/app"].into_iter().enumerate() {
            let value = tier.guest_policy(root, declined)?;
            let response: InferProjectsResponse = serde_json::from_value(value)
                .map_err(|error| {
                    format!("{id}/guest-policy {root}: {error}")
                })?;
            outcomes.push(outcome(
                tier.name(),
                id,
                index,
                root,
                serde_json::to_value(&response).map_err(|e| e.to_string())?,
                Classification::Valid,
                None,
            ));
        }
        cases.insert(format!("{id}/guest-policy"), outcomes);
    }
    let identity = tier.identity();
    identity.check_well_formed()?;
    Ok(TierReport {
        tier: tier.name().to_owned(),
        identity,
        cases,
    })
}

/// The native counterpart of the production fixture guest's discovery policy.
pub fn expected_guest_policy(root: &str, declined: bool) -> Value {
    if declined {
        serde_json::json!({
            "results": [{"root": root, "outcome": {"declined": {}}}]
        })
    } else {
        serde_json::json!({
            "results": [{
                "root": root,
                "outcome": {"accepted": {"project": {
                    "name": "fixture",
                    "tasks": {"build": {"exec": {"kind": "argv", "argv": [
                        {"literal": "echo"}, {"literal": "build"}
                    ]}}}
                }}}
            }]
        })
    }
}

/// Compare two tier reports field by field. Identity and provenance are
/// checked for presence only.
pub fn compare_reports(a: &TierReport, b: &TierReport) -> Result<(), String> {
    if a.cases.keys().ne(b.cases.keys()) {
        return Err(format!(
            "case sets differ: {:?} vs {:?}",
            a.cases.keys().collect::<Vec<_>>(),
            b.cases.keys().collect::<Vec<_>>()
        ));
    }
    for (key, left) in &a.cases {
        let right = &b.cases[key];
        if left.len() != right.len() {
            return Err(format!("{key}: case counts differ"));
        }
        for (index, (l, r)) in left.iter().zip(right).enumerate() {
            for (tier, outcome) in [(&a.tier, l), (&b.tier, r)] {
                let p = &outcome.provenance;
                if p.tier != *tier
                    || p.activation_id.is_empty()
                    || p.root.is_empty()
                    || p.case_id.is_empty()
                {
                    return Err(format!(
                        "{key}[{index}]: provenance missing or not tier-tagged on {tier}"
                    ));
                }
            }
            if !l.equal_logically(r) {
                return Err(format!(
                    "{key}[{index}]: {} and {} disagree:\n  {l:?}\n  {r:?}",
                    a.tier, b.tier
                ));
            }
        }
    }
    Ok(())
}

fn outcome(
    tier: &str,
    id: &str,
    index: usize,
    root: &str,
    logical: Value,
    classification: Classification,
    error_kind: Option<String>,
) -> CaseOutcome {
    CaseOutcome {
        logical,
        classification,
        error_kind,
        limit_id: None,
        provenance: Provenance {
            tier: tier.to_owned(),
            activation_id: format!("conformance:{tier}:{id}"),
            root: root.to_owned(),
            case_id: format!("{id}#{index}"),
        },
    }
}

/// The candidate for one output-side case, built from the fixture input.
pub fn output_candidate(id: &str, case: &Value) -> Value {
    match id {
        "H01" | "H02" | "H03" => case["result"].clone(),
        _ => {
            let mut object = match task_candidate(case) {
                Value::Object(object) => object,
                _ => Default::default(),
            };
            for key in case["dynamic_keys"].as_array().into_iter().flatten() {
                let field = key["field"].as_str().unwrap_or_default();
                let name = key["key"].as_str().unwrap_or_default();
                let value = key["value"].clone();
                if field == "env" {
                    let env = object
                        .entry(field.to_owned())
                        .or_insert_with(|| serde_json::json!({"vars": {}}));
                    if !env.is_object() {
                        *env = serde_json::json!({"vars": {}});
                    }
                    let vars = env
                        .as_object_mut()
                        .expect("env object")
                        .entry("vars".to_owned())
                        .or_insert_with(|| Value::Object(Default::default()));
                    if !vars.is_object() {
                        *vars = Value::Object(Default::default());
                    }
                    vars.as_object_mut()
                        .expect("vars object")
                        .insert(name.to_owned(), value);
                } else {
                    let map = object
                        .entry(field.to_owned())
                        .or_insert_with(|| Value::Object(Default::default()));
                    if !map.is_object() {
                        *map = Value::Object(Default::default());
                    }
                    map.as_object_mut()
                        .expect("dynamic map")
                        .insert(name.to_owned(), value);
                }
            }
            Value::Object(object)
        }
    }
}

/// Reduce a decode or validation message to a stable error class and, where
/// the message names one, the limit id. The wording is the shared decoder's,
/// so both tiers classify identically.
fn rejection_class(message: &str) -> (String, Option<String>) {
    let limit = message
        .split("limit `")
        .nth(1)
        .and_then(|rest| rest.split('`').next())
        .map(str::to_owned);
    let token = !message.is_empty()
        && message.bytes().all(|b| b.is_ascii_lowercase() || b == b'_');
    let kind = if token {
        message
    } else if message.contains("unknown field") {
        "unknown_field"
    } else if limit.is_some() || message.contains("limit") {
        "limit_exceeded"
    } else if message.contains("expected a strict object") {
        "untagged_outcome"
    } else if message.contains("missing field") {
        "missing_field"
    } else if message.contains("duplicate") {
        "duplicate"
    } else {
        "invalid_output"
    };
    (kind.to_owned(), limit)
}

fn run_output_side(
    tier: &mut dyn ConformanceTier,
    id: &str,
    fixture: &Value,
) -> Result<Vec<CaseOutcome>, String> {
    let cases = fixture["input"]["cases"]
        .as_array()
        .ok_or_else(|| format!("{id}: missing input.cases"))?;
    let mut outcomes = Vec::new();
    for (index, case) in cases.iter().enumerate() {
        let candidate = output_candidate(id, case);
        let text =
            serde_json::to_string(&candidate).map_err(|e| e.to_string())?;
        let raw = tier.transport(id, index, &text)?;
        let value: Value = serde_json::from_str(&raw)
            .map_err(|error| format!("{id}#{index}: not JSON: {error}"))?;
        let decoded = match id {
            "H01" | "H02" | "H03" => serde_json::from_value::<
                InferProjectsResult,
            >(value)
            .map_err(|e| e.to_string())
            .and_then(|v| serde_json::to_value(v).map_err(|e| e.to_string())),
            _ => serde_json::from_value::<TaskContribution>(value)
                .map_err(|e| e.to_string())
                .and_then(|v| {
                    serde_json::to_value(v).map_err(|e| e.to_string())
                }),
        };
        let root = case["root"].as_str().unwrap_or(".");
        outcomes.push(match decoded {
            Ok(logical) => outcome(
                tier.name(),
                id,
                index,
                root,
                logical,
                Classification::Valid,
                None,
            ),
            Err(message) => {
                let (kind, limit) = rejection_class(&message);
                let mut result = outcome(
                    tier.name(),
                    id,
                    index,
                    root,
                    Value::Null,
                    Classification::Invalid,
                    Some(kind),
                );
                result.limit_id = limit;
                result
            }
        });
    }
    Ok(outcomes)
}

fn run_host_side(
    tier: &str,
    id: &str,
    fixture: &Value,
) -> Result<Vec<CaseOutcome>, String> {
    let logicals = host_logicals(id, fixture)?;
    Ok(logicals
        .into_iter()
        .enumerate()
        .map(|(index, logical)| {
            let label = ["classification", "split_permitted"]
                .iter()
                .find_map(|key| logical.get(*key))
                .map(|value| match value {
                    Value::String(text) => text.clone(),
                    other => other.to_string(),
                });
            outcome(
                tier,
                id,
                index,
                ".",
                logical,
                Classification::HostService,
                label,
            )
        })
        .collect())
}

/// What the fixture's `expected` block says for one case, in the same shape
/// as the computed logical value. Only the keys the host computes are
/// compared.
fn expected_case(id: &str, fixture: &Value, index: usize) -> Value {
    let expected = &fixture["expected"];
    match id {
        "H13" | "H14" if index == 0 => expected.clone(),
        "H13" => expected["slot_scoped"].clone(),
        "H22" => serde_json::json!({
            "split_permitted": expected["split_permitted"][index],
            "publishes_partial": expected["publishes_partial"][index],
        }),
        "H24" => {
            let case = &expected["cases"][index];
            serde_json::json!({
                "count": case["count"],
                "next": case["next"],
                "error": case["error"],
            })
        }
        "H19" => serde_json::json!({
            "classification": expected["cases"][index]["classification"],
            "reuse_valid_after": expected["reuse_valid_after"][index],
        }),
        _ => expected["cases"][index].clone(),
    }
}

fn expected_outcome_count(id: &str, fixture: &Value) -> Result<usize, String> {
    let expected = &fixture["expected"];
    match id {
        "H13" => Ok(2),
        "H14" => Ok(1),
        "H22" => expected["split_permitted"]
            .as_array()
            .map(Vec::len)
            .ok_or_else(|| format!("{id}: missing expected.split_permitted")),
        _ => expected["cases"]
            .as_array()
            .map(Vec::len)
            .ok_or_else(|| format!("{id}: missing expected.cases")),
    }
}

fn check_expected(
    id: &str,
    kind: CaseKind,
    fixture: &Value,
    outcomes: &[CaseOutcome],
) -> Result<(), String> {
    match kind {
        CaseKind::Documented => Ok(()),
        CaseKind::OutputSide => {
            let expected = fixture["expected"]["cases"]
                .as_array()
                .ok_or_else(|| format!("{id}: missing expected.cases"))?;
            if expected.len() != outcomes.len() {
                return Err(format!("{id}: expected/outcome count mismatch"));
            }
            for (index, (want, got)) in
                expected.iter().zip(outcomes).enumerate()
            {
                let valid = want["classification"] == "valid";
                if valid != (got.classification == Classification::Valid) {
                    return Err(format!(
                        "{id}#{index}: fixture expects {}, got {:?}",
                        want["classification"], got.classification
                    ));
                }
                if let Some(reason) = want["reason"].as_str()
                    && got.error_kind.as_deref() != Some(reason)
                {
                    return Err(format!(
                        "{id}#{index}: fixture expects reason {reason}, got {:?}",
                        got.error_kind
                    ));
                }
            }
            Ok(())
        }
        CaseKind::RequestSide | CaseKind::HostOnly => {
            let expected_count = expected_outcome_count(id, fixture)?;
            if outcomes.len() != expected_count {
                return Err(format!(
                    "{id}: expected {expected_count} outcomes, got {}",
                    outcomes.len()
                ));
            }
            for (index, got) in outcomes.iter().enumerate() {
                let want = expected_case(id, fixture, index);
                let Some(want) = want.as_object() else {
                    return Err(format!("{id}#{index}: no expected block"));
                };
                for (key, value) in
                    got.logical.as_object().into_iter().flatten()
                {
                    if let Some(expected) = want.get(key)
                        && expected != value
                    {
                        return Err(format!(
                            "{id}#{index}: {key} is {value}, fixture expects {expected}"
                        ));
                    }
                }
            }
            Ok(())
        }
    }
}

fn query_error_kind_label(kind: QueryErrorKind) -> &'static str {
    match kind {
        QueryErrorKind::InvalidQuery => "invalid_query",
        QueryErrorKind::InvalidCursor => "invalid_cursor",
        QueryErrorKind::ClaimAccessDenied => "claim_access_denied",
        QueryErrorKind::LimitExceeded => "limit_exceeded",
        QueryErrorKind::MissingLimit => "missing_limit",
    }
}

fn label(result: Result<(), crate::QueryError>) -> Value {
    let label = match result {
        Ok(()) => "ok",
        Err(error) => query_error_kind_label(error.kind),
    };
    serde_json::json!({"classification": label})
}

fn query_limits(max_page: u64) -> Limits {
    let mut limits = Limits::new();
    limits.set(LimitId::MaxQueriesPerCall, 10).expect("limit");
    limits.set(LimitId::MaxPageSize, max_page).expect("limit");
    limits
}

fn package_identity_view() -> AuthorizedView {
    AuthorizedView {
        claim: ClaimKind::PackageIdentity,
        package_system: PackageSystem::Core(PackageSystemCore::Cargo),
        view: PublisherView::SelfView {},
    }
}

fn path_logical(result: Result<impl AsRef<str>, crate::PathError>) -> Value {
    match result {
        Ok(path) => serde_json::json!({
            "accept": true,
            "normalized": path.as_ref(),
        }),
        Err(error) => serde_json::json!({
            "accept": false,
            "reason": path_reason(error.kind),
        }),
    }
}

fn path_reason(kind: PathErrorKind) -> &'static str {
    match kind {
        PathErrorKind::Empty => "empty",
        PathErrorKind::TooLong => "max_path_bytes",
        PathErrorKind::Nul => "nul",
        PathErrorKind::Backslash => "backslash",
        PathErrorKind::DrivePrefix => "drive_prefix",
        PathErrorKind::SchemePrefix => "scheme_prefix",
        PathErrorKind::LeadingSeparator => "leading_separator",
        PathErrorKind::TrailingSeparator => "trailing_separator",
        PathErrorKind::EmptySegment => "empty_segment",
        PathErrorKind::DotSegment => "dot_segment",
        PathErrorKind::ParentSegment => "parent_segment",
        PathErrorKind::EscapesRoot => "escapes_root",
        PathErrorKind::NotUtf8 => "not_utf8",
        PathErrorKind::InvalidPattern => "invalid_pattern",
    }
}

fn read_label(class: ReadClassification) -> &'static str {
    match class {
        ReadClassification::Found => "found",
        ReadClassification::Missing => "missing",
        ReadClassification::Denied => "read_denied",
        ReadClassification::Unavailable => "input_unavailable",
        ReadClassification::LimitExceeded => "limit_exceeded",
        ReadClassification::Containment => "containment",
    }
}

fn strings(value: &Value) -> Result<Vec<String>, String> {
    value
        .as_array()
        .ok_or_else(|| "expected an array".to_owned())?
        .iter()
        .map(|v| {
            v.as_str()
                .map(str::to_owned)
                .ok_or_else(|| "expected a string".to_owned())
        })
        .collect()
}

fn claim_rows(rows: &[crate::ClaimRow]) -> Result<Value, String> {
    let mut out = Vec::new();
    for row in rows {
        let view = match &row.publisher.view {
            PublisherView::Slot { slot } => slot.clone(),
            PublisherView::SelfView {} => "self".to_owned(),
        };
        out.push(serde_json::json!({
            "view": view,
            "root": row.publisher.root.as_str(),
            "payload": serde_json::to_value(&row.claim)
                .map_err(|e| e.to_string())?,
        }));
    }
    Ok(Value::Array(out))
}

/// Host classification of one request-side or host-only fixture. One value
/// per fixture case, shaped like the fixture's `expected` block.
fn host_logicals(id: &str, fixture: &Value) -> Result<Vec<Value>, String> {
    let cases = fixture["input"]["cases"].as_array();
    let each =
        |id: &str| cases.ok_or_else(|| format!("{id}: missing input.cases"));
    match id {
        "H04" => each(id)?
            .iter()
            .map(|case| {
                let assigned = roots(&case["assigned_roots"])?;
                let reported = roots(&case["results"])?;
                let valid =
                    validate_root_coverage(&assigned, &reported).is_ok();
                Ok(serde_json::json!({
                    "classification": if valid { "valid" } else { "invalid_output" }
                }))
            })
            .collect(),
        "H05" => {
            let max = fixture["input"]["max_path_bytes"]
                .as_u64()
                .unwrap_or(4096) as usize;
            Ok(each(id)?
                .iter()
                .map(|case| {
                    let value = case["value"].as_str().unwrap_or_default();
                    path_logical(
                        WorkspacePath::parse_with_max_len(value, max)
                            .map(|path| path.as_str().to_owned()),
                    )
                })
                .collect())
        }
        "H06" => Ok(each(id)?
            .iter()
            .map(|case| {
                let root = case["workspace_root"].as_str().unwrap_or_default();
                let native = case["native"].as_str().unwrap_or_default();
                let got = if root.contains('\\') {
                    WorkspacePath::from_windows_path(root, native)
                } else {
                    WorkspacePath::from_unix_path(root, native)
                };
                path_logical(got.map(|path| path.as_str().to_owned()))
            })
            .collect()),
        "H07" => Ok(each(id)?
            .iter()
            .map(|case| {
                let value = case["value"].as_str().unwrap_or_default();
                path_logical(
                    DeclaredRelativePath::parse(value)
                        .map(|path| path.as_str().to_owned()),
                )
            })
            .collect()),
        "H25" => Ok(each(id)?
            .iter()
            .map(|case| {
                let value = case["value"].as_str().unwrap_or_default();
                let valid = omni_plugin_configurations::PackageSystemId::try_from(
                    value.to_owned(),
                )
                .is_ok();
                serde_json::json!({
                    "classification": if valid { "valid" } else { "invalid" }
                })
            })
            .collect()),
        "H09" => each(id)?
            .iter()
            .map(|case| {
                let set = |key: &str| -> Result<HashSet<String>, String> {
                    Ok(strings(&case[key])?.into_iter().collect())
                };
                let view = ClaimView {
                    scope: ClaimScope::SelfView {},
                    stage_start_committed: set("stage_start_committed")?,
                    current_batch: set("current_batch_publications")?,
                };
                let mut authorized = set("authorized")?;
                authorized.extend(set("current_batch_publications")?);
                Ok(serde_json::json!({
                    "visible": view.visible_ids(&authorized)
                }))
            })
            .collect(),
        "H10" => each(id)?
            .iter()
            .map(h10_case)
            .collect(),
        "H11" => each(id)?.iter().map(h11_case).collect(),
        "H12" => each(id)?
            .iter()
            .map(|case| {
                let make = |v: &Value| -> Result<CursorBinding, String> {
                    Ok(CursorBinding::for_request(
                        v["activation"].as_str().ok_or("activation")?,
                        QueryStage::Resolution,
                        semver::Version::new(0, 1, 0),
                        None,
                        v["snapshot"].as_str().ok_or("snapshot")?,
                        "g",
                        v["predicate"].as_str().ok_or("predicate")?,
                        v["limit"].as_u64().ok_or("limit")? as u16,
                        0,
                    ))
                };
                let presented = PresentedCursor {
                    state: CursorState {
                        cursor: Cursor::new(vec![]),
                        binding: make(&case["cursor"])?,
                    },
                    expected: make(&case["cursor_binding"])?,
                };
                Ok(serde_json::json!({
                    "classification": if presented.is_valid() {
                        "ok"
                    } else {
                        "invalid_cursor"
                    }
                }))
            })
            .collect(),
        "H13" | "H14" => {
            let input = &fixture["input"];
            let slots: BTreeMap<String, String> = input["bindings"]
                .as_object()
                .ok_or("bindings")?
                .iter()
                .map(|(k, v)| {
                    (k.clone(), v.as_str().unwrap_or_default().to_owned())
                })
                .collect();
            let mut auth = ClaimQueryAuthorization {
                bound_slots: slots.keys().cloned().collect(),
                ..Default::default()
            };
            auth.declared_claims.insert(ClaimKind::PackageIdentity);
            for slot in slots.keys() {
                auth.authorized_views.insert(AuthorizedView {
                    claim: ClaimKind::PackageIdentity,
                    package_system: PackageSystem::Core(PackageSystemCore::Cargo),
                    view: PublisherView::Slot { slot: slot.clone() },
                });
            }
            let raw = || -> Result<Vec<RawClaimRow>, String> {
                input["claims"]
                    .as_array()
                    .ok_or("claims")?
                    .iter()
                    .map(|c| {
                        Ok(RawClaimRow {
                            publisher_activation: c["publisher_activation"]
                                .as_str()
                                .unwrap_or_default()
                                .to_owned(),
                            publisher_root: ProjectRootId::try_from(
                                c["publisher_root"]
                                    .as_str()
                                    .unwrap_or_default()
                                    .to_owned(),
                            )
                            .map_err(|e| e.to_string())?,
                            claim: serde_json::from_value::<Claim>(
                                c["payload"].clone(),
                            )
                            .map_err(|e| e.to_string())?,
                        })
                    })
                    .collect()
            };
            let mut out = vec![serde_json::json!({
                "rows": claim_rows(&claim_pipeline(
                    raw()?, &slots, &auth, "consumer", &ClaimScope::All {},
                ))?
            })];
            if id == "H13" {
                let slot = fixture["expected"]["slot_scoped"]["slot"]
                    .as_str()
                    .ok_or("slot_scoped.slot")?;
                out.push(serde_json::json!({
                    "rows": claim_rows(&claim_pipeline(
                        raw()?,
                        &slots,
                        &auth,
                        "consumer",
                        &ClaimScope::Slot { slot: slot.to_owned() },
                    ))?
                }));
            }
            Ok(out)
        }
        "H18" => each(id)?
            .iter()
            .map(|case| {
                let subject = ProjectRootId::try_from("apps/subject".to_owned())
                    .map_err(|e| e.to_string())?;
                let mut auth = ClaimQueryAuthorization::default();
                if case["subject_authorized"].as_bool().unwrap_or(false) {
                    auth.observation_subjects.insert(subject.clone());
                }
                let limits = query_limits(100);
                let ctx = ClaimQueryContext {
                    auth: &auth,
                    limits: &limits,
                    presented_cursors: &[],
                    result_counts: &[0usize],
                };
                Ok(label(classify_observe_subject(Some(&subject), &ctx)))
            })
            .collect(),
        "H19" => each(id)?
            .iter()
            .map(|case| {
                let exists = case["exists"].as_bool().unwrap_or(false);
                let (classification, reuse_valid_after) =
                    match case["phase"].as_str() {
                        Some("initial") if exists => ("found", false),
                        Some("initial") => ("missing", false),
                        _ => {
                            let previous = match case["previous"].as_str() {
                                Some("missing") | None => {
                                    TrackedObservation::Missing
                                }
                                Some(_) => TrackedObservation::Found {
                                    digest: "digest".into(),
                                },
                            };
                            let revalidation = revalidate(
                                &previous,
                                exists.then_some("digest"),
                            );
                            let label = match revalidation {
                                Revalidation::Unchanged => "unchanged",
                                Revalidation::Created => "created",
                                Revalidation::Deleted => "deleted",
                                Revalidation::Changed => "changed",
                            };
                            (label, revalidation.reuse_valid())
                        }
                    };
                Ok(serde_json::json!({
                    "classification": classification,
                    "reuse_valid_after": reuse_valid_after,
                }))
            })
            .collect(),
        "H20" => each(id)?
            .iter()
            .map(|case| {
                let kind = match case.get("kind").and_then(Value::as_str) {
                    Some("file") => Some(ReadKind::File),
                    Some("fifo") => Some(ReadKind::Fifo),
                    Some("device") => Some(ReadKind::Device),
                    _ => None,
                };
                let class = classify_read(
                    case["authorized"].as_bool().unwrap_or(false),
                    case["exists"].as_bool().unwrap_or(false),
                    kind,
                    case.get("unreadable").is_some(),
                    false,
                    case["bytes"].as_u64().unwrap_or(0),
                    case["budget_remaining"].as_u64().unwrap_or(u64::MAX),
                );
                Ok(serde_json::json!({"classification": read_label(class)}))
            })
            .collect(),
        "H21" => each(id)?
            .iter()
            .map(|case| {
                let mut auth = ClaimQueryAuthorization::default();
                if case["type_declared"].as_bool().unwrap_or(false) {
                    auth.declared_claims.insert(ClaimKind::PackageIdentity);
                }
                if case["authorized_views"].as_u64().unwrap_or(0) > 0 {
                    auth.authorized_views.insert(package_identity_view());
                }
                let limits = query_limits(100);
                let ctx = ClaimQueryContext {
                    auth: &auth,
                    limits: &limits,
                    presented_cursors: &[],
                    result_counts: &[0usize],
                };
                let request = ClaimQueryRequest {
                    queries: vec![ClaimQuery::PackageIdentity {
                        scope: ClaimScope::All {},
                        filter: Default::default(),
                        page: Page {
                            limit: case["page_limit"].as_u64().unwrap_or(10)
                                as u16,
                            cursor: None,
                        },
                    }],
                };
                Ok(label(classify_claim_request(&request, &ctx)))
            })
            .collect(),
        "H22" => each(id)?
            .iter()
            .map(|case| {
                let report = &case["report"];
                let source = report["source"]
                    .as_str()
                    .ok_or("H22: missing report.source")?;
                let kind = report["kind"]
                    .as_str()
                    .ok_or("H22: missing report.kind")?;
                let detail = crate::LimitExceededDetail {
                    limit: match report["limit"].as_str() {
                        Some("max_output_bytes") | None => {
                            LimitId::MaxOutputBytes
                        }
                        Some(other) => {
                            return Err(format!("H22: unknown limit {other}"));
                        }
                    },
                    scope: crate::LimitScope::Transport,
                    unit: crate::LimitUnit::Bytes,
                    configured: 10,
                    observed: 11,
                    attempt: None,
                };
                let failure = match (source, kind) {
                    ("host", "aggregate_transport_overflow") => {
                        TransportFailure::HostAggregateOverflow { detail }
                    }
                    ("host", "limit_exceeded") => {
                        TransportFailure::HostLimitExceeded(detail)
                    }
                    ("guest", guest_kind) => {
                        let error_kind = match guest_kind {
                            "limit_exceeded" => crate::ErrorKind::LimitExceeded,
                            "internal" => crate::ErrorKind::Internal,
                            other => {
                                return Err(format!(
                                    "H22: unknown guest kind {other}"
                                ));
                            }
                        };
                        let message = report["message"]
                            .as_str()
                            .ok_or("H22: missing guest report.message")?
                            .to_owned();
                        TransportFailure::GuestReported {
                            kind: error_kind,
                            message,
                        }
                    }
                    other => {
                        return Err(format!("H22: unknown report {other:?}"));
                    }
                };
                Ok(serde_json::json!({
                    "split_permitted": failure.permits_split(),
                    "publishes_partial": failure.publishes_partial(),
                }))
            })
            .collect(),
        "H24" => each(id)?
            .iter()
            .map(|case| {
                let sizes: Vec<usize> = case["items"]
                    .as_array()
                    .ok_or("items")?
                    .iter()
                    .map(|i| i["size"].as_u64().unwrap_or(0) as usize)
                    .collect();
                let packed = pack_page_by_size(
                    &sizes,
                    case["limit"].as_u64().unwrap_or(0) as u16,
                    case["page_byte_cap"].as_u64().unwrap_or(0),
                    0,
                );
                let error = packed
                    .error
                    .map(|err| {
                        Value::String(
                            query_error_kind_label(err.kind).to_owned(),
                        )
                    })
                    .unwrap_or(Value::Null);
                Ok(serde_json::json!({
                    "count": packed.count,
                    "next": packed.next,
                    "error": error,
                }))
            })
            .collect(),
        other => Err(format!("{other}: no host classification")),
    }
}

fn h10_case(case: &Value) -> Result<Value, String> {
    let limits = query_limits(100);
    let mut auth = ClaimQueryAuthorization::default();
    match case["api"].as_str() {
        Some("claims.query") => {
            let slot = case["scope"]["slot"].as_str().unwrap_or_default();
            if case["type_declared"].as_bool().unwrap_or(false) {
                auth.declared_claims.insert(ClaimKind::PackageIdentity);
            }
            if case["slot_bound"].as_bool().unwrap_or(false)
                && case["read_claims"].as_bool() != Some(false)
            {
                auth.bound_slots.insert(slot.to_owned());
                auth.authorized_views.insert(AuthorizedView {
                    claim: ClaimKind::PackageIdentity,
                    package_system: PackageSystem::Core(
                        PackageSystemCore::Cargo,
                    ),
                    view: PublisherView::Slot {
                        slot: slot.to_owned(),
                    },
                });
            }
            let ctx = ClaimQueryContext {
                auth: &auth,
                limits: &limits,
                presented_cursors: &[],
                result_counts: &[0usize],
            };
            let request = ClaimQueryRequest {
                queries: vec![ClaimQuery::PackageIdentity {
                    scope: ClaimScope::Slot {
                        slot: slot.to_owned(),
                    },
                    filter: Default::default(),
                    page: Page {
                        limit: case["page_limit"].as_u64().unwrap_or(10) as u16,
                        cursor: None,
                    },
                }],
            };
            Ok(label(classify_claim_request(&request, &ctx)))
        }
        Some("observe") => {
            let subject = ProjectRootId::try_from("apps/subject".to_owned())
                .map_err(|e| e.to_string())?;
            if case["subject_authorized"].as_bool().unwrap_or(false) {
                auth.observation_subjects.insert(subject.clone());
            }
            let ctx = ClaimQueryContext {
                auth: &auth,
                limits: &limits,
                presented_cursors: &[],
                result_counts: &[0usize],
            };
            Ok(label(classify_observe_subject(Some(&subject), &ctx)))
        }
        Some("catalog.roots") => {
            if case["authorized_views"].as_u64().unwrap_or(0) > 0 {
                auth.authorized_views.insert(package_identity_view());
            }
            let ctx = ClaimQueryContext {
                auth: &auth,
                limits: &limits,
                presented_cursors: &[],
                result_counts: &[0usize],
            };
            Ok(label(classify_catalog_query(
                &Page {
                    limit: case["page_limit"].as_u64().unwrap_or(10) as u16,
                    cursor: None,
                },
                0,
                &ctx,
            )))
        }
        other => Err(format!("H10: unknown api {other:?}")),
    }
}

fn h11_case(case: &Value) -> Result<Value, String> {
    let limit = case["page_limit"].as_u64().unwrap_or(10);
    let json = if case.get("unknown_selector").is_some() {
        format!(
            r#"{{"type":"package-identity","where":{{"unknown":true}},"page":{{"limit":{limit}}}}}"#
        )
    } else if case.get("malformed_scope").is_some() {
        format!(
            r#"{{"type":"package-identity","scope":"self","page":{{"limit":{limit}}}}}"#
        )
    } else if case.get("unknown_selector_kind").is_some() {
        let valid_control = format!(
            r#"{{"type":"package-dependency","where":{{"resolution":{{"kind":"external"}}}},"page":{{"limit":{limit}}}}}"#
        );
        serde_json::from_str::<ClaimQuery>(&valid_control).map_err(|error| {
            format!(
                "H11: valid package-dependency control failed to parse: {error}"
            )
        })?;
        format!(
            r#"{{"type":"package-dependency","where":{{"resolution":{{"kind":"bogus"}}}},"page":{{"limit":{limit}}}}}"#
        )
    } else if case.get("type_supported") == Some(&Value::Bool(false)) {
        format!(r#"{{"type":"unknown-claim","page":{{"limit":{limit}}}}}"#)
    } else if case.get("selector_conflict").is_some() {
        format!(
            r#"{{"type":"package-dependency","where":{{"resolution":{{"kind":"external","project_root":"p"}}}},"page":{{"limit":{limit}}}}}"#
        )
    } else {
        format!(r#"{{"type":"package-identity","page":{{"limit":{limit}}}}}"#)
    };
    let limits = query_limits(case["max_page_size"].as_u64().unwrap_or(100));
    let mut auth = ClaimQueryAuthorization::default();
    for kind in [ClaimKind::PackageIdentity, ClaimKind::PackageDependency] {
        auth.declared_claims.insert(kind);
        auth.authorized_views.insert(AuthorizedView {
            claim: kind,
            package_system: PackageSystem::Core(PackageSystemCore::Cargo),
            view: PublisherView::SelfView {},
        });
    }
    let ctx = ClaimQueryContext {
        auth: &auth,
        limits: &limits,
        presented_cursors: &[],
        result_counts: &[0usize],
    };
    Ok(match serde_json::from_str::<ClaimQuery>(&json) {
        Err(_) => serde_json::json!({"classification": "invalid_query"}),
        Ok(query) => label(classify_claim_request(
            &ClaimQueryRequest {
                queries: vec![query],
            },
            &ctx,
        )),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_fixture_id_has_exactly_one_kind_and_the_counts_hold() {
        let count = |wanted: CaseKind| {
            CASE_KINDS
                .iter()
                .filter(|(_, kind)| *kind == wanted)
                .count()
        };
        assert_eq!(count(CaseKind::OutputSide), 5);
        assert_eq!(count(CaseKind::RequestSide), 11);
        assert_eq!(count(CaseKind::HostOnly), 6);
        assert_eq!(count(CaseKind::Documented), 3);
        assert_eq!(CASE_KINDS.len(), 25);
        let unique: HashSet<&str> =
            CASE_KINDS.iter().map(|(id, _)| *id).collect();
        assert_eq!(unique.len(), 25, "duplicate id in the case-kind table");

        let dir = fixture_root().join("h");
        let mut on_disk = Vec::new();
        for entry in std::fs::read_dir(&dir).expect("fixture dir") {
            let path = entry.expect("entry").path();
            if path.extension().and_then(|e| e.to_str()) == Some("json") {
                on_disk.push(
                    path.file_stem()
                        .and_then(|s| s.to_str())
                        .expect("stem")
                        .to_owned(),
                );
            }
        }
        for id in &on_disk {
            assert!(case_kind(id).is_some(), "{id} has no case kind");
        }
        assert_eq!(on_disk.len(), CASE_KINDS.len());
    }

    #[test]
    fn documented_fixtures_stay_documented_only() {
        for id in ["H15", "H16", "H17"] {
            assert_eq!(case_kind(id), Some(CaseKind::Documented));
            let fixture = load_h(id);
            assert_eq!(fixture["executable"].as_bool(), Some(false), "{id}");
            assert_eq!(
                classify_h(id, &fixture).expect("classify"),
                HClassification::Documented
            );
        }
    }

    #[test]
    fn differing_rejection_reasons_fail_the_comparison() {
        let build = |tier: &str, kind: &str, limit: Option<&str>| {
            let mut result = outcome(
                tier,
                "H03",
                0,
                "p",
                Value::Null,
                Classification::Invalid,
                Some(kind.to_owned()),
            );
            result.limit_id = limit.map(str::to_owned);
            let mut cases = std::collections::BTreeMap::new();
            cases.insert("H03".to_owned(), vec![result]);
            TierReport {
                tier: tier.to_owned(),
                identity: RuntimeIdentity::default(),
                cases,
            }
        };
        let same = compare_reports(
            &build("native", "unknown_field", None),
            &build("wasm", "unknown_field", None),
        );
        assert!(same.is_ok(), "{same:?}");
        assert!(
            compare_reports(
                &build("native", "unknown_field", None),
                &build("wasm", "declined_payload", None),
            )
            .is_err()
        );
        assert!(
            compare_reports(
                &build("native", "limit_exceeded", Some("a")),
                &build("wasm", "limit_exceeded", Some("b")),
            )
            .is_err()
        );
    }
}
