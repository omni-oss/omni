//! MCP parameters for the remote-source install operation.

/// The install request is shared with the API: `update` plus the subsystem
/// selection, including `plugins`. Keeping one type keeps the MCP schema and
/// the CLI/API behavior aligned.
pub type RemoteSourcesInstallParams = omni_api::RemoteSourcesInstallRequest;
