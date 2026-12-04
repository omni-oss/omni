//! Canonical observe DTOs: strict, resolved shapes without host configuration
//! types or contribution presence semantics.

use omni_plugin::{
    CatalogQueryResponse, FinalCache, FinalCacheKey, FinalCacheOutput,
    FinalEnv, FinalGlobs, FinalOutputLogs, FinalProject, FinalProjectPage,
    FinalProjectQueryRequest, FinalProjectQueryResponse, FinalRetry, FinalTask,
    FinalTaskKey,
};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;

const FULL_PROJECT: &str = r#"{
  "name": "frontend",
  "description": "web app",
  "meta": {"owner": {"team": "web"}},
  "env": {"vars": {"NODE_ENV": "production"}},
  "cache": {
    "enabled": true,
    "remote": false,
    "key": {
      "defaults": false,
      "files": {
        "include": ["@project/src/**"],
        "exclude": ["@project/dist/**"]
      },
      "env": ["CI"]
    },
    "output": {
      "files": {
        "include": ["@project/dist/**"],
        "exclude": []
      },
      "logs": false
    }
  },
  "dependencies": [{"project_root": "packages/core"}],
  "output_logs": {"new": "all", "cached": "never"},
  "tasks": {
    "frontend::build": {
      "exec": {
        "kind": "argv",
        "argv": [{"literal": "pnpm"}, {"expr": "{{ task.name }}"}]
      },
      "retry_exec": {"kind": "shell", "shell": "pnpm run build"},
      "args": {"profile": "release"},
      "dependencies": [
        {"kind": "own", "task": "frontend::prepare"},
        {"kind": "upstream", "task": "frontend::compile"},
        {
          "kind": "explicit_project",
          "project": "backend",
          "task": "backend::serve"
        },
        {
          "kind": "project_root",
          "project_root": "packages/core",
          "task": "core::build"
        }
      ],
      "with": [{"kind": "own", "task": "frontend::lint"}],
      "description": "build it",
      "enabled": "{{ env.CI }}",
      "interactive": false,
      "persistent": true,
      "env": {"vars": {"A": "1"}},
      "cache": {
        "enabled": false,
        "remote": true,
        "key": {
          "defaults": true,
          "files": {"include": [], "exclude": []},
          "env": []
        },
        "output": {
          "files": {"include": [], "exclude": ["@project/dist/tmp/**"]},
          "logs": true
        }
      },
      "meta": {"origin": "plugin"},
      "output_logs": {"new": "failed", "cached": "all"},
      "retry": {
        "max_retries": 2,
        "strategy": "linear",
        "base": "500ms",
        "max_delay": "5s",
        "jitter": "full",
        "step": "1s",
        "factor": 2.0
      }
    }
  }
}"#;

fn round_trip<T>(json: &str) -> T
where
    T: DeserializeOwned + Serialize + PartialEq + std::fmt::Debug,
{
    let first: T = serde_json::from_str(json)
        .unwrap_or_else(|e| panic!("{}: {e}", std::any::type_name::<T>()));
    let encoded = serde_json::to_string(&first).unwrap();
    let second: T = serde_json::from_str(&encoded).unwrap_or_else(|e| {
        panic!("{} encoded {encoded}: {e}", std::any::type_name::<T>())
    });
    assert_eq!(first, second);
    first
}

fn reject_project(json: &str) {
    assert!(
        serde_json::from_str::<FinalProject>(json).is_err(),
        "must reject project {json}"
    );
}

fn reject_task(json: &str) {
    assert!(
        serde_json::from_str::<FinalTask>(json).is_err(),
        "must reject task {json}"
    );
}

#[test]
fn every_final_project_field_round_trips() {
    let project = round_trip::<FinalProject>(FULL_PROJECT);
    let task = &project.tasks[&FinalTaskKey::parse("frontend::build").unwrap()];
    assert_eq!(task.retry.as_ref().unwrap().max_retries, Some(2));
    assert_eq!(
        task.cache.as_ref().unwrap().output.files.exclude[0].as_str(),
        "@project/dist/tmp/**"
    );
    assert!(
        !project.cache.as_ref().unwrap().remote,
        "the observe DTO carries the host-authored value, not a plugin one"
    );
    assert_eq!(
        project.output_logs.unwrap().cached,
        omni_task_output_logs::LogsDisplay::Never
    );
}

