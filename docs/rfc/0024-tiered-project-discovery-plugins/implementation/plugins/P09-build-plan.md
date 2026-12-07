# P09 build plan: plugin sources, manifests and captured artifacts

**Baseline:** `origin/main` at `9ef81d89` (merged P08 completion `8744c157`, PR #239, and the plugin-discovery builder rename, PR #240).
**Branch:** `feat/plugin-p09-sources` (rebased on `9ef81d89`).
**Status:** implemented. Plan revision 7 passed two independent reviews and the user approved. P09.1-P09.3 passed slice reviews; both final complete-diff reviews passed at `a32a70dc`. PR pending.
**Risk:** High. P09 touches source materialization, garbage-collection leases,
artifact identity and path containment. The repo's High-risk rules apply even
though the touched crates are not under the cache/dir-walker/capabilities
overrides: a wrong artifact read executes or trusts different bytes, and a
wrong lease/GC interaction can delete a live checkout.

## Assessment

- **Kind:** Large. Three dependent slices across the source layer, API/CLI/MCP
  surfaces, descriptor validation and artifact capture.
- **Risk tier:** High (contract, security boundary, persistent reference sets,
  concurrency). Two independent plan reviews and two final reviews.
- **How much changes:** one new contributor/resolver/error module, one pure
  artifact/descriptor type family, an `ArtifactIdentity` source extension,
  `SubsystemSelection` and CLI/MCP plumbing, install reporting, docs and tests.
  No task-cache key or remote-cache protocol change.
- **Unknowns:** only the v0 module-closure shape (D3) remains a design unknown.
  Platform support (D2/A4) and MCP surface growth (D6/A3) are decided below.
  The closure is the riskiest; slice order lands containment-backed reads
  before the snapshot API.
- **Undo:** revert the PR. `refs/plugin.json` and its `.chain` are read by
  older binaries (pin reconciliation and prune protection), so they are not
  automatically removed by a revert. Manual cleanup is `rm
  .omni/sources/refs/plugin.json{,.chain}`. The lockfile format, task-cache key
  and remote-cache protocol are unchanged; lockfile content can still change as
  plugin-owned pins are released. No migration or persistent format bump.

## Goal and done

Enabled `local` and `git` plugin entries resolve through the shared remote-source
lifecycle into verified, in-memory descriptors whose manifest and entry bytes
are captured once and never re-read from a mutable path. Installation returns the
full plugin reference set, including the empty set, so GC sees exactly the
enabled git sources. Disabled entries perform no source read or fetch. Builtins
need no fetch. No plugin code runs during installation.

Done means the acceptance cases in
[P09-plugin-sources-and-artifacts.md](P09-plugin-sources-and-artifacts.md#acceptance)
and the resolver-level cases below pass at P09's snapshot boundary: capture
rejects escaping paths, later edits/symlink swaps do not change what the snapshot
returns, and a snapshot-only load of the entry succeeds while a path outside the
snapshot is denied. That is the P09 half of "edit between hash and
instantiation"; P13 must repeat it at the real runtime loader.

The plugin contributor fetches nothing when no plugins are enabled, preserves
sibling ref sets and non-plugin pins, and writes the empty plugin set; plugin-owned
pins from an old set are intentionally released by the empty complete set, so the
lockfile may change. A no-flag install still runs the other selected contributors,
which may fetch and update their own reference sets. A workspace with enabled git
plugins now fetches and pins them by default; that is the intentional no-flag
behavior change. On a platform without
`omni_input_view` containment (macOS, Linux without usable `openat2`), an
enabled external plugin fails closed with an actionable diagnostic; a workspace
without enabled external plugins is unaffected. This platform scope is an
explicit product decision for P09 and is recorded in the task doc.

## Scope

In scope:

- `PluginRemoteContributor` with stable subsystem id `plugin`, plus a public
  `PluginSourceResolver`/`PluginSources` that returns descriptors to P10/P13.
- `plugins` in `omni_api::operations::remote_source::SubsystemSelection`, CLI
  `omni remote-sources install --plugins`, MCP tool schema/dispatch, and install
  reports.
- Enabled git materialization through `RemoteSourceManager`: locked commits are
  reused, only `InstallOptions::update` advances mutable refs, unreachable
  remotes carry a prefetch/install hint.
- Enabled local artifact directories (no shared-store reference) and enabled git
  artifact subdirectories.
- Static manifest discovery, parsing and validation; inferred effective ids;
  enabled-id uniqueness; artifact-relative path validation; no code execution.
- Bounded capture of the manifest and the v0 entry closure, an aggregate capture
  budget, per-role limits, snapshot-only module lookup and F08 leases held while
  reads can occur.
- Artifact identity that includes the resolved git commit and normalized
  subdirectory, without changing the existing `from_captured` encoding.
- Contributor/resolver tests, CLI/MCP tests, install-report tests, unreachable
  source, failed-install and concurrent/prune tests.
- P09 status/build-plan docs, the diagnostic prefix table, generated command
  references, and the remote-source user guide.

Out of scope:

- Wiring external plugin descriptors into `Context` runtime loading. P10/P11/P13
  consume the resolver; P09 does not enable an external runtime. Unmatched
  external entries therefore keep their existing `workspace.plugin_unmatched`
  warning behavior until that consumer lands.
- Wasmtime, JS adapters, plugin negotiation, plugin inspection views (P12), P15
  conformance/benchmarks.
- Multi-file import graphs beyond the v0 closure decision (D3). P09 does not
  promise detection of a mixed-generation multi-file closure.
- Any task-cache key, remote-cache protocol, lockfile format or store `VERSION`
  change.
- Pack-contributed plugins (packs have no plugin face).

## Worked example

A workspace declares:

```yaml
plugins:
    - source: builtin
      name: "@omni/javascript"

    - source: local
      path: ./omni/plugins/company # manifest name @acme/company, entry dist/plugin.wasm

    - source: git
      uri: https://example.com/plugins.git
      rev: main
      subdir: plugins/frontend # locked commit abc123

    - enabled: false
      source: git
      uri: https://example.com/never-fetched.git
      rev: main
```

`omni remote-sources install` with no flags resolves all subsystems. The plugin
contributor:

1. Skips the disabled entry without reading or fetching it.
2. Builds a builtin descriptor for `@omni/javascript` without a fetch.
3. Captures the local manifest and entry bytes through a bounded `InputView`
   rooted at `./omni/plugins/company`; infers `@acme/company`; proves the entry
   stays inside that directory; records the bytes for descriptor consumers.
4. Materializes the git checkout once, reads `plugins/frontend/plugin.omni.yaml`
   through an `InputView` rooted at the checkout (so a symlinked `subdir` or
   module cannot escape), infers the manifest name, and captures the snapshot.
5. Returns one reference for the git source and writes the complete
   `refs/plugin.json` set. The local and builtin entries produce no GC roots.
6. Reports `plugin: 1 materialized, 0 deduplicated`, or `0/0` when there are no
   enabled plugins; the empty complete set still replaces an older
   `refs/plugin.json` so released roots are dropped.

If the git source is not locked and cannot be fetched, installation fails with
the sanitized source locator and an actionable online/install hint; reference
sets from the failed run are not published (pins may already have advanced, as
today). If the manifest is missing, duplicated, malformed, too large, has an
escaping entry, or two enabled entries infer the same id, the whole install
fails before reference publication and the old `refs/plugin.json` is preserved.

A live resolver consumer holds the `LeaseSet` while `InputView` reads the
checkout. A concurrent `remote-sources prune --all` skips that checkout. After
capture, the descriptor owns the bytes; a later edit to the checkout does not
change what `CapturedArtifact` returns. Loading a module path that was not in the
snapshot is denied rather than reopened from disk.

## Observed code facts

- `crates/omni_remote_source/src/contributor.rs` defines
  `RemoteSourceContributor<TSys>`; it returns `Vec<RemoteSourceRef>` only, so the
  public resolver must be a separate type, not a trait output.
- `crates/omni_remote_source_contributors/src/lib.rs` declares its modules
  privately; P09.2 must add `pub mod plugin` or re-export the public types.
- `crates/omni_api/src/operations/remote_source.rs` has the `generators`,
  `tools`, `projections` selection, always pushes packs when non-empty, and
  `run_contributors` publishes all selected sets atomically after every
  contributor succeeds. A contributor failure preserves the old reference files;
  pins can advance before that point.
- `crates/omni_remote_source_contributors/src/projection.rs` uses
  `materialize_into` plus an operation-scoped `LeaseSet`.
- `omni_input_view` is merged with `InputView`, `InputLimits`, `InputBudget`,
  `SymlinkPolicy::Reject`, `InputAuthorizer` and `InputError`. It uses
  `omni_path_utils::WorkspacePath`; it does not re-export that type. Linux uses
  `openat2`; Windows uses a held-handle walk; every other platform (including
  macOS) returns `ContainmentUnsupported` without touching the filesystem.
- `crates/omni_plugin_configurations/src/manifest.rs` already models and
  statically validates `plugin.omni.*`, including lexical artifact-relative
  `entry` rules. `validation.rs` validates entries and explicit ids without
  source access.
- `crates/omni_plugin_host/src/identity.rs` defines
  `ArtifactIdentity::from_captured(manifest, modules, entry)`. It hashes the
  manifest and every module key/bytes under distinct domain tags; the entry is
  covered only when it is one of the modules.
- `omni_mcp_core` has no remote-source tool today.
- Command reference pages under `apps/site/content/docs/references/commands` are
  generated by `omni run gen:refdocs -p @omni-oss/site`; they must be
  regenerated and committed, not hand-edited. `apps/site/omni-declspec.json` is
  ignored.
- `SubsystemSelection` has no struct-level serde default today. A new bool field
  without one is a breaking wire change.
- The manager's `RefSetDataV1_0_0.sources` is an unbounded map; no ref-count
  limit exists there.
- `omni_contained_read::input_limits(&FsReadLimits)` is the existing workspace
  limits conversion; `omni_api` does not depend on it yet.
- `crates/omni_remote_source_contributors` has `tokio` only as a dev-dependency;
  a production `spawn_blocking` needs a normal dependency.
- The context plugin-discovery composition root was renamed in PR #240 before
  this branch: production wiring uses
  `Context::with_plugin_discovery(registrations, config, options)` and
  `Context::with_plugin_discovery_runtime(runtime)`. P09 does not add Context
  wiring, but P10/P13 consumers and any tests must use those names.

## Decisions

### D1: Public resolver owns descriptors; the contributor maps them to refs

`omni_remote_source_contributors` re-exports a public `plugin` module:

```rust
pub struct PluginSourceResolver {
    entries: Vec<PluginSourceConfiguration>,
    workspace_root: PathBuf,
    limits: PluginSourceLimits,
}

pub struct PluginSourceLimits {
    manifest: InputLimits,
    module: InputLimits,
    aggregate: InputLimits,
    max_manifest_bytes: u64,
    max_module_bytes: u64,
    max_total_module_bytes: u64,
    max_module_files: usize,
    max_sources: usize,
}

impl PluginSourceLimits {
    /// Derives every bound with `min(base, P09 requirement)`. Fails with
    /// `plugin_source.limits_too_small` when the workspace base cannot support
    /// the required list-then-read (at least 2 tracked inputs, 3 operations:
    /// directory list, manifest read, entry read).
    pub fn from_input_limits(base: InputLimits) -> Result<Self, PluginSourceError>;

    /// Lower-only test/consumer knobs; a raise or `0` is rejected.
    pub fn with_max_sources(self, max: usize) -> Result<Self, PluginSourceError>;
    pub fn with_max_manifest_bytes(self, max: u64) -> Result<Self, PluginSourceError>;
    pub fn with_max_module_bytes(self, max: u64) -> Result<Self, PluginSourceError>;
    pub fn with_max_total_module_bytes(self, max: u64) -> Result<Self, PluginSourceError>;
    pub fn with_max_module_files(self, max: usize) -> Result<Self, PluginSourceError>;

    pub fn manifest_limits(&self) -> &InputLimits;
    pub fn module_limits(&self) -> &InputLimits;
    pub fn aggregate_limits(&self) -> &InputLimits;
}

/// Public wrapper; inner enum and `kind` follow `docs/patterns/errors.md`.
pub struct PluginSourceError {
    kind: PluginSourceErrorKind,
    inner: PluginSourceErrorInner,
}

pub enum PluginSourceErrorKind { /* manifest, id, source, capture, limits */ }

impl PluginSourceResolver {
    pub fn new(
        entries: Vec<PluginSourceConfiguration>,
        workspace_root: impl Into<PathBuf>,
        limits: PluginSourceLimits,
    ) -> Self;

    pub async fn resolve<TSys: RemoteSourceSys + Send + Sync>(
        &self,
        manager: &RemoteSourceManager<TSys>,
        options: &InstallOptions,
        leases: &LeaseSet,
    ) -> Result<PluginSources, PluginSourceError>;
}

pub struct PluginSources {
    pub descriptors: Vec<PluginDescriptor>,
    /// Filled by the resolver from the git descriptors.
    pub refs: Vec<RemoteSourceRef>,
}

pub struct PluginDescriptor {
    pub activation_index: usize,
    pub effective_id: String,
    pub canonical_name: String,
    pub locator: String,
    pub kind: PluginDescriptorKind,
}

pub enum PluginDescriptorKind {
    Builtin,
    External {
        source: PluginArtifactSource,
        manifest: PluginManifest,
        artifact: CapturedArtifact,
    },
}

pub enum PluginArtifactSource {
    Local { path: PathBuf },
    Git {
        /// The materialized checkout and the pin that fixes its content.
        reference: RemoteSourceRef,
        subdir: Option<String>,
    },
}
```

`PluginRemoteContributor::contribute` calls `resolve` and returns
`PluginSources.refs`. The install path discards descriptors after validation; a
future loader or P13 calls `resolve` directly and keeps them. A test gets
descriptors outside `contribute`. P09.2 defines the full `CapturedArtifact` data
shape; P09.3 adds its snapshot methods.

The descriptor's `manifest` keeps the parsed declaration, but P09 normalizes the
entry path into `CapturedArtifact.entry`; consumers (P13) load
`artifact.entry`/`identity_inputs()` and never `manifest.entry`. A test asserts
the normalized artifact entry and the raw manifest entry are distinguished.

Rejected alternative: putting descriptors in `omni_plugin_host` and making the
source contributor depend on the host. That reverses the intended direction
(source layer → host consumer) for no benefit; P09 does not need host scheduling.

### D2: Capture through `omni_input_view`

Artifact capture opens `InputView` and uses only contained reads:

- git: root is the materialized checkout; the validated literal `subdir` is a
  path prefix. A symlinked `subdir` or module is a containment error, not an
  escape.
- local: root is the cleaned declared directory (the one literal path; a `..`
  in the declaration resolves to that directory and is allowed, matching other
  local source kinds); the artifact is the root.

The install-scoped authorizer is a private `InstallReadAuthorizer` returning
`AuthDecision::Allow`: source installation is not hook execution and this grants
no plugin authority. `SymlinkPolicy::Reject` is mandatory. We do not add a second
path walker or a canonicalize-then-open path. Capture runs inside
`tokio::task::spawn_blocking` because `InputView` is synchronous; P09.2 adds a
normal `tokio` dependency with the `rt` feature.

On a platform where containment is unsupported (macOS, Linux without
`openat2`/with `openat2` blocked), an enabled external plugin fails closed with
the existing `input_view.containment_unsupported` diagnostic plus the activation
and sanitized locator in the wrapper message. It never falls back to an
uncontained read. A workspace with no enabled external plugins is unaffected.

Rejected alternative: `std::fs::read` with `symlink_metadata` checks. That
leaves the check/open race the acceptance cases explicitly exercise.

### D3: v0 module closure is the manifest plus the declared entry

The current manifest has one `entry` and no import or additional-module
declaration. P09 captures exactly the manifest file and that entry file as the
v0 closure. The entry is stored **inside** `modules` under its artifact-relative
`WorkspacePath`, so `ArtifactIdentity::from_captured`/`from_captured_source`
covers it. Any other path is denied, so a mutated import or a post-capture
symlink swap cannot be loaded.
P10/P13 must extend capture through the same type before enabling a runtime that
requires a multi-file closure; this plan does not invent a wire field for it.

P09.3 adds a snapshot loader seam: `CapturedArtifact::load_entry()` returns the
captured entry bytes, and `module()`/a loader helper resolves only snapshot
keys (both are normal methods, not test-only). A test captures, mutates the
source file, then loads the entry and gets the old bytes while an
out-of-snapshot import request is denied. That is P09's "edit between hash and
instantiation" proof; P13 repeats it at the actual runtime loader.

Manifest and entry are two separate reads, so P09 does not claim the pair came
from one atomic build generation. A concurrent edit between those reads can
produce a mixed-generation pair; hash/load equality is guaranteed for the
captured bytes only. Multi-file import graphs are neither declared nor checked.

### D4: Keep the existing install transaction

`PluginRemoteContributor` returns its complete reference list to the existing
`run_contributors`, which stages all selected reference sets and publishes after
every contributor succeeds. P09 does not add a plugin-private reference writer
or a lazy additive path. Empty complete sets are returned, not skipped. The
manager's existing `RefSetData` has no count limit, so P09 adds a host-owned
`max_sources` check in `PluginSourceLimits` before any fetch.

### D5: Typed `plugin_source` diagnostics, forwarding `input_view`

Add `crates/omni_remote_source_contributors/src/error.rs` with
`omni_codes::prefixes!("plugin_source")`, a wrapper + inner enum (per
`docs/patterns/errors.md`), and record the prefix in
`docs/patterns/diagnostic-prefixes.md`. Add `omni_codes`, `omni_diagnostic`,
`strum`, `thiserror` and `derive_new` only where used.

Mapping:

| Failure | Code |
| --- | --- |
| `InputView` containment/symlink/unsupported/too-large/budget/not-regular/io | wrapped; **delegate/forward** the existing `input_view.*` code and keep the cause chain; wrapper message names activation and sanitized locator |
| manifest missing | `plugin_source.manifest_missing` |
| duplicate manifest | `plugin_source.manifest_ambiguous` |
| manifest parse | `plugin_source.manifest_parse` |
| `ManifestValidationError` | `plugin_source.manifest_invalid` |
| missing entry | `plugin_source.entry_missing` |
| entry/subdir path escape found by P09 checks | `plugin_source.path_escapes` |
| duplicate enabled effective id | `plugin_source.duplicate_id` |
| workspace containment limits too small for list+read | `plugin_source.limits_too_small` |
| remote materialization failure | `plugin_source.materialize` with prefetch/install hint |
| too many enabled git sources | `plugin_source.too_many_sources` |

Manifest parse/validation errors never echo file contents. The sanitized
locator is the existing `PluginSourceConfiguration::locator`, which strips git
credentials. Add a CLI-boundary test that a manifest/duplicate-id failure exits
nonzero with the stable code, and a mapping unit test that asserts both the
forwarded `input_view.*` code (via `omni_diagnostic::find`) and the wrapper
message context.

### D6: MCP gets a thin install tool

`omni_mcp_core` gains `remote_sources_install` (not read-only) with the same
request shape as the API, including `select.plugins`. This is additive surface
growth explicitly requested by P09. The tool model goes in
`src/model/remote_source.rs`, the list/dispatch/shared-working-dir arms in
`src/tools/mod.rs` and `src/server.rs`, and the call in
`src/tools/remote_source.rs`. Generic bounds use
`omni_api::operations::remote_source::RemoteSourceInstallSys`; both server impl
blocks and both match arms must carry it. If reviewers reject the new tool, the
fallback is to expose only the shared `SubsystemSelection` schema and record the
MCP requirement as satisfied by the API type.

### D7: Paths are typed `WorkspacePath`, not a second validator

`CapturedArtifact` keys are `omni_path_utils::WorkspacePath`, so the lookup cannot
be expressed with an absolute, `..`, `.` or backslash path. `omni_plugin_configurations`
gains `omni_path_utils` (a leaf path type, still data-only); it does **not** gain
`omni_input_view` or any I/O dependency. `omni_input_view` stays in
`omni_remote_source_contributors`.

### D8: Limits derive from workspace containment, lower-only

The API handler resolves `FsReadLimits` from
`workspace.containment.fs_read_limits()` and converts once with
`omni_contained_read::input_limits`; `omni_api` gains that dependency. The
handler emits a plain `eyre` error with the existing `invalid containment`
wording when this fails; `workspace.invalid_containment` is a
`ContextErrorInner` code that `omni_api` cannot construct, and Context normally
rejects invalid containment before install.

`PluginSourceLimits::from_input_limits(base: InputLimits)` derives every view
bound with `min(base, requirement)`:

- manifest view: `max_file_bytes = min(base.max_file_bytes, 1 MiB)`,
  `max_total_bytes = min(base.max_total_bytes, 1 MiB)`,
  `max_tracked_inputs = min(base.max_tracked_inputs, 2)` (listing the artifact
  directory plus reading the manifest),
  `max_operations = min(base.max_operations, 8)`, and directory/path limits from
  `base`.
- module view: `max_file_bytes = min(base.max_file_bytes, max_module_bytes)`,
  `max_total_bytes = min(base.max_total_bytes,
  base.max_total_bytes.saturating_sub(manifest_reserve)).min(max_total_module_bytes)`
  so one artifact's manifest plus entry always fits the aggregate,
  `max_tracked_inputs = min(base.max_tracked_inputs, max_module_files)`,
  `max_operations = min(base.max_operations, max_module_files)`, and the rest
  from `base`. It does not list; the manifest view does.
- `manifest_reserve` is a construction-time constant (1 MiB). It reserves room
  for the manifest in the aggregate and is independent of the lowerable
  `max_manifest_bytes`; lowering the manifest limit never raises the module
  view.
- aggregate view: `base` for a shared `InputBudget::new(base)`, passed to every
  artifact view. This bounds all enabled plugins together by
  `base.max_total_bytes`/`base.max_operations`, not per artifact.

If `base.max_tracked_inputs < 2`, `base.max_operations < 3` (directory
list, manifest read, entry read), or `base.max_total_bytes <= manifest_reserve`,
construction fails with `plugin_source.limits_too_small` and a hint to raise the
workspace containment limits. `PluginSourceLimits` fields are private; only the constructor and
lower-only builders exist, so a consumer cannot raise a workspace bound.

`PluginSourceLimits` also carries `max_manifest_bytes` (1 MiB, at most the
reserve), `max_module_bytes` (8 MiB), `max_total_module_bytes` (16 MiB default
upper bound), `max_module_files` (16) and `max_sources` (256). The effective
module total is
`min(max_total_module_bytes, base.max_total_bytes - manifest_reserve)`. The
lower-only builders lower the corresponding view
`max_file_bytes`/`max_total_bytes`/tracked-input/operation bounds and reject
`0`; `with_max_manifest_bytes` lowers the manifest view only and leaves the
module view/effective total unchanged; `with_max_total_module_bytes` lowers
both the field and the module view. `max_sources` counts unique enabled **git**
sources (the `refs/plugin.json` roots), not builtins or local entries.
`max_module_bytes` is checked after the bounded read; the pre-allocation bound
is the module view's `max_file_bytes`. One artifact fits inside the aggregate by
construction. With the default module bounds a second boundary artifact trips
the shared budget; more generally the shared aggregate is the binding limit,
and lower-only module bounds can let several smaller artifacts fit. Tests state
that distinction explicitly.

### D9: Artifact identity includes the resolved source

`omni_plugin_host::ArtifactIdentity` keeps its existing
`from_captured(manifest, modules, entry)` encoding unchanged. P09.3 adds the
source identity type in the lower `omni_plugin_configurations` crate and the
host constructor that consumes it; the source contributor does not depend on
the host:

```rust
// omni_plugin_configurations::artifact
pub enum ArtifactSourceIdentity {
    Local,
    Git { pin: String, subdir: Option<String> }, // subdir normalized, root = None
}

// omni_plugin_host::identity
impl ArtifactIdentity {
    pub fn from_captured_source(
        source: ArtifactSourceIdentity,
        manifest: &[u8],
        modules: impl IntoIterator<Item = (String, Vec<u8>)>,
        entry: &str,
    ) -> Self;
}
```

Encoding: a versioned source domain tag
(`b"omni.artifact-source\0\x01"`), a kind tag (`0` Local, `1` Git in
little-endian `u64`), length-framed UTF-8 `pin` (empty for Local) and
length-framed normalized `subdir` (empty for root/Local), then the existing
manifest domain tag with the manifest bytes, then the existing module domain
tags/key framing and entry. `from_captured_source` therefore differs for a
manifest-byte change, a commit change, a subdir change and local-vs-git with
identical closure bytes. `from_captured` remains byte-for-byte the old
`\x01` encoding, so existing inference identities are unchanged and no
`INFERENCE_HOST_IMPL_VERSION` bump is needed. The source tag is pinned in a
golden test and is a deliberate bump if changed.

`PluginArtifactSource::identity()` returns the config-crate
`ArtifactSourceIdentity` with the already-normalized subdir; P09 normalizes
`entry` and `subdir` before they reach the descriptor. P09 tests
`from_captured_source` in `omni_plugin_host`; P13 uses it with the descriptor's
source and `CapturedArtifact::identity_inputs()`. A dependency-direction test
keeps `omni_remote_source_contributors` free of `omni_plugin_host`.

## Slices

Each slice leaves the tree building and safe to stop after. Each is reviewed
independently after its commit; the reviewed SHA is recorded in the status
section below.

### Slice P09.1 — selection, contributor shell, CLI/MCP/report plumbing

Files:

- `crates/omni_remote_source_contributors/src/plugin.rs` (new), `lib.rs`.
- `crates/omni_api/src/operations/remote_source.rs`.
- `crates/omni_cli_core/src/commands/remote_source.rs`.
- `crates/omni_mcp_core/src/model/remote_source.rs` (new),
  `src/model/mod.rs`, `src/tools/mod.rs`, `src/tools/remote_source.rs` (new),
  `src/server.rs`.
- `docs/patterns/diagnostic-prefixes.md` only if the prefix lands here.

Behavior:

- `#[serde(default)]` on `SubsystemSelection`; add `plugins`; `resolve()` includes
  `!plugins` in the empty-selection test.
- `--plugins` flag; plugin-only selection processes only plugin contributors
  (packs remain unconditional as today for every partial selection).
- MCP `remote_sources_install` tool and shared-mode parsing.
- Plugin contributor materializes enabled git sources and returns refs. Local
  and builtin entries are enabled no-ops in this slice. Disabled entries are
  ignored. Before any fetch it applies a fixed `MAX_PLUGIN_SOURCES = 256` cap to
  unique enabled git sources; P09.2 moves the same cap into
  `PluginSourceLimits`.
- Always push the plugin contributor when selected, even with zero entries.
- Install report includes `plugin` with zero counts.

Tests:

- old payload `{"generators":true,"tools":true,"projections":true}`
  deserializes with `plugins=false`; schema lists it optional.
- `SubsystemSelection { plugins: true, .. }` resolves plugin-only; `--plugins`
  alone creates no generator/tool/projection refs.
- CLI parse tests updated; MCP tool list/shared schema/read-only flag.
- empty contributor writes `refs/plugin.json` with `sources: {}`; seed a
  non-empty old set and assert it is replaced; sibling refs untouched.
- `--generators` alone does not create/fetch plugin refs.
- later-contributor failure preserves all old ref sets (lockfile may have
  advanced; do not assert lockfile equality).
- builtin-only/disabled-only entries make no materialize/invalidate/fetch call
  (assert via a manager/driver seam or source-text guard, not "no manager call").
- an enabled git entry contributes through the real manager with one ref/pin and
  one checkout; two entries on one repo deduplicate through `contribute`.
- many builtins/local entries plus one git entry succeeds and the cap counts only
  unique git sources; more than `MAX_PLUGIN_SOURCES` unique enabled git sources
  fails before fetch.
- `run_contributors` with the real empty plugin contributor reports `plugin`
  with zero materialized/deduplicated counts.
- cross-version note: an older server receiving `{"plugins":true}` treats all
  false as "all"; record as an accepted mixed-version residual.

### Slice P09.2 — resolver, manifests, ids, containment-backed reads

Files:

- `crates/omni_remote_source_contributors/src/plugin.rs` (resolver, descriptors),
  `src/error.rs` (new), `src/lib.rs` (`pub mod plugin` or re-exports),
  `Cargo.toml` (normal `tokio` with `rt`, `omni_input_view`, `omni_path_utils`,
  `omni_plugin_configurations`, error deps).
- `crates/omni_plugin_configurations/src/artifact.rs` (full data shape:
  `CapturedBytes`, `CapturedArtifact` with raw fields, constructor,
  `ArtifactSourceIdentity`), `src/validation.rs` (shared artifact-path
  normalizer), `src/lib.rs`, `Cargo.toml` (`omni_path_utils` only).
- `crates/omni_api/src/operations/remote_source.rs`, `Cargo.toml`
  (`omni_contained_read` for the limits conversion).
- `docs/patterns/diagnostic-prefixes.md`.

Behavior:

- Filter to enabled entries in workspace order; dedupe materialization by
  `RemoteSource` so two activations on one repo invalidate once.
- Builtin: descriptor from loaded config only, effective id explicit or
  canonical name; no fetch.
- Local: one literal directory, resolved under the workspace root, require a
  directory; manifest and entry read through `InputView`, bounded, parsed and
  validated.
- Git: validate the literal `subdir`, materialize with `materialize_into`, use
  the checkout root as the view root and `subdir` as the prefix.
- Discovery: the manifest view lists the artifact directory one level (tracked
  paths: the directory and the manifest), selects exactly one supported
  `plugin.omni.{yml,yaml,json,toml}`, then reads that manifest through the same
  view. The module view reads the entry without listing. One
  `InputBudget::new(limits.aggregate)` is shared by every manifest/module view
  from the first artifact, so all enabled plugins together are bounded by the
  workspace totals.
- Normalize `entry` and git `subdir` with one shared artifact-path normalizer:
  strip trailing/duplicate separators and `.` segments; reject `..`, backslashes,
  NUL, absolute/drive-prefixed values and an empty result. The descriptor/source
  identity gets the normalized form only; `plugins/frontend/` and
  `plugins/frontend` are the same identity.
- Infer omitted ids from the manifest `name`; explicit `id` wins. Validate
  enabled-id uniqueness across builtins, local and git after resolution, with
  both declaration locations. Disabled entries reserve nothing.
- Validate `PluginManifest::validate()` and source-dependent checks: exactly one
  manifest, regular file, entry exists and stays inside the artifact directory,
  `subdir` resolves inside the checkout, `max_sources` before any fetch (unique
  enabled git sources only).
- Store `CapturedArtifact` in the descriptor. No runtime, hook or build command
  is invoked.

Tests:

- valid local artifact with omitted id, explicit id override, all four formats.
- missing, duplicate, symlinked and malformed manifest; unknown manifest key;
  list-then-read manifest succeeds (tracked-input budget).
- missing/non-regular entry; symlinked entry/intermediate; symlinked git
  `subdir`.
- duplicate inferred ids, explicit-vs-inferred collision, disabled id not
  reserving.
- disabled local path with a broken manifest is never read; disabled git source
  is never fetched.
- builtin effective id participates in collision checks without a fetch.
- `entry`/`subdir` with `..`, absolute, backslashes or empty results rejected;
  trailing/duplicate separators and `.` segments normalize; local `path: ../x`
  resolves to that directory (allowed) and is tested.
- `PluginSourceLimits::from_input_limits` never exceeds any base field;
  `max_tracked_inputs: 1`, `max_operations: 2` and
  `max_total_bytes <= manifest_reserve` fail with
  `plugin_source.limits_too_small`; a caller cannot raise a base bound via the
  lower-only builders.
- lower-only builders: parameterized tests per builder
  (`with_max_sources`, `with_max_manifest_bytes`, `with_max_module_bytes`,
  `with_max_total_module_bytes`, `with_max_module_files`) assert a successful
  lowering changes the corresponding field/derived view bound, a raise is
  rejected, and `0` is rejected (including `with_max_sources(0)`).
- lowering `max_manifest_bytes` leaves the module view/effective total
  unchanged; `with_max_total_module_bytes(8 MiB)` lowers both the field, the
  module view and the effective total; a boundary artifact (1 MiB manifest +
  8 MiB entry) at the lowered total is accepted and one byte over fails.
- with default module bounds, one boundary artifact fits and a second trips the
  shared `max_total_bytes`; with a 4 MiB module total and base `max_operations`
  high enough for four artifacts (for example 16), three small artifacts
  (1 MiB manifest + 4 MiB entry each) fit within the 16 MiB aggregate and a
  fourth trips, proving the aggregate is the binding limit rather than a
  per-artifact count.
- a separate minimum case covers the three operations for one artifact
  (directory list, manifest read, entry read).
- two activations on different subdirs of one repo: 1 materialized,
  0 deduplicated in the report (one ref), one ref.
- explicit update advances a mutable ref; ordinary install reuses the locked
  commit after the source becomes unavailable; missing tree/unreachable source
  fails with locator and prefetch/install hint.
- `max_sources` fails before fetch.
- failed plugin manifest after another selected subsystem preserves all old ref
  sets (not necessarily the lockfile).
- `PluginSourceResolver::resolve` returns a descriptor outside `contribute`;
  the normalized `artifact.entry` differs from a raw `./`/trailing manifest
  entry and consumers can use the artifact accessor.
- P09.2 source-text guard: production `plugin.rs` contains `materialize_into(`
  and no `.materialize(`; add it to the API guard lists and the contributor-id
  guard.

### Slice P09.3 — captured-byte snapshot, identity source and concurrency

Files:

- `crates/omni_plugin_configurations/src/artifact.rs` (snapshot methods; the
  raw types and `ArtifactSourceIdentity` land in P09.2), tests.
- `crates/omni_remote_source_contributors/src/plugin.rs` (snapshot use, test
  seam), tests.
- `crates/omni_plugin_host/src/identity.rs` (`from_captured_source`),
  `crates/omni_plugin_host/tests/artifact_identity.rs` (new).
- Crate manifests as needed.

Behavior:

- `CapturedArtifact` has `manifest_path`, `manifest`, `entry` and
  `modules: BTreeMap<WorkspacePath, CapturedBytes>`, with the entry inserted by
  construction. `module(&WorkspacePath)` and `load_entry()` are normal methods
  that return only captured entries; there is no path parsing or filesystem
  access.
- `identity_inputs()` yields `(manifest_bytes, modules including entry,
  entry.as_str())`. No second identity encoding. P13 combines it with
  `ArtifactIdentity::from_captured_source` from D9.
- Hold the caller's `LeaseSet` through all capture reads; the contributor does
  not absorb or drop it. A test-only `PluginResolveHooks` pauses after
  materialization for the prune race.
- No post-capture reopen; a file edit, delete or symlink swap changes nothing.

Tests:

- `CapturedArtifact` returns the exact captured bytes after mutating, deleting
  or swapping the source path; `module` for an import/other path is `None`;
  `load_entry` after an edit returns the old bytes.
- `identity_inputs` includes the entry under its artifact-relative key;
  `ArtifactIdentity::from_captured_source` changes with manifest bytes and entry
  bytes, with two git subdirs, two commits, and local-vs-git using identical
  closure bytes; `from_captured` golden output is unchanged; the source tag is
  pinned in a golden vector; normalized `plugins/frontend/` and
  `plugins/frontend` produce the same source identity.
- oversized manifest/entry fail; the manifest view allocates at most
  `max_manifest_bytes`. The v0 closure is exactly one entry, so
  `max_module_files` is a future-closure bound (its builder is tested); a
  multi-entry closure test belongs with P13.
- deterministic prune-during-capture: pause after materialization, run
  `prune --all`, assert `skipped_in_use`; after release it is reclaimable.
- two concurrent installs sharing one repo materialize one checkout and publish
  the same pin without a partial reference document.
- `ContainmentUnsupported` mapping is unit-tested as a pure
  `InputError -> PluginSourceError` mapping (CI Linux/Windows may not reach the
  real unsupported path); the plan/PR names macOS, old Linux kernels and
  sandboxes blocking `openat2`.
- builtins produce no reference and no read; source-text guard confirms
  production `plugin.rs` does not import `omni_plugin_host` or construct a host
  registry (the identity test lives in `omni_plugin_host`); a dependency-
  direction test (like `omni_plugin_configurations/tests/dependency_direction.rs`)
  asserts the contributor crate has no host dependency.
- empty complete set releases a previously referenced checkout: seed a
  non-empty plugin set, run zero enabled plugins, then `prune --unused` (not
  `--all`) reclaims the old checkout and reports no `skipped_referenced`.

## Acceptance mapping

| Acceptance | Slice | Test |
| --- | --- | --- |
| Concurrent acquire/update/GC | P09.3 | prune-during-capture; two concurrent installs; existing F08 tests unchanged |
| Unreachable/missing-pin errors | P09.2 | locked commit reused with source removed; missing tree/unreachable source has locator + hint |
| Failed install keeps old references | P09.1/P09.2 | later-contributor failure preserves every old ref set; lockfile advancement is not claimed |
| Captured bytes are identity==load at the snapshot boundary; out-of-snapshot paths denied | P09.3 | `load_entry`/`module` after mutation return old bytes/deny; `from_captured_source` covers entry + source |
| Entry/import mutation, symlink swap, edit between hash and instantiation | P09.2 capture half; P09.3 snapshot load half | capture rejects symlinks; snapshot load ignores later edits; P13 repeats at the runtime loader |
| Paths cannot escape artifact directory | P09.2/P09.3 | `entry`/`subdir` lexical checks; InputView containment tests |
| Builtins need no fetch | P09.1/P09.2 | builtin-only install succeeds with no materialize/invalidate call |
| Disabled entries cause no read/fetch | P09.1/P09.2 | disabled broken local/git entries succeed with no reads |
| Full plugin reference set, including empty | P09.1 | empty set replaces old; sibling sets untouched; released checkout prunable with `--unused` |
| Source installation never runs hooks/code | P09.2/P09.3 | no host import/registry; static fixtures only |
| Platform without containment fails closed | P09.2/P09.3 | pure error mapping + `ContainmentUnsupported` test; macOS/Linux-without-`openat2` documented |

## Risks and mitigations

- **Wrong bytes under a digest:** `CapturedArtifact` owns the exact bytes;
  `from_captured_source` hashes those bytes plus source. Residual: a module not
  in the v0 closure cannot be loaded; deliberate fail-closed limit.
- **Mixed-generation closure:** manifest and entry are separate reads; a
  concurrent edit can produce a mixed pair. P09 guarantees hash/load equality
  only for captured bytes, not atomic-generation membership. P13 owns the
  runtime loader test and any integrity manifest.
- **Path escape / symlink race:** `InputView` containment is the only reader;
  no fallback. Unsupported platforms fail closed.
- **GC deletes a live checkout:** contributor uses `materialize_into` with the
  install's `LeaseSet`; the existing publisher keeps the lease through
  reference publication.
- **Partial reference publication:** existing staged `update_ref_sets`; P09
  adds no new writer. Pins can advance before a later failure.
- **Reference-set growth:** explicit `max_sources` (256) checked before fetch.
- **Aggregate capture growth:** one shared `InputBudget` across every artifact
  view bounds all plugins together by the workspace totals, not 256 × per-plugin
  limits.
- **Wire compatibility:** struct-level `#[serde(default)]`; old JSON with three
  fields parses. An old server cannot understand `plugins:true`; it sees an
  empty selection and processes all subsystems. Record as a mixed-version
  residual.
- **No-plugin default:** the plugin contributor fetches nothing when no plugins
  are enabled and preserves sibling refs/non-plugin pins; plugin-owned pins are
  released by the empty complete set, so the lockfile may change. A no-flag
  install still runs the other selected contributors. A workspace with enabled
  git plugins now fetches on no-flag install; that is intended.
- **Cache identity:** `ArtifactIdentity::from_captured` is byte-for-byte
  unchanged; `from_captured_source` is additive and only used for external
  plugins. No task-cache key, remote-cache protocol or `CACHE_KEY_VERSION`
  change.
- **Unsupported containment:** external plugin install fails closed with
  `input_view.containment_unsupported`; macOS, old Linux kernels and sandboxes
  blocking `openat2` are affected. This is a consumer-visible residual in the
  PR description.
- **MCP surface growth:** additive install tool, mapped one-to-one to the API
  operation; read-only false.

## Rollback

- Revert the merge commit. No persistent format, lockfile, cache key or store
  layout changed.
- `refs/plugin.json` and `.chain` are honored by older binaries (pin
  reconciliation reads every ref set; prune protection reads registrations).
  A revert does not remove them. To release the references, remove those two
  files manually and run prune if the checkouts should be reclaimed.
- Per slice: P09.1 adds fetches/pins/refs under the default selection; P09.2
  adds contained reads and validation; P09.3 adds in-memory snapshot/identity
  types and concurrency coverage. Reverting a later slice leaves the earlier
  ones safe.

## Verification

Run the non-interactive checks from `CONTRIBUTING.md`, scoped to changed
crates at minimum:

```bash
cargo fmt -p omni_remote_source_contributors -p omni_plugin_configurations -p omni_plugin_host -p omni_api -p omni_cli_core -p omni_mcp_core -- --check
cargo clippy -p omni_remote_source_contributors -p omni_plugin_configurations -p omni_plugin_host -p omni_api -p omni_cli_core -p omni_mcp_core -- -D warnings
cargo test -p omni_remote_source_contributors
cargo test -p omni_plugin_configurations
cargo test -p omni_plugin_host
cargo test -p omni_api
cargo test -p omni_cli_core
cargo test -p omni_mcp_core
cargo test -p omni_remote_source
```

Also run the existing remote-source, projector, generator and tool contributor
tests because the contributor/selection wiring is shared. Regenerate and commit
command references:

```bash
omni run gen:declspec -p @omni-oss/site
omni run gen:refdocs -p @omni-oss/site
```

Run the TS remote-sources e2e if the CLI surface changes:
`omni run test:integration -p @omni-oss/omni-tests` (or the scoped equivalent in
`tests/omni-tests/src/remote-sources.e2e.spec.ts`). Do not hand-edit generated
reference pages.

## Assumptions and open questions

- **Assumption A1:** `omni_input_view` is the intended containment primitive for
  P09, and P09 adds F10.2 (containment + reads) as an explicit dependency. It
  does not use F10.3 revalidation. Update the P09 task doc's dependency line
  accordingly.
- **Assumption A2:** a v0 module closure of manifest + entry is acceptable
  because no enabled external runtime ships in P09 and P13's Wasm artifact is a
  single file. If reviewers require multi-file JS import capture now, P09.3
  grows and needs a new closure declaration.
- **Assumption A3:** MCP should expose install because the request asks for MCP
  schemas; otherwise the MCP requirement is vacuously satisfied by the shared
  API type. The tool is additive and thin.
- **Assumption A4 / product decision:** external plugin installation requires
  `omni_input_view` containment. Unsupported platforms fail closed; this is
  recorded in the P09 task doc rather than silently skipping.
- **Open question Q1:** should source install validate `dependency_bindings`
  against resolved manifests now, or leave that to P06/P10? Plan: leave it to
  P06's activation graph, because P09 does not construct a registry. If a
  reviewer wants the earlier check, add a pure post-resolution check and tests.

## Review log

Plan reviewers: revision 1 returned FAIL (two reviews); revisions 2-6 returned
FAIL (two delta reviews each); revision 7 returned PASS from both independent
reviewers. Build approved by the user.

| Review | Revision 1 | Revision 2 | Revision 3 | Revision 4 | Revision 5 | Revision 6 | Revision 7 |
| --- | --- | --- | --- | --- | --- | --- | --- |
| 1 | FAIL | FAIL | FAIL | FAIL | FAIL | FAIL | PASS |
| 2 | FAIL | FAIL | FAIL | FAIL | FAIL | FAIL | PASS |

Slice review SHAs: P09.1 implementation `0c1449b3`; review BLOCKED and fixed in
`567174c0`; independent re-review PASS at `567174c0`. P09.2 implementation
`1f80f301`; review findings fixed in `06c6cb0f`, `28f2744f` and `285221c0`;
independent re-review PASS at `285221c0`. P09.3 implementation `0ee8460d`;
review findings fixed in `c8d1b03f` and `b681e76c`; independent re-review PASS
at `b681e76c`.

## Status

Slice P09.1: implemented and reviewed PASS (`567174c0`). Slice P09.2:
implemented and reviewed PASS (`285221c0`). Slice P09.3: implemented and
reviewed PASS (`b681e76c`). Two final complete-diff reviews PASS at `a32a70dc`.
PR #241 opened at `a32a70dc`; later commits fix CI and bot review findings.

Post-review follow-up: a review question on duplicated source fields collapsed
`PluginDescriptor` to one struct plus `PluginDescriptorKind`, and replaced
`PluginArtifactSource::Git`'s re-encoded `uri`/`rev`/`pin` with the store's
`RemoteSourceRef`. D1 above shows the current shape; the git branch now builds
one reference per materialized source instead of restating it.
