//! P04.4: strict activation `defaults`, baseline inputs, and the enablement
//! tier order.

use omni_configurations::{
    CacheEnabledSource, Contribution, ContributorId, EnabledDecl, LoadedLayer,
    ProjectLayer, compose_ordered,
};
use omni_plugin_host::{
    ActivationDefaults, apply_activation_defaults, parse_defaults,
};
use omni_types::OmniPath;
use serde_json::json;

fn layer(tasks: serde_json::Value) -> ProjectLayer {
    serde_json::from_value(json!({"name":"web","tasks":tasks})).unwrap()
}

fn explicit(json: serde_json::Value) -> LoadedLayer {
    LoadedLayer::from_file(
        OmniPath::new("packages/web/project.omni.yaml"),
        OmniPath::new("packages/web"),
        serde_json::from_value(json).unwrap(),
    )
}

#[test]
fn the_supported_surface_parses() {
    let defaults = parse_defaults(&json!({
        "tasks": {"cache": {
            "enabled": true,
            "key": {
                "files": {
                    "include": {"append": ["@workspace/pnpm-lock.yaml", "@project/src/**"]},
                    "exclude": {"append": ["@project/src/generated/**"]}
                },
                "env": {"append": ["NODE_ENV", "NODE_ENV"]}
            }
        }}
    }))
    .unwrap();
    assert_eq!(defaults.enabled, Some(true));
    assert_eq!(defaults.env.as_ref().unwrap(), &["NODE_ENV", "NODE_ENV"]);
    assert_eq!(
        defaults
            .files
            .as_ref()
            .unwrap()
            .include
            .as_ref()
            .unwrap()
            .len(),
        2
    );

    let append_at_files = parse_defaults(&json!({
        "tasks": {"cache": {"key": {"files": {"append": ["@project/src/**"]}}}}
    }))
    .unwrap();
    assert_eq!(
        append_at_files.files.unwrap().include.unwrap()[0].to_string(),
        "@project/src/**"
    );
}

#[test]
fn the_strict_surface_rejects_everything_else() {
    for (value, needle) in [
        (
            json!({"tasks": {"cache": {"output": {"files": ["@project/dist/**"]}}}}),
            "unsupported",
        ),
        (
            json!({"tasks": {"cache": {"key": {"defaults": false}}}}),
            "unsupported",
        ),
        (
            json!({"tasks": {"cache": {"key": {"files": {"prepend": ["@project/src/**"]}}}}}),
            "forbidden",
        ),
        (
            json!({"tasks": {"cache": {"key": {"env": {"replace": ["MODE"]}}}}}),
            "forbidden",
        ),
        (
            json!({"tasks": {"cache": {"key": {"files": {"append": ["src/**"]}}}}}),
            "rooted",
        ),
        (
            json!({"tasks": {"cache": {"key": {"env": ["MODE"]}}}}),
            "append",
        ),
        (
            json!({"tasks": {"cache": {"key": {"files": "src/**"}}}}),
            "object",
        ),
        (
            json!({"tasks": {"cache": {"key": {"files": ["@project/src/**"]}}}}),
            "object",
        ),
        (
            json!({"tasks": {"cache": {"key": {"files": {"include": "@project/src/**"}}}}}),
            "append",
        ),
        (
            json!({"tasks": {"cache": {"key": {"files": {"include": {"append": ["src/**"]}}}}}}),
            "rooted",
        ),
        (json!({"tasks": {"build": {}}}), "unsupported"),
    ] {
        let error = parse_defaults(&value).unwrap_err();
        assert!(error.to_string().contains(needle), "{value}: {error}");
    }
}

fn defaults(value: serde_json::Value) -> ActivationDefaults {
    parse_defaults(&value).unwrap()
}

fn compose(
    tasks: serde_json::Value,
    defaults: &ActivationDefaults,
    enabled: Vec<EnabledDecl>,
    explicit_layer: serde_json::Value,
) -> omni_configurations::FinalizedProject {
    let mut plugin = layer(tasks.clone());
    let keys = plugin
        .tasks
        .as_value()
        .unwrap()
        .as_map()
        .keys()
        .cloned()
        .collect::<Vec<_>>();
    let mut all_enabled = enabled;
    all_enabled.extend(apply_activation_defaults(
        &mut plugin,
        "frontend",
        &keys,
        defaults,
    ));
    compose_ordered(
        OmniPath::new("packages/web"),
        &[ContributorId::new("frontend")],
        vec![Contribution {
            id: ContributorId::new("frontend"),
            layer: plugin,
            base_dir: OmniPath::new("packages/web"),
            enabled: all_enabled,
        }],
        vec![explicit(explicit_layer)],
    )
    .unwrap()
    .layer
    .finalize_composed()
    .unwrap()
}

fn enabled(value: bool) -> EnabledDecl {
    EnabledDecl {
        scope: omni_configurations::EnabledScope::Task(
            omni_configurations::scoped_task_key("frontend", "build"),
        ),
        value,
        origin: std::sync::Arc::new(omni_configurations::Origin::new(
            omni_configurations::DeclarationSource::contributor(
                ContributorId::new("frontend"),
            ),
            OmniPath::new("packages/web"),
        )),
    }
}

