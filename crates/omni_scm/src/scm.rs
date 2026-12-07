use std::path::{Path, PathBuf};

use crate::error::Error;

pub trait Scm {
    fn changed_files(
        &self,
        base: &str,
        target: &str,
    ) -> Result<Vec<PathBuf>, Error>;

    /// The repository root the changed paths are relative to.
    fn repo_root(&self) -> &Path;

    fn default_base(&self) -> &str;
    fn default_target(&self) -> &str;
}
