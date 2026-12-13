use omni_context::ContextSys;
use omni_generator::GeneratorSys;
use omni_task_executor::TaskExecutorSys;

use crate::{
    model::{MigratePlanParams, MigratePlanResult},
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
    pub(crate) async fn tool_migrate_plan(
        &self,
        _params: MigratePlanParams,
    ) -> eyre::Result<MigratePlanResult> {
        let response = self.make_api()?.migrate_plan().await?;
        Ok(MigratePlanResult { result: response })
    }
}
