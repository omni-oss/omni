use maps::Map;
use omni_configurations::CacheEnabledSource;
use omni_glob::GlobPatterns;
use omni_types::OmniPath;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CacheInfoMeta {
    pub cache_enabled: bool,
    /// The tier that decided `cache_enabled`. Provenance only: nothing derives a
    /// cache key from it, so identical eligible tasks hash the same whatever
    /// decided their enablement.
    #[serde(default)]
    pub cache_enabled_source: CacheEnabledSource,
    /// `false` keeps the task off the remote cache (read and write).
    #[serde(default = "default_remote")]
    pub cache_remote: bool,
    pub key_defaults: bool,
    pub key_env_keys: Vec<String>,
    pub key_input_files: GlobPatterns<OmniPath>,
    pub cache_output_files: GlobPatterns<OmniPath>,
    pub cache_logs: bool,
    pub args: Map<String, serde_json::Value>,
    /// The configured `env.vars` definitions, raw and before expansion, kept
    /// as separate layers. Part of the effective task, not of the key's env leaf
    /// (which records the values of `cache.key.env` only). Never loaded values:
    /// `.env` files and the process environment are not here.
    #[serde(default)]
    pub env: EnvLayers,
}

/// The runtime cache model: serialized configuration metadata plus the
/// cache-key origin, which is derived from the live finalized task and must
/// never be read from a serialized snapshot.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CacheInfo {
    #[serde(flatten)]
    pub meta: CacheInfoMeta,
    #[serde(skip)]
    pub origin: omni_types::TaskOrigin,
}

impl CacheInfo {
    pub fn new(meta: CacheInfoMeta, origin: omni_types::TaskOrigin) -> Self {
        Self { meta, origin }
    }
}

impl std::ops::Deref for CacheInfo {
    type Target = CacheInfoMeta;
    fn deref(&self) -> &Self::Target {
        &self.meta
    }
}

impl std::ops::DerefMut for CacheInfo {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.meta
    }
}

fn default_remote() -> bool {
    true
}

/// The `env.vars` definitions of the three layers, each raw and unmerged.
///
/// They are not merged because a project variable can read a key the workspace
/// also defines and then sees the project's own value of it: expansion starts
/// from the raw definitions, and the workspace values overwrite colliding keys
/// only afterwards. Any definition the task can observe through expansion must
/// therefore reach the key, including a project value the workspace shadows.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct EnvLayers {
    pub workspace: Map<String, String>,
    /// The project's definitions, composed through `extends`.
    pub project: Map<String, String>,
    /// The task's own definitions, composed through `extends`.
    pub task: Map<String, String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serialized_shape_is_the_meta_and_origin_is_runtime_only() {
        let info = CacheInfo::new(
            CacheInfoMeta {
                cache_enabled: true,
                key_defaults: false,
                ..CacheInfoMeta::default()
            },
            omni_types::TaskOrigin::Plugin {
                activation: "a".into(),
            },
        );
        let json = serde_json::to_value(&info).expect("serialize");
        assert!(json.get("origin").is_none(), "origin must not serialize");
        assert_eq!(json["cache_enabled"], serde_json::json!(true));
        assert_eq!(json["key_defaults"], serde_json::json!(false));

        let decoded: CacheInfo =
            serde_json::from_value(json).expect("deserialize");
        assert_eq!(decoded.origin, omni_types::TaskOrigin::Explicit);
        assert!(decoded.cache_enabled);
        assert!(!decoded.key_defaults);
    }
}
