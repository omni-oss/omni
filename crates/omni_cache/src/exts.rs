use omni_task_context::TaskContext;

use crate::TaskExecutionInfo;

pub trait TaskExecutionInfoExt<'a>: 'a {
    fn execution_info(&'a self) -> Option<TaskExecutionInfo<'a>>;
}

impl<'a> TaskExecutionInfoExt<'a> for TaskContext<'a> {
    fn execution_info(&'a self) -> Option<TaskExecutionInfo<'a>> {
        let ci = self.cache_info.as_ref()?;

        Some(TaskExecutionInfo {
            dependency_digests: &self.dependency_hashes,
            env_vars: &self.env_vars,
            input_env_keys: &ci.key_env_keys,
            input_files: &ci.key_input_files.include,
            input_files_exclude: &ci.key_input_files.exclude,
            output_files: &ci.cache_output_files.include,
            output_files_exclude: &ci.cache_output_files.exclude,
            project_dir: self.node.project_dir(),
            project_name: self.node.project_name(),
            task_exec: self.node.task_exec_config(),
            task_retry_exec: self.node.task_retry_exec_config(),
            task_name: self.node.task_name(),
            args: &self.args,
            effective_digest: self.effective_digest,
            origin: ci.origin.as_ref(),
        })
    }
}