#[test]
fn defaults_are_the_tier_above_the_host_fallback_and_below_plugins() {
    let defaults = defaults(json!({"tasks": {"cache": {"enabled": true}}}));

    let p = compose(
        json!({"frontend::build": {"exec": "echo"}}),
        &defaults,
        Vec::new(),
        json!({"name": "web"}),
    );
    assert_eq!(
        p.task_cache_enabled["frontend::build"],
        omni_configurations::CacheEnabled {
            value: true,
            source: CacheEnabledSource::ActivationDefaults
        }
    );

    let p = compose(
        json!({"frontend::build": {"exec": "echo"}}),
        &defaults,
        vec![enabled(false)],
        json!({"name": "web"}),
    );
    assert_eq!(
        p.task_cache_enabled["frontend::build"].source,
        CacheEnabledSource::Plugin
    );
    assert!(!p.task_cache_enabled["frontend::build"].value);

    let p = compose(
        json!({"frontend::build": {"exec": "echo"}}),
        &defaults,
        Vec::new(),
        json!({"name": "web", "tasks": {"frontend::build": {"cache": {"enabled": false}}}}),
    );
    assert_eq!(
        p.task_cache_enabled["frontend::build"].source,
        CacheEnabledSource::TaskExplicit
    );
    assert!(!p.task_cache_enabled["frontend::build"].value);
}

#[test]
fn baseline_inputs_are_prepended_beneath_plugin_values_and_can_be_replaced_by_authored_layers()
 {
    let defaults = defaults(json!({
        "tasks": {"cache": {"key": {
            "files": {"append": ["@workspace/pnpm-lock.yaml"]},
            "env": {"append": ["NODE_ENV"]}
        }}}
    }));

    let p = compose(
        json!({"frontend::build": {
            "exec": "echo",
            "cache": {"key": {
                "files": {"include": ["@project/package.json"]},
                "env": ["NODE_ENV", "API_MODE"]
            }}
        }}),
        &defaults,
        Vec::new(),
        json!({"name": "web"}),
    );
    let cache = &p.task_cache["frontend::build"];
    let files = cache.key.files.clone().normalize();
    assert_eq!(
        files
            .include
            .iter()
            .map(|path| path.to_string())
            .collect::<Vec<_>>(),
        [
            "@workspace/pnpm-lock.yaml".to_string(),
            "@project/package.json".to_string()
        ]
    );
    let env = cache.key.env.to_vec_inner();
    assert_eq!(env, ["NODE_ENV", "API_MODE"]);

    let p = compose(
        json!({"frontend::build": {"exec": "echo"}}),
        &defaults,
        Vec::new(),
        json!({"name": "web", "tasks": {"frontend::build": {
            "cache": {"key": {"files": {"replace": ["@project/src/**"]}}}
        }}}),
    );
    let files = p.task_cache["frontend::build"]
        .key
        .files
        .clone()
        .normalize();
    assert_eq!(
        files.include[0].to_string(),
        "@project/src/**",
        "an authored replace removes the host baseline"
    );
}

#[test]
fn extends_inherits_baseline_inputs_but_not_the_enablement_fallback() {
    let defaults = defaults(json!({
        "tasks": {"cache": {
            "enabled": false,
            "key": {"files": {"append": ["@workspace/pnpm-lock.yaml"]}}
        }}
    }));
    let p = compose(
        json!({"frontend::build": {"exec": "echo"}}),
        &defaults,
        Vec::new(),
        json!({"name": "web", "tasks": {"release": {"extends": "frontend::build"}}}),
    );
    let release = &p.task_cache["release"];
    assert_eq!(
        release.key.files.clone().normalize().include[0].to_string(),
        "@workspace/pnpm-lock.yaml"
    );
    assert_eq!(
        p.task_cache_enabled["release"].source,
        CacheEnabledSource::HostFallback
    );
    assert!(p.task_cache_enabled["release"].value);
}

#[test]
fn baseline_env_does_not_deduplicate_before_positional_replay() {
    let defaults = defaults(json!({
        "tasks": {"cache": {"key": {"env": {"append": ["A"]}}}}
    }));
    let p = compose(
        json!({"frontend::build": {
            "exec": "echo",
            "cache": {"key": {"env": ["A", "C"]}}
        }}),
        &defaults,
        Vec::new(),
        json!({"name": "web", "tasks": {"frontend::build": {
            "cache": {"key": {"env": {"merge": ["B"]}}}
        }}}),
    );
    assert_eq!(
        p.task_cache["frontend::build"].key.env.to_vec_inner(),
        ["B", "A", "C"]
    );
}

#[test]
fn explicit_cache_key_env_keeps_duplicate_names() {
    let p = compose(
        json!({}),
        &ActivationDefaults::default(),
        Vec::new(),
        json!({"name": "web", "tasks": {"release": {
            "exec": "echo",
            "cache": {"key": {"env": ["MODE", "MODE"]}}
        }}}),
    );
    assert_eq!(
        p.task_cache["release"].key.env.to_vec_inner(),
        ["MODE", "MODE"],
        "explicit-only cache-key inputs must not be deduplicated"
    );
}
