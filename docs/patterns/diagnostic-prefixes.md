# Diagnostic code prefixes

The prefix is the part before the first dot in an error or notice code,
such as `project` in `project.extends_cycle`. **One crate owns each prefix;
a crate can own more than one.** The registry rejects duplicate ownership
and codes submitted by a crate that does not own their prefix.

- Reuse a prefix your crate already owns when the new code fits that area.
- To surface a diagnostic owned by another crate, forward or delegate to the
  existing diagnostic rather than registering its code again.
- For a distinct area without a suitable prefix in your crate, pick an unused
  lowercase name, declare it with `omni_codes::prefixes!`, and add it to the
  table below. Check both error and notice prefixes.
- Keep existing spellings: changing a prefix changes the public codes that
  scripts and clients match on. Do not rename a prefix merely to make
  related crates look consistent.

## Production allocation

The declarations in Rust are the source of truth. The CLI registry test
checks that each production registration linked into the CLI has the owner
recorded here. Test-only prefixes are not listed.

| Prefix                 | Owning crate                   |
| ---------------------- | ------------------------------ |
| `cache`                | `omni_task_executor`           |
| `capabilities`         | `bridge_rpc_runner`            |
| `capability_policy`    | `omni_capabilities`            |
| `code`                 | `omni_mcp_core`                |
| `composition`          | `omni_configurations`          |
| `command`              | `omni_command_config`          |
| `config`               | `omni_configurations`          |
| `config_discovery`     | `omni_configuration_discovery` |
| `discovery`            | `omni_discovery`               |
| `enforcement`          | `omni_capability_enforcement`  |
| `env`                  | `omni_cli_core`                |
| `env_file`             | `env_loader`                   |
| `env_parse`            | `env`                          |
| `executor`             | `omni_task_executor`           |
| `expression`           | `omni_expressions`             |
| `file_data`            | `omni_file_data_serde`         |
| `generator`            | `omni_generator`               |
| `ignore`               | `omni_ignore_core`             |
| `input`                | `omni_input_schema`            |
| `input_provider`       | `omni_input_provider`          |
| `input_view`           | `omni_input_view`              |
| `meta`                 | `omni_execution_plan`          |
| `meta_source`          | `omni_meta`                    |
| `notices`              | `omni_mcp_core`                |
| `plan`                 | `omni_execution_plan`          |
| `plugin_builtins`      | `omni_plugin_builtins`         |
| `plugin_configuration` | `omni_plugin_configurations`   |
| `plugin_host`          | `omni_plugin_host`             |
| `plugin_runtime`       | `omni_context`                 |
| `plugin_source`        | `omni_remote_source_contributors` |
| `process`              | `omni_process`                 |
| `project`              | `omni_core`                    |
| `projections`          | `omni_projections`             |
| `redact`               | `omni_task_executor`           |
| `remote_cache`         | `omni_setup`                   |
| `runtime`              | `bridge_rpc_runner`            |
| `sandbox`              | `bridge_rpc_runner`            |
| `scm`                  | `omni_scm`                     |
| `task`                 | `omni_core`                    |
| `task_alias`           | `omni_configurations`          |
| `task_extension`       | `omni_configurations`          |
| `tool`                 | `omni_tool`                    |
| `workspace`            | `omni_context`                 |

## Plugin discovery codes

P08 completion adds these stable codes; each prefix is already owned above, so no
table row changes. Checked against `omni_context::context` and
`omni_input_view::error`:

- `workspace.plugin_discovery_cancelled`: the command was cancelled during
  discovery; nothing is published.
- `workspace.plugin_apply`, `workspace.invalid_plugin_defaults` and
  `workspace.plugin_composition`: apply-file, defaults and composition failures
  that were stringified before. Pass-time causes are carried as structured
  `causes` on `workspace.plugin_discovery`.
- `workspace.plugin_unmatched`: a warning (not an error) once per load for each
  `workspace.plugins` entry that matches no registration or is an external source;
  the entry is skipped and the load succeeds.
- `workspace.plugin_binding`: activation ids, dependency bindings, slot producers
  or package-system ownership are inconsistent.
- `workspace.plugin_incompatible_module`: a manifest module, protocol or feature
  requirement does not match the host.
- `input_view.command_budget_exhausted`: the command-scoped input budget
  (operations or bytes) was exhausted across all views of one command.

## Plugin runtime codes

P13 adds `plugin_runtime.*` for the external Wasm runtime: `loader_unavailable`
(an enabled external activation has no attached loader), `load` (registration
or compiled-cache initialization failure), `invalid_imports` (a component's
import/export set is outside the authorized `omni:project-discovery` world) and
`cancelled`. Source resolution still reports through `plugin_source.*`; the
runtime preserves the source code as `ExternalPluginLoadError.code`. The loader
compiles and validates each external component before registration completes, so
an invalid import set is a load-time `plugin_runtime.invalid_imports` error; a
component that only fails later (for example a trap) still surfaces as a
structured cause on `workspace.plugin_discovery`.

## Plugin source codes

P09 adds `plugin_source.*` for source resolution: `invalid_configuration`,
`manifest_missing`, `manifest_ambiguous`, `manifest_parse`, `manifest_invalid`,
`entry_missing`, `path_escapes`, `duplicate_id`, `limits_too_small`,
`too_many_sources`, `materialize`, `invalid_artifact`. Capture failures inside
`omni_input_view` keep their existing `input_view.*` code through the wrapper's
delegated diagnostic; the wrapper message adds the activation and sanitized
locator.
