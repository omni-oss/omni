//! In-memory compiled-component cache.
//!
//! The cache is keyed by the captured component digest plus the full engine
//! fingerprint and WIT package version. It never reads or deserializes bytes
//! from an untrusted source: a miss recompiles from the caller's captured
//! bytes. Entries live for the lifetime of the cache.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use crate::engine::{RuntimeError, WasmEngine};

use super::CompiledPlugin;

/// The WIT package version is part of every compiled-cache key.
pub const WIT_PACKAGE_VERSION: &str = omni_plugin::contract::MODULE_API_STR;

const CACHE_DOMAIN: &str = "omni.plugin-wasm-cache\0\x01";

/// The identity of one compiled component.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CacheKey {
    /// BLAKE3 digest of the captured component bytes.
    pub digest: String,
    /// Serialized engine configuration, Wasmtime version and target.
    pub engine_fingerprint: String,
    /// WIT package version, so a contract bump cannot reuse old artifacts.
    pub wit_version: String,
}

impl CacheKey {
    pub fn new(
        digest: impl Into<String>,
        engine_fingerprint: impl Into<String>,
        wit_version: impl Into<String>,
    ) -> Self {
        Self {
            digest: digest.into(),
            engine_fingerprint: engine_fingerprint.into(),
            wit_version: wit_version.into(),
        }
    }

    /// Derive the key for one captured component.
    pub fn for_bytes(engine: &WasmEngine, bytes: &[u8]) -> Self {
        let mut hasher = blake3::Hasher::new();
        hasher.update(CACHE_DOMAIN.as_bytes());
        hasher.update(bytes);
        Self {
            digest: hasher.finalize().to_hex().to_string(),
            engine_fingerprint: engine.config().fingerprint(),
            wit_version: WIT_PACKAGE_VERSION.to_owned(),
        }
    }
}

struct CacheInner {
    entries: HashMap<CacheKey, Arc<CompiledPlugin>>,
}

/// A cache of compiled plugin components.
pub struct CompiledCache {
    engine: WasmEngine,
    inner: Mutex<CacheInner>,
}

impl CompiledCache {
    pub fn new(engine: WasmEngine) -> Self {
        Self {
            engine,
            inner: Mutex::new(CacheInner {
                entries: HashMap::new(),
            }),
        }
    }

    pub fn key_for(&self, bytes: &[u8]) -> CacheKey {
        CacheKey::for_bytes(&self.engine, bytes)
    }

    pub fn engine(&self) -> &WasmEngine {
        &self.engine
    }

    /// Return the compiled component for `bytes`, compiling on a miss.
    pub fn get_or_compile(
        &self,
        bytes: &[u8],
    ) -> Result<Arc<CompiledPlugin>, RuntimeError> {
        let key = self.key_for(bytes);
        if let Some(component) = self
            .inner
            .lock()
            .expect("compiled cache poisoned")
            .entries
            .get(&key)
            .cloned()
        {
            return Ok(component);
        }

        let component = Arc::new(CompiledPlugin::new(&self.engine, bytes)?);
        let mut inner = self.inner.lock().expect("compiled cache poisoned");
        Ok(Arc::clone(inner.entries.entry(key).or_insert(component)))
    }

    pub fn len(&self) -> usize {
        self.inner
            .lock()
            .expect("compiled cache poisoned")
            .entries
            .len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn contains(&self, key: &CacheKey) -> bool {
        self.inner
            .lock()
            .expect("compiled cache poisoned")
            .entries
            .contains_key(key)
    }
}

impl std::fmt::Debug for CompiledCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CompiledCache")
            .field("entries", &self.len())
            .finish()
    }
}