#[test]
fn every_final_task_field_round_trips() {
    let task = round_trip::<FinalTask>(
        r#"{
          "exec": {"kind": "shell", "shell": "echo exec"},
          "retry_exec": {"kind": "shell", "shell": "echo retry"},
          "args": {"x": 1},
          "dependencies": [{"kind": "own", "task": "a"}],
          "with": [{"kind": "upstream", "task": "b"}],
          "description": "d",
          "enabled": true,
          "interactive": true,
          "persistent": false,
          "env": {"vars": {"A": "1"}},
          "cache": {
            "enabled": true,
            "remote": true,
            "key": {
              "defaults": true,
              "files": {"include": [], "exclude": []},
              "env": ["CI"]
            },
            "output": {
              "files": {"include": ["@workspace/out/**"], "exclude": []},
              "logs": true
            }
          },
          "meta": {"m": null},
          "output_logs": {"new": "never", "cached": "failed"},
          "retry": {
            "max_retries": 1,
            "strategy": "exponential",
            "base": "1s",
            "max_delay": "30s",
            "jitter": "equal",
            "step": "250ms",
            "factor": 1.5
          }
        }"#,
    );
    assert_eq!(
        task.retry.unwrap().strategy,
        Some(omni_retry_config::RetryStrategy::Exponential)
    );
}

