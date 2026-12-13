//! Bounded, in-memory compiled-component cache.
//!
//! The cache is keyed by the captured component digest plus the full engine
//! fingerprint and the WIT package version. It never reads or deserializes
//! bytes from an untrusted source: a miss recompiles from the caller's captured
//! bytes. Registrations retain the captured bytes, not the compiled component,
//! so eviction can actually release compiled artifacts.

use std::collections::{HashMap, VecDeque};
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
    order: VecDeque<CacheKey>,
    retained_bytes: usize,
}

/// A bounded cache of compiled plugin components.
pub struct CompiledCache {
    engine: WasmEngine,
    max_entries: usize,
    max_bytes: usize,
    inner: Mutex<CacheInner>,
}

impl CompiledCache {
    /// `max_entries` and `max_bytes` are hard bounds. The cache keeps at least
    /// the most recently compiled entry so a single component can still run
    /// when callers configure a budget smaller than one component.
    pub fn new(
        engine: WasmEngine,
        max_entries: usize,
        max_bytes: usize,
    ) -> Self {
        Self {
            engine,
            max_entries: max_entries.max(1),
            max_bytes: max_bytes.max(1),
            inner: Mutex::new(CacheInner {
                entries: HashMap::new(),
                order: VecDeque::new(),
                retained_bytes: 0,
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
        {
            let mut inner = self.inner.lock().expect("compiled cache poisoned");
            if let Some(component) = inner.entries.get(&key).cloned() {
                inner.touch(&key);
                return Ok(component);
            }
        }
        let component = Arc::new(CompiledPlugin::new(&self.engine, bytes)?);
        let mut inner = self.inner.lock().expect("compiled cache poisoned");
        if let Some(existing) = inner.entries.get(&key).cloned() {
            inner.touch(&key);
            return Ok(existing);
        }
        inner.entries.insert(key.clone(), Arc::clone(&component));
        inner.order.push_back(key.clone());
        inner.retained_bytes = inner.retained_bytes.saturating_add(bytes.len());
        inner.evict(self.max_entries, self.max_bytes, &key);
        Ok(component)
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

    pub fn retained_bytes(&self) -> usize {
        self.inner
            .lock()
            .expect("compiled cache poisoned")
            .retained_bytes
    }

    pub fn contains(&self, key: &CacheKey) -> bool {
        self.inner
            .lock()
            .expect("compiled cache poisoned")
            .entries
            .contains_key(key)
    }
}

impl CacheInner {
    fn touch(&mut self, key: &CacheKey) {
        if let Some(position) = self.order.iter().position(|entry| entry == key)
        {
            self.order.remove(position);
        }
        self.order.push_back(key.clone());
    }

    fn evict(&mut self, max_entries: usize, max_bytes: usize, keep: &CacheKey) {
        while self.entries.len() > max_entries
            || self.retained_bytes > max_bytes
        {
            let Some(oldest) = self.order.front().cloned() else {
                break;
            };
            if &oldest == keep {
                if self.entries.len() <= 1 {
                    break;
                }
                self.order.rotate_left(1);
                continue;
            }
            self.order.pop_front();
            if let Some(component) = self.entries.remove(&oldest) {
                // The cache tracks captured bytes, not compiled heap size.
                self.retained_bytes = self
                    .retained_bytes
                    .saturating_sub(component.retained_bytes());
            }
        }
    }
}

impl std::fmt::Debug for CompiledCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CompiledCache")
            .field("entries", &self.len())
            .field("retained_bytes", &self.retained_bytes())
            .field("max_entries", &self.max_entries)
            .field("max_bytes", &self.max_bytes)
            .finish()
    }
}
