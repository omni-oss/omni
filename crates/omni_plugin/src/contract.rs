//! Single-source contract version constants for `project_discovery`.
//!
//! Host support, builtin manifest ranges and Wasm WIT bindings derive their
//! contract versions from this module so a future 1.0 freeze (tracked in #252)
//! cannot leave half-updated version literals behind.

use semver::Version;

/// Canonical module name for project discovery.
pub const PROJECT_DISCOVERY_MODULE: &str = "project_discovery";

/// Current envelope protocol version string (pre-v1 experimental).
pub const ENVELOPE_STR: &str = "0.1.0";

/// Current `project_discovery` module API version string (pre-v1 experimental).
pub const MODULE_API_STR: &str = "0.1.0";

/// Semver requirement advertised by builtins for the envelope protocol.
pub const ENVELOPE_REQ: &str = ">=0.1.0, <0.2.0";

/// Semver requirement advertised by builtins for the `project_discovery` API.
pub const MODULE_API_REQ: &str = ">=0.1.0, <0.2.0";

/// Current envelope protocol version.
pub const fn envelope_version() -> Version {
    Version::new(0, 1, 0)
}

/// Current `project_discovery` module API version.
pub const fn module_api_version() -> Version {
    Version::new(0, 1, 0)
}
