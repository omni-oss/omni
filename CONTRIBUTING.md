# Contributing

Keeping this up to date: this page describes how the repo works today. Change it in the same PR as the change that makes it wrong (a new command, tool or workflow), and fix or delete stale entries.

See also [tooling](docs/tooling.md) and [patterns](docs/patterns/README.md).

## Checks

Tasks run through omni and are defined in `omni/presets/*.omni.yaml`. CI runs them from `.github/workflows/ci.yaml`. Scope a run to the project you changed: `omni run <task> -p <project>`.

| Task                                 | Command                                                                                                                                                  | Covers      |
| ------------------------------------ | -------------------------------------------------------------------------------------------------------------------------------------------------------- | ----------- |
| `check:lint` (Rust)                  | `cargo clippy -p <crate> -- -D warnings`                                                                                                                 | Rust crates |
| `check:format` (Rust)                | `cargo fmt -p <crate> -- --check`                                                                                                                        | Rust crates |
| `test` (Rust)                        | `cargo test -p <crate>`                                                                                                                                  | Rust crates |
| `check:format` (TS)                  | `bun x oxfmt --check`                                                                                                                                    | TS projects |
| `check:lint` (TS)                    | `bun x oxlint <project>`                                                                                                                                 | TS projects |
| `check:types` (TS)                   | run from the project directory: `bun x tsc --noEmit -p tsconfig.json && if [ -f tsconfig.node.json ]; then bun x tsc --noEmit -p tsconfig.node.json; fi` | TS projects |
| `test:unit`, `test:integration` (TS) | `bun run test:unit`, `bun run test:integration`                                                                                                          | TS projects |
| `build`                              | `bun run build` (TS), cargo build (Rust)                                                                                                                 | Per project |

- Vite projects (for example `@omni-oss/channels`) have no `test:unit` or `build` package scripts; their presets run `vitest` and `bun x vite build` directly. Prefer the scoped omni task (`omni run <task> -p <project>`) for TS projects.
- Plugin contract fixtures (P01, docs-only): `python3 docs/rfc/0024-tiered-project-discovery-plugins/contract/fixtures/validate.py`. It validates the H01-H25 and adapter fixtures, the `p01-*` markers in §18.3 and the contract's relative links; it needs only Python 3 and no network.
- Wasm plugin runtime fixtures: `scripts/build-plugin-fixtures.sh` rebuilds the committed guests (production, conformance and the WASI/unknown/extra-host import fixtures) with `wasm-tools 1.263.0` and prints the pinned `wasmtime`, `wit-bindgen` and `wasm-tools` versions. The import cross-check fails rather than skips when `wasm-tools` is absent in CI.
- Plugin feature matrix: `scripts/check-plugin-features.sh` builds, tests and asserts the default, no-wasm (`plugin-native-builtins`), no-native (`plugin-wasm-rt`) and minimal configurations with a distinct `CARGO_TARGET_DIR` each. It also compares the release binary sizes with `scripts/plugin-feature-size-baseline.json`. Set `PLUGIN_FEATURE_BENCH=1` to run the minimal benchmark guard locally (not run in CI due to shared-runner variance); `SKIP_SIZE=1` and `SKIP_TESTS=1` are for local iteration only.
- Plugin release gate (§14.6): `scripts/check-plugin-release-gate.sh` runs the automated RFC 0024 §14.6 checklist (old-artifact compat fixtures, negotiation & single-seam tier tests, contract/WIT digest guards, explicit-activation guard, migration goldens, CLI/MCP migration surface tests) and fails if any check matches zero tests. Pass `--self-test` to verify the zero-match guard. Runs as a required step inside `plugin-feature-matrix` in CI (reusing `target/plugin-feature-matrix/default`).
- Plugin benchmark tripwire (local-only): `scripts/check-plugin-bench.sh` runs the `plugin_discovery` rows B1 (no plugins), B3 (warm inference, native) and B6 (Wasm cold start) twice with the criterion settings fixed in the bench (sample size 30, measurement time 5 s), takes the better run and compares it with `scripts/plugin-bench-baseline.json` (`tolerance_percent` 50). It builds `omni_bench --features plugin`, which compiles Wasmtime, and takes about 20 minutes on a 6-CPU machine with a warm build cache (more on a cold one). Env switches: `PLUGIN_BENCH_BASELINE` (baseline file to compare with), `PLUGIN_BENCH_TARGET_DIR` (cargo target dir, default `target/plugin-bench`). Record a new baseline only on a quiet local machine: `PLUGIN_BENCH_RECORD=1 PLUGIN_BENCH_RUNNER=<machine description> scripts/check-plugin-bench.sh`. Neither `scripts/check-plugin-bench.sh` nor `PLUGIN_FEATURE_BENCH=1` runs in CI because shared-runner variance makes timing gates unreliable. `P15-benchmarks.md` holds the published numbers. `validate.py` stays a local check and is not run in CI.
- `cli/omni` lint needs `@omni-oss/bridge-service#build` first.
- Slow: whole-workspace runs and cross-target builds (`build:<target>`). Leave these to CI.
- Only CI runs: cross-target builds, publishing, release and perf-dashboard workflows (`.github/workflows`).

## Git

- Default branch: `main`. Work on a branch named `<type>/<short-slug>` (for example `feat/...`, `fix/...`, `chore/...`, `docs/...`, `refactor/...`, `ci/...`) and open a PR into `main`.
- Commits mostly follow Conventional Commits (`fix: ...`, `feat!: ...`). `cog.toml` configures `cog` and defines a `commit-msg` hook that runs `cog verify` and `cog check`; installing it is optional and personal.
- PRs are merged with merge commits (`Merge pull request #N`). `.github/workflows/check-pr-message.yaml` runs `cog check` on pushes, so commit messages (not PR titles) must pass it.
- CI (`ci.yaml`) runs on pushes to `main`, on PRs to `main` and in the merge queue. PRs run full CI by default. After confirming **Require merge queue** is enforced with `CI Passed` required, an admin may set the repository Actions variable `QUICK_CI_ENABLED` to `true` to run quick PR CI (checks and TypeScript tests). To roll back, pause merges, unset it or set it to `false`, and push a new commit to every open PR. Keep queue enforcement enabled until full PR CI succeeds with `CI Passed` on each new head commit; changing the variable does not invalidate existing quick-CI results. Only then disable queue enforcement and resume merges. Values other than `true` (case-insensitive) keep full PR CI. Rust build and tests always run in the merge queue and on `main` (see `docs/rfc/0029-integration-branch-workflow.md`).
- No repo-managed git hooks, PR template or CODEOWNERS.
- Never force-push shared branches or commit secrets.
