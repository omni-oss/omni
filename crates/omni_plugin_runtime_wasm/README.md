# omni_plugin_runtime_wasm

Wasmtime engine core (`wasm-rt`) and the `project_discovery` Wasm adapter
(`plugin`) for RFC 0024.

## Pinned toolchain

- `wasmtime = 50.0.1`
- `wit-bindgen = 0.63.0`
- `wasm-tools = 1.263.0`

The fixture rebuild script prints these versions and refuses a different
`wasm-tools`. The production WIT package is
`wit/project-discovery/`; the conformance package is test-only under
`tests/fixtures/conformance-wit/`.

## ABI

Every host import and hook is a typed component function whose payload is a
JSON string decoded by the existing `omni_plugin` contract types. The world has
no WASI, process, network, clock or random imports. The production loader
enforces the exact import set and rejects the conformance world.

## Features

- `wasm-rt`: the engine core only (`wasmtime`, limits, epoch ticker, lifting).
  It has no `omni_plugin` dependency.
- `plugin`: `wasm-rt` plus the WIT bindings, host imports, compiled cache and
  external loader.
- `default = []`: neither. The crate is inert unless a composition root enables
  it.

## Rebuild fixtures

```bash
scripts/build-plugin-fixtures.sh
```

## Load-time rule

External plugin sources are resolved installed-only. The loader reads only
`refs/plugin.json` membership for git refs and never fetches or writes the
source lockfile; `omni remote-sources install --plugins` is the fetch path.
