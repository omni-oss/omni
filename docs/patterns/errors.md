# Errors

Rust crates define typed errors with `thiserror`. Enum names and discriminants
come from `strum` (see [strum.md](strum.md)). User-facing errors derive
`omni_diagnostic::Diagnostic`. Generate new errors with the `rust-error`
generator; on an existing crate, add the `omni_diagnostic` dependency yourself
first (see `generators/rust-error/README.md`).

## Choose a shape

Pick the shape before writing variants. Every shape below is derive-based, so
the `Error`, `Display`, `source` and kind plumbing are generated. The shape and
the diagnostic are separate decisions: any shape can derive
`omni_diagnostic::Diagnostic` (or implement it by hand in the
[last-resort cases](#manual-implementations)) when the error can reach a user,
with its own `code`, `skip`, `forward` or `delegate` as that type or variant
allows. Pick the shape for the data and control flow, then add the diagnostic
when the error is user-facing.

Do not hand-write `Display`, `Error` or a parallel kind enum, and prefer the
`Diagnostic` derive over a manual impl; [manual
implementations](#manual-implementations) are a last resort.

| Shape                                    | Use when                                                                                               |
| ---------------------------------------- | ------------------------------------------------------------------------------------------------------ |
| Wrapper + inner enum                     | A user-facing error with more than one failure mode. **Default.**                                       |
| Named-field wrapper with a stored kind   | The wrapper needs fields besides the inner error, so `forward` cannot apply; it may also store the kind. |
| Direct enum                              | Callers match variants, or the error is internal and small; payload privacy and a `kind()` are not needed. |
| Single struct                            | One failure mode with structured fields.                                                                |
| Unit struct                              | One failure mode with no data.                                                                          |
| Transparent forward wrapper              | A single-field wrapper stands in for exactly one diagnosable error and will never grow variants.         |

If no specific shape clearly fits, use the first one. It is never wrong, only
more code than a single-mode error needs. Do not start with a direct enum and
convert later: changing an enum into a wrapper is a breaking change for callers
that match variants.

## Wrapper + inner enum (default)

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
    #[error("path does not exist: {path}")]
    #[diagnostic(code = "env_file.not_found", hint = "check that `{path}` exists")]
    PathDoesNotExist {
        #[diagnostic(detail)]
        path: String,
    },

    #[error(transparent)]
    #[diagnostic(skip)]
    Io(#[from] std::io::Error),
}
```

- Derive `Debug` and `thiserror::Error` on both types.
- Derive `EnumDiscriminants` on the inner enum and
  `#[strum_discriminants(name(XErrorKind), vis(pub))]`. The inner enum stays
  `pub(crate)`; callers see the wrapper and the kind. The kind conventions are
  in [strum.md](strum.md).
- Derive `omni_diagnostic::Diagnostic` on the inner enum and classify every
  variant with `code`, `skip` or `delegate` (see
  [Preserve diagnostic codes across wrappers](#preserve-diagnostic-codes-across-wrappers)).
  Use `delegate = field` to name which field to search when a variant has more
  than one.
- Derive `Diagnostic` on the wrapper with `#[error(transparent)]` and
  `#[diagnostic(forward)]`. The wrapper has exactly one field, so `forward` is
  the only valid choice.
- Derive `derive_new::new` only when the code constructs variants through the
  generated constructors; it is optional and the generator includes it.
- Expose `kind()` and `impl<T: Into<Inner>> From<T> for Wrapper` so `?` works at
  the boundary.

Examples: `crates/env_loader/src/error.rs`,
`crates/omni_capabilities/src/error.rs`, `crates/omni_context/src/context.rs`.

## Named-field wrapper with a stored kind

Use this when the wrapper must carry extra context besides the inner error
(line, column, path, message), or when it stores the kind explicitly. The
wrapper then has several fields, so `#[diagnostic(forward)]` cannot apply. The
kind is still generated by `EnumDiscriminants`; only the wrapper layout
differs. See [strum.md](strum.md) for the kind conventions.

```rust
use strum::{EnumDiscriminants, IntoDiscriminant as _};

#[derive(Debug, thiserror::Error)]
#[error("{inner}")]
pub struct PathError {
    kind: PathErrorKind,
    #[source]
    inner: PathErrorInner,
}

#[derive(Debug, thiserror::Error, EnumDiscriminants, omni_diagnostic::Diagnostic)]
#[strum_discriminants(name(PathErrorKind), vis(pub))]
enum PathErrorInner {
    #[error("path is not resolved")]
    #[diagnostic(code = "workspace.path_not_resolved")]
    NotResolved,
}

impl<T: Into<PathErrorInner>> From<T> for PathError {
    fn from(inner: T) -> Self {
        let inner = inner.into();
        let kind = inner.discriminant();
        Self { inner, kind }
    }
}
```

- Mark the inner field `#[source]`, not `#[error(transparent)]`. That keeps the
  inner error in the cause chain, so its diagnostic is still found. A wrapper
  that omits `#[source]` loses the inner diagnostic.
- Derive `Diagnostic` on the inner enum and give each variant a `code`, exactly
  as in the default shape. The wrapper does not repeat them.
- Derive `Diagnostic` on the wrapper too only when it has its own user-facing
  diagnostic; the wrapper has several fields, so `forward` is unavailable and it
  must declare a `code` or `skip`.
- Use the stored `kind` in `kind()`; do not re-match the inner enum.

Examples: `crates/omni_types/src/omni_path.rs`,
`crates/env/src/lexer/error.rs`.

## Direct enum

The enum is the error. Callers may match its variants, and there is no separate
kind.

```rust
#[derive(Debug, thiserror::Error, omni_diagnostic::Diagnostic)]
pub enum ResolveError {
    #[error("invalid shell command syntax")]
    #[diagnostic(code = "command.invalid_shell_syntax", hint = "check quoting")]
    InvalidShellSyntax,

    #[error(transparent)]
    #[diagnostic(skip)]
    Tera(#[from] omni_tera::Error),
}
```

- Derive `Diagnostic` whenever the error can be user-facing, and give every
  variant an explicit `code`, `skip` or `delegate`. For a purely internal error,
  plain `thiserror` is enough.
- Use it for a crate-internal error or where matching variants is the contract.
  A user-facing error with several modes should use the default shape instead.

Examples with diagnostics: `crates/omni_command_config/src/resolve.rs`,
`crates/omni_input_view/src/error.rs`. Plain `thiserror`:
`crates/omni_cache/src/cache/impls/signing_policy.rs`.

## Single struct

One failure mode with structured fields. No variants, so no kind.

```rust
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("invalid task selector `{input}`: {message}")]
pub struct ExactSelectorError {
    pub input: String,
    pub message: String,
}
```

Derive `Diagnostic` whenever the failure can be user-facing, with a `code`;
otherwise plain `thiserror` is enough. Examples:
`crates/omni_execution_plan/src/call.rs`, `crates/env/src/error.rs`
(`SyntaxError`).

## Unit struct

One failure mode with no data. The shape does not change the diagnostic choice:
derive `Diagnostic` whenever it can be user-facing, exactly as for a single
struct.

```rust
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("policy evaluation failed")]
pub struct AuthError;
```

Examples: `crates/omni_input_view/src/auth.rs`,
`crates/omni_collector/src/identity_leaf.rs`.

## Transparent forward wrapper

A single-field wrapper over exactly one diagnosable error, when no kind and no
variants are needed.

```rust
#[derive(Debug, thiserror::Error, omni_diagnostic::Diagnostic)]
#[error(transparent)]
#[diagnostic(forward)]
pub struct ExecutionPipelineError(#[from] InvalidShellSyntax);
```

- Use `forward` on a single-field struct and `delegate` on a single-field enum
  variant.
- `#[error(transparent)]` skips the inner error in the cause chain. Without
  `forward` or `delegate`, the inner diagnostic is lost; see
  [Preserve diagnostic codes across wrappers](#preserve-diagnostic-codes-across-wrappers).
- If the wrapper may grow a second inner error or needs a `kind()`, use the
  default shape instead.

## Manual implementations

A manual `impl Display`, `impl Error`, `impl Diagnostic` or hand-written kind
enum is a last resort. Use one only when the derive cannot express the behavior,
for example:

- a diagnostic whose code is computed at runtime, which cannot register in the
  code catalog;
- a wrapper that intentionally hides a diagnostic behind a non-forwarding field,
  which needs `wrapper_registration!`;
- a custom `Debug` that redacts secrets or shows only the kind.

Leave the reason next to the type. Everything else belongs in a derive.

## Preserve diagnostic codes across wrappers

Diagnostic lookup (`omni_diagnostic::find`) walks the error's cause chain and
recognizes only types that registered a lookup, which the `Diagnostic` derive
does. `#[error(transparent)]` makes the wrapper stand in for the inner error: it
forwards `Display` and also `source()`, but `source()` returns the inner error's
_source_, not the inner error. The inner error is a field of the wrapper, not a
link in the chain, so it is never visited.

Rust has no reflection, so `find` cannot look inside a type that did not
register itself. Changing `find` to check sources more thoroughly would not help.

### The failure

```rust
#[derive(Debug, thiserror::Error, omni_diagnostic::Diagnostic)]
#[error("invalid shell syntax")]
#[diagnostic(code = "command.invalid_shell_syntax", hint = "check quoting")]
pub struct InvalidShellSyntax;

// Compiles and prints the right message, but hides the code.
#[derive(Debug, thiserror::Error)]
#[error(transparent)]
pub struct ExecutionPipelineError(#[from] InvalidShellSyntax);

let report: eyre::Report = ExecutionPipelineError(InvalidShellSyntax).into();
assert!(omni_diagnostic::find(&report).is_none()); // the code is gone
```

At the CLI this prints a plain `error: invalid shell syntax` and exits `1`,
instead of `error[command.invalid_shell_syntax]` with the hint and exit `2`.
Nothing fails at build time.

### The fixes

- For a transparent wrapper over a diagnosable error, derive `Diagnostic` and
  use `#[diagnostic(forward)]` on a single-field struct or
  `#[diagnostic(delegate)]` on a single-field enum variant:

    ```rust
    #[derive(Debug, thiserror::Error, omni_diagnostic::Diagnostic)]
    #[error(transparent)]
    #[diagnostic(forward)]
    pub struct ExecutionPipelineError(#[from] InvalidShellSyntax);
    ```

    See [`ProjectConfigLoaderError` and its `LoadConfig` variant](../../crates/omni_context/src/project_config_loader.rs).

- To add context without defining a new diagnostic, give the wrapper its own
  `#[error("...")]` message and keep the inner error in a named `#[source]`
  field. That puts the cause in the chain instead of skipping over it.

### What is and is not checked

The derive requires an explicit choice (`code`, `forward`, `delegate` or `skip`)
on every type that uses it. It cannot check a wrapper that omits the derive,
because the macro never runs on it. Nothing in CI scans for such wrappers.

When you add or change a wrapper on a user-facing error path, test the stable
code and exit status at the CLI boundary rather than checking the wrapper's
attributes. See `command.invalid_shell_syntax` in
`tests/omni-tests/src/command-config.e2e.spec.ts`.
