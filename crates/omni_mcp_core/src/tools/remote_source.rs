use omni_api::{
    RemoteSourcesInstallResponse,
    operations::remote_source::RemoteSourceInstallSys,
};

use crate::{model::RemoteSourcesInstallParams, server::OmniMcpServer};

impl<TSys> OmniMcpServer<TSys>
where
    TSys: omni_context::ContextSys
        + omni_generator::GeneratorSys
        + omni_task_executor::TaskExecutorSys
        + RemoteSourceInstallSys
        + Clone
        + Send
        + Sync
        + 'static,
{
    pub(crate) async fn tool_remote_sources_install(
        &self,
        params: RemoteSourcesInstallParams,
    ) -> eyre::Result<RemoteSourcesInstallResponse> {
        self.make_api()?.remote_sources_install(params).await
    }
}
