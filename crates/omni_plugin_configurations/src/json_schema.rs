//! Hand-written JSON Schema for [`PluginSourceConfiguration`].
//!
//! The type is an untagged builtin/external enum whose external arms flatten a
//! shared entry base and carry a shared `source` tag. Schemars' derive cannot
//! describe that combination as three closed arms with the shared fields
//! inlined: deriving it emits an `anyOf` over `BuiltinPluginSource` and a
//! `$defs/SourceConfig` reference instead of one flat `oneOf`, so the published
//! schema is written explicitly, mirroring
//! `omni_projection_configurations/src/json_schema.rs`.
//!
//! The schema also narrows `local.path` to a single string while the shared
//! serde type still accepts `SingleOrMany`; static validation rejects the list
//! form. A derived schema advertises `string | array`, contradicting the
//! documented "one literal directory" rule.
//!
//! The shared `modules` key and its nested activation definitions stay closed
//! because [`base_properties`] inlines `PluginEntryBase`'s derived schema; the
//! nested definitions are registered by the same generator pass.

use schemars::{JsonSchema, Schema, generate::SchemaGenerator};
use serde_json::{Map, Value, json};

use crate::entry::{PluginEntryBase, PluginSourceConfiguration};

impl JsonSchema for PluginSourceConfiguration {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "PluginSourceConfiguration".into()
    }

    fn json_schema(generator: &mut SchemaGenerator) -> Schema {
        let base = base_properties(generator);

        let arms = vec![
            arm(
                "builtin",
                &base,
                object(json!({
                    "name": {
                        "type": "string",
                        "description": "Canonical builtin plugin name, e.g. `@omni/javascript`."
                    }
                })),
                &["name"],
            ),
            arm(
                "local",
                &base,
                object(json!({
                    "path": {
                        "type": "string",
                        "description": "One literal workspace directory, relative to the declaring file. Not a discovery glob."
                    }
                })),
                &["path"],
            ),
            arm(
                "git",
                &base,
                object(json!({
                    "uri": { "type": "string", "format": "uri" },
                    "rev": { "type": "string" },
                    "subdir": {
                        "type": "string",
                        "description": "Artifact-relative plugin directory. Defaults to the checkout root."
                    }
                })),
                &["uri", "rev"],
            ),
        ];

        value_to_schema(json!({ "oneOf": arms }))
    }
}

/// Builds one source arm as a single flat object: the `source` const, the shared
/// entry properties, and the variant-specific properties, closed with
/// `additionalProperties: false`.
///
/// The shared properties are inlined rather than referenced, so each arm has
/// exactly one `additionalProperties: false`. Composing closed schemas with
/// `allOf` would make every arm reject its siblings' keys.
fn arm(
    source: &str,
    base: &Map<String, Value>,
    extra: Map<String, Value>,
    extra_required: &[&str],
) -> Value {
    let mut properties = base.clone();
    properties.insert(
        "source".into(),
        json!({ "const": source, "type": "string" }),
    );
    properties.extend(extra);

    let mut required = vec![json!("source")];
    required.extend(extra_required.iter().map(|field| json!(field)));

    json!({
        "type": "object",
        "properties": properties,
        "required": required,
        "additionalProperties": false
    })
}

/// The `properties` of [`PluginEntryBase`], inlined into every arm without the
/// definition's own `additionalProperties: false`.
fn base_properties(generator: &mut SchemaGenerator) -> Map<String, Value> {
    let schema = serde_json::to_value(PluginEntryBase::json_schema(generator))
        .expect("PluginEntryBase schema serializes");
    schema
        .get("properties")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default()
}

fn object(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        _ => panic!("expected a JSON object"),
    }
}

fn value_to_schema(value: Value) -> Schema {
    match value {
        Value::Object(map) => Schema::from(map),
        Value::Bool(value) => Schema::from(value),
        _ => panic!("expected a JSON object or boolean schema"),
    }
}
