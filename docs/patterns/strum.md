# strum-derived enums

Before doing anything with an enum, check this pattern first, then the
[strum docs](https://docs.rs/strum/latest/strum/) to see whether a derive there
already provides the utility you need. The sections below record how the repo
uses `strum` today, not the limit of what it offers.

`strum` is declared in the workspace `Cargo.toml`. The repo uses it for the
shapes below. Pick the existing shape for the job instead of inventing a new
combination, and use a derive from the strum docs when none of the shapes fit.

A crate that needs `strum` adds `strum = { workspace = true }`; do not pin a
version per crate. Import only the derives in use:

```rust
use strum::{EnumDiscriminants, EnumIs, IntoDiscriminant as _};
```

## Discriminants: a `*Kind` for a data-carrying enum

This is the dominant shape: the data-carrying enum stays private and callers
classify it through a payload-free `Copy` enum.

```rust
use strum::{EnumDiscriminants, IntoDiscriminant as _};

#[derive(Debug, thiserror::Error, omni_diagnostic::Diagnostic)]
#[error(transparent)]
#[diagnostic(forward)]
pub struct EnvLoaderError(pub(crate) EnvLoaderErrorInner);

impl EnvLoaderError {
    pub fn kind(&self) -> EnvLoaderErrorKind {
        self.0.discriminant()
    }
}

impl<T: Into<EnvLoaderErrorInner>> From<T> for EnvLoaderError {
    fn from(inner: T) -> Self {
        Self(inner.into())
    }
}

#[derive(Debug, thiserror::Error, EnumDiscriminants, omni_diagnostic::Diagnostic)]
#[strum_discriminants(name(EnvLoaderErrorKind), vis(pub))]
pub(crate) enum EnvLoaderErrorInner {
    #[error(transparent)]
    #[diagnostic(delegate)]
    Io(#[from] std::io::Error),
    // ...
}
```

The rules that hold across the repo:

- Derive `EnumDiscriminants` on the inner enum, not the wrapper. Name the
  generated enum `<Wrapper>Kind` and give it `vis(pub)`.
- Keep the inner enum `pub(crate)`; callers see the wrapper and the kind.
- Return `self.0.discriminant()` from `kind()`; `IntoDiscriminant` is the trait
  that provides it.
- Add `impl<T: Into<Inner>> From<T> for Wrapper` so `?` works at the boundary.
- Never hand-write a parallel kind enum. `strum` regenerates the kind when the
  inner enum changes, so a new variant cannot be silently left out of the
  classification.

Typical examples: `crates/env_loader/src/error.rs`,
`crates/omni_context/src/context.rs`, `crates/omni_core/src/project_graph.rs`.
For the error and diagnostic conventions themselves see
[errors.md](errors.md). New errors should start from the `rust-error` generator
(`generators/rust-error/templates/{{ vars.rust_file_name }}.rs.tpl`), which
emits this shape.

Some wrappers snapshot the kind at construction instead of deriving it on
demand (`kind: LexerErrorKind` in `crates/env/src/lexer/error.rs`, and
`ExpansionError` in `crates/env/src/expand/mod.rs`). Use that only when the
wrapper already consumes the inner enum or carries additional context; otherwise
prefer the newtype above, which cannot go stale.

## Derive on the kind only what callers use

The kind is API. Add a derive when a caller needs it, not for convenience:

| Derive on `strum_discriminants`                                  | Use when                                                                                     | Example                                              |
| ---------------------------------------------------------------- | -------------------------------------------------------------------------------------------- | ---------------------------------------------------- |
| `derive(EnumIs)`                                                 | callers branch on a class of variants (`error.kind().is_task_graph()`) without matching data | `ExpansionErrorKind`, `crates/env/src/expand/mod.rs` |
| `derive(strum::Display, strum::IntoStaticStr, strum::EnumIs)`    | the kind is logged or used as a stable text token                                            | `ContextErrorKind`, `crates/omni_context/src/context.rs` |
| `derive(EnumString, Display)`                                    | the kind round-trips through a string                                                        | `LoadConfigErrorKind`, `crates/omni_configurations/src/utils.rs` |
| `derive(EnumIter, VariantArray, VariantNames)`                   | code enumerates every kind (exhaustiveness checks, inventories)                              | `ErrorKind`, `crates/omni_remote_cache_storage_core/src/error.rs` |
| `derive(Serialize_repr, Deserialize_repr)` plus `#[repr(u8)]`    | the kind is a wire value                                                                     | `FrameType`, `crates/bridge_rpc_core/src/bridge/frame.rs` |

Error kinds are not serialized. The only serialized discriminants are wire and
tag enums (`FrameType`, `InputKind`, `ActionType`); they say so explicitly.

This table lists the derives in use, not the full set. Other strum derives are
available; check the [strum docs](https://docs.rs/strum/latest/strum/) before
writing an equivalent helper by hand. Do not add a derive to a kind merely
because it exists — on a public kind it becomes API.

## String-valued enums mirror their serde spelling

Enums that appear in configuration, CLI arguments or JSON derive
`strum::Display` and set `serialize_all` to the same case as
`#[serde(rename_all)]`. The spelling is one string, not two:

```rust
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize,
    JsonSchema, strum::Display, strum::VariantArray,
)]
#[serde(rename_all = "kebab-case")]
#[strum(serialize_all = "kebab-case")]
pub enum PackSubsystem {
    Generators,
    Tools,
    Projections,
}
```

Case by domain:

- `kebab-case` is the default for config-facing names, e.g.
  `crates/omni_capabilities/src/model.rs`, `crates/omni_configurations/src/pack.rs`.
- `lowercase` for diagnostic and notice codes, e.g. `NoticeLevel` in
  `crates/omni_codes/src/lib.rs`.
- `snake_case` for hook and wire identifiers, e.g. `ArtifactOp` in
  `crates/omni_remote_cache_core/src/hooks/traits.rs`.

When the case rule cannot produce a variant's spelling (dotted domains,
abbreviations), set both attributes on that variant and keep them equal:

```rust
#[serde(rename = "fs.read")]
#[strum(serialize = "fs.read")]
FsRead,
```

`VariantArray` supplies `VARIANTS`, used for `ALL` constants
(`CapabilityDomain::ALL`) and to drive clap value enums
(`crates/clap_utils/src/lib.rs`).

## Non-error enums use the same discriminant shape

A data-carrying enum that is not an error still gets a companion kind when
callers need a cheap tag. Generate it with `strum_discriminants` rather than
writing it by hand:

- `Input<E>` → `InputKind`, deriving `EnumIs`, `enumset::EnumSetType`,
  `Serialize`, `Deserialize`, `JsonSchema`
  (`crates/omni_input_schema/src/input.rs`).
- `ScmImplementation` → `SupportedScm`, deriving `PartialOrd`, `Ord`, `EnumIs`,
  `Display`, `VariantArray` (`crates/omni_scm/src/scm_impl.rs`).

## Checklist

- Checked this pattern and the
  [strum docs](https://docs.rs/strum/latest/strum/) before adding a derive or a
  hand-written helper.
- Inner enum derives `EnumDiscriminants`; kind is named `<Wrapper>Kind` and is
  `vis(pub)`.
- Wrapper exposes `kind()` and `From<T: Into<Inner>>`.
- Kind derives only what its callers use.
- String enums set `serialize_all` to the same case as `serde(rename_all)`.
- New errors start from the `rust-error` generator.
