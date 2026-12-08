use omni_api::PluginInspectRequest;
use omni_context::ContextSys;
use omni_generator::GeneratorSys;
use omni_task_executor::TaskExecutorSys;

use crate::{
    model::{
        PluginInspectParams, PluginInspectResult, PluginListParams,
        PluginListResult,
    },
    server::OmniMcpServer,
};

impl<TSys> OmniMcpServer<TSys>
where
    TSys: ContextSys
        + GeneratorSys
        + TaskExecutorSys
        + Clone
        + Send
        + Sync
        + 'static,
{
    pub(crate) async fn tool_plugin_list(
        &self,
        _params: PluginListParams,
    ) -> eyre::Result<PluginListResult> {
        let response = self.make_api()?.plugin_list().await?;
        Ok(PluginListResult {
            result: serde_json::to_value(response)?,
        })
    }

    pub(crate) async fn tool_plugin_inspect(
        &self,
        params: PluginInspectParams,
    ) -> eyre::Result<PluginInspectResult> {
        let response = self
            .make_api()?
            .plugin_inspect(PluginInspectRequest {
                activation: params.activation,
            })
            .await?;
        Ok(PluginInspectResult {
            result: serde_json::to_value(response)?,
        })
    }
}
