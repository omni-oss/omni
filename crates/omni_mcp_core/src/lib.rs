// MCP presenter crate.
#![allow(clippy::disallowed_macros)]

pub mod codes;
pub mod error;
pub mod model;
pub mod notices;
pub mod resources;
pub mod server;
pub mod subscriber;
mod tools;

pub use server::OmniMcpServer;

/// Serve an [`OmniMcpServer`] over stdio using the MCP protocol.
pub async fn serve_stdio<TSys>(server: OmniMcpServer<TSys>) -> eyre::Result<()>
where
    TSys: omni_context::ContextSys
        + omni_generator::GeneratorSys
        + omni_task_executor::TaskExecutorSys
        + bridge_rpc_services::FsSys
        + bridge_rpc_services::ProcSys
        + omni_api::ProjectionSys
        + Clone
        + Send
        + Sync
        + 'static,
    <TSys as system_traits::BaseFsOpen>::File:
        system_traits::FsFileLock + Send + 'static,
    <TSys as system_traits::BaseFsMetadataAsync>::Metadata: Send,
    <TSys as system_traits::BaseFsOpen>::File:
        system_traits::FsFileLock + Send + 'static,
{
    let transport = rmcp::transport::stdio();
    let running = rmcp::serve_server(server, transport).await?;
    running.waiting().await?;
    Ok(())
}
