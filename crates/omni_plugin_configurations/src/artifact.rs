//! Captured plugin artifact bytes.
//!
//! The resolver reads the manifest and the v0 entry closure once and stores
//! those exact bytes here. Consumers (the plugin host and later runtimes) load
//! only from this snapshot; nothing here reopens a source path.

use std::{collections::BTreeMap, sync::Arc};

use omni_path_utils::WorkspacePath;

/// The bytes of one captured file and nothing else. There is deliberately no
/// path key and no free-standing hash: the map key identifies the file, and
/// content identity is built by the consumer from these bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapturedBytes {
    bytes: Arc<[u8]>,
}

impl CapturedBytes {
    pub fn new(bytes: impl Into<Arc<[u8]>>) -> Self {
        Self {
            bytes: bytes.into(),
        }
    }

    pub fn as_slice(&self) -> &[u8] {
        &self.bytes
    }

    pub fn len(&self) -> usize {
        self.bytes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }
}

/// Why a captured artifact's paths do not form a coherent closure.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ArtifactShapeError {
    #[error("captured artifact entry `{entry}` is not in the module set")]
    EntryNotCaptured { entry: String },
    #[error("captured artifact manifest path `{path}` is empty")]
    EmptyManifestPath { path: String },
}

/// The manifest and v0 entry closure captured from one artifact directory.
///
/// The entry is always a key in `modules`, so a consumer that hashes the
/// manifest and every module also covers the entry. All paths are
/// artifact-relative `WorkspacePath` values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapturedArtifact {
    manifest_path: WorkspacePath,
    manifest: CapturedBytes,
    entry: WorkspacePath,
    modules: BTreeMap<WorkspacePath, CapturedBytes>,
}

impl CapturedArtifact {
    /// Build a snapshot and prove that the declared entry is part of it.
    pub fn new(
        manifest_path: WorkspacePath,
        manifest: CapturedBytes,
        entry: WorkspacePath,
        modules: BTreeMap<WorkspacePath, CapturedBytes>,
    ) -> Result<Self, ArtifactShapeError> {
        if manifest_path.as_str().is_empty() {
            return Err(ArtifactShapeError::EmptyManifestPath {
                path: manifest_path.as_str().to_owned(),
            });
        }
        if !modules.contains_key(&entry) {
            return Err(ArtifactShapeError::EntryNotCaptured {
                entry: entry.as_str().to_owned(),
            });
        }
        Ok(Self {
            manifest_path,
            manifest,
            entry,
            modules,
        })
    }

    pub fn manifest_path(&self) -> &WorkspacePath {
        &self.manifest_path
    }

    pub fn manifest(&self) -> &CapturedBytes {
        &self.manifest
    }

    pub fn entry(&self) -> &WorkspacePath {
        &self.entry
    }

    pub fn modules(&self) -> &BTreeMap<WorkspacePath, CapturedBytes> {
        &self.modules
    }
}

/// The source component of a plugin artifact identity.
///
/// It lives in this data-only crate so the source resolver can construct it
/// without depending on `omni_plugin_host`. The host hashes it together with
/// the captured closure.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ArtifactSourceIdentity {
    Local,
    Git {
        pin: String,
        /// Normalized artifact-relative subdirectory; `None` is the root.
        subdir: Option<String>,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    fn path(value: &str) -> WorkspacePath {
        WorkspacePath::parse(value).unwrap()
    }

    #[test]
    fn captured_artifact_requires_the_entry_in_the_module_set() {
        let manifest = CapturedBytes::new(b"manifest".to_vec());
        let entry = CapturedBytes::new(b"module".to_vec());
        let error = CapturedArtifact::new(
            path("plugin.omni.yaml"),
            manifest.clone(),
            path("dist/plugin.wasm"),
            BTreeMap::new(),
        )
        .unwrap_err();
        assert!(matches!(error, ArtifactShapeError::EntryNotCaptured { .. }));

        let artifact = CapturedArtifact::new(
            path("plugin.omni.yaml"),
            manifest,
            path("dist/plugin.wasm"),
            BTreeMap::from([(path("dist/plugin.wasm"), entry)]),
        )
        .unwrap();
        assert_eq!(artifact.entry().as_str(), "dist/plugin.wasm");
        assert_eq!(artifact.manifest().as_slice(), b"manifest");
        assert_eq!(artifact.modules()[artifact.entry()].as_slice(), b"module");
    }
}