#[test]
fn minimal_project_round_trips() {
    round_trip::<FinalProject>(r#"{"name": "x", "tasks": {}}"#);
}

#[test]
fn final_project_rejects_unknown_and_legacy_fields() {
    reject_project(r#"{"name": "x", "tasks": {}, "base": true}"#);
    reject_project(r#"{"name": "x", "tasks": {}, "extends": []}"#);
    reject_project(r#"{"name": "x", "tasks": {}, "output_logs": "failed"}"#);
    reject_project(
        r#"{"name": "x", "tasks": {}, "output_logs": {"new": {"all": null}, "cached": "never"}}"#,
    );
    reject_project(r#"{"name": "x", "tasks": {}, "env": {"vars": null}}"#);
}

#[test]
fn final_task_rejects_unknown_and_legacy_fields() {
    for field in [
        r#""base": true"#,
        r#""extends": ["base"]"#,
        r#""max_retries": 2"#,
        r#""retry_interval": "1s""#,
        r#""command": ["pnpm"]"#,
        r#""retry_exec": "pnpm run build""#,
        r#""output_logs": "failed""#,
        r#""enabled": {"not": "typed"}"#,
    ] {
        reject_task(&format!("{{{field}}}"));
    }
    reject_task(r#"{"retry": {"max_retries": 2, "retry_interval": "1s"}}"#);
    reject_task(r#"{"retry": {"strategy": {"fixed": null}}}"#);
    reject_task(r#"{"retry": {"jitter": {"none": null}}}"#);
}

#[test]
fn final_records_reject_positional_sequences() {
    let project = r#"["x", null, null, null, null, [], null, {}]"#;
    assert!(serde_json::from_str::<FinalProject>(project).is_err());

    let task = r#"[null, null, null, [], [], null, null, null, null, null, null, null, null, null]"#;
    assert!(serde_json::from_str::<FinalTask>(task).is_err());

    let cache = r#"[
        true,
        false,
        {"defaults": true, "files": {"include": [], "exclude": []}, "env": []},
        {"files": {"include": [], "exclude": []}, "logs": true}
    ]"#;
    assert!(serde_json::from_str::<FinalCache>(cache).is_err());
    assert!(
        serde_json::from_str::<FinalCacheKey>(
            r#"[true, {"include": [], "exclude": []}, []]"#
        )
        .is_err()
    );
    assert!(
        serde_json::from_str::<FinalCacheOutput>(
            r#"[{"include": [], "exclude": []}, true]"#
        )
        .is_err()
    );
    assert!(serde_json::from_str::<FinalGlobs>(r#"[[], []]"#).is_err());
    assert!(serde_json::from_str::<FinalEnv>(r#"[{}]"#).is_err());
    assert!(
        serde_json::from_str::<FinalOutputLogs>(r#"["all", "never"]"#).is_err()
    );
    assert!(
        serde_json::from_str::<FinalRetry>(
            r#"[2, "linear", "1s", "5s", "none", "1s", 2.0]"#
        )
        .is_err()
    );

    assert!(
        serde_json::from_str::<FinalProjectQueryRequest>(r#"[[]]"#).is_err()
    );
    assert!(
        serde_json::from_str::<FinalProjectQueryResponse>(r#"[[]]"#).is_err()
    );
    assert!(serde_json::from_str::<FinalProjectPage>(r#"[[], null]"#).is_err());
}

#[test]
fn final_cache_rejects_host_shorthand_and_operators() {
    // A host cache accepts a bare string/list glob and a ListConfig env object.
    for cache in [
        r#"{
            "enabled": true,
            "remote": false,
            "key": {
              "defaults": true,
              "files": "@project/src/**",
              "env": []
            },
            "output": {
              "files": {"include": [], "exclude": []},
              "logs": true
            }
          }"#,
        r#"{
            "enabled": true,
            "remote": false,
            "key": {
              "defaults": true,
              "files": ["@project/src/**"],
              "env": []
            },
            "output": {
              "files": {"include": [], "exclude": []},
              "logs": true
            }
          }"#,
        r#"{
            "enabled": true,
            "remote": false,
            "key": {
              "defaults": true,
              "files": {"include": ["@project/src/**"], "exclude": []},
              "env": {"value": ["CI"]}
            },
            "output": {
              "files": {"include": [], "exclude": []},
              "logs": true
            }
          }"#,
        r#"{
            "enabled": true,
            "remote": false,
            "key": {
              "defaults": true,
              "files": {"include": [], "exclude": []},
              "env": []
            },
            "output": {
              "files": "@project/dist/**",
              "logs": true
            }
          }"#,
    ] {
        reject_project(&format!(
            r#"{{"name": "x", "tasks": {{}}, "cache": {cache}}}"#
        ));
        reject_task(&format!(r#"{{"cache": {cache}}}"#));
    }

    // The resolved cache must carry every concrete facet, including `remote`.
    for cache in [
        r#"{"enabled": true}"#,
        r#"{
            "enabled": true,
            "remote": false,
            "key": {
              "defaults": true,
              "files": {"include": [], "exclude": []}
            },
            "output": {
              "files": {"include": [], "exclude": []},
              "logs": true
            }
          }"#,
        r#"{
            "enabled": true,
            "remote": false,
            "key": {
              "defaults": true,
              "files": {"include": [], "exclude": []},
              "env": []
            },
            "output": {
              "files": {"include": []},
              "logs": true
            }
          }"#,
    ] {
        reject_project(&format!(
            r#"{{"name": "x", "tasks": {{}}, "cache": {cache}}}"#
        ));
        reject_task(&format!(r#"{{"cache": {cache}}}"#));
    }
}

#[test]
fn strict_maps_reject_duplicate_keys() {
    for project in [
        r#"{"name": "x", "tasks": {"build": {}, "build": {}}}"#,
        r#"{"name": "x", "meta": {"a": 1, "a": 2}, "tasks": {}}"#,
        r#"{
            "name": "x",
            "env": {"vars": {"A": "1", "A": "2"}},
            "tasks": {}
          }"#,
    ] {
        reject_project(project);
    }
    for task in [
        r#"{"args": {"a": 1, "a": 2}}"#,
        r#"{"meta": {"a": 1, "a": 2}}"#,
        r#"{"env": {"vars": {"A": "1", "A": "2"}}}"#,
    ] {
        reject_task(task);
    }
}

#[test]
fn query_and_catalog_dtos_round_trip() {
    round_trip::<FinalProjectQueryRequest>(
        r#"{
          "queries": [
            {"root": "apps/web", "page": {"limit": 2, "cursor": "AQ=="}},
            {"page": {"limit": 1}}
          ]
        }"#,
    );
    let response = round_trip::<FinalProjectQueryResponse>(&format!(
        r#"{{"results": [{{"items": [{FULL_PROJECT}], "next": "AQ=="}}]}}"#
    ));
    assert_eq!(response.results[0].items.len(), 1);
    round_trip::<FinalProjectPage>(r#"{"items": []}"#);
    round_trip::<CatalogQueryResponse>(
        r#"{
          "items": [
            {
              "root": "apps/web",
              "explicit": "project",
              "inference_mode": "replace",
              "approved_candidate": true,
              "accepted_by_self": false
            }
          ],
          "next": "AQ=="
        }"#,
    );
}

#[test]
fn final_dtos_are_deterministic() {
    let project: FinalProject = serde_json::from_str(FULL_PROJECT).unwrap();
    let first = serde_json::to_value(&project).unwrap();
    let second = serde_json::to_value(&project).unwrap();
    assert_eq!(first, second);
    assert_eq!(first, serde_json::from_str::<Value>(FULL_PROJECT).unwrap());
}
