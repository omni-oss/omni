//! Local inference-cache storage (RFC 0024 P07).
//!
//! This module owns the mechanical half of the inference cache: namespaced
//! paths, bounded reads, atomic publication, candidate indexes and pruning. It
//! knows nothing about hooks, projects or plugin records; the host supplies an
//! opaque header and body through [`InferenceCache`].
//!
//! Layout under `<cache_dir>/.inference/v1/`:
//!
//! ```text
//! <scope>/
//!   pack.bin                         (optional atomic bulk pack from publish_batch)
//!   lookup/<aa>/<lookup-hash>/index.json
//!   records/<aa>/<record-id>/header.json
//!   records/<aa>/<record-id>/record.json
//!   refs/<record-id>/<lookup-hash>
//!   deps/<path-hash>/<record-id>
//!   .locks/prune.lock
//!   .last-used
//! ```
//!
//! The directory is dot-prefixed, so the existing task-cache stats/prune walks
//! skip it as internal state.

use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use system_traits::{FsMetadataValue as _, impls::RealSys};

use crate::storage::{
    StorageSys, publish_staged_dir, read_bounded, reclaim_stale_staging_dirs,
    staging_dir_for, write_atomic,
};

/// Advisory locks used by the disk inference cache.
///
/// Locks are sys access too: a virtual filesystem needs a virtual lock, so the
/// guard type is supplied by the implementation instead of being hard-coded
/// to the real filesystem's [`LockGuard`](omni_utils::lock::LockGuard).
#[async_trait]
pub trait InferenceLockSys {
    type Guard: Send;

    async fn acquire_exclusive(&self, path: PathBuf)
    -> io::Result<Self::Guard>;

    async fn try_acquire_exclusive(
        &self,
        path: PathBuf,
    ) -> io::Result<Option<Self::Guard>>;
}

#[async_trait]
impl InferenceLockSys for RealSys {
    type Guard = omni_utils::lock::LockGuard;

    async fn acquire_exclusive(
        &self,
        path: PathBuf,
    ) -> io::Result<Self::Guard> {
        omni_utils::lock::LockGuard::acquire_exclusive(path).await
    }

    async fn try_acquire_exclusive(
        &self,
        path: PathBuf,
    ) -> io::Result<Option<Self::Guard>> {
        omni_utils::lock::LockGuard::try_acquire_exclusive(path).await
    }
}

/// The system surface the disk inference cache needs.
///
/// The cache is generic over this trait so callers can run it against the real
/// filesystem, an in-memory filesystem, or a policy-enforcing wrapper without
/// the store touching `tokio::fs` or `std::fs` itself.
pub trait InferenceSys:
    StorageSys + InferenceLockSys + Clone + Send + Sync + 'static
{
}

impl<T> InferenceSys for T where
    T: StorageSys + InferenceLockSys + Clone + Send + Sync + 'static
{
}

/// Root directory, relative to the cache directory.
pub const INFERENCE_DIR: &str = ".inference";
/// Format directory, relative to [`INFERENCE_DIR`].
pub const FORMAT_DIR: &str = "v1";

/// A canonical physical workspace/worktree identity.
///
/// Worktrees may share a cache directory; the scope keeps their selection,
/// permissions and observed dependency state apart.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CacheScope(String);

impl CacheScope {
    /// Hash a canonical physical workspace root under a versioned domain tag.
    pub fn from_canonical_root(root: &Path) -> Self {
        let mut hasher = blake3::Hasher::new();
        hasher.update(b"omni.inference-scope\0\x01");
        hasher.update(root.as_os_str().as_encoded_bytes());
        Self(hasher.finalize().to_hex().to_string())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// The small header stored beside a record body.
///
/// The store compares the format, host implementation and lookup hash before
/// reading a body, so a corrupt or foreign record costs one small read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CacheHeader {
    pub format: u32,
    pub host_impl: String,
    pub hook: String,
    pub lookup_hash: String,
    pub identity_hash: String,
    pub body_len: u64,
    pub body_hash: String,
}

/// One validated candidate returned to the host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CacheCandidate {
    pub header: CacheHeader,
    pub body: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct LookupRequest<'a> {
    pub scope: &'a CacheScope,
    pub format: u32,
    pub host_impl: &'a str,
    pub lookup_hash: &'a str,
    pub max_candidates: usize,
    pub max_body_bytes: u64,
    pub max_total_bytes: u64,
    /// Bytes of bodies the store attempted to read, including bodies that
    /// failed validation and were discarded. The host charges this against
    /// the command lookup allowance.
    pub attempted_bytes: std::sync::Arc<std::sync::atomic::AtomicU64>,
}

#[derive(Debug, Clone)]
pub struct BatchLookupRequest<'a> {
    pub scope: &'a CacheScope,
    pub format: u32,
    pub host_impl: &'a str,
    pub lookup_hashes: &'a [String],
    pub max_candidates: usize,
    pub max_body_bytes: u64,
    pub max_total_bytes: u64,
    /// Aggregate retained candidate-body byte cap across the chunk. At least
    /// the first key is always returned so callers make progress; subsequent
    /// keys that would exceed this cap are deferred and the returned `Vec` is
    /// truncated to the contiguous prefix that fit.
    pub max_batch_bytes: u64,
}

#[derive(Debug, Clone)]
pub struct PublishRequest<'a> {
    pub scope: &'a CacheScope,
    pub lookup_hash: &'a str,
    pub header: &'a CacheHeader,
    pub body: &'a [u8],
    pub evidence_paths: &'a [String],
}

/// Store configuration. Values are host-owned and bounded; the host may lower
/// them further, never raise them past its own limits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InferenceCacheConfig {
    pub max_candidates: usize,
    pub max_index_bytes: u64,
    pub max_header_bytes: u64,
    pub max_record_bytes: u64,
    pub max_records: usize,
    pub max_scope_bytes: u64,
    pub max_global_bytes: u64,
    pub max_scopes: usize,
    pub max_record_age: Duration,
    pub stale_scope_age: Duration,
    pub max_prune_entries: usize,
    pub max_scan_scopes: usize,
}

impl Default for InferenceCacheConfig {
    fn default() -> Self {
        Self {
            max_candidates: 4,
            max_index_bytes: 4 * 1024,
            max_header_bytes: 4 * 1024,
            max_record_bytes: 16 * 1024 * 1024,
            max_records: 4096,
            max_scope_bytes: 256 * 1024 * 1024,
            max_global_bytes: 512 * 1024 * 1024,
            max_scopes: 64,
            max_record_age: Duration::from_secs(30 * 24 * 60 * 60),
            stale_scope_age: Duration::from_secs(30 * 24 * 60 * 60),
            max_prune_entries: 10_000,
            max_scan_scopes: 128,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PruneReport {
    pub records_removed: usize,
    pub scopes_removed: usize,
    pub bytes_removed: u64,
}

#[derive(Debug, thiserror::Error)]
pub enum CacheIoError {
    #[error("inference cache I/O failed: {0}")]
    Io(#[from] io::Error),
    #[error("invalid inference cache request: {0}")]
    InvalidRequest(String),
    #[error("inference cache operation was cancelled")]
    Cancelled,
}

/// Optional cancellation predicate checked before lock acquisition and
/// irreversible writes.
pub type CancelCheck<'a> = &'a (dyn Fn() -> bool + Send + Sync);

/// A scope-bound lookup session that can serve bounded chunks of keys without
/// re-reading scope-level bulk storage on every chunk.
#[async_trait]
pub trait InferenceLookupSession: Send {
    async fn lookup_chunk(
        &mut self,
        request: BatchLookupRequest<'_>,
    ) -> Vec<Result<Vec<CacheCandidate>, CacheIoError>>;
}

struct DefaultLookupSession<'a, C: InferenceCache + ?Sized> {
    cache: &'a C,
}

#[async_trait]
impl<C: InferenceCache + ?Sized> InferenceLookupSession
    for DefaultLookupSession<'_, C>
{
    async fn lookup_chunk(
        &mut self,
        request: BatchLookupRequest<'_>,
    ) -> Vec<Result<Vec<CacheCandidate>, CacheIoError>> {
        self.cache.lookup_batch(request).await
    }
}

#[async_trait]
pub trait InferenceCache: Send + Sync {
    /// Return candidates whose header matches the request, most recent first.
    async fn lookup(
        &self,
        request: LookupRequest<'_>,
    ) -> Result<Vec<CacheCandidate>, CacheIoError>;

    /// Look up a batch of hashes in `request.scope`, returning one outcome per
    /// hash in the same order as `request.lookup_hashes`. An error on one key
    /// does not discard successful lookups for other keys.
    async fn lookup_batch(
        &self,
        request: BatchLookupRequest<'_>,
    ) -> Vec<Result<Vec<CacheCandidate>, CacheIoError>> {
        let mut results = Vec::with_capacity(request.lookup_hashes.len());
        let mut retained_bytes = 0u64;
        for (index, lookup_hash) in request.lookup_hashes.iter().enumerate() {
            if index > 0 && retained_bytes >= request.max_batch_bytes {
                break;
            }
            let outcome = self
                .lookup(LookupRequest {
                    scope: request.scope,
                    format: request.format,
                    host_impl: request.host_impl,
                    lookup_hash,
                    max_candidates: request.max_candidates,
                    max_body_bytes: request.max_body_bytes,
                    max_total_bytes: request.max_total_bytes,
                    attempted_bytes: Default::default(),
                })
                .await;
            if let Ok(candidates) = &outcome {
                let bytes: u64 =
                    candidates.iter().map(|c| c.body.len() as u64).sum();
                if index > 0
                    && retained_bytes.saturating_add(bytes)
                        > request.max_batch_bytes
                {
                    break;
                }
                retained_bytes = retained_bytes.saturating_add(bytes);
            }
            results.push(outcome);
        }
        results
    }

    /// Open a lookup session for `scope` so callers can fetch and validate
    /// bounded chunks of keys while reading scope-level bulk storage once.
    async fn begin_lookup_session<'a>(
        &'a self,
        _scope: &'a CacheScope,
    ) -> Box<dyn InferenceLookupSession + 'a> {
        Box::new(DefaultLookupSession { cache: self })
    }

    /// Publish one complete record. A failure never exposes an incomplete
    /// record or index entry.
    async fn publish(
        &self,
        request: PublishRequest<'_>,
    ) -> Result<(), CacheIoError>;

    /// Whether [`Self::publish_batch`] writes records in a single bulk
    /// operation instead of looping over [`Self::publish`].
    fn supports_batch_publish(&self) -> bool {
        false
    }

    /// Publish a batch of records for one scope. Implementations may persist
    /// them in bulk physical storage (RFC 0024 P07). When `cancel` is supplied
    /// and returns `true` before the irreversible commit point, returns
    /// [`CacheIoError::Cancelled`] without publishing.
    async fn publish_batch(
        &self,
        _scope: &CacheScope,
        requests: &[PublishRequest<'_>],
        cancel: Option<CancelCheck<'_>>,
    ) -> Result<(), CacheIoError> {
        for request in requests {
            if cancel.is_some_and(|check| check()) {
                return Err(CacheIoError::Cancelled);
            }
            self.publish(request.clone()).await?;
        }
        Ok(())
    }

    /// Prune one scope, or every scope when `scope` is `None`.
    async fn prune(
        &self,
        scope: Option<&CacheScope>,
    ) -> Result<PruneReport, CacheIoError>;

    async fn touch(&self, scope: &CacheScope) -> Result<(), CacheIoError>;
}

/// Atomically reserve `amount` bytes from `budget`, returning `false` without
/// modifying `budget` when fewer than `amount` bytes remain.
fn try_reserve_budget(
    budget: &std::sync::atomic::AtomicU64,
    amount: u64,
) -> bool {
    let mut current = budget.load(std::sync::atomic::Ordering::Relaxed);
    loop {
        if current < amount {
            return false;
        }
        match budget.compare_exchange_weak(
            current,
            current - amount,
            std::sync::atomic::Ordering::Relaxed,
            std::sync::atomic::Ordering::Relaxed,
        ) {
            Ok(_) => return true,
            Err(observed) => current = observed,
        }
    }
}

/// Magic prefix for the scope-level bulk pack file (`<scope>/pack.bin`).
const PACK_MAGIC: &[u8; 8] = b"OMNIPK02";
const PACK_FILE: &str = "pack.bin";

mod raw_bytes {
    use serde::{Deserializer, Serializer};

    pub fn serialize<S: Serializer>(
        bytes: &[u8],
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        serializer.serialize_bytes(bytes)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Vec<u8>, D::Error> {
        struct Visitor;
        impl serde::de::Visitor<'_> for Visitor {
            type Value = Vec<u8>;
            fn expecting(
                &self,
                formatter: &mut std::fmt::Formatter<'_>,
            ) -> std::fmt::Result {
                formatter.write_str("a byte buffer")
            }
            fn visit_bytes<E: serde::de::Error>(
                self,
                v: &[u8],
            ) -> Result<Self::Value, E> {
                Ok(v.to_vec())
            }
            fn visit_byte_buf<E: serde::de::Error>(
                self,
                v: Vec<u8>,
            ) -> Result<Self::Value, E> {
                Ok(v)
            }
        }
        deserializer.deserialize_byte_buf(Visitor)
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct ScopePack {
    next_seq: u64,
    entries: BTreeMap<String, Vec<PackRecord>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PackRecord {
    seq: u64,
    record_id: String,
    header: CacheHeader,
    #[serde(with = "raw_bytes")]
    body: Vec<u8>,
}

impl ScopePack {
    fn total_records(&self) -> usize {
        self.entries.values().map(Vec::len).sum()
    }

    /// Evict up to `count` oldest records by monotonic publication sequence.
    fn evict_oldest(&mut self, count: usize) -> usize {
        if count == 0 || self.entries.is_empty() {
            return 0;
        }
        let mut by_age: Vec<(u64, String, usize)> = self
            .entries
            .iter()
            .flat_map(|(key, records)| {
                records
                    .iter()
                    .enumerate()
                    .map(move |(idx, rec)| (rec.seq, key.clone(), idx))
            })
            .collect();
        by_age.sort_unstable_by_key(|(seq, _, _)| *seq);
        let to_remove = count.min(by_age.len());
        let mut remove_by_key: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        for (_, key, idx) in by_age.into_iter().take(to_remove) {
            remove_by_key.entry(key).or_default().push(idx);
        }
        for (key, mut indices) in remove_by_key {
            indices.sort_unstable_by(|a, b| b.cmp(a));
            if let Some(records) = self.entries.get_mut(&key) {
                for idx in indices {
                    if idx < records.len() {
                        records.remove(idx);
                    }
                }
                if records.is_empty() {
                    self.entries.remove(&key);
                }
            }
        }
        to_remove
    }
}

#[derive(Debug, Clone, Copy)]
struct LookupBounds<'a> {
    format: u32,
    host_impl: &'a str,
    max_candidates: usize,
    max_body_bytes: u64,
    max_total_bytes: u64,
}

/// Minimum interval between automatic `.last-used` atomic rewrites for a scope
/// within one `DiskInferenceCache` instance. Explicit [`InferenceCache::touch`]
/// always writes immediately; `stale_scope_age` is measured in days (30d
/// default), so a 60s throttle eliminates redundant per-lookup temp-file writes
/// without affecting staleness accounting.
const TOUCH_THROTTLE: Duration = Duration::from_secs(60);

#[derive(Debug, Clone)]
pub struct DiskInferenceCache<S = RealSys> {
    root: PathBuf,
    config: InferenceCacheConfig,
    sys: S,
    publishes: std::sync::Arc<std::sync::atomic::AtomicU64>,
    touched_scopes: std::sync::Arc<
        std::sync::Mutex<
            std::collections::HashMap<CacheScope, std::time::Instant>,
        >,
    >,
}

impl DiskInferenceCache<RealSys> {
    pub fn new(cache_dir: impl Into<PathBuf>) -> Self {
        Self::with_config(cache_dir, InferenceCacheConfig::default())
    }

    pub fn with_config(
        cache_dir: impl Into<PathBuf>,
        config: InferenceCacheConfig,
    ) -> Self {
        Self::with_sys_and_config(cache_dir, config, RealSys)
    }

    /// Open the store and run one bounded global prune. Composition roots that
    /// want startup cleanup should use this instead of [`Self::new`].
    pub async fn open(cache_dir: impl Into<PathBuf>) -> Self {
        Self::open_with_config(cache_dir, InferenceCacheConfig::default()).await
    }

    pub async fn open_with_config(
        cache_dir: impl Into<PathBuf>,
        config: InferenceCacheConfig,
    ) -> Self {
        let store = Self::with_config(cache_dir, config);
        let _ = store.prune(None).await;
        store
    }
}

impl<S: InferenceSys> DiskInferenceCache<S> {
    /// Builds a store over an arbitrary system implementation.
    pub fn with_sys(cache_dir: impl Into<PathBuf>, sys: S) -> Self {
        Self::with_sys_and_config(
            cache_dir,
            InferenceCacheConfig::default(),
            sys,
        )
    }

    pub fn with_sys_and_config(
        cache_dir: impl Into<PathBuf>,
        config: InferenceCacheConfig,
        sys: S,
    ) -> Self {
        Self {
            root: cache_dir.into().join(INFERENCE_DIR).join(FORMAT_DIR),
            config,
            sys,
            publishes: std::sync::Arc::new(std::sync::atomic::AtomicU64::new(
                0,
            )),
            touched_scopes: std::sync::Arc::new(std::sync::Mutex::new(
                std::collections::HashMap::new(),
            )),
        }
    }

    pub fn config(&self) -> &InferenceCacheConfig {
        &self.config
    }

    fn scope_dir(&self, scope: &CacheScope) -> PathBuf {
        self.root.join(scope.as_str())
    }

    async fn is_symlink(&self, path: &Path) -> bool {
        self.sys
            .fs_symlink_metadata_async(path)
            .await
            .map(|meta| meta.file_type().is_symlink())
            .unwrap_or(false)
    }

    fn index_path(&self, scope: &CacheScope, lookup: &str) -> PathBuf {
        let bucket = bucket(lookup);
        self.scope_dir(scope)
            .join("lookup")
            .join(bucket)
            .join(lookup)
            .join("index.json")
    }

    fn record_dir(&self, scope: &CacheScope, record_id: &str) -> PathBuf {
        self.scope_dir(scope)
            .join("records")
            .join(bucket(record_id))
            .join(record_id)
    }

    async fn touch_scope(&self, scope: &CacheScope) -> io::Result<()> {
        let dir = self.scope_dir(scope);
        if self.is_symlink(&dir).await {
            return Ok(());
        }
        self.sys.fs_create_dir_all_async(&dir).await?;
        write_atomic(
            &self.sys,
            &dir.join(".last-used"),
            &now_nanos().to_le_bytes(),
        )
        .await?;
        if let Ok(mut touched) = self.touched_scopes.lock() {
            touched.insert(scope.clone(), std::time::Instant::now());
        }
        Ok(())
    }

    async fn touch_scope_throttled(&self, scope: &CacheScope) {
        let needs_touch = self
            .touched_scopes
            .lock()
            .map(|touched| {
                touched
                    .get(scope)
                    .is_none_or(|last| last.elapsed() >= TOUCH_THROTTLE)
            })
            .unwrap_or(true);
        if needs_touch {
            let _ = self.touch_scope(scope).await;
        }
    }

    fn pack_path(&self, scope: &CacheScope) -> PathBuf {
        self.scope_dir(scope).join(PACK_FILE)
    }

    fn header_matches(
        &self,
        header: &CacheHeader,
        lookup_hash: &str,
        bounds: &LookupBounds<'_>,
    ) -> bool {
        header.format == bounds.format
            && header.host_impl == bounds.host_impl
            && header.lookup_hash == lookup_hash
            && header.body_len <= bounds.max_body_bytes
            && header.body_len <= self.config.max_record_bytes
    }

    fn validate_publish_request(
        &self,
        request: &PublishRequest<'_>,
    ) -> Result<(Vec<u8>, String), CacheIoError> {
        if !is_hash(request.lookup_hash) {
            return Err(CacheIoError::InvalidRequest(
                "lookup hash must be a full 64-character hex digest".into(),
            ));
        }
        let body_len = request.body.len() as u64;
        if body_len > self.config.max_record_bytes {
            return Err(CacheIoError::InvalidRequest(format!(
                "record body is {body_len} bytes, over the {}-byte cap",
                self.config.max_record_bytes
            )));
        }
        if request.header.body_len != body_len {
            return Err(CacheIoError::InvalidRequest(
                "header body length does not match the body".into(),
            ));
        }
        if request.header.body_hash != digest_hex(request.body) {
            return Err(CacheIoError::InvalidRequest(
                "header body hash does not match the body".into(),
            ));
        }
        if request.header.lookup_hash != request.lookup_hash {
            return Err(CacheIoError::InvalidRequest(
                "header lookup hash does not match the request".into(),
            ));
        }
        let header_bytes = serde_json::to_vec(request.header)
            .map_err(|error| CacheIoError::InvalidRequest(error.to_string()))?;
        if header_bytes.len() as u64 > self.config.max_header_bytes {
            return Err(CacheIoError::InvalidRequest(
                "record header is over its size cap".into(),
            ));
        }
        let id = record_id(&header_bytes, request.body);
        Ok((header_bytes, id))
    }

    async fn finish_publish(&self, scope: &CacheScope) {
        let _ = self.touch_scope(scope).await;
        self.add_scope_index(scope.as_str()).await;
        let publishes = self
            .publishes
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            .saturating_add(1);
        if publishes % 64 == 0 {
            // Bounded maintenance for both this scope and the global caps.
            let _ = self.prune_scope_unlocked(scope).await;
            let _ = self.prune(None).await;
        }
    }

    async fn read_pack(&self, scope: &CacheScope) -> Option<ScopePack> {
        let path = self.pack_path(scope);
        let is_regular = self
            .sys
            .fs_symlink_metadata_async(&path)
            .await
            .map(|meta| !meta.file_type().is_symlink())
            .unwrap_or(false);
        if !is_regular {
            return None;
        }
        let bytes = read_bounded(&self.sys, &path, self.config.max_scope_bytes)
            .await
            .ok()?;
        if bytes.len() < PACK_MAGIC.len() + 32
            || &bytes[..PACK_MAGIC.len()] != PACK_MAGIC
        {
            return None;
        }
        let digest_start = PACK_MAGIC.len();
        let payload_start = digest_start + 32;
        let expected = &bytes[digest_start..payload_start];
        let payload = &bytes[payload_start..];
        if blake3::hash(payload).as_bytes() != expected {
            return None;
        }
        rmp_serde::from_slice(payload).ok()
    }

    fn encode_pack(pack: &ScopePack) -> Result<Vec<u8>, CacheIoError> {
        let payload = rmp_serde::to_vec(pack).map_err(|error| {
            CacheIoError::Io(io::Error::other(error.to_string()))
        })?;
        let digest = blake3::hash(&payload);
        let mut out = Vec::with_capacity(PACK_MAGIC.len() + 32 + payload.len());
        out.extend_from_slice(PACK_MAGIC);
        out.extend_from_slice(digest.as_bytes());
        out.extend_from_slice(&payload);
        Ok(out)
    }

    fn lookup_from_pack(
        &self,
        pack: &ScopePack,
        lookup_hash: &str,
        bounds: &LookupBounds<'_>,
    ) -> Option<Vec<CacheCandidate>> {
        let records = pack.entries.get(lookup_hash)?;
        let limit = bounds
            .max_candidates
            .min(self.config.max_candidates)
            .min(records.len());
        let mut out = Vec::new();
        let mut total = 0u64;
        for record in records.iter().take(limit) {
            if !self.header_matches(&record.header, lookup_hash, bounds)
                || record.body.len() as u64 != record.header.body_len
            {
                continue;
            }
            if total.saturating_add(record.header.body_len)
                > bounds.max_total_bytes
            {
                break;
            }
            total = total.saturating_add(record.header.body_len);
            out.push(CacheCandidate {
                header: record.header.clone(),
                body: record.body.clone(),
            });
        }
        Some(out)
    }

    fn take_from_pack(
        &self,
        pack: &mut ScopePack,
        lookup_hash: &str,
        bounds: &LookupBounds<'_>,
    ) -> Option<Vec<CacheCandidate>> {
        let records = pack.entries.remove(lookup_hash)?;
        let limit = bounds
            .max_candidates
            .min(self.config.max_candidates)
            .min(records.len());
        let mut out = Vec::new();
        let mut total = 0u64;
        for record in records.into_iter().take(limit) {
            if !self.header_matches(&record.header, lookup_hash, bounds)
                || record.body.len() as u64 != record.header.body_len
            {
                continue;
            }
            if total.saturating_add(record.header.body_len)
                > bounds.max_total_bytes
            {
                break;
            }
            total = total.saturating_add(record.header.body_len);
            out.push(CacheCandidate {
                header: record.header,
                body: record.body,
            });
        }
        Some(out)
    }

    async fn acquire_pack_lock_cancellable(
        &self,
        lock_path: PathBuf,
        cancel: Option<CancelCheck<'_>>,
    ) -> Result<S::Guard, CacheIoError> {
        let Some(is_cancelled) = cancel else {
            return self
                .sys
                .acquire_exclusive(lock_path)
                .await
                .map_err(Into::into);
        };
        loop {
            if is_cancelled() {
                return Err(CacheIoError::Cancelled);
            }
            if let Some(guard) =
                self.sys.try_acquire_exclusive(lock_path.clone()).await?
            {
                if is_cancelled() {
                    return Err(CacheIoError::Cancelled);
                }
                return Ok(guard);
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    }

    /// Remove only `lookup_hash` from `<scope>/pack.bin` under `pack.lock` so
    /// unrelated packed keys survive a single-record `publish`. Falls back to
    /// removing `pack.bin` if the pack cannot be updated safely.
    async fn invalidate_pack_key(&self, scope: &CacheScope, lookup_hash: &str) {
        let pack_path = self.pack_path(scope);
        let exists = self
            .sys
            .fs_symlink_metadata_async(&pack_path)
            .await
            .map(|meta| !meta.file_type().is_symlink())
            .unwrap_or(false);
        if !exists {
            return;
        }
        let lock_dir = self.scope_dir(scope).join(".locks");
        if self.is_symlink(&lock_dir).await
            || self.sys.fs_create_dir_all_async(&lock_dir).await.is_err()
        {
            let _ = self.sys.fs_remove_file_async(&pack_path).await;
            return;
        }
        let Ok(_pack_guard) =
            self.sys.acquire_exclusive(lock_dir.join("pack.lock")).await
        else {
            let _ = self.sys.fs_remove_file_async(&pack_path).await;
            return;
        };
        let Some(mut pack) = self.read_pack(scope).await else {
            let _ = self.sys.fs_remove_file_async(&pack_path).await;
            return;
        };
        if pack.entries.remove(lookup_hash).is_none() {
            return;
        }
        if pack.entries.is_empty() {
            let _ = self.sys.fs_remove_file_async(&pack_path).await;
            return;
        }
        let updated = Self::encode_pack(&pack)
            .ok()
            .filter(|bytes| bytes.len() as u64 <= self.config.max_scope_bytes);
        let wrote = match updated {
            Some(bytes) => {
                write_atomic(&self.sys, &pack_path, &bytes).await.is_ok()
            }
            None => false,
        };
        if !wrote {
            let _ = self.sys.fs_remove_file_async(&pack_path).await;
        }
    }

    async fn lookup_chunk_with_pack(
        &self,
        pack: &mut Option<ScopePack>,
        scope_blocked: bool,
        request: BatchLookupRequest<'_>,
    ) -> Vec<Result<Vec<CacheCandidate>, CacheIoError>> {
        let count = request.lookup_hashes.len();
        if count == 0 {
            return Vec::new();
        }
        if scope_blocked
            || request.max_candidates == 0
            || request.max_body_bytes == 0
        {
            return (0..count).map(|_| Ok(Vec::new())).collect();
        }
        let bounds = LookupBounds {
            format: request.format,
            host_impl: request.host_impl,
            max_candidates: request.max_candidates,
            max_body_bytes: request.max_body_bytes,
            max_total_bytes: request.max_total_bytes,
        };
        let mut results: Vec<Result<Vec<CacheCandidate>, CacheIoError>> =
            (0..count).map(|_| Ok(Vec::new())).collect();
        let mut any_hit = false;
        let mut prefix_len = count;
        let mut packed_sizes: Vec<Option<u64>> = vec![None; count];
        let mut fallback_indices = Vec::new();

        // Phase 1: classify keys without removing from `pack.entries` yet so
        // any packed key truncated out of this chunk's prefix stays available
        // for the next chunk.
        if let Some(pack_ref) = pack.as_ref() {
            for (index, hash) in request.lookup_hashes.iter().enumerate() {
                if !is_hash(hash) {
                    continue;
                }
                if let Some(records) = pack_ref.entries.get(hash) {
                    let limit = bounds
                        .max_candidates
                        .min(self.config.max_candidates)
                        .min(records.len());
                    let mut entry_bytes = 0u64;
                    let mut matched = false;
                    for rec in records.iter().take(limit) {
                        if !self.header_matches(&rec.header, hash, &bounds)
                            || rec.body.len() as u64 != rec.header.body_len
                        {
                            continue;
                        }
                        if entry_bytes.saturating_add(rec.header.body_len)
                            > bounds.max_total_bytes
                        {
                            break;
                        }
                        entry_bytes =
                            entry_bytes.saturating_add(rec.header.body_len);
                        matched = true;
                    }
                    if matched {
                        packed_sizes[index] = Some(entry_bytes);
                        continue;
                    }
                }
                fallback_indices.push(index);
            }
        } else {
            fallback_indices.extend(0..count);
        }

        // Pre-account for packed entries in prefix order before fetching
        // fallback keys so fallback reads cannot temporarily exceed
        // `max_batch_bytes` when packed entries precede them.
        let mut packed_budget_used = 0u64;
        for (index, size) in packed_sizes.iter().enumerate() {
            if let Some(entry_bytes) = size {
                if index > 0
                    && packed_budget_used.saturating_add(*entry_bytes)
                        > request.max_batch_bytes
                {
                    prefix_len = prefix_len.min(index);
                    break;
                }
                packed_budget_used =
                    packed_budget_used.saturating_add(*entry_bytes);
            }
        }
        fallback_indices.retain(|&index| index < prefix_len);

        // Phase 2: fetch fallback keys under the shared chunk byte budget
        // remaining after packed entries, accounting for index 0 first if it is
        // a fallback key.
        if !fallback_indices.is_empty() {
            let mut fallback_retained = packed_budget_used;
            let mut start_pos = 0usize;
            if fallback_indices[0] == 0 {
                start_pos = 1;
                let out = self
                    .lookup_without_scope_checks(
                        request.scope,
                        &request.lookup_hashes[0],
                        &bounds,
                        None,
                    )
                    .await;
                if !out.is_empty() {
                    any_hit = true;
                }
                let bytes: u64 = out.iter().map(|c| c.body.len() as u64).sum();
                fallback_retained = fallback_retained.saturating_add(bytes);
                results[0] = Ok(out);
                if fallback_retained >= request.max_batch_bytes
                    && fallback_indices.len() > 1
                {
                    prefix_len = prefix_len.min(fallback_indices[1]);
                }
            }

            let remaining_fallbacks = &fallback_indices[start_pos..];
            if !remaining_fallbacks.is_empty() && prefix_len > 1 {
                const MAX_CONCURRENCY: usize = 16;
                let remaining_budget =
                    std::sync::Arc::new(std::sync::atomic::AtomicU64::new(
                        request
                            .max_batch_bytes
                            .saturating_sub(fallback_retained),
                    ));
                let mut set = tokio::task::JoinSet::new();
                let mut next = 0usize;
                let scope = request.scope.clone();
                let host_impl = std::sync::Arc::<str>::from(request.host_impl);

                while next < remaining_fallbacks.len() || !set.is_empty() {
                    while next < remaining_fallbacks.len()
                        && set.len() < MAX_CONCURRENCY
                    {
                        let index = remaining_fallbacks[next];
                        next += 1;
                        if index >= prefix_len {
                            break;
                        }
                        let hash = request.lookup_hashes[index].clone();
                        let store = self.clone();
                        let scope = scope.clone();
                        let host_impl = std::sync::Arc::clone(&host_impl);
                        let budget = std::sync::Arc::clone(&remaining_budget);
                        set.spawn(async move {
                            let task_bounds = LookupBounds {
                                format: bounds.format,
                                host_impl: &host_impl,
                                max_candidates: bounds.max_candidates,
                                max_body_bytes: bounds.max_body_bytes,
                                max_total_bytes: bounds.max_total_bytes,
                            };
                            let outcome = store
                                .lookup_without_scope_checks_budgeted(
                                    &scope,
                                    &hash,
                                    &task_bounds,
                                    None,
                                    Some(budget.as_ref()),
                                )
                                .await;
                            (index, outcome)
                        });
                    }
                    if let Some(joined) = set.join_next().await {
                        match joined {
                            Ok((index, Some(out))) => {
                                if !out.is_empty() {
                                    any_hit = true;
                                }
                                if index < results.len() {
                                    results[index] = Ok(out);
                                }
                            }
                            Ok((index, None)) => {
                                prefix_len = prefix_len.min(index);
                            }
                            Err(error) => {
                                tracing::debug!(
                                    "inference cache fallback lookup task failed: {error}"
                                );
                            }
                        }
                    }
                }
            }
        }

        // Phase 3: walk the contiguous prefix in index order, enforcing one
        // shared byte cap across mixed fallback and packed keys and removing
        // from `pack.entries` only for packed keys that stay in the prefix.
        let mut retained_bytes = 0u64;
        for index in 0..prefix_len {
            if let Some(entry_bytes) = packed_sizes[index] {
                if index > 0
                    && retained_bytes.saturating_add(entry_bytes)
                        > request.max_batch_bytes
                {
                    prefix_len = index;
                    break;
                }
                if let Some(pack_mut) = pack.as_mut()
                    && let Some(out) = self.take_from_pack(
                        pack_mut,
                        &request.lookup_hashes[index],
                        &bounds,
                    )
                    && !out.is_empty()
                {
                    any_hit = true;
                    let bytes: u64 =
                        out.iter().map(|c| c.body.len() as u64).sum();
                    retained_bytes = retained_bytes.saturating_add(bytes);
                    results[index] = Ok(out);
                }
            } else if let Ok(out) = &results[index] {
                let bytes: u64 = out.iter().map(|c| c.body.len() as u64).sum();
                if index > 0
                    && retained_bytes.saturating_add(bytes)
                        > request.max_batch_bytes
                {
                    prefix_len = index;
                    break;
                }
                retained_bytes = retained_bytes.saturating_add(bytes);
            }
        }

        results.truncate(prefix_len.max(1));
        if any_hit {
            self.touch_scope_throttled(request.scope).await;
        }
        results
    }

    async fn lookup_without_scope_checks(
        &self,
        scope: &CacheScope,
        lookup_hash: &str,
        bounds: &LookupBounds<'_>,
        attempted_bytes: Option<&std::sync::atomic::AtomicU64>,
    ) -> Vec<CacheCandidate> {
        self.lookup_without_scope_checks_budgeted(
            scope,
            lookup_hash,
            bounds,
            attempted_bytes,
            None,
        )
        .await
        .unwrap_or_default()
    }

    /// Per-record lookup that optionally reserves each body's length from a
    /// shared chunk byte budget before reading the body. Returns `None` when
    /// the budget cannot accommodate the next candidate body so the caller can
    /// defer this key to the next chunk without retaining excess bytes.
    async fn lookup_without_scope_checks_budgeted(
        &self,
        scope: &CacheScope,
        lookup_hash: &str,
        bounds: &LookupBounds<'_>,
        attempted_bytes: Option<&std::sync::atomic::AtomicU64>,
        shared_budget: Option<&std::sync::atomic::AtomicU64>,
    ) -> Option<Vec<CacheCandidate>> {
        if !is_hash(lookup_hash) {
            return Some(Vec::new());
        }
        let index_path = self.index_path(scope, lookup_hash);
        let index_bytes = match read_bounded(
            &self.sys,
            &index_path,
            self.config.max_index_bytes,
        )
        .await
        {
            Ok(bytes) => bytes,
            Err(_) => return Some(Vec::new()),
        };
        let index: IndexRecord = match serde_json::from_slice(&index_bytes) {
            Ok(index) => index,
            Err(_) => return Some(Vec::new()),
        };
        let max_candidates = bounds
            .max_candidates
            .min(self.config.max_candidates)
            .min(index.candidates.len());
        let mut out = Vec::new();
        let mut total = 0u64;
        for record_id_from_index in
            index.candidates.into_iter().take(max_candidates)
        {
            if !is_hash(&record_id_from_index) {
                continue;
            }
            let dir = self.record_dir(scope, &record_id_from_index);
            let header_bytes = match read_bounded(
                &self.sys,
                &dir.join("header.json"),
                self.config.max_header_bytes,
            )
            .await
            {
                Ok(bytes) => bytes,
                Err(_) => continue,
            };
            let header: CacheHeader =
                match serde_json::from_slice(&header_bytes) {
                    Ok(header) => header,
                    Err(_) => continue,
                };
            if !self.header_matches(&header, lookup_hash, bounds) {
                continue;
            }
            if total.saturating_add(header.body_len) > bounds.max_total_bytes {
                break;
            }
            if let Some(budget) = shared_budget
                && !try_reserve_budget(budget, header.body_len)
            {
                return None;
            }
            if let Some(attempted) = attempted_bytes {
                attempted.fetch_add(
                    header.body_len,
                    std::sync::atomic::Ordering::Relaxed,
                );
            }
            let body = match read_bounded(
                &self.sys,
                &dir.join("record.json"),
                header.body_len,
            )
            .await
            {
                Ok(body) => body,
                Err(_) => {
                    // The read was attempted: charge it so a lookup can
                    // never read past the total-byte allowance.
                    total = total.saturating_add(header.body_len);
                    continue;
                }
            };
            total = total.saturating_add(header.body_len);
            if body.len() as u64 != header.body_len
                || digest_hex(&body) != header.body_hash
                || record_id(&header_bytes, &body) != record_id_from_index
            {
                continue;
            }
            out.push(CacheCandidate { header, body });
        }
        Some(out)
    }
}

struct DiskLookupSession<'a, S: InferenceSys> {
    store: &'a DiskInferenceCache<S>,
    pack: Option<ScopePack>,
    scope_blocked: bool,
}

#[async_trait]
impl<S: InferenceSys> InferenceLookupSession for DiskLookupSession<'_, S> {
    async fn lookup_chunk(
        &mut self,
        request: BatchLookupRequest<'_>,
    ) -> Vec<Result<Vec<CacheCandidate>, CacheIoError>> {
        self.store
            .lookup_chunk_with_pack(&mut self.pack, self.scope_blocked, request)
            .await
    }
}

#[async_trait]
impl<S: InferenceSys> InferenceCache for DiskInferenceCache<S> {
    async fn lookup(
        &self,
        request: LookupRequest<'_>,
    ) -> Result<Vec<CacheCandidate>, CacheIoError> {
        if request.max_candidates == 0
            || request.max_body_bytes == 0
            || !is_hash(request.lookup_hash)
            || self.is_symlink(&self.scope_dir(request.scope)).await
        {
            return Ok(Vec::new());
        }
        let bounds = LookupBounds {
            format: request.format,
            host_impl: request.host_impl,
            max_candidates: request.max_candidates,
            max_body_bytes: request.max_body_bytes,
            max_total_bytes: request.max_total_bytes,
        };
        let out = if let Some(pack) = self.read_pack(request.scope).await
            && let Some(out) =
                self.lookup_from_pack(&pack, request.lookup_hash, &bounds)
            && !out.is_empty()
        {
            let bytes: u64 = out.iter().map(|c| c.header.body_len).sum();
            request
                .attempted_bytes
                .fetch_add(bytes, std::sync::atomic::Ordering::Relaxed);
            out
        } else {
            self.lookup_without_scope_checks(
                request.scope,
                request.lookup_hash,
                &bounds,
                Some(request.attempted_bytes.as_ref()),
            )
            .await
        };
        if !out.is_empty() {
            self.touch_scope_throttled(request.scope).await;
        }
        Ok(out)
    }

    async fn lookup_batch(
        &self,
        request: BatchLookupRequest<'_>,
    ) -> Vec<Result<Vec<CacheCandidate>, CacheIoError>> {
        let scope_blocked =
            self.is_symlink(&self.scope_dir(request.scope)).await;
        let mut pack = if scope_blocked {
            None
        } else {
            self.read_pack(request.scope).await
        };
        self.lookup_chunk_with_pack(&mut pack, scope_blocked, request)
            .await
    }

    async fn begin_lookup_session<'a>(
        &'a self,
        scope: &'a CacheScope,
    ) -> Box<dyn InferenceLookupSession + 'a> {
        let scope_blocked = self.is_symlink(&self.scope_dir(scope)).await;
        let pack = if scope_blocked {
            None
        } else {
            self.read_pack(scope).await
        };
        Box::new(DiskLookupSession {
            store: self,
            pack,
            scope_blocked,
        })
    }

    async fn publish(
        &self,
        request: PublishRequest<'_>,
    ) -> Result<(), CacheIoError> {
        let (header_bytes, record_id) =
            self.validate_publish_request(&request)?;
        let scope_dir = self.scope_dir(request.scope);
        if self.is_symlink(&scope_dir).await {
            return Err(CacheIoError::InvalidRequest(
                "inference scope is a symlink".into(),
            ));
        }
        let records_root = scope_dir.join("records");
        let bucket_dir = records_root.join(bucket(&record_id));
        let final_dir = self.record_dir(request.scope, &record_id);
        if self.is_symlink(&records_root).await
            || self.is_symlink(&bucket_dir).await
            || self.is_symlink(&final_dir).await
        {
            return Err(CacheIoError::InvalidRequest(
                "inference record path is a symlink".into(),
            ));
        }
        let staging = staging_dir_for(&final_dir);
        let sys = self.sys.clone();
        let lock_dir = self.scope_dir(request.scope).join(".locks");
        if self.is_symlink(&lock_dir).await {
            return Err(CacheIoError::InvalidRequest(
                "inference lock directory is a symlink".into(),
            ));
        }
        sys.fs_create_dir_all_async(&lock_dir).await?;
        let stripe = u16::from_str_radix(&record_id[..2], 16).unwrap_or(0) % 64;
        let _record_guard = self
            .sys
            .acquire_exclusive(lock_dir.join(format!("record-{stripe}.lock")))
            .await?;
        if !self
            .record_dir_is_valid(&final_dir, &header_bytes, request.body)
            .await
        {
            // A corrupt or partial existing record must not block a valid
            // republication with the same id.
            let _ = sys.fs_remove_dir_all_async(&final_dir).await;
        }
        sys.fs_create_dir_all_async(&staging).await?;

        let result = async {
            write_atomic(&sys, &staging.join("header.json"), &header_bytes)
                .await?;
            write_atomic(&sys, &staging.join("record.json"), request.body)
                .await?;
            publish_staged_dir(
                &sys,
                &staging,
                &final_dir,
                &final_dir.join("record.json"),
                false,
            )
            .await
        }
        .await;
        if let Err(error) = result {
            let _ = sys.fs_remove_dir_all_async(&staging).await;
            return Err(error.into());
        }

        // A reference exists before the index names the record, so a prune can
        // find it; a crash leaves either an unreachable record or a safe ref.
        let refs_root = self.scope_dir(request.scope).join("refs");
        let refs = refs_root.join(&record_id);
        let refs_ok = !self.is_symlink(&refs_root).await
            && !self.is_symlink(&refs).await
            && sys.fs_create_dir_all_async(&refs).await.is_ok();
        if refs_ok {
            let _ =
                write_atomic(&sys, &refs.join(request.lookup_hash), &[]).await;
        }

        self.update_index(request.scope, request.lookup_hash, &record_id)
            .await?;

        // Postings and the last-used marker are best effort: they support
        // inspection/pruning and must never invalidate a published record.
        let mut posting_hashes = Vec::new();
        let deps_root = self.scope_dir(request.scope).join("deps");
        let deps_root_symlink = sys
            .fs_symlink_metadata_async(&deps_root)
            .await
            .map(|meta| meta.file_type().is_symlink())
            .unwrap_or(false);
        for path in request.evidence_paths {
            let hash = digest_hex(path.as_bytes());
            let postings = deps_root.join(&hash);
            let postings_symlink = sys
                .fs_symlink_metadata_async(&postings)
                .await
                .map(|meta| meta.file_type().is_symlink())
                .unwrap_or(false);
            if !deps_root_symlink
                && !postings_symlink
                && sys.fs_create_dir_all_async(&postings).await.is_ok()
                && write_atomic(&sys, &postings.join(&record_id), &[])
                    .await
                    .is_ok()
            {
                posting_hashes.push(hash);
            }
        }
        if refs_ok
            && !posting_hashes.is_empty()
            && let Ok(bytes) = serde_json::to_vec(&posting_hashes)
        {
            let _ = write_atomic(&sys, &refs.join("deps.json"), &bytes).await;
        }
        // Single-record publish writes per-record files; invalidate only this
        // lookup key in any existing bulk pack so unrelated packed entries
        // survive while the newly published per-record entry wins on lookup.
        self.invalidate_pack_key(request.scope, request.lookup_hash)
            .await;
        self.finish_publish(request.scope).await;
        Ok(())
    }

    fn supports_batch_publish(&self) -> bool {
        true
    }

    async fn publish_batch(
        &self,
        scope: &CacheScope,
        requests: &[PublishRequest<'_>],
        cancel: Option<CancelCheck<'_>>,
    ) -> Result<(), CacheIoError> {
        if requests.is_empty() {
            return Ok(());
        }
        if cancel.is_some_and(|check| check()) {
            return Err(CacheIoError::Cancelled);
        }
        let mut prepared = Vec::with_capacity(requests.len());
        for request in requests {
            let (_, id) = self.validate_publish_request(request)?;
            prepared.push((
                request.lookup_hash.to_owned(),
                id,
                request.header.clone(),
                request.body.to_vec(),
            ));
        }

        let scope_dir = self.scope_dir(scope);
        let lock_dir = scope_dir.join(".locks");
        let pack_path = self.pack_path(scope);
        if self.is_symlink(&scope_dir).await
            || self.is_symlink(&lock_dir).await
            || self.is_symlink(&pack_path).await
        {
            return Err(CacheIoError::InvalidRequest(
                "inference pack path is a symlink".into(),
            ));
        }
        self.sys.fs_create_dir_all_async(&lock_dir).await?;
        {
            let _pack_guard = self
                .acquire_pack_lock_cancellable(
                    lock_dir.join("pack.lock"),
                    cancel,
                )
                .await?;

            let mut pack = self.read_pack(scope).await.unwrap_or_default();
            for (lookup_hash, id, header, body) in prepared {
                let seq = pack.next_seq;
                pack.next_seq = pack.next_seq.saturating_add(1);
                let record = PackRecord {
                    seq,
                    record_id: id,
                    header,
                    body,
                };
                let candidates = pack.entries.entry(lookup_hash).or_default();
                candidates
                    .retain(|existing| existing.record_id != record.record_id);
                candidates.insert(0, record);
                candidates.truncate(self.config.max_candidates);
            }

            let total_records = pack.total_records();
            if total_records > self.config.max_records {
                pack.evict_oldest(total_records - self.config.max_records);
            }

            let mut encoded = Self::encode_pack(&pack)?;
            while encoded.len() as u64 > self.config.max_scope_bytes
                && !pack.entries.is_empty()
            {
                let remaining = pack.total_records();
                let evict = (remaining / 4).max(1);
                pack.evict_oldest(evict);
                if pack.entries.is_empty() {
                    break;
                }
                encoded = Self::encode_pack(&pack)?;
            }
            if pack.entries.is_empty()
                || encoded.len() as u64 > self.config.max_scope_bytes
            {
                return Err(CacheIoError::InvalidRequest(format!(
                    "inference scope pack is {} bytes, over the {}-byte cap",
                    encoded.len(),
                    self.config.max_scope_bytes
                )));
            }
            if cancel.is_some_and(|check| check()) {
                return Err(CacheIoError::Cancelled);
            }
            // Atomic replacement is the commit point: once it succeeds, return
            // Ok(()) even if cancellation arrives concurrently afterwards.
            write_atomic(&self.sys, &pack_path, &encoded).await?;
        }
        self.finish_publish(scope).await;
        Ok(())
    }

    async fn prune(
        &self,
        scope: Option<&CacheScope>,
    ) -> Result<PruneReport, CacheIoError> {
        if let Some(scope) = scope {
            return self.prune_scope(scope).await;
        }

        let sys = self.sys.clone();
        let mut report = PruneReport::default();
        if self.is_symlink(&self.root).await {
            return Ok(report);
        }
        let _guard = self
            .sys
            .acquire_exclusive(self.root.join(".locks").join("prune.lock"))
            .await?;
        let cursor_path = self.root.join(".prune-cursor");
        let state_path = self.root.join(".prune-state.json");
        let mut state =
            match read_bounded(&self.sys, &state_path, 1 << 20).await {
                Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_default(),
                Err(_) => match self.reconcile_accounting().await {
                    Ok((total, scopes)) => PruneState {
                        total_bytes: total,
                        scope_count: scopes,
                        index_generation: fresh_index_generation(),
                        ..PruneState::default()
                    },
                    Err(()) => PruneState {
                        index_generation: fresh_index_generation(),
                        ..PruneState::default()
                    },
                },
            };
        if state.total_bytes == 0
            && state.scope_count == 0
            && self
                .sys
                .fs_metadata_async(self.root.join(".sizes"))
                .await
                .is_ok()
            && let Ok((total, _)) = self.reconcile_accounting().await
        {
            state.total_bytes = total;
            state.scope_count = self.count_scope_index().await.unwrap_or(0);
        }
        let max = self.config.max_scan_scopes.max(1);
        if self.deferred_has_entries().await {
            let _ = self.ensure_scope_index().await;
        }
        let mut count = self.scope_count_bounded().await.unwrap_or(0);
        if count == 0 {
            count = self.ensure_scope_index().await;
        }
        if count == 0 {
            return Ok(report);
        }
        let index_generation = state.index_generation;
        let mut offset = state.scan_offset as u64;
        if offset == 0
            && let Ok(bytes) = read_bounded(&self.sys, &cursor_path, 64).await
            && let Ok(value) =
                String::from_utf8_lossy(&bytes).trim().parse::<u64>()
        {
            offset = value;
        }
        let (mut window, mut ended, mut next_offset) =
            self.next_scope_window(offset, max).await;
        if window.is_empty() && offset > 0 {
            let next = self.next_scope_window(0, max).await;
            window = next.0;
            ended = next.1;
            next_offset = next.2;
        }
        if window.is_empty() {
            return Ok(report);
        }
        let next_cursor = if ended {
            next_offset = 0;
            None
        } else {
            window.last().cloned()
        };

        let mut scopes = Vec::with_capacity(window.len());
        let mut total = state.total_bytes;
        for name in &window {
            let path = self.root.join(name);
            let is_dir = sys
                .fs_symlink_metadata_async(&path)
                .await
                .map(|meta| {
                    meta.file_type().is_dir() && !meta.file_type().is_symlink()
                })
                .unwrap_or(false);
            if !is_dir {
                total = self.forget_scope_size(name).await;
                self.remove_scope_index(name).await;
                count = count.saturating_sub(1);
                continue;
            }
            let size = scope_size(&sys, &path).await;
            total = self.apply_scope_size(name, size).await;
            let modified = last_used(&sys, &path).await;
            scopes.push((path, name.clone(), size, modified));
        }

        let now = SystemTime::now();
        scopes.sort_by_key(|(_, _, _, modified)| *modified);
        let mut remaining = count;
        for (path, name, size, _) in &scopes {
            let current = last_used(&sys, path).await;
            let stale = now
                .duration_since(current)
                .map(|age| age >= self.config.stale_scope_age)
                .unwrap_or(false);
            let over_count = remaining > self.config.max_scopes;
            let over_bytes = total > self.config.max_global_bytes;
            if (stale || over_count || over_bytes)
                && sys.fs_remove_dir_all_async(path).await.is_ok()
            {
                report.scopes_removed += 1;
                report.bytes_removed =
                    report.bytes_removed.saturating_add(*size);
                total = self.forget_scope_size(name).await;
                remaining = remaining.saturating_sub(1);
                count = count.saturating_sub(1);
                self.remove_scope_index(name).await;
            }
        }
        let committed_offset = self
            .save_sweep_state(
                next_cursor.as_deref(),
                count,
                next_offset,
                Some(index_generation),
            )
            .await;
        let _ = committed_offset;

        // Enforce each remaining scope's own cap, bounded by max_scan_scopes.
        for (path, _, _, _) in scopes.iter().take(self.config.max_scan_scopes) {
            if sys.fs_metadata_async(path).await.is_err() {
                continue;
            }
            let Some(scope) = path
                .file_name()
                .and_then(|name| name.to_str())
                .map(|name| CacheScope(name.to_owned()))
            else {
                continue;
            };
            let scope_report = self.prune_scope_unlocked(&scope).await?;
            report.records_removed += scope_report.records_removed;
            report.bytes_removed = report
                .bytes_removed
                .saturating_add(scope_report.bytes_removed);
        }
        Ok(report)
    }

    async fn touch(&self, scope: &CacheScope) -> Result<(), CacheIoError> {
        self.touch_scope(scope).await.map_err(Into::into)
    }
}

impl<S: InferenceSys> DiskInferenceCache<S> {
    async fn record_dir_is_valid(
        &self,
        dir: &Path,
        header_bytes: &[u8],
        body: &[u8],
    ) -> bool {
        let Ok(existing_header) = read_bounded(
            &self.sys,
            &dir.join("header.json"),
            self.config.max_header_bytes,
        )
        .await
        else {
            return false;
        };
        if existing_header != header_bytes {
            return false;
        }
        let Ok(existing_body) = read_bounded(
            &self.sys,
            &dir.join("record.json"),
            body.len() as u64,
        )
        .await
        else {
            return false;
        };
        existing_body == body
    }

    async fn update_index(
        &self,
        scope: &CacheScope,
        lookup: &str,
        record_id: &str,
    ) -> Result<(), CacheIoError> {
        let path = self.index_path(scope, lookup);
        let lookup_root = self.scope_dir(scope).join("lookup");
        let bucket_dir = lookup_root.join(bucket(lookup));
        if self.is_symlink(&lookup_root).await
            || self.is_symlink(&bucket_dir).await
            || self.is_symlink(&bucket_dir.join(lookup)).await
        {
            return Err(CacheIoError::InvalidRequest(
                "inference index path is a symlink".into(),
            ));
        }
        let lock_dir = self.scope_dir(scope).join(".locks");
        if self.is_symlink(&lock_dir).await {
            return Err(CacheIoError::InvalidRequest(
                "inference lock directory is a symlink".into(),
            ));
        }
        self.sys.fs_create_dir_all_async(&lock_dir).await?;
        let _bucket_guard = self
            .sys
            .acquire_exclusive(
                lock_dir.join(format!("bucket-{}.lock", bucket(lookup))),
            )
            .await?;
        let _guard = self
            .sys
            .acquire_exclusive(lock_dir.join(format!("index-{lookup}.lock")))
            .await?;
        if let Some(parent) = path.parent() {
            self.sys.fs_create_dir_all_async(parent).await?;
        }
        let mut index =
            match read_bounded(&self.sys, &path, self.config.max_index_bytes)
                .await
            {
                // A malformed or oversize index is replaced, not preserved:
                // otherwise every future publish for this key fails.
                Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_default(),
                Err(_) => IndexRecord::default(),
            };
        index.candidates.retain(|candidate| candidate != record_id);
        index.candidates.insert(0, record_id.to_owned());
        index.candidates.truncate(self.config.max_candidates.max(1));
        let mut bytes = serde_json::to_vec(&index)
            .map_err(|error| CacheIoError::InvalidRequest(error.to_string()))?;
        while bytes.len() as u64 > self.config.max_index_bytes
            && index.candidates.len() > 1
        {
            index.candidates.pop();
            bytes = serde_json::to_vec(&index).map_err(|error| {
                CacheIoError::InvalidRequest(error.to_string())
            })?;
        }
        if bytes.len() as u64 > self.config.max_index_bytes {
            return Err(CacheIoError::InvalidRequest(
                "one candidate cannot fit the index byte cap".into(),
            ));
        }
        write_atomic(&self.sys, &path, &bytes).await?;
        Ok(())
    }

    async fn prune_scope(
        &self,
        scope: &CacheScope,
    ) -> Result<PruneReport, CacheIoError> {
        if self.is_symlink(&self.scope_dir(scope)).await {
            return Ok(PruneReport::default());
        }
        let _guard = self
            .sys
            .acquire_exclusive(
                self.scope_dir(scope).join(".locks").join("prune.lock"),
            )
            .await?;
        self.prune_scope_unlocked(scope).await
    }

    async fn prune_scope_unlocked(
        &self,
        scope: &CacheScope,
    ) -> Result<PruneReport, CacheIoError> {
        let sys = self.sys.clone();
        let scope_dir = self.scope_dir(scope);
        let mut report = PruneReport::default();
        if self.is_symlink(&scope_dir).await {
            return Ok(report);
        }
        let pack_path = self.pack_path(scope);
        let lock_dir = scope_dir.join(".locks");
        if !self.is_symlink(&lock_dir).await
            && sys.fs_create_dir_all_async(&lock_dir).await.is_ok()
            && let Ok(Some(_pack_guard)) =
                sys.try_acquire_exclusive(lock_dir.join("pack.lock")).await
        {
            let remove_pack_len = sys
                .fs_symlink_metadata_async(&pack_path)
                .await
                .ok()
                .and_then(|meta| {
                    if meta.file_type().is_symlink() {
                        return None;
                    }
                    let stale = meta
                        .modified()
                        .ok()
                        .and_then(|modified| {
                            SystemTime::now().duration_since(modified).ok()
                        })
                        .is_some_and(|age| age >= self.config.max_record_age);
                    let len = meta.len();
                    (stale || len > self.config.max_scope_bytes).then_some(len)
                });
            if let Some(len) = remove_pack_len
                && sys.fs_remove_file_async(&pack_path).await.is_ok()
            {
                report.records_removed += 1;
                report.bytes_removed = report.bytes_removed.saturating_add(len);
            }
        }
        let records_dir = scope_dir.join("records");
        let mut records = Vec::new();
        let mut budget = self.config.max_prune_entries;
        self.resume_pending_cleanup(scope, &mut budget).await;
        let records_symlink = sys
            .fs_symlink_metadata_async(&records_dir)
            .await
            .map(|meta| meta.file_type().is_symlink())
            .unwrap_or(false);
        if records_symlink {
            return Ok(report);
        }
        let mut buckets = match sys.fs_read_dir_async(&records_dir).await {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(report);
            }
            Err(error) => return Err(error.into()),
        };
        let mut total = scope_size(&sys, &scope_dir).await;
        // Count records across all buckets without metadata walks; the
        // metadata/sizing window itself is bounded and rotates by cursor.
        let mut total_records = 0usize;
        let count_cap = self
            .config
            .max_records
            .saturating_add(self.config.max_prune_entries);
        'count: for bucket in &buckets {
            if let Ok(entries) = sys.fs_read_dir_async(bucket).await {
                for entry in entries {
                    if entry
                        .file_name()
                        .map(|name| is_hash(&name.to_string_lossy()))
                        .unwrap_or(false)
                    {
                        total_records += 1;
                        if total_records > count_cap {
                            break 'count;
                        }
                    }
                }
            }
        }
        let bucket_cursor_path = scope_dir.join(".bucket-cursor");
        let cursor = read_bounded(&self.sys, &bucket_cursor_path, 64)
            .await
            .ok()
            .and_then(|bytes| {
                String::from_utf8_lossy(&bytes).trim().parse().ok()
            })
            .unwrap_or(0usize)
            % buckets.len().max(1);
        let bucket_budget =
            buckets.len().min(self.config.max_prune_entries.max(1));
        let next_bucket_cursor = if cursor + bucket_budget >= buckets.len() {
            0
        } else {
            cursor + bucket_budget
        };
        let count_limit = self
            .config
            .max_records
            .saturating_add(self.config.max_prune_entries)
            .saturating_add(bucket_budget);
        let mut examined_entries = 0usize;
        for bucket in buckets.drain(..).skip(cursor).take(bucket_budget) {
            if examined_entries > count_limit {
                break;
            }
            examined_entries += 1;
            if examined_entries > count_limit {
                break;
            }
            let symlink = sys
                .fs_symlink_metadata_async(&bucket)
                .await
                .map(|meta| meta.file_type().is_symlink())
                .unwrap_or(false);
            if symlink {
                continue;
            }
            let Ok(entries) = sys.fs_read_dir_async(&bucket).await else {
                continue;
            };
            for entry in entries {
                let name = entry
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned());
                let Some(name) = name else { continue };
                examined_entries += 1;
                if examined_entries > count_limit {
                    break;
                }
                if name.starts_with('.') {
                    continue;
                }
                let symlink = sys
                    .fs_symlink_metadata_async(&entry)
                    .await
                    .map(|meta| meta.file_type().is_symlink())
                    .unwrap_or(false);
                if symlink {
                    continue;
                }
                if budget == 0 {
                    continue;
                }
                budget = budget.saturating_sub(1);
                let size = dir_size(&sys, &entry).await;
                let modified = last_used(&sys, &entry).await;
                records.push((entry, size, modified));
            }
        }
        let _ = write_atomic(
            &self.sys,
            &bucket_cursor_path,
            next_bucket_cursor.to_string().as_bytes(),
        )
        .await;
        records.sort_by_key(|(_, _, modified)| *modified);
        let now = SystemTime::now();
        let mut keep = total_records;
        let mut kept_bytes = total;
        for (path, size, modified) in &records {
            let too_old = now
                .duration_since(*modified)
                .map(|age| age >= self.config.max_record_age)
                .unwrap_or(false);
            let over_count = keep > self.config.max_records;
            let over_bytes = kept_bytes > self.config.max_scope_bytes;
            if (too_old || over_count || over_bytes)
                && sys.fs_remove_dir_all_async(path).await.is_ok()
            {
                report.records_removed += 1;
                report.bytes_removed =
                    report.bytes_removed.saturating_add(*size);
                keep = keep.saturating_sub(1);
                kept_bytes = kept_bytes.saturating_sub(*size);
                total = total.saturating_sub(*size);
                if let Some(id) =
                    path.file_name().and_then(|name| name.to_str())
                {
                    let mut cursor = None;
                    let (complete, cursor) = self
                        .remove_record_refs(scope, id, &mut budget, &mut cursor)
                        .await;
                    if !complete {
                        self.add_pending_cleanup(scope, id, cursor).await;
                    }
                }
            }
        }
        self.rebuild_indexes(scope).await;
        self.reclaim_staging(scope, budget).await;
        self.persist_scope_size(scope).await;
        Ok(report)
    }

    fn scope_index_path(&self) -> PathBuf {
        self.root.join(".meta").join("scopes")
    }

    async fn count_scope_index(&self) -> Option<usize> {
        self.scope_count_bounded().await
    }

    async fn scope_count_bounded(&self) -> Option<usize> {
        self.read_scope_index().await.map(|names| names.len())
    }

    async fn index_guard(&self) -> Option<S::Guard> {
        let dir = self.root.join(".locks");
        if self.is_symlink(&dir).await {
            return None;
        }
        let _ = self.sys.fs_create_dir_all_async(&dir).await;
        self.sys
            .try_acquire_exclusive(dir.join("scope-index.lock"))
            .await
            .ok()
            .flatten()
    }

    fn deferred_index_path(&self) -> PathBuf {
        self.root.join(".meta").join("deferred")
    }

    async fn deferred_has_entries(&self) -> bool {
        if self.is_symlink(&self.root.join(".meta")).await
            || self.is_symlink(&self.deferred_index_path()).await
        {
            return false;
        }
        let Ok(entries) =
            self.sys.fs_read_dir_async(self.deferred_index_path()).await
        else {
            return false;
        };
        entries.iter().any(|entry| {
            entry
                .file_name()
                .map(|name| !name.to_string_lossy().starts_with('.'))
                .unwrap_or(false)
        })
    }

    async fn defer_scope_index(&self, name: &str) {
        if !is_hash(name)
            || self.is_symlink(&self.root.join(".meta")).await
            || self.is_symlink(&self.deferred_index_path()).await
        {
            return;
        }
        let _ = self
            .sys
            .fs_create_dir_all_async(self.deferred_index_path())
            .await;
        let path = self.deferred_index_path().join(name);
        let _ = write_atomic(&self.sys, &path, b"").await;
    }

    async fn merge_deferred_index(
        &self,
        names: &mut Vec<String>,
    ) -> Vec<PathBuf> {
        if self.is_symlink(&self.root.join(".meta")).await
            || self.is_symlink(&self.deferred_index_path()).await
        {
            return Vec::new();
        }
        let Ok(entries) =
            self.sys.fs_read_dir_async(self.deferred_index_path()).await
        else {
            return Vec::new();
        };
        let mut consumed = Vec::new();
        let mut changed = false;
        for entry in entries {
            let name = entry
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default();
            if !is_hash(&name) {
                // A concurrent publisher may be midway through the atomic
                // write of its marker; deleting the temp file would lose it.
                if !is_write_atomic_temp(&name) {
                    let _ = self.sys.fs_remove_file_async(&entry).await;
                }
                continue;
            }
            if self.is_symlink(&entry).await {
                let _ = self.sys.fs_remove_file_async(&entry).await;
                continue;
            }
            if names.binary_search(&name).is_err() {
                names.push(name);
                changed = true;
            }
            consumed.push(entry);
        }
        if changed {
            names.sort();
            names.dedup();
        }
        consumed
    }

    async fn write_scope_index(&self, names: &[String]) -> bool {
        let meta = self.root.join(".meta");
        let path = self.scope_index_path();
        if self.is_symlink(&meta).await || self.is_symlink(&path).await {
            return false;
        }
        let mut names: Vec<String> =
            names.iter().filter(|name| is_hash(name)).cloned().collect();
        names.sort();
        names.dedup();
        if self.read_scope_index().await.as_deref() == Some(names.as_slice()) {
            // An unchanged index keeps its scan cursor; deferred markers are
            // still cleared by the caller after this returns success.
            return true;
        }
        let _ = self.sys.fs_create_dir_all_async(&meta).await;
        let mut bytes = format!("#{}\n", names.len()).into_bytes();
        if !names.is_empty() {
            bytes.extend_from_slice(names.join("\n").as_bytes());
            bytes.push(b'\n');
        }
        // Invalidate the scan position before replacing the index, under the
        // same accounting lock. If the lock is unavailable, do not replace.
        let Some(_guard) = self.accounting_guard().await else {
            return false;
        };
        let state_path = self.root.join(".prune-state.json");
        let mut state = self.accounting_state().await;
        state.scan_offset = 0;
        state.index_generation = fresh_index_generation();
        let cursor_ok =
            write_atomic(&self.sys, &self.root.join(".prune-cursor"), b"0")
                .await
                .is_ok();
        let state_ok = match serde_json::to_vec(&state) {
            Ok(state_bytes) => {
                write_atomic(&self.sys, &state_path, &state_bytes)
                    .await
                    .is_ok()
            }
            Err(_) => false,
        };
        if !cursor_ok || !state_ok {
            return false;
        }
        write_atomic(&self.sys, &path, &bytes).await.is_ok()
    }

    async fn read_scope_index(&self) -> Option<Vec<String>> {
        let meta = self.root.join(".meta");
        let path = self.scope_index_path();
        if self.is_symlink(&meta).await || self.is_symlink(&path).await {
            return None;
        }
        let bytes = read_bounded(&self.sys, &path, 16 << 20).await.ok()?;
        parse_scope_index(&bytes)
    }

    async fn set_scope_count(&self, count: usize) {
        let Some(_guard) = self.accounting_guard().await else {
            return;
        };
        let state_path = self.root.join(".prune-state.json");
        let mut state = self.accounting_state().await;
        state.scope_count = count;
        if let Ok(bytes) = serde_json::to_vec(&state) {
            let _ = write_atomic(&self.sys, &state_path, &bytes).await;
        }
    }

    async fn ensure_scope_index(&self) -> usize {
        if self.deferred_has_entries().await {
            let Some(_guard) = self.index_guard().await else {
                return self
                    .read_scope_index()
                    .await
                    .map(|n| n.len())
                    .unwrap_or(0);
            };
            // Re-read under the lock so a concurrent publisher's scope is not
            // overwritten by a stale copy.
            let mut names = match self.read_scope_index().await {
                Some(names) => names,
                None => match self.rebuild_scope_index_locked().await {
                    Some(names) => names,
                    None => {
                        return self
                            .read_scope_index()
                            .await
                            .map(|names| names.len())
                            .unwrap_or(0);
                    }
                },
            };
            let consumed = self.merge_deferred_index(&mut names).await;
            if self.write_scope_index(&names).await {
                self.set_scope_count(names.len()).await;
                for path in consumed {
                    let _ = self.sys.fs_remove_file_async(path).await;
                }
            }
            return names.len();
        }
        if let Some(names) = self.read_scope_index().await {
            return names.len();
        }
        let Some(_guard) = self.index_guard().await else {
            return 0;
        };
        let mut names = match self.read_scope_index().await {
            Some(names) => names,
            None => match self.rebuild_scope_index_locked().await {
                Some(names) => names,
                None => return 0,
            },
        };
        let consumed = self.merge_deferred_index(&mut names).await;
        if self.write_scope_index(&names).await {
            self.set_scope_count(names.len()).await;
            for path in consumed {
                let _ = self.sys.fs_remove_file_async(path).await;
            }
        }
        let sizes_root = self.root.join(".sizes");
        if !self.is_symlink(&sizes_root).await
            && let Ok(entries) = self.sys.fs_read_dir_async(&sizes_root).await
        {
            for entry in entries {
                let name = entry
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_default();
                if is_hash(&name)
                    && !self.is_symlink(&entry).await
                    && !names.binary_search(&name).is_ok()
                {
                    let _ = self.forget_scope_size(&name).await;
                }
            }
        }
        names.len()
    }

    async fn add_scope_index(&self, name: &str) {
        if !is_hash(name) {
            return;
        }
        let Some(_guard) = self.index_guard().await else {
            self.defer_scope_index(name).await;
            return;
        };
        let mut names = match self.read_scope_index().await {
            Some(names) => names,
            None => match self.rebuild_scope_index_locked().await {
                Some(names) => names,
                None => {
                    self.defer_scope_index(name).await;
                    return;
                }
            },
        };
        let consumed = self.merge_deferred_index(&mut names).await;
        if names
            .binary_search_by(|existing| existing.as_str().cmp(name))
            .is_err()
        {
            names.push(name.to_owned());
            names.sort();
            names.dedup();
        }
        if self.write_scope_index(&names).await {
            self.set_scope_count(names.len()).await;
            for path in consumed {
                let _ = self.sys.fs_remove_file_async(path).await;
            }
        } else {
            self.defer_scope_index(name).await;
        }
    }

    async fn rebuild_scope_index_locked(&self) -> Option<Vec<String>> {
        #[cfg(test)]
        if REBUILD_FAULT.with(|cell| cell.get()) {
            return None;
        }
        let entries = match self.sys.fs_read_dir_async(&self.root).await {
            Ok(entries) => entries,
            Err(_) => return None,
        };
        let mut names = Vec::new();
        for entry in entries {
            let name = entry
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default();
            if !is_hash(&name) {
                continue;
            }
            let meta = match self.sys.fs_symlink_metadata_async(&entry).await {
                Ok(meta) => meta,
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    continue;
                }
                Err(_) => return None,
            };
            if meta.file_type().is_dir() && !meta.file_type().is_symlink() {
                names.push(name);
            }
        }
        names.sort();
        names.dedup();
        if !self.write_scope_index(&names).await {
            return None;
        }
        self.set_scope_count(names.len()).await;
        Some(names)
    }

    async fn remove_scope_index(&self, name: &str) {
        let Some(_guard) = self.index_guard().await else {
            return;
        };
        let Some(mut names) = self.read_scope_index().await else {
            return;
        };
        if let Ok(index) =
            names.binary_search_by(|existing| existing.as_str().cmp(name))
        {
            names.remove(index);
            self.write_scope_index(&names).await;
            self.set_scope_count(names.len()).await;
        }
    }

    async fn next_scope_window(
        &self,
        offset: u64,
        max: usize,
    ) -> (Vec<String>, bool, u64) {
        let path = self.scope_index_path();
        if self.is_symlink(&self.root.join(".meta")).await
            || self.is_symlink(&path).await
        {
            return (Vec::new(), true, 0);
        }
        let len = match self.sys.fs_metadata_async(&path).await {
            Ok(meta) => meta.len(),
            Err(_) => return (Vec::new(), true, 0),
        };
        let start = offset.min(len);
        let Ok(bytes) = self.sys.fs_read_at_async(&path, start, 16 << 20).await
        else {
            return (Vec::new(), true, 0);
        };
        let Ok(text) = std::str::from_utf8(&bytes) else {
            return (Vec::new(), true, 0);
        };
        let mut window = Vec::new();
        let mut position = start;
        let mut ended = start.saturating_add(bytes.len() as u64) >= len;
        for line in text.split_inclusive('\n') {
            let name = line.strip_suffix('\n').unwrap_or(line);
            if position == 0 && name.starts_with('#') {
                position = position.saturating_add(line.len() as u64);
                continue;
            }
            if !is_hash(name) {
                // The same validation as `read_scope_index`; a malformed line
                // ends this window so the next sweep can rebuild instead of
                // silently skipping entries.
                ended = true;
                break;
            }
            if window.len() >= max {
                ended = false;
                break;
            }
            position = position.saturating_add(line.len() as u64);
            window.push(name.to_owned());
        }
        (window, ended, position)
    }

    #[cfg(test)]
    fn set_test_reconcile_fault_after(&self, value: Option<usize>) {
        RECONCILE_FAULT_AFTER.with(|cell| cell.set(value));
    }

    #[cfg(test)]
    fn set_test_reconcile_metadata_fault_after(&self, value: Option<usize>) {
        RECONCILE_METADATA_FAULT_AFTER.with(|cell| cell.set(value));
    }

    #[cfg(test)]
    fn set_test_rebuild_fault(&self, value: bool) {
        REBUILD_FAULT.with(|cell| cell.set(value));
    }

    async fn reconcile_accounting(&self) -> Result<(u64, usize), ()> {
        let sizes_root = self.root.join(".sizes");
        if self.is_symlink(&sizes_root).await {
            return Err(());
        }
        let entries = match self.sys.fs_read_dir_async(&sizes_root).await {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok((0, 0));
            }
            Err(_) => return Err(()),
        };
        let mut total = 0u64;
        let mut count = 0usize;
        for (index, entry) in entries.into_iter().enumerate() {
            #[cfg(test)]
            if RECONCILE_FAULT_AFTER
                .with(|cell| cell.get())
                .is_some_and(|limit| index >= limit)
            {
                return Err(());
            }
            #[cfg(not(test))]
            let _ = index;
            let name = entry
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default();
            if !is_hash(&name) || self.is_symlink(&entry).await {
                continue;
            }
            #[cfg(test)]
            if RECONCILE_METADATA_FAULT_AFTER
                .with(|cell| cell.get())
                .is_some_and(|limit| index >= limit)
            {
                return Err(());
            }
            let scope = self.root.join(&name);
            match self.sys.fs_symlink_metadata_async(&scope).await {
                Ok(meta) if meta.file_type().is_symlink() => continue,
                Ok(meta) if !meta.file_type().is_dir() => continue,
                Ok(_) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    continue;
                }
                Err(_) => return Err(()),
            }
            count += 1;
            let bytes =
                read_bounded(&self.sys, &entry, 64).await.map_err(|_| ())?;
            let value = String::from_utf8_lossy(&bytes)
                .trim()
                .parse::<u64>()
                .map_err(|_| ())?;
            total = total.saturating_add(value);
        }
        Ok((total, count))
    }

    async fn accounting_guard(&self) -> Option<S::Guard> {
        let dir = self.root.join(".locks");
        if self.is_symlink(&dir).await {
            return None;
        }
        let _ = self.sys.fs_create_dir_all_async(&dir).await;
        self.sys
            .try_acquire_exclusive(dir.join("accounting.lock"))
            .await
            .ok()
            .flatten()
    }

    fn accounting_pending_path(&self) -> PathBuf {
        self.root.join(".meta").join("accounting.pending")
    }

    async fn recover_accounting(&self) -> bool {
        let path = self.accounting_pending_path();
        if self.is_symlink(&self.root.join(".meta")).await
            || self.is_symlink(&path).await
        {
            return false;
        }
        let bytes = match read_bounded(&self.sys, &path, 4096).await {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return true;
            }
            Err(_) => return false,
        };
        let Ok(pending) = serde_json::from_slice::<PendingAccounting>(&bytes)
        else {
            let _ = self.sys.fs_remove_file_async(&path).await;
            return true;
        };
        if !is_hash(&pending.name) {
            let _ = self.sys.fs_remove_file_async(&path).await;
            return true;
        }
        let measurement_ok = match pending.size {
            Some(size) => self.store_scope_size(&pending.name, size).await,
            None => self.remove_scope_size(&pending.name).await,
        };
        let Ok((total, _)) = self.reconcile_accounting().await else {
            return false;
        };
        let count = self.count_scope_index().await.unwrap_or(0);
        let state_path = self.root.join(".prune-state.json");
        let mut state = self.accounting_state().await;
        state.total_bytes = total;
        state.scope_count = count;
        let state_ok = match serde_json::to_vec(&state) {
            Ok(bytes) => {
                write_atomic(&self.sys, &state_path, &bytes).await.is_ok()
            }
            Err(_) => false,
        };
        if measurement_ok && state_ok {
            let _ = self.sys.fs_remove_file_async(&path).await;
            true
        } else {
            false
        }
    }

    async fn clear_pending_accounting(&self) -> bool {
        let path = self.accounting_pending_path();
        if self.is_symlink(&self.root.join(".meta")).await
            || self.is_symlink(&path).await
        {
            return false;
        }
        self.sys.fs_remove_file_async(&path).await.is_ok()
    }

    async fn accounting_state(&self) -> PruneState {
        self.accounting_state_with_flag().await.0
    }

    async fn accounting_state_with_flag(&self) -> (PruneState, bool) {
        let state_path = self.root.join(".prune-state.json");
        let reconciled = || async {
            let total = self
                .reconcile_accounting()
                .await
                .map(|(total, _)| total)
                .unwrap_or(0);
            let scopes = self.count_scope_index().await.unwrap_or(0);
            PruneState {
                total_bytes: total,
                scope_count: scopes,
                index_generation: fresh_index_generation(),
                ..PruneState::default()
            }
        };
        match read_bounded(&self.sys, &state_path, 1 << 20).await {
            Ok(bytes) => match serde_json::from_slice::<PruneState>(&bytes) {
                Ok(state)
                    if !(state.total_bytes == 0 && state.scope_count == 0)
                        || self
                            .sys
                            .fs_metadata_async(self.root.join(".sizes"))
                            .await
                            .is_err() =>
                {
                    (state, false)
                }
                _ => (reconciled().await, true),
            },
            Err(_) => (reconciled().await, true),
        }
    }

    async fn apply_scope_size(&self, name: &str, size: u64) -> u64 {
        let Some(_guard) = self.accounting_guard().await else {
            return 0;
        };
        if !self.recover_accounting().await {
            return self.accounting_state().await.total_bytes;
        }
        if self.is_symlink(&self.root.join(".meta")).await
            || self.is_symlink(&self.accounting_pending_path()).await
        {
            return 0;
        }
        let pending = PendingAccounting {
            name: name.to_owned(),
            size: Some(size),
        };
        let Ok(pending_bytes) = serde_json::to_vec(&pending) else {
            return self.accounting_state().await.total_bytes;
        };
        if write_atomic(
            &self.sys,
            &self.accounting_pending_path(),
            &pending_bytes,
        )
        .await
        .is_err()
        {
            return self.accounting_state().await.total_bytes;
        }
        let state_path = self.root.join(".prune-state.json");
        let (mut state, reconciled) = self.accounting_state_with_flag().await;
        let previous = self.load_scope_size(name).await;
        let size_ok = self.store_scope_size(name, size).await;
        let mut reconciled_ok = true;
        if reconciled {
            match self.reconcile_accounting().await {
                Ok((total, _)) => state.total_bytes = total,
                Err(()) => reconciled_ok = false,
            }
        } else {
            state.total_bytes = state
                .total_bytes
                .saturating_sub(previous)
                .saturating_add(size);
        }
        let state_ok = match serde_json::to_vec(&state) {
            Ok(bytes) => {
                write_atomic(&self.sys, &state_path, &bytes).await.is_ok()
            }
            Err(_) => false,
        };
        if size_ok && state_ok && reconciled_ok {
            let _ = self.clear_pending_accounting().await;
        }
        state.total_bytes
    }

    async fn forget_scope_size(&self, name: &str) -> u64 {
        let Some(_guard) = self.accounting_guard().await else {
            return 0;
        };
        if !self.recover_accounting().await {
            return self.accounting_state().await.total_bytes;
        }
        if self.is_symlink(&self.root.join(".meta")).await
            || self.is_symlink(&self.accounting_pending_path()).await
        {
            return 0;
        }
        let pending = PendingAccounting {
            name: name.to_owned(),
            size: None,
        };
        let Ok(pending_bytes) = serde_json::to_vec(&pending) else {
            return self.accounting_state().await.total_bytes;
        };
        if write_atomic(
            &self.sys,
            &self.accounting_pending_path(),
            &pending_bytes,
        )
        .await
        .is_err()
        {
            return self.accounting_state().await.total_bytes;
        }
        let state_path = self.root.join(".prune-state.json");
        let (mut state, reconciled) = self.accounting_state_with_flag().await;
        let previous = self.load_scope_size(name).await;
        let size_ok = self.remove_scope_size(name).await;
        let mut reconciled_ok = true;
        if reconciled {
            match self.reconcile_accounting().await {
                Ok((total, _)) => state.total_bytes = total,
                Err(()) => reconciled_ok = false,
            }
        } else {
            state.total_bytes = state.total_bytes.saturating_sub(previous);
        }
        let state_ok = match serde_json::to_vec(&state) {
            Ok(bytes) => {
                write_atomic(&self.sys, &state_path, &bytes).await.is_ok()
            }
            Err(_) => false,
        };
        if size_ok && state_ok && reconciled_ok {
            let _ = self.clear_pending_accounting().await;
        }
        state.total_bytes
    }

    async fn save_sweep_state(
        &self,
        cursor: Option<&str>,
        scope_count: usize,
        scan_offset: u64,
        index_generation: Option<u64>,
    ) -> u64 {
        let Some(_guard) = self.accounting_guard().await else {
            return 0;
        };
        self.recover_accounting().await;
        let state_path = self.root.join(".prune-state.json");
        let mut state = self.accounting_state().await;
        state.cursor = cursor.map(str::to_owned);
        state.scope_count =
            self.scope_count_bounded().await.unwrap_or(scope_count);
        let committed = if index_generation == Some(state.index_generation) {
            scan_offset
        } else {
            0
        };
        state.scan_offset = committed as usize;
        if let Ok(bytes) = serde_json::to_vec(&state) {
            let _ = write_atomic(&self.sys, &state_path, &bytes).await;
        }
        let _ = write_atomic(
            &self.sys,
            &self.root.join(".prune-cursor"),
            committed.to_string().as_bytes(),
        )
        .await;
        committed
    }

    fn scope_size_path(&self, name: &str) -> PathBuf {
        self.root.join(".sizes").join(name)
    }

    async fn load_scope_size(&self, name: &str) -> u64 {
        let path = self.scope_size_path(name);
        if self.is_symlink(&self.root.join(".sizes")).await
            || self.is_symlink(&path).await
        {
            return 0;
        }
        read_bounded(&self.sys, &path, 64)
            .await
            .ok()
            .and_then(|bytes| String::from_utf8(bytes.to_vec()).ok())
            .and_then(|value| value.trim().parse().ok())
            .unwrap_or(0)
    }

    async fn store_scope_size(&self, name: &str, size: u64) -> bool {
        let path = self.scope_size_path(name);
        if self.is_symlink(&self.root.join(".sizes")).await
            || self.is_symlink(&path).await
        {
            return false;
        }
        if let Some(parent) = path.parent() {
            let _ = self.sys.fs_create_dir_all_async(parent).await;
        }
        write_atomic(&self.sys, &path, size.to_string().as_bytes())
            .await
            .is_ok()
    }

    async fn remove_scope_size(&self, name: &str) -> bool {
        let path = self.scope_size_path(name);
        if self.is_symlink(&self.root.join(".sizes")).await
            || self.is_symlink(&path).await
        {
            return false;
        }
        match self.sys.fs_remove_file_async(path).await {
            Ok(()) => true,
            Err(error) if error.kind() == io::ErrorKind::NotFound => true,
            Err(_) => false,
        }
    }

    async fn persist_scope_size(&self, scope: &CacheScope) {
        let size = scope_size(&self.sys, &self.scope_dir(scope)).await;
        let _ = self.apply_scope_size(scope.as_str(), size).await;
    }

    async fn reclaim_staging(&self, scope: &CacheScope, mut budget: usize) {
        let sys = self.sys.clone();
        let records = self.scope_dir(scope).join("records");
        let Ok(buckets) = sys.fs_read_dir_async(&records).await else {
            return;
        };
        for bucket in buckets {
            if budget == 0 {
                break;
            }
            let symlink = sys
                .fs_symlink_metadata_async(&bucket)
                .await
                .map(|meta| meta.file_type().is_symlink())
                .unwrap_or(false);
            if symlink {
                budget = budget.saturating_sub(1);
                continue;
            }
            let processed = reclaim_stale_staging_dirs(
                &sys,
                &bucket,
                Duration::from_secs(60 * 60),
                budget,
            )
            .await;
            budget = budget.saturating_sub(processed.max(1));
        }
    }

    async fn remove_record_refs(
        &self,
        scope: &CacheScope,
        id: &str,
        budget: &mut usize,
        cursor: &mut Option<String>,
    ) -> (bool, Option<String>) {
        if !is_hash(id) {
            return (true, None);
        }
        let sys = self.sys.clone();
        let refs_root = self.scope_dir(scope).join("refs");
        let refs = refs_root.join(id);
        if self.is_symlink(&refs_root).await || self.is_symlink(&refs).await {
            return (true, None);
        }
        let deps = self.scope_dir(scope).join("deps");
        let deps_symlink = sys
            .fs_symlink_metadata_async(&deps)
            .await
            .map(|meta| meta.file_type().is_symlink())
            .unwrap_or(false);
        if deps_symlink {
            let _ = sys.fs_remove_dir_all_async(&refs).await;
            return (true, None);
        }

        if *budget == 0 {
            // No enumeration when there is no work left; resume later.
            return (false, cursor.clone());
        }

        let mut buckets: Vec<String>;
        let mut truncated = false;
        if let Ok(bytes) =
            read_bounded(&self.sys, &refs.join("deps.json"), 1 << 20).await
            && let Ok(hashes) = serde_json::from_slice::<Vec<String>>(&bytes)
        {
            let mut hashes: Vec<String> =
                hashes.into_iter().filter(|hash| is_hash(hash)).collect();
            hashes.sort();
            hashes.dedup();
            let start = cursor
                .as_ref()
                .map(|cursor| {
                    hashes.partition_point(|name| {
                        name.as_str() <= cursor.as_str()
                    })
                })
                .unwrap_or(0);
            buckets = hashes[start..].to_vec();
            if buckets.len() > *budget {
                buckets.truncate(*budget);
                truncated = true;
            }
        } else {
            // Legacy record: enumerate the deps directory once, keeping the
            // lexicographically first buckets so the persisted cursor
            // advances.
            let index_path = refs.join("cleanup.index");
            let indexed = read_bounded(&self.sys, &index_path, 16 << 20)
                .await
                .ok()
                .and_then(|bytes| {
                    serde_json::from_slice::<Vec<String>>(&bytes).ok()
                });
            let mut hashes = match indexed {
                Some(hashes) => {
                    hashes.into_iter().filter(|hash| is_hash(hash)).collect()
                }
                None => {
                    // One-time legacy index build: enumerate the directory
                    // once, then every later pass resumes from the cursor.
                    let Ok(entries) = sys.fs_read_dir_async(&deps).await else {
                        let _ = sys.fs_remove_dir_all_async(&refs).await;
                        return (true, None);
                    };
                    let mut hashes = Vec::new();
                    for entry in entries {
                        let name = entry
                            .file_name()
                            .map(|name| name.to_string_lossy().into_owned())
                            .unwrap_or_default();
                        if is_hash(&name) {
                            hashes.push(name);
                        }
                    }
                    hashes.sort();
                    hashes.dedup();
                    if let Ok(bytes) = serde_json::to_vec(&hashes) {
                        let _ = write_atomic(&sys, &index_path, &bytes).await;
                    }
                    hashes
                }
            };
            hashes.sort();
            hashes.dedup();
            let start = cursor
                .as_ref()
                .map(|cursor| {
                    hashes.partition_point(|name| {
                        name.as_str() <= cursor.as_str()
                    })
                })
                .unwrap_or(0);
            buckets = hashes[start..].to_vec();
            if buckets.len() > *budget {
                buckets.truncate(*budget);
                truncated = true;
            }
        }

        let mut processed = 0usize;
        while processed < buckets.len() {
            if *budget == 0 {
                truncated = true;
                break;
            }
            let hash = buckets[processed].clone();
            *budget = budget.saturating_sub(1);
            *cursor = Some(hash.clone());
            processed += 1;
            let bucket = deps.join(&hash);
            let symlink = sys
                .fs_symlink_metadata_async(&bucket)
                .await
                .map(|meta| meta.file_type().is_symlink())
                .unwrap_or(false);
            if !symlink {
                let _ = sys.fs_remove_file_async(bucket.join(id)).await;
            }
        }
        let complete = !truncated && processed >= buckets.len();
        if complete {
            let _ = sys.fs_remove_dir_all_async(&refs).await;
            (true, None)
        } else {
            (false, cursor.clone())
        }
    }

    async fn add_pending_cleanup(
        &self,
        scope: &CacheScope,
        id: &str,
        cursor: Option<String>,
    ) {
        if !is_hash(id) {
            return;
        }
        let path = self.scope_dir(scope).join(".cleanup");
        let mut pending: BTreeMap<String, Option<String>> =
            match read_bounded(&self.sys, &path, 1 << 20).await {
                Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_default(),
                Err(_) => BTreeMap::new(),
            };
        pending.insert(id.to_owned(), cursor);
        if let Ok(bytes) = serde_json::to_vec(&pending) {
            let _ = write_atomic(&self.sys, &path, &bytes).await;
        }
    }

    async fn resume_pending_cleanup(
        &self,
        scope: &CacheScope,
        budget: &mut usize,
    ) {
        let path = self.scope_dir(scope).join(".cleanup");
        let Ok(bytes) = read_bounded(&self.sys, &path, 1 << 20).await else {
            return;
        };
        let Ok(mut pending) =
            serde_json::from_slice::<BTreeMap<String, Option<String>>>(&bytes)
        else {
            return;
        };
        pending.retain(|id, _| is_hash(id));
        let before = serde_json::to_vec(&pending).unwrap_or_default();
        let ids: Vec<String> = pending.keys().cloned().collect();
        for id in ids {
            if *budget == 0 {
                break;
            }
            let mut cursor = pending.get(&id).cloned().flatten();
            let (complete, next) = self
                .remove_record_refs(scope, &id, budget, &mut cursor)
                .await;
            if complete {
                pending.remove(&id);
            } else {
                pending.insert(id, next);
            }
        }
        let after = serde_json::to_vec(&pending).unwrap_or_default();
        if after != before {
            let _ = write_atomic(&self.sys, &path, &after).await;
        }
    }

    async fn rebuild_indexes(&self, scope: &CacheScope) {
        let sys = self.sys.clone();
        let lookup = self.scope_dir(scope).join("lookup");
        let symlink = sys
            .fs_symlink_metadata_async(&lookup)
            .await
            .map(|meta| meta.file_type().is_symlink())
            .unwrap_or(false);
        if symlink {
            return;
        }
        let Ok(buckets) = sys.fs_read_dir_async(&lookup).await else {
            return;
        };
        let mut budget = self.config.max_prune_entries;
        for bucket in buckets {
            if budget == 0 {
                break;
            }
            let bucket_symlink = sys
                .fs_symlink_metadata_async(&bucket)
                .await
                .map(|meta| meta.file_type().is_symlink())
                .unwrap_or(false);
            if bucket_symlink {
                continue;
            }
            budget = budget.saturating_sub(1);
            let Ok(entries) = sys.fs_read_dir_async(&bucket).await else {
                continue;
            };
            let empty_before = entries.is_empty();
            for entry in entries.into_iter().take(budget) {
                budget = budget.saturating_sub(1);
                let symlink = sys
                    .fs_symlink_metadata_async(&entry)
                    .await
                    .map(|meta| meta.file_type().is_symlink())
                    .unwrap_or(false);
                if symlink {
                    continue;
                }
                let Some(lookup_hash) =
                    entry.file_name().and_then(|n| n.to_str())
                else {
                    continue;
                };
                if !is_hash(lookup_hash) {
                    let _ = sys.fs_remove_dir_all_async(&entry).await;
                    continue;
                }
                let lock_dir = self.scope_dir(scope).join(".locks");
                if self.is_symlink(&lock_dir).await {
                    continue;
                }
                let _ = sys.fs_create_dir_all_async(&lock_dir).await;
                let Ok(_guard) = self
                    .sys
                    .acquire_exclusive(
                        lock_dir.join(format!("index-{lookup_hash}.lock")),
                    )
                    .await
                else {
                    continue;
                };
                let path = entry.join("index.json");
                let index = match read_bounded(
                    &self.sys,
                    &path,
                    self.config.max_index_bytes,
                )
                .await
                {
                    Ok(bytes) => {
                        serde_json::from_slice::<IndexRecord>(&bytes).ok()
                    }
                    Err(_) => None,
                };
                let Some(mut index) = index else {
                    // Corrupt or oversize: drop it so publication can rebuild.
                    let _ = sys.fs_remove_dir_all_async(&entry).await;
                    continue;
                };
                let before = index.candidates.len();
                let mut kept = Vec::with_capacity(before);
                for candidate in index.candidates {
                    // The index is untrusted JSON: never build a path from a
                    // non-hash candidate.
                    if !is_hash(&candidate) {
                        continue;
                    }
                    if sys
                        .fs_metadata_async(
                            self.record_dir(scope, &candidate)
                                .join("record.json"),
                        )
                        .await
                        .is_ok()
                    {
                        kept.push(candidate);
                    }
                }
                index.candidates = kept;
                if index.candidates.is_empty() {
                    let _ = sys.fs_remove_dir_all_async(&entry).await;
                } else if index.candidates.len() != before
                    && let Ok(bytes) = serde_json::to_vec(&index)
                {
                    let _ = write_atomic(&sys, &path, &bytes).await;
                }
            }
            // Only remove a bucket that is actually empty; never recursively
            // delete one merely because the work budget ran out. The bucket
            // lock serializes removal against index creation.
            let Some(bucket_name) =
                bucket.file_name().and_then(|name| name.to_str())
            else {
                continue;
            };
            let lock_dir = self.scope_dir(scope).join(".locks");
            let _ = sys.fs_create_dir_all_async(&lock_dir).await;
            let Ok(_bucket_guard) = self
                .sys
                .acquire_exclusive(
                    lock_dir.join(format!("bucket-{bucket_name}.lock")),
                )
                .await
            else {
                continue;
            };
            if empty_before
                || sys
                    .fs_read_dir_async(&bucket)
                    .await
                    .map(|entries| entries.is_empty())
                    .unwrap_or(false)
            {
                // Empty-directory removal cannot delete an index that a
                // concurrent publisher created after our empty check.
                let _ = sys.fs_remove_dir_async(&bucket).await;
            }
        }
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct IndexRecord {
    #[serde(default)]
    candidates: Vec<String>,
}

#[cfg(test)]
thread_local! {
    static RECONCILE_FAULT_AFTER: std::cell::Cell<Option<usize>> =
        const { std::cell::Cell::new(None) };
    static RECONCILE_METADATA_FAULT_AFTER: std::cell::Cell<Option<usize>> =
        const { std::cell::Cell::new(None) };
    static REBUILD_FAULT: std::cell::Cell<bool> =
        const { std::cell::Cell::new(false) };
}

#[derive(Debug, Serialize, Deserialize)]
struct PendingAccounting {
    name: String,
    #[serde(default)]
    size: Option<u64>,
}

/// Persisted progress for the bounded global sweep. `cursor` rotates the scan
/// window so every scope is eventually sized and considered; `sizes` keeps the
/// last measured size of each scope so the global byte cap spans windows.
#[derive(Debug, Default, Serialize, Deserialize)]
struct PruneState {
    #[serde(default)]
    cursor: Option<String>,
    #[serde(default)]
    total_bytes: u64,
    #[serde(default)]
    scan_offset: usize,
    #[serde(default)]
    scope_count: usize,
    #[serde(default)]
    index_generation: u64,
}

fn bucket(hash: &str) -> &str {
    hash.get(..2).unwrap_or("00")
}

fn is_hash(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// Names produced by [`write_atomic`] while a marker is being committed. A
/// concurrent merge must leave them alone instead of treating them as junk.
fn is_write_atomic_temp(name: &str) -> bool {
    name.contains(".tmp-")
}

/// Parses the committed scope index. The reader and the sweep counter share
/// this validation, so they cannot disagree about what a valid index is.
fn parse_scope_index(bytes: &[u8]) -> Option<Vec<String>> {
    let text = std::str::from_utf8(bytes).ok()?;
    // Use explicit `\n` splitting instead of `str::lines()`: `lines()` accepts
    // CRLF and silently strips the `\r`, while `next_scope_window` does not.
    // Both readers must agree on the exact line bytes.
    let text = text.strip_suffix('\n').unwrap_or(text);
    let mut lines = text.split('\n');
    let header = lines.next()?.strip_prefix('#')?.parse::<usize>().ok()?;
    let mut names = Vec::new();
    for line in lines {
        if !is_hash(line) {
            return None;
        }
        names.push(line.to_owned());
    }
    (names.len() == header).then_some(names)
}

/// A generation value for a replaced index. It must not be a small counter:
/// a reconstruction resets the persisted counter, and a sweep that captured
/// an old small value must not match a later replacement.
fn fresh_index_generation() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let sequence = COUNTER.fetch_add(1, Ordering::Relaxed) as u128;
    let nanos = now_nanos();
    let mixed = nanos.wrapping_mul(0x9E37_79B9_7F4A_7C15)
        ^ (sequence << 32)
        ^ (std::process::id() as u128);
    // Keep the high bit set so the value can never look like a reconstructed
    // 0 (or the old 0 -> 1 counter) even if the other bits collide.
    ((mixed ^ (mixed >> 64)) as u64) | (1 << 63)
}

fn digest_hex(bytes: &[u8]) -> String {
    blake3::hash(bytes).to_hex().to_string()
}

fn record_id(header: &[u8], body: &[u8]) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"omni.inference-record\0\x01");
    hasher.update(header);
    hasher.update(body);
    hasher.finalize().to_hex().to_string()
}

fn now_nanos() -> u128 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0)
}

async fn scope_size<S: InferenceSys>(sys: &S, scope: &Path) -> u64 {
    scope_size_with_budget(sys, scope, 50_000).await
}

/// Each subtree gets its own bounded walk, so a large deps/refs tree cannot
/// consume the budget before records are counted. `budget` is per subtree and
/// exists so tests can prove that isolation without 50k files.
async fn scope_size_with_budget<S: InferenceSys>(
    sys: &S,
    scope: &Path,
    budget: usize,
) -> u64 {
    let mut total = 0u64;
    for name in ["records", "lookup", "refs", "deps"] {
        let path = scope.join(name);
        let symlink = sys
            .fs_symlink_metadata_async(&path)
            .await
            .map(|meta| meta.file_type().is_symlink())
            .unwrap_or(false);
        if symlink {
            continue;
        }
        let mut budget = budget;
        total = total
            .saturating_add(dir_size_inner(sys, &path, 0, &mut budget).await);
    }
    total
}

async fn dir_size<S: InferenceSys>(sys: &S, path: &Path) -> u64 {
    // Accounting must see record bodies/indexes several levels down, but it
    // must never become an unbounded walk of an attacker-controlled tree.
    let mut budget = 50_000usize;
    dir_size_inner(sys, path, 0, &mut budget).await
}

async fn dir_size_inner<S: InferenceSys>(
    sys: &S,
    path: &Path,
    depth: u8,
    budget: &mut usize,
) -> u64 {
    if depth > 8 || *budget == 0 {
        return 0;
    }
    let Ok(mut entries) = sys.fs_read_dir_async(path).await else {
        return 0;
    };
    let mut total = 0u64;
    for entry in entries.drain(..) {
        if *budget == 0 {
            break;
        }
        *budget -= 1;
        let (is_dir, len) = match sys.fs_symlink_metadata_async(&entry).await {
            Ok(meta) => (meta.file_type().is_dir(), meta.len()),
            Err(_) => (false, 0),
        };
        if is_dir {
            total = total.saturating_add(
                Box::pin(dir_size_inner(sys, &entry, depth + 1, budget)).await,
            );
        } else {
            total = total.saturating_add(len);
        }
    }
    total
}

async fn last_used<S: InferenceSys>(sys: &S, path: &Path) -> SystemTime {
    for candidate in [path.join(".last-used"), path.to_path_buf()] {
        if let Ok(meta) = sys.fs_metadata_async(&candidate).await
            && let Ok(modified) = meta.modified()
        {
            return modified;
        }
    }
    SystemTime::UNIX_EPOCH
}

/// A small in-memory implementation for host tests and fakes.
#[derive(Debug, Default)]
pub struct MemoryInferenceCache {
    entries: std::sync::Mutex<BTreeMap<(String, String), Vec<CacheCandidate>>>,
    published: std::sync::Mutex<BTreeSet<String>>,
}

#[async_trait]
impl InferenceCache for MemoryInferenceCache {
    async fn lookup(
        &self,
        request: LookupRequest<'_>,
    ) -> Result<Vec<CacheCandidate>, CacheIoError> {
        let candidates: Vec<_> = self
            .entries
            .lock()
            .expect("memory cache poisoned")
            .get(&(
                request.scope.as_str().to_owned(),
                request.lookup_hash.to_owned(),
            ))
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .filter(|candidate| {
                candidate.header.format == request.format
                    && candidate.header.host_impl == request.host_impl
                    && candidate.header.lookup_hash == request.lookup_hash
                    && candidate.header.body_len <= request.max_body_bytes
            })
            .scan(0u64, |total, candidate| {
                *total = total.saturating_add(candidate.body.len() as u64);
                (*total <= request.max_total_bytes).then_some(candidate)
            })
            .take(request.max_candidates)
            .collect();
        let attempted: u64 =
            candidates.iter().map(|c| c.body.len() as u64).sum();
        request
            .attempted_bytes
            .fetch_add(attempted, std::sync::atomic::Ordering::Relaxed);
        Ok(candidates)
    }

    async fn publish(
        &self,
        request: PublishRequest<'_>,
    ) -> Result<(), CacheIoError> {
        if request.header.body_len != request.body.len() as u64
            || request.header.body_hash != digest_hex(request.body)
            || request.header.lookup_hash != request.lookup_hash
        {
            return Err(CacheIoError::InvalidRequest(
                "header does not match the body/request".into(),
            ));
        }
        self.entries
            .lock()
            .expect("memory cache poisoned")
            .entry((
                request.scope.as_str().to_owned(),
                request.lookup_hash.to_owned(),
            ))
            .or_default()
            .insert(
                0,
                CacheCandidate {
                    header: request.header.clone(),
                    body: request.body.to_vec(),
                },
            );
        self.published
            .lock()
            .expect("memory cache poisoned")
            .insert(request.lookup_hash.to_owned());
        Ok(())
    }

    async fn prune(
        &self,
        scope: Option<&CacheScope>,
    ) -> Result<PruneReport, CacheIoError> {
        let mut entries = self.entries.lock().expect("memory cache poisoned");
        let removed = match scope {
            Some(scope) => {
                let before = entries.len();
                entries.retain(|(entry_scope, _), _| {
                    entry_scope != scope.as_str()
                });
                before - entries.len()
            }
            None => {
                let removed = entries.values().map(Vec::len).sum();
                entries.clear();
                removed
            }
        };
        Ok(PruneReport {
            records_removed: removed,
            scopes_removed: 0,
            bytes_removed: 0,
        })
    }

    async fn touch(&self, _scope: &CacheScope) -> Result<(), CacheIoError> {
        Ok(())
    }
}

impl MemoryInferenceCache {
    pub fn published_keys(&self) -> Vec<String> {
        self.published
            .lock()
            .expect("memory cache poisoned")
            .iter()
            .cloned()
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(
        format: u32,
        host: &str,
        lookup: &str,
        body: &[u8],
    ) -> CacheHeader {
        CacheHeader {
            format,
            host_impl: host.to_owned(),
            hook: "infer-projects".into(),
            lookup_hash: lookup.to_owned(),
            identity_hash: lookup.to_owned(),
            body_len: body.len() as u64,
            body_hash: digest_hex(body),
        }
    }

    fn scope(root: &Path) -> CacheScope {
        CacheScope::from_canonical_root(root)
    }

    fn h(c: char) -> String {
        c.to_string().repeat(64)
    }

    fn lookup<'a>(scope: &'a CacheScope, hash: &'a str) -> LookupRequest<'a> {
        LookupRequest {
            scope,
            format: 1,
            host_impl: "host-1",
            lookup_hash: hash,
            max_candidates: 4,
            max_body_bytes: 1 << 20,
            max_total_bytes: 4 << 20,
            attempted_bytes: std::sync::Arc::new(
                std::sync::atomic::AtomicU64::new(0),
            ),
        }
    }

    #[tokio::test]
    async fn publish_and_lookup_round_trip() {
        let tmp = tempfile::tempdir().unwrap();
        let store = DiskInferenceCache::new(tmp.path());
        let scope = scope(tmp.path());
        let body = br#"{"ok":true}"#;
        let header = header(1, "host-1", &"1".repeat(64), body);
        store
            .publish(PublishRequest {
                scope: &scope,
                lookup_hash: &"1".repeat(64),
                header: &header,
                body,
                evidence_paths: &["package.json".into()],
            })
            .await
            .unwrap();

        let found =
            store.lookup(lookup(&scope, &"1".repeat(64))).await.unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].body, body);
        assert_eq!(found[0].header, header);
        assert!(
            store
                .lookup(lookup(&scope, &h('3')))
                .await
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn corrupt_or_wrong_host_record_is_skipped() {
        let tmp = tempfile::tempdir().unwrap();
        let store = DiskInferenceCache::new(tmp.path());
        let scope = scope(tmp.path());
        let body = b"body";
        let header = header(1, "host-1", &"2".repeat(64), body);
        store
            .publish(PublishRequest {
                scope: &scope,
                lookup_hash: &"2".repeat(64),
                header: &header,
                body,
                evidence_paths: &[],
            })
            .await
            .unwrap();

        let hash = "2".repeat(64);
        let mut request = lookup(&scope, &hash);
        request.host_impl = "host-2";
        assert!(store.lookup(request).await.unwrap().is_empty());

        // Corrupt the body: the header hash no longer matches.
        let record_dir = store.record_dir(
            &scope,
            &record_id(&serde_json::to_vec(&header).unwrap(), body),
        );
        tokio::fs::write(record_dir.join("record.json"), b"tampered")
            .await
            .unwrap();
        assert!(
            store
                .lookup(lookup(&scope, &"2".repeat(64)))
                .await
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn oversized_body_is_rejected() {
        let tmp = tempfile::tempdir().unwrap();
        let store = DiskInferenceCache::with_config(
            tmp.path(),
            InferenceCacheConfig {
                max_record_bytes: 4,
                ..InferenceCacheConfig::default()
            },
        );
        let scope = scope(tmp.path());
        let body = b"too large";
        let header = header(1, "host-1", &"2".repeat(64), body);
        let error = store
            .publish(PublishRequest {
                scope: &scope,
                lookup_hash: &"2".repeat(64),
                header: &header,
                body,
                evidence_paths: &[],
            })
            .await
            .expect_err("over the cap");
        assert!(matches!(error, CacheIoError::InvalidRequest(_)));
    }

    #[tokio::test]
    async fn scopes_do_not_share_records() {
        let tmp = tempfile::tempdir().unwrap();
        let store = DiskInferenceCache::new(tmp.path());
        let a = CacheScope::from_canonical_root(Path::new("/a"));
        let b = CacheScope::from_canonical_root(Path::new("/b"));
        let body = b"a";
        let header = header(1, "host-1", &"2".repeat(64), body);
        store
            .publish(PublishRequest {
                scope: &a,
                lookup_hash: &"2".repeat(64),
                header: &header,
                body,
                evidence_paths: &[],
            })
            .await
            .unwrap();
        assert!(
            store
                .lookup(lookup(&b, &"2".repeat(64)))
                .await
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            store
                .lookup(lookup(&a, &"2".repeat(64)))
                .await
                .unwrap()
                .len(),
            1
        );
    }

    #[tokio::test]
    async fn prune_keeps_the_scope_bounded_and_indexes_safe() {
        let tmp = tempfile::tempdir().unwrap();
        let store = DiskInferenceCache::with_config(
            tmp.path(),
            InferenceCacheConfig {
                max_records: 1,
                max_record_age: Duration::from_secs(365 * 24 * 60 * 60),
                ..InferenceCacheConfig::default()
            },
        );
        let scope = scope(tmp.path());
        for (hash, body) in
            [(&h('4'), b"one".as_slice()), (&h('5'), b"two".as_slice())]
        {
            let header = header(1, "host-1", hash, body);
            store
                .publish(PublishRequest {
                    scope: &scope,
                    lookup_hash: hash,
                    header: &header,
                    body,
                    evidence_paths: &[],
                })
                .await
                .unwrap();
        }
        let report = store.prune(Some(&scope)).await.unwrap();
        assert!(report.records_removed >= 1);
        let mut found = store.lookup(lookup(&scope, &h('4'))).await.unwrap();
        found.extend(store.lookup(lookup(&scope, &h('5'))).await.unwrap());
        assert_eq!(found.len(), 1);
    }

    #[tokio::test]
    async fn memory_store_round_trips_and_tracks_publication() {
        let store = MemoryInferenceCache::default();
        let scope = CacheScope::from_canonical_root(Path::new("/w"));
        let body = b"body";
        let header = header(1, "host-1", &"2".repeat(64), body);
        store
            .publish(PublishRequest {
                scope: &scope,
                lookup_hash: &"2".repeat(64),
                header: &header,
                body,
                evidence_paths: &[],
            })
            .await
            .unwrap();
        assert_eq!(
            store
                .lookup(lookup(&scope, &"2".repeat(64)))
                .await
                .unwrap()
                .len(),
            1
        );
        assert_eq!(store.published_keys(), vec!["2".repeat(64)]);
    }

    fn publish_req<'a>(
        scope: &'a CacheScope,
        lookup_hash: &'a str,
        header: &'a CacheHeader,
        body: &'a [u8],
    ) -> PublishRequest<'a> {
        PublishRequest {
            scope,
            lookup_hash,
            header,
            body,
            evidence_paths: &[],
        }
    }

    #[tokio::test]
    async fn publish_batch_and_lookup_batch_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let store = DiskInferenceCache::new(dir.path());
        let scope = CacheScope::from_canonical_root(Path::new("/pack-ws"));
        let (h1, h2, h3) = ("1".repeat(64), "2".repeat(64), "3".repeat(64));
        let (b1, b2, b3) = (
            br#"{"root":"a"}"#.as_slice(),
            br#"{"root":"b"}"#,
            br#"{"root":"c"}"#,
        );
        let hd1 = header(1, "host-1", &h1, b1);
        let hd2 = header(1, "host-1", &h2, b2);
        let hd3 = header(1, "host-1", &h3, b3);

        store
            .publish_batch(
                &scope,
                &[
                    publish_req(&scope, &h1, &hd1, b1),
                    publish_req(&scope, &h2, &hd2, b2),
                ],
                None,
            )
            .await
            .unwrap();

        // Incremental batch merges with existing pack entries.
        store
            .publish_batch(&scope, &[publish_req(&scope, &h3, &hd3, b3)], None)
            .await
            .unwrap();

        let found = store
            .lookup_batch(BatchLookupRequest {
                scope: &scope,
                format: 1,
                host_impl: "host-1",
                lookup_hashes: &[h1.clone(), h2.clone(), h3.clone()],
                max_candidates: 4,
                max_body_bytes: 1 << 20,
                max_total_bytes: 4 << 20,
                max_batch_bytes: 4 << 20,
            })
            .await;
        assert_eq!(found.len(), 3);
        assert_eq!(found[0].as_ref().unwrap()[0].body, b1);
        assert_eq!(found[1].as_ref().unwrap()[0].body, b2);
        assert_eq!(found[2].as_ref().unwrap()[0].body, b3);

        // Single lookup also reads from the pack.
        let single = store.lookup(lookup(&scope, &h2)).await.unwrap();
        assert_eq!(single.len(), 1);
        assert_eq!(single[0].body, b2);
    }

    #[tokio::test]
    async fn corrupt_pack_is_ignored_and_falls_back_to_per_record_files() {
        let dir = tempfile::tempdir().unwrap();
        let store = DiskInferenceCache::new(dir.path());
        let scope = CacheScope::from_canonical_root(Path::new("/pack-corrupt"));
        let (h1, h2) = ("a".repeat(64), "b".repeat(64));
        let (b1, b2) =
            (br#"{"per_record":true}"#.as_slice(), br#"{"packed":true}"#);
        let hd1 = header(1, "host-1", &h1, b1);
        let hd2 = header(1, "host-1", &h2, b2);

        store
            .publish(publish_req(&scope, &h1, &hd1, b1))
            .await
            .unwrap();
        store
            .publish_batch(&scope, &[publish_req(&scope, &h2, &hd2, b2)], None)
            .await
            .unwrap();

        // Corrupt pack.bin: h2 (pack-only) becomes a miss, h1 still falls back
        // cleanly to its per-record files.
        std::fs::write(store.pack_path(&scope), b"OMNIPK02corrupt").unwrap();

        let found = store
            .lookup_batch(BatchLookupRequest {
                scope: &scope,
                format: 1,
                host_impl: "host-1",
                lookup_hashes: &[h1.clone(), h2.clone()],
                max_candidates: 4,
                max_body_bytes: 1 << 20,
                max_total_bytes: 4 << 20,
                max_batch_bytes: 4 << 20,
            })
            .await;
        assert_eq!(found[0].as_ref().unwrap().len(), 1);
        assert_eq!(found[0].as_ref().unwrap()[0].body, b1);
        assert!(found[1].as_ref().unwrap().is_empty());
    }

    #[tokio::test]
    async fn single_publish_invalidates_only_its_key_and_keeps_other_packed_entries()
     {
        let dir = tempfile::tempdir().unwrap();
        let store = DiskInferenceCache::new(dir.path());
        let scope = CacheScope::from_canonical_root(Path::new("/pack-inval"));
        let (h1, h2) = ("c".repeat(64), "e".repeat(64));
        let (old_body, new_body, other_body) = (
            br#"{"v":1}"#.as_slice(),
            br#"{"v":2}"#.as_slice(),
            br#"{"other":true}"#.as_slice(),
        );
        let hd_old = header(1, "host-1", &h1, old_body);
        let hd_new = header(1, "host-1", &h1, new_body);
        let hd_other = header(1, "host-1", &h2, other_body);

        store
            .publish_batch(
                &scope,
                &[
                    publish_req(&scope, &h1, &hd_old, old_body),
                    publish_req(&scope, &h2, &hd_other, other_body),
                ],
                None,
            )
            .await
            .unwrap();
        assert!(store.pack_path(&scope).exists());

        store
            .publish(publish_req(&scope, &h1, &hd_new, new_body))
            .await
            .unwrap();
        assert!(
            store.pack_path(&scope).exists(),
            "unrelated packed entry keeps pack.bin alive"
        );
        let found_h1 = store.lookup(lookup(&scope, &h1)).await.unwrap();
        assert_eq!(found_h1.len(), 1);
        assert_eq!(found_h1[0].body, new_body);
        let found_h2 = store.lookup(lookup(&scope, &h2)).await.unwrap();
        assert_eq!(found_h2.len(), 1);
        assert_eq!(found_h2[0].body, other_body);
    }

    #[tokio::test]
    async fn pack_evicts_oldest_by_age_not_hash_order() {
        let dir = tempfile::tempdir().unwrap();
        let store = DiskInferenceCache::with_config(
            dir.path(),
            InferenceCacheConfig {
                max_records: 1,
                ..InferenceCacheConfig::default()
            },
        );
        let scope = CacheScope::from_canonical_root(Path::new("/pack-age"));
        let old_high_hash = "f".repeat(64);
        let new_low_hash = "0".repeat(64);
        let (b_old, b_new) = (br#"{"old":1}"#.as_slice(), br#"{"new":2}"#);
        let hd_old = header(1, "host-1", &old_high_hash, b_old);
        let hd_new = header(1, "host-1", &new_low_hash, b_new);

        store
            .publish_batch(
                &scope,
                &[publish_req(&scope, &old_high_hash, &hd_old, b_old)],
                None,
            )
            .await
            .unwrap();
        store
            .publish_batch(
                &scope,
                &[publish_req(&scope, &new_low_hash, &hd_new, b_new)],
                None,
            )
            .await
            .unwrap();

        assert!(
            store
                .lookup(lookup(&scope, &old_high_hash))
                .await
                .unwrap()
                .is_empty(),
            "older record is evicted even with a higher hash"
        );
        let found = store.lookup(lookup(&scope, &new_low_hash)).await.unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].body, b_new);
    }

    #[tokio::test]
    async fn pack_evicts_older_entries_to_fit_max_scope_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let scope = CacheScope::from_canonical_root(Path::new("/pack-bytes"));
        let h1 = "1".repeat(64);
        let h2 = "2".repeat(64);
        let b1 = vec![b'a'; 1024];
        let b2 = vec![b'b'; 1024];
        let hd1 = header(1, "host-1", &h1, &b1);
        let hd2 = header(1, "host-1", &h2, &b2);

        // Cap allows one 1 KiB record + metadata, not two.
        let store = DiskInferenceCache::with_config(
            dir.path(),
            InferenceCacheConfig {
                max_scope_bytes: 2048,
                ..InferenceCacheConfig::default()
            },
        );
        store
            .publish_batch(&scope, &[publish_req(&scope, &h1, &hd1, &b1)], None)
            .await
            .unwrap();
        store
            .publish_batch(&scope, &[publish_req(&scope, &h2, &hd2, &b2)], None)
            .await
            .unwrap();

        assert!(
            store.lookup(lookup(&scope, &h1)).await.unwrap().is_empty(),
            "older entry evicted to stay under max_scope_bytes"
        );
        let found = store.lookup(lookup(&scope, &h2)).await.unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].body, b2);
    }

    #[tokio::test]
    async fn prune_removes_stale_pack() {
        let dir = tempfile::tempdir().unwrap();
        let store = DiskInferenceCache::with_config(
            dir.path(),
            InferenceCacheConfig {
                max_record_age: Duration::from_secs(60),
                ..InferenceCacheConfig::default()
            },
        );
        let scope = CacheScope::from_canonical_root(Path::new("/pack-prune"));
        let h1 = "d".repeat(64);
        let body = br#"{"v":1}"#;
        let hd = header(1, "host-1", &h1, body);
        store
            .publish_batch(&scope, &[publish_req(&scope, &h1, &hd, body)], None)
            .await
            .unwrap();
        let pack_path = store.pack_path(&scope);
        let old = SystemTime::now() - Duration::from_secs(3600);
        std::fs::File::options()
            .write(true)
            .open(&pack_path)
            .unwrap()
            .set_times(std::fs::FileTimes::new().set_modified(old))
            .unwrap();
        let report = store.prune(Some(&scope)).await.unwrap();
        assert!(report.records_removed >= 1);
        assert!(!pack_path.exists());
    }

    #[tokio::test]
    async fn fallback_lookup_session_respects_shared_chunk_byte_limit() {
        let dir = tempfile::tempdir().unwrap();
        let store = DiskInferenceCache::new(dir.path());
        let scope = CacheScope::from_canonical_root(Path::new("/fallback-cap"));
        let hashes: Vec<String> = (0..4).map(|i| format!("{i:064x}")).collect();
        let bodies: Vec<Vec<u8>> =
            (0..4).map(|i| vec![b'a' + i as u8; 1024]).collect();
        for (hash, body) in hashes.iter().zip(bodies.iter()) {
            let hd = header(1, "host-1", hash, body);
            store
                .publish(publish_req(&scope, hash, &hd, body))
                .await
                .unwrap();
        }
        assert!(
            !store.pack_path(&scope).exists(),
            "test exercises the per-record fallback path"
        );

        let mut session = store.begin_lookup_session(&scope).await;
        let mut collected = Vec::new();
        let mut chunks = 0usize;
        let mut offset = 0usize;
        while offset < hashes.len() {
            let chunk = session
                .lookup_chunk(BatchLookupRequest {
                    scope: &scope,
                    format: 1,
                    host_impl: "host-1",
                    lookup_hashes: &hashes[offset..],
                    max_candidates: 4,
                    max_body_bytes: 1 << 20,
                    max_total_bytes: 4 << 20,
                    // Allows at most one 1 KiB record per chunk (1500 < 2048).
                    max_batch_bytes: 1500,
                })
                .await;
            assert!(!chunk.is_empty(), "every chunk must make progress");
            let chunk_len = chunk.len();
            let mut chunk_bytes = 0u64;
            for item in chunk {
                let body = item.unwrap().pop().unwrap().body;
                chunk_bytes += body.len() as u64;
                collected.push(body);
            }
            assert!(
                chunk_bytes <= 1500,
                "chunk retained {chunk_bytes} bytes, exceeding 1500-byte cap"
            );
            chunks += 1;
            offset += chunk_len;
        }
        assert_eq!(
            chunks, 4,
            "each 1 KiB record requires its own bounded chunk"
        );
        assert_eq!(collected, bodies);
    }

    #[tokio::test]
    async fn mixed_pack_and_fallback_session_respects_byte_limit_and_preserves_deferred_pack_entries()
     {
        let dir = tempfile::tempdir().unwrap();
        let store = DiskInferenceCache::new(dir.path());
        let scope = CacheScope::from_canonical_root(Path::new("/mixed-cap"));
        let (h_fallback, h_packed) = ("1".repeat(64), "2".repeat(64));
        let (b_fallback, b_packed) = (vec![b'f'; 1024], vec![b'p'; 1024]);
        let hd_fallback = header(1, "host-1", &h_fallback, &b_fallback);
        let hd_packed = header(1, "host-1", &h_packed, &b_packed);

        // Batch-publish h_packed (pack-only), then single-publish h_fallback
        // (per-record file, keeping h_packed in pack.bin).
        store
            .publish_batch(
                &scope,
                &[publish_req(&scope, &h_packed, &hd_packed, &b_packed)],
                None,
            )
            .await
            .unwrap();
        store
            .publish(publish_req(
                &scope,
                &h_fallback,
                &hd_fallback,
                &b_fallback,
            ))
            .await
            .unwrap();

        let hashes = [h_fallback.clone(), h_packed.clone()];
        let mut session = store.begin_lookup_session(&scope).await;
        let mut collected = Vec::new();
        let mut chunks = 0usize;
        let mut offset = 0usize;
        while offset < hashes.len() {
            let chunk = session
                .lookup_chunk(BatchLookupRequest {
                    scope: &scope,
                    format: 1,
                    host_impl: "host-1",
                    lookup_hashes: &hashes[offset..],
                    max_candidates: 4,
                    max_body_bytes: 1 << 20,
                    max_total_bytes: 4 << 20,
                    // 1,500 B cap cannot hold both 1 KiB records in one chunk.
                    max_batch_bytes: 1500,
                })
                .await;
            assert!(!chunk.is_empty());
            let chunk_len = chunk.len();
            let mut chunk_bytes = 0u64;
            for item in chunk {
                let body = item.unwrap().pop().unwrap().body;
                chunk_bytes += body.len() as u64;
                collected.push(body);
            }
            assert!(
                chunk_bytes <= 1500,
                "mixed chunk retained {chunk_bytes} bytes, exceeding 1500-byte cap"
            );
            chunks += 1;
            offset += chunk_len;
        }
        assert_eq!(chunks, 2, "fallback and packed keys split into two chunks");
        assert_eq!(
            collected,
            vec![b_fallback.clone(), b_packed.clone()],
            "deferred packed key is preserved for the next chunk"
        );

        // Reverse order: packed key first, fallback key second.
        let hashes_rev = [h_packed.clone(), h_fallback.clone()];
        let mut session_rev = store.begin_lookup_session(&scope).await;
        let mut collected_rev = Vec::new();
        let mut chunks_rev = 0usize;
        let mut offset_rev = 0usize;
        while offset_rev < hashes_rev.len() {
            let chunk = session_rev
                .lookup_chunk(BatchLookupRequest {
                    scope: &scope,
                    format: 1,
                    host_impl: "host-1",
                    lookup_hashes: &hashes_rev[offset_rev..],
                    max_candidates: 4,
                    max_body_bytes: 1 << 20,
                    max_total_bytes: 4 << 20,
                    max_batch_bytes: 1500,
                })
                .await;
            assert!(!chunk.is_empty());
            let chunk_len = chunk.len();
            let mut chunk_bytes = 0u64;
            for item in chunk {
                let body = item.unwrap().pop().unwrap().body;
                chunk_bytes += body.len() as u64;
                collected_rev.push(body);
            }
            assert!(
                chunk_bytes <= 1500,
                "packed-first mixed chunk retained {chunk_bytes} bytes, exceeding 1500-byte cap"
            );
            chunks_rev += 1;
            offset_rev += chunk_len;
        }
        assert_eq!(chunks_rev, 2);
        assert_eq!(collected_rev, vec![b_packed, b_fallback]);
    }

    #[tokio::test]
    async fn default_lookup_session_enforces_returned_prefix_byte_limit() {
        let store = MemoryInferenceCache::default();
        let scope = CacheScope::from_canonical_root(Path::new("/mem-cap"));
        let (h1, h2) = ("1".repeat(64), "2".repeat(64));
        let (b1, b2) = (vec![b'x'; 1024], vec![b'y'; 1024]);
        let hd1 = header(1, "host-1", &h1, &b1);
        let hd2 = header(1, "host-1", &h2, &b2);
        store
            .publish(publish_req(&scope, &h1, &hd1, &b1))
            .await
            .unwrap();
        store
            .publish(publish_req(&scope, &h2, &hd2, &b2))
            .await
            .unwrap();

        let hashes = [h1, h2];
        let mut session = store.begin_lookup_session(&scope).await;
        let mut collected = Vec::new();
        let mut chunks = 0usize;
        let mut offset = 0usize;
        while offset < hashes.len() {
            let chunk = session
                .lookup_chunk(BatchLookupRequest {
                    scope: &scope,
                    format: 1,
                    host_impl: "host-1",
                    lookup_hashes: &hashes[offset..],
                    max_candidates: 4,
                    max_body_bytes: 1 << 20,
                    max_total_bytes: 4 << 20,
                    max_batch_bytes: 1500,
                })
                .await;
            assert!(!chunk.is_empty());
            let chunk_len = chunk.len();
            let mut chunk_bytes = 0u64;
            for item in chunk {
                let body = item.unwrap().pop().unwrap().body;
                chunk_bytes += body.len() as u64;
                collected.push(body);
            }
            assert!(
                chunk_bytes <= 1500,
                "default session chunk retained {chunk_bytes} bytes, exceeding 1500-byte cap"
            );
            chunks += 1;
            offset += chunk_len;
        }
        assert_eq!(chunks, 2);
        assert_eq!(collected, vec![b1, b2]);
    }
}

#[cfg(test)]
mod robustness_tests {
    use super::*;

    fn scope(root: &Path) -> CacheScope {
        CacheScope::from_canonical_root(root)
    }

    fn measured(store: &DiskInferenceCache) -> usize {
        std::fs::read_dir(store.root.join(".sizes"))
            .map(|entries| entries.count())
            .unwrap_or(0)
    }

    /// Sets a directory's modified time. Windows requires a directory handle
    /// opened with backup semantics plus write access to its attributes; the
    /// handle is dropped before the caller removes or renames the directory.
    fn set_dir_modified(dir: &Path, modified: SystemTime) {
        let mut options = std::fs::OpenOptions::new();
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt as _;
            options.write(true).custom_flags(0x0200_0000);
            // FILE_FLAG_BACKUP_SEMANTICS
        }
        #[cfg(not(windows))]
        options.read(true);
        let handle = options.open(dir).expect("open directory handle");
        handle
            .set_times(std::fs::FileTimes::new().set_modified(modified))
            .expect("set directory modified time");
        drop(handle);
    }

    fn header(lookup: &str, body: &[u8]) -> CacheHeader {
        CacheHeader {
            format: 1,
            host_impl: "host".into(),
            hook: "infer-projects".into(),
            lookup_hash: lookup.into(),
            identity_hash: lookup.into(),
            body_len: body.len() as u64,
            body_hash: digest_hex(body),
        }
    }

    fn lookup<'a>(scope: &'a CacheScope, hash: &'a str) -> LookupRequest<'a> {
        LookupRequest {
            scope,
            format: 1,
            host_impl: "host",
            lookup_hash: hash,
            max_candidates: 4,
            max_body_bytes: 1 << 20,
            max_total_bytes: 4 << 20,
            attempted_bytes: std::sync::Arc::new(
                std::sync::atomic::AtomicU64::new(0),
            ),
        }
    }

    async fn publish(
        store: &DiskInferenceCache,
        scope: &CacheScope,
        hash: &str,
    ) {
        let body = hash.as_bytes();
        let header = header(hash, body);
        store
            .publish(PublishRequest {
                scope,
                lookup_hash: hash,
                header: &header,
                body,
                evidence_paths: &[],
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn missing_and_corrupt_indexes_are_misses() {
        let tmp = tempfile::tempdir().unwrap();
        let store = DiskInferenceCache::new(tmp.path());
        let scope = scope(tmp.path());
        assert!(
            store
                .lookup(lookup(&scope, &"a".repeat(64)))
                .await
                .unwrap()
                .is_empty()
        );

        let path = store.index_path(&scope, &"b".repeat(64));
        tokio::fs::create_dir_all(path.parent().unwrap())
            .await
            .unwrap();
        tokio::fs::write(&path, b"not json").await.unwrap();
        assert!(
            store
                .lookup(lookup(&scope, &"b".repeat(64)))
                .await
                .unwrap()
                .is_empty()
        );

        tokio::fs::write(&path, vec![b'x'; 10_000]).await.unwrap();
        assert!(
            store
                .lookup(lookup(&scope, &"b".repeat(64)))
                .await
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn partial_record_without_sentinel_and_wrong_record_id_are_misses() {
        let tmp = tempfile::tempdir().unwrap();
        let store = DiskInferenceCache::new(tmp.path());
        let scope = scope(tmp.path());
        let hash = "c".repeat(64);
        let index_path = store.index_path(&scope, &hash);
        tokio::fs::create_dir_all(index_path.parent().unwrap())
            .await
            .unwrap();
        let id = "d".repeat(64);
        tokio::fs::write(
            &index_path,
            serde_json::to_vec(&IndexRecord {
                candidates: vec![id.clone()],
            })
            .unwrap(),
        )
        .await
        .unwrap();
        // Partial record directory: header exists, body/sentinel does not.
        let dir = store.record_dir(&scope, &id);
        tokio::fs::create_dir_all(&dir).await.unwrap();
        tokio::fs::write(
            dir.join("header.json"),
            serde_json::to_vec(&header(&hash, b"x")).unwrap(),
        )
        .await
        .unwrap();
        assert!(
            store
                .lookup(lookup(&scope, &hash))
                .await
                .unwrap()
                .is_empty()
        );

        // A valid record relocated under a different id fails the content check.
        publish(&store, &scope, &hash).await;
        let found = store.lookup(lookup(&scope, &hash)).await.unwrap();
        assert_eq!(found.len(), 1);
        let real_id = record_id(
            &serde_json::to_vec(&header(&hash, hash.as_bytes())).unwrap(),
            hash.as_bytes(),
        );
        let moved = store.record_dir(&scope, &"e".repeat(64));
        tokio::fs::create_dir_all(&moved).await.unwrap();
        for file in ["header.json", "record.json"] {
            tokio::fs::copy(
                store.record_dir(&scope, &real_id).join(file),
                moved.join(file),
            )
            .await
            .unwrap();
        }
        tokio::fs::write(
            &index_path,
            serde_json::to_vec(&IndexRecord {
                candidates: vec!["e".repeat(64)],
            })
            .unwrap(),
        )
        .await
        .unwrap();
        assert!(
            store
                .lookup(lookup(&scope, &hash))
                .await
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn invalid_lookup_hashes_are_rejected_without_outside_paths() {
        let tmp = tempfile::tempdir().unwrap();
        let store = DiskInferenceCache::new(tmp.path());
        let scope = scope(tmp.path());
        assert!(
            store
                .lookup(lookup(&scope, "../escape"))
                .await
                .unwrap()
                .is_empty()
        );
        let body = b"x";
        let error = store
            .publish(PublishRequest {
                scope: &scope,
                lookup_hash: "../escape",
                header: &header("../escape", body),
                body,
                evidence_paths: &[],
            })
            .await
            .expect_err("invalid hash");
        assert!(matches!(error, CacheIoError::InvalidRequest(_)));
    }

    #[tokio::test]
    async fn concurrent_publish_and_prune_never_lose_a_complete_record() {
        let tmp = tempfile::tempdir().unwrap();
        let store = DiskInferenceCache::new(tmp.path());
        let scope = scope(tmp.path());
        let hash = "f".repeat(64);
        let mut tasks = Vec::new();
        for _ in 0..8 {
            let store = store.clone();
            let scope = scope.clone();
            let hash = hash.clone();
            tasks.push(tokio::spawn(async move {
                publish(&store, &scope, &hash).await;
            }));
        }
        let prune_store = store.clone();
        let prune_scope = scope.clone();
        tasks.push(tokio::spawn(async move {
            let _ = prune_store.prune(Some(&prune_scope)).await;
        }));
        for task in tasks {
            task.await.unwrap();
        }
        // The records are fresh and small, so the prune must retain at least
        // one complete candidate.
        let candidates = store.lookup(lookup(&scope, &hash)).await.unwrap();
        assert!(!candidates.is_empty());
        for candidate in candidates {
            assert_eq!(candidate.body, hash.as_bytes());
        }
    }

    #[tokio::test]
    async fn prune_reclaims_staging_and_enforces_global_caps() {
        let tmp = tempfile::tempdir().unwrap();
        let store = DiskInferenceCache::with_config(
            tmp.path(),
            InferenceCacheConfig {
                max_scopes: 1,
                max_global_bytes: 1,
                stale_scope_age: Duration::from_secs(365 * 24 * 60 * 60),
                ..InferenceCacheConfig::default()
            },
        );
        let mut scopes = Vec::new();
        for name in ["a", "b", "c"] {
            let scope = CacheScope::from_canonical_root(Path::new(name));
            publish(&store, &scope, &"1".repeat(64)).await;
            scopes.push(scope);
        }
        let report = store.prune(None).await.unwrap();
        assert!(
            report.scopes_removed >= 2,
            "global caps remove excess scopes"
        );

        // Single-scope staging reclamation is exercised explicitly.
        let scope = CacheScope::from_canonical_root(Path::new("d"));
        publish(&store, &scope, &"2".repeat(64)).await;
        let bucket = store.scope_dir(&scope).join("records").join("aa");
        tokio::fs::create_dir_all(&bucket).await.unwrap();
        let staging = bucket
            .join(format!("{}.staging-crash", crate::storage::STAGING_PREFIX));
        tokio::fs::create_dir_all(&staging).await.unwrap();
        let old = std::time::SystemTime::now() - Duration::from_secs(7200);
        set_dir_modified(&staging, old);
        let _ = store.prune(Some(&scope)).await.unwrap();
        assert!(!staging.exists());
    }

    #[tokio::test]
    async fn recursive_scope_accounting_sees_record_bodies() {
        let tmp = tempfile::tempdir().unwrap();
        let store = DiskInferenceCache::with_config(
            tmp.path(),
            InferenceCacheConfig {
                max_global_bytes: 32,
                stale_scope_age: Duration::from_secs(365 * 24 * 60 * 60),
                ..InferenceCacheConfig::default()
            },
        );
        let scope = CacheScope::from_canonical_root(Path::new("big"));
        let hash = "3".repeat(64);
        let body = vec![b'x'; 4096];
        let header = header(&hash, &body);
        store
            .publish(PublishRequest {
                scope: &scope,
                lookup_hash: &hash,
                header: &header,
                body: &body,
                evidence_paths: &[],
            })
            .await
            .unwrap();
        // More deps entries than the per-subtree test budget: records must
        // still be counted because each subtree gets its own walk.
        let deps = store.scope_dir(&scope).join("deps");
        for index in 0..32 {
            let dir = deps.join(format!("{index:02}"));
            tokio::fs::create_dir_all(&dir).await.unwrap();
            tokio::fs::write(dir.join("entry"), b"x").await.unwrap();
        }
        let size = super::scope_size_with_budget(
            &RealSys,
            &store.scope_dir(&scope),
            8,
        )
        .await;
        assert!(size >= 4096, "record body must be counted, got {size}");
        let report = store.prune(None).await.unwrap();
        assert_eq!(report.scopes_removed, 1);
    }

    #[tokio::test]
    async fn stale_scopes_are_reclaimed_by_last_used() {
        let tmp = tempfile::tempdir().unwrap();
        let store = DiskInferenceCache::with_config(
            tmp.path(),
            InferenceCacheConfig {
                stale_scope_age: Duration::from_secs(60),
                max_scopes: 64,
                max_global_bytes: 1 << 30,
                ..InferenceCacheConfig::default()
            },
        );
        let scope = CacheScope::from_canonical_root(Path::new("stale"));
        publish(&store, &scope, &"5".repeat(64)).await;
        let marker = store.scope_dir(&scope).join(".last-used");
        let old = std::time::SystemTime::now() - Duration::from_secs(7200);
        std::fs::File::options()
            .write(true)
            .open(&marker)
            .unwrap()
            .set_times(std::fs::FileTimes::new().set_modified(old))
            .unwrap();
        let report = store.prune(None).await.unwrap();
        assert_eq!(report.scopes_removed, 1);
        assert!(!store.scope_dir(&scope).exists());
    }

    #[tokio::test]
    async fn empty_bodies_and_zero_lookup_bounds_are_safe() {
        let tmp = tempfile::tempdir().unwrap();
        let store = DiskInferenceCache::new(tmp.path());
        let scope = scope(tmp.path());
        let hash = "4".repeat(64);
        let body = b"";
        let header = header(&hash, body);
        store
            .publish(PublishRequest {
                scope: &scope,
                lookup_hash: &hash,
                header: &header,
                body,
                evidence_paths: &[],
            })
            .await
            .unwrap();
        assert_eq!(store.lookup(lookup(&scope, &hash)).await.unwrap().len(), 1);
        let mut request = lookup(&scope, &hash);
        request.max_body_bytes = 0;
        assert!(store.lookup(request).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn memory_prune_only_removes_the_requested_scope() {
        let cache = MemoryInferenceCache::default();
        let a = CacheScope("a".into());
        let b = CacheScope("b".into());
        {
            let mut entries = cache.entries.lock().unwrap();
            entries.insert(
                (a.as_str().to_owned(), "1".repeat(64)),
                vec![CacheCandidate {
                    header: header(&"1".repeat(64), b"a"),
                    body: b"a".to_vec(),
                }],
            );
            entries.insert(
                (b.as_str().to_owned(), "2".repeat(64)),
                vec![CacheCandidate {
                    header: header(&"2".repeat(64), b"b"),
                    body: b"b".to_vec(),
                }],
            );
        }
        let report = cache.prune(Some(&a)).await.unwrap();
        assert_eq!(report.records_removed, 1);
        assert!(
            cache
                .lookup(lookup(&b, &"2".repeat(64)))
                .await
                .unwrap()
                .len()
                == 1
        );
        assert!(
            cache
                .lookup(lookup(&a, &"1".repeat(64)))
                .await
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn republishing_replaces_a_corrupt_record() {
        let tmp = tempfile::tempdir().unwrap();
        let store = DiskInferenceCache::new(tmp.path());
        let scope = scope(tmp.path());
        let hash = "6".repeat(64);
        let body = b"body";
        let header = header(&hash, body);
        store
            .publish(PublishRequest {
                scope: &scope,
                lookup_hash: &hash,
                header: &header,
                body,
                evidence_paths: &[],
            })
            .await
            .unwrap();
        let records = store.scope_dir(&scope).join("records");
        let bucket = std::fs::read_dir(&records)
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        let record = std::fs::read_dir(bucket)
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        std::fs::write(record.join("record.json"), b"corrupt").unwrap();
        assert!(
            store
                .lookup(lookup(&scope, &hash))
                .await
                .unwrap()
                .is_empty()
        );
        store
            .publish(PublishRequest {
                scope: &scope,
                lookup_hash: &hash,
                header: &header,
                body,
                evidence_paths: &[],
            })
            .await
            .unwrap();
        assert_eq!(store.lookup(lookup(&scope, &hash)).await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn lookup_reports_attempted_corrupt_body_bytes() {
        let tmp = tempfile::tempdir().unwrap();
        let store = DiskInferenceCache::new(tmp.path());
        let scope = scope(tmp.path());
        let hash = "9".repeat(64);
        publish(&store, &scope, &hash).await;
        let records = store.scope_dir(&scope).join("records");
        for bucket in std::fs::read_dir(&records).unwrap() {
            for record in std::fs::read_dir(bucket.unwrap().path()).unwrap() {
                std::fs::write(
                    record.unwrap().path().join("record.json"),
                    b"xx",
                )
                .unwrap();
            }
        }
        let attempted =
            std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
        let mut request = lookup(&scope, &hash);
        request.attempted_bytes = attempted.clone();
        let _ = store.lookup(request).await.unwrap();
        assert!(attempted.load(std::sync::atomic::Ordering::Relaxed) > 0);
    }

    #[tokio::test]
    async fn scan_offset_resumes_the_index_window() {
        let tmp = tempfile::tempdir().unwrap();
        let store = DiskInferenceCache::with_config(
            tmp.path(),
            InferenceCacheConfig {
                max_scopes: 100,
                max_scan_scopes: 1,
                ..InferenceCacheConfig::default()
            },
        );
        for index in 0..3 {
            let scope = CacheScope::from_canonical_root(Path::new(&format!(
                "offset-{index}"
            )));
            publish(&store, &scope, &format!("{}", index + 1).repeat(64)).await;
        }
        let index =
            std::fs::read_to_string(store.root.join(".meta/scopes")).unwrap();
        let first = index.lines().next().unwrap();
        let offset = first.len() as u64 + 1;
        std::fs::write(
            store.root.join(".prune-state.json"),
            serde_json::to_vec(&serde_json::json!({"scan_offset": offset}))
                .unwrap(),
        )
        .unwrap();
        let _ = store.prune(None).await.unwrap();
        let measured: Vec<String> =
            std::fs::read_dir(store.root.join(".sizes"))
                .unwrap()
                .map(|entry| {
                    entry.unwrap().file_name().to_string_lossy().into_owned()
                })
                .collect();
        assert!(!measured.contains(&first.to_owned()));
        assert!(!measured.is_empty());
    }

    #[tokio::test]
    async fn oversized_prune_state_keeps_the_cursor() {
        let tmp = tempfile::tempdir().unwrap();
        let store = DiskInferenceCache::with_config(
            tmp.path(),
            InferenceCacheConfig {
                max_scopes: 100,
                max_scan_scopes: 1,
                ..InferenceCacheConfig::default()
            },
        );
        for i in 0..4 {
            let scope = CacheScope::from_canonical_root(Path::new(&format!(
                "state-{i}"
            )));
            publish(&store, &scope, &format!("{}", i + 1).repeat(64)).await;
        }
        let mut huge = String::from("{\"cursor\":null,\"sizes\":{");
        for i in 0..200_000 {
            if i > 0 {
                huge.push(',');
            }
            huge.push_str(&format!("\"s{i}\":1"));
        }
        huge.push_str("}}");
        assert!(huge.len() > (1 << 20));
        std::fs::write(store.root.join(".prune-state.json"), huge).unwrap();
        let _ = store.prune(None).await.unwrap();
        let state = std::fs::metadata(store.root.join(".prune-state.json"))
            .unwrap()
            .len();
        assert!(state <= (1 << 20), "state stayed bounded: {state}");
        assert!(store.root.join(".prune-cursor").exists());
    }

    #[tokio::test]
    async fn rebuild_does_not_delete_a_bucket_when_the_budget_ends() {
        let tmp = tempfile::tempdir().unwrap();
        let store = DiskInferenceCache::with_config(
            tmp.path(),
            InferenceCacheConfig {
                max_prune_entries: 1,
                max_records: 1024,
                max_scope_bytes: 1 << 30,
                ..InferenceCacheConfig::default()
            },
        );
        let scope = scope(tmp.path());
        let first = "aa".to_owned() + &"1".repeat(62);
        let second = "bb".to_owned() + &"2".repeat(62);
        publish(&store, &scope, &first).await;
        publish(&store, &scope, &second).await;
        store.prune(Some(&scope)).await.unwrap();
        assert_eq!(
            store.lookup(lookup(&scope, &first)).await.unwrap().len(),
            1
        );
        assert_eq!(
            store.lookup(lookup(&scope, &second)).await.unwrap().len(),
            1
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn symlinked_size_directory_is_not_written() {
        let tmp = tempfile::tempdir().unwrap();
        let victim = tempfile::tempdir().unwrap();
        let store = DiskInferenceCache::new(tmp.path());
        std::fs::create_dir_all(&store.root).unwrap();
        std::os::unix::fs::symlink(victim.path(), store.root.join(".sizes"))
            .unwrap();
        let scope = CacheScope::from_canonical_root(Path::new("sizes"));
        publish(&store, &scope, &"a".repeat(64)).await;
        let _ = store.prune(Some(&scope)).await.unwrap();
        assert!(std::fs::read_dir(victim.path()).unwrap().next().is_none());
    }

    #[tokio::test]
    async fn stray_root_files_do_not_starve_scope_pruning() {
        let tmp = tempfile::tempdir().unwrap();
        let store = DiskInferenceCache::with_config(
            tmp.path(),
            InferenceCacheConfig {
                max_scopes: 1,
                max_scan_scopes: 1,
                max_global_bytes: 1 << 30,
                stale_scope_age: Duration::from_secs(365 * 24 * 60 * 60),
                ..InferenceCacheConfig::default()
            },
        );
        std::fs::create_dir_all(&store.root).unwrap();
        std::fs::write(store.root.join("0"), b"stray").unwrap();
        for index in 0..2 {
            let scope = CacheScope::from_canonical_root(Path::new(&format!(
                "stray-{index}"
            )));
            publish(&store, &scope, &format!("{}", index + 1).repeat(64)).await;
        }
        let mut removed = 0;
        for _ in 0..3 {
            removed += store.prune(None).await.unwrap().scopes_removed;
        }
        assert!(
            removed >= 1,
            "a stray root file must not pin the scan window"
        );
    }

    #[tokio::test]
    async fn non_lexicographic_directory_order_still_covers_every_scope() {
        let tmp = tempfile::tempdir().unwrap();
        let store = DiskInferenceCache::with_config(
            tmp.path(),
            InferenceCacheConfig {
                max_scopes: 100,
                max_scan_scopes: 1,
                max_global_bytes: 1 << 30,
                stale_scope_age: Duration::from_secs(365 * 24 * 60 * 60),
                ..InferenceCacheConfig::default()
            },
        );
        for name in ["c", "a", "b"] {
            let scope = CacheScope::from_canonical_root(Path::new(name));
            publish(&store, &scope, &"a".repeat(64)).await;
        }
        for _ in 0..12 {
            let _ = store.prune(None).await.unwrap();
        }
        assert_eq!(measured(&store), 3);
    }

    #[tokio::test]
    async fn byte_cap_survives_scanning_more_than_the_window() {
        let tmp = tempfile::tempdir().unwrap();
        let store = DiskInferenceCache::with_config(
            tmp.path(),
            InferenceCacheConfig {
                max_scopes: 100,
                max_scan_scopes: 1,
                stale_scope_age: Duration::from_secs(365 * 24 * 60 * 60),
                ..InferenceCacheConfig::default()
            },
        );
        let mut removed = 0;
        for index in 0..9 {
            let scope = CacheScope::from_canonical_root(Path::new(&format!(
                "bytes-{index}"
            )));
            publish(&store, &scope, &format!("{}", index + 1).repeat(64)).await;
        }
        let sample = store
            .scope_dir(&CacheScope::from_canonical_root(Path::new("bytes-0")));
        let size = super::scope_size(&RealSys, &sample).await;
        let mut store = store;
        store.config.max_global_bytes = size.saturating_mul(8) + size / 2;
        for _ in 0..9 {
            removed += store.prune(None).await.unwrap().scopes_removed;
        }
        assert!(removed > 0, "the global byte cap must still be enforced");
    }

    #[tokio::test]
    async fn rebuild_failure_does_not_commit_a_partial_index() {
        let tmp = tempfile::tempdir().unwrap();
        let store = DiskInferenceCache::new(tmp.path());
        let scope = CacheScope::from_canonical_root(Path::new("rebuild-fail"));
        publish(&store, &scope, &"a".repeat(64)).await;
        std::fs::remove_file(store.root.join(".meta/scopes")).unwrap();

        store.set_test_rebuild_fault(true);
        assert_eq!(store.ensure_scope_index().await, 0);
        store.set_test_rebuild_fault(false);
        assert!(
            !store.root.join(".meta/scopes").exists(),
            "an incomplete rebuild must not commit an index"
        );

        assert_eq!(store.ensure_scope_index().await, 1);
        let index =
            std::fs::read_to_string(store.root.join(".meta/scopes")).unwrap();
        assert_eq!(index.lines().filter(|line| is_hash(line)).count(), 1);
    }

    #[tokio::test]
    async fn publishing_with_a_missing_index_rebuilds_older_scopes() {
        let tmp = tempfile::tempdir().unwrap();
        let store = DiskInferenceCache::new(tmp.path());
        let first = CacheScope::from_canonical_root(Path::new("old-scope"));
        publish(&store, &first, &"a".repeat(64)).await;
        std::fs::remove_file(store.root.join(".meta/scopes")).unwrap();
        let second = CacheScope::from_canonical_root(Path::new("new-scope"));
        publish(&store, &second, &"b".repeat(64)).await;
        let index =
            std::fs::read_to_string(store.root.join(".meta/scopes")).unwrap();
        assert_eq!(index.lines().filter(|line| is_hash(line)).count(), 2);
    }

    #[tokio::test]
    async fn concurrent_publishes_do_not_lose_scope_index_entries() {
        let tmp = tempfile::tempdir().unwrap();
        let store = DiskInferenceCache::new(tmp.path());
        let expected: BTreeSet<String> = (0..8)
            .map(|index| {
                CacheScope::from_canonical_root(Path::new(&format!(
                    "scope-{index}"
                )))
                .as_str()
                .to_owned()
            })
            .collect();
        let mut tasks = Vec::new();
        for index in 0..8 {
            let store = store.clone();
            tasks.push(tokio::spawn(async move {
                let hash = format!("{index:02}")
                    .chars()
                    .chain("a".repeat(62).chars())
                    .collect::<String>();
                let scope = CacheScope::from_canonical_root(Path::new(
                    &format!("scope-{index}"),
                ));
                let body = hash.as_bytes();
                let header = header(&hash, body);
                store
                    .publish(PublishRequest {
                        scope: &scope,
                        lookup_hash: &hash,
                        header: &header,
                        body,
                        evidence_paths: &[],
                    })
                    .await
                    .unwrap();
            }));
        }
        for task in tasks {
            task.await.unwrap();
        }
        assert_eq!(store.ensure_scope_index().await, 8);
        let index =
            std::fs::read_to_string(store.root.join(".meta/scopes")).unwrap();
        let names: BTreeSet<String> = index
            .lines()
            .filter(|line| is_hash(line))
            .map(str::to_owned)
            .collect();
        assert_eq!(names, expected, "the index holds exactly the eight scopes");
        let remaining = std::fs::read_dir(store.root.join(".meta/deferred"))
            .map(|entries| entries.count())
            .unwrap_or(0);
        assert_eq!(remaining, 0, "all deferred registrations were merged");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn scope_index_paths_are_validated_and_meta_is_not_followed() {
        let tmp = tempfile::tempdir().unwrap();
        let victim = tempfile::tempdir().unwrap();
        std::fs::write(victim.path().join("keep"), b"x").unwrap();
        let store = DiskInferenceCache::new(tmp.path());
        std::fs::create_dir_all(store.root.join(".meta")).unwrap();
        std::fs::write(
            store.root.join(".meta/scopes"),
            format!("{}\n", victim.path().join("keep").display()),
        )
        .unwrap();
        let _ = store.prune(None).await.unwrap();
        assert!(victim.path().join("keep").exists());

        let tmp = tempfile::tempdir().unwrap();
        let victim = tempfile::tempdir().unwrap();
        let store = DiskInferenceCache::new(tmp.path());
        std::fs::create_dir_all(&store.root).unwrap();
        std::os::unix::fs::symlink(victim.path(), store.root.join(".meta"))
            .unwrap();
        let scope = CacheScope::from_canonical_root(Path::new("meta"));
        publish(&store, &scope, &"a".repeat(64)).await;
        assert!(std::fs::read_dir(victim.path()).unwrap().next().is_none());
    }

    #[tokio::test]
    async fn cleanup_ids_are_validated_before_deletion() {
        let tmp = tempfile::tempdir().unwrap();
        let victim = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(victim.path()).unwrap();
        std::fs::write(victim.path().join("keep"), b"x").unwrap();
        let store = DiskInferenceCache::new(tmp.path());
        let scope = scope(tmp.path());
        let valid = "b".repeat(64);
        let hash = "c".repeat(64);
        let deps = store.scope_dir(&scope).join("deps").join(&hash);
        std::fs::create_dir_all(&deps).unwrap();
        std::fs::write(deps.join(&valid), b"").unwrap();
        std::fs::create_dir_all(
            store.scope_dir(&scope).join("refs").join(&valid),
        )
        .unwrap();
        std::fs::create_dir_all(store.scope_dir(&scope)).unwrap();
        let pending: BTreeMap<String, Option<String>> = BTreeMap::from([
            (victim.path().to_string_lossy().into_owned(), None),
            (valid.clone(), None),
        ]);
        std::fs::write(
            store.scope_dir(&scope).join(".cleanup"),
            serde_json::to_vec(&pending).unwrap(),
        )
        .unwrap();
        let _ = store.prune(Some(&scope)).await.unwrap();
        assert!(victim.path().join("keep").exists());
        assert!(!store.scope_dir(&scope).join("refs").join(&valid).exists());
        assert!(!deps.join(&valid).exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn symlinked_refs_and_lookup_are_not_written() {
        for name in ["refs", "lookup", "records"] {
            let tmp = tempfile::tempdir().unwrap();
            let victim = tempfile::tempdir().unwrap();
            let store = DiskInferenceCache::new(tmp.path());
            let scope = CacheScope::from_canonical_root(Path::new(name));
            let scope_dir = store.scope_dir(&scope);
            std::fs::create_dir_all(&scope_dir).unwrap();
            std::os::unix::fs::symlink(victim.path(), scope_dir.join(name))
                .unwrap();
            let hash = "a".repeat(64);
            let body = b"body";
            let header = header(&hash, body);
            let _ = store
                .publish(PublishRequest {
                    scope: &scope,
                    lookup_hash: &hash,
                    header: &header,
                    body,
                    evidence_paths: &["package.json".into()],
                })
                .await;
            let entries: Vec<_> = std::fs::read_dir(victim.path())
                .unwrap()
                .map(|entry| entry.unwrap().file_name())
                .collect();
            assert!(
                entries.is_empty(),
                "nothing was written through symlinked {name}: {entries:?}"
            );
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn symlinked_record_buckets_are_not_followed() {
        let tmp = tempfile::tempdir().unwrap();
        let victim = tempfile::tempdir().unwrap();
        std::fs::write(victim.path().join("keep"), b"x").unwrap();
        let store = DiskInferenceCache::with_config(
            tmp.path(),
            InferenceCacheConfig {
                max_record_age: Duration::ZERO,
                ..InferenceCacheConfig::default()
            },
        );
        let scope = scope(tmp.path());
        let records = store.scope_dir(&scope).join("records");
        std::fs::create_dir_all(&records).unwrap();
        std::os::unix::fs::symlink(victim.path(), records.join("aa")).unwrap();
        let _ = store.prune(Some(&scope)).await.unwrap();
        assert!(victim.path().join("keep").exists());
    }

    #[tokio::test]
    async fn bounded_scan_window_visits_every_scope() {
        let tmp = tempfile::tempdir().unwrap();
        let store = DiskInferenceCache::with_config(
            tmp.path(),
            InferenceCacheConfig {
                max_scopes: 100,
                max_scan_scopes: 2,
                max_global_bytes: 1 << 30,
                stale_scope_age: Duration::from_secs(365 * 24 * 60 * 60),
                ..InferenceCacheConfig::default()
            },
        );
        for index in 0..6 {
            let scope = CacheScope::from_canonical_root(Path::new(&format!(
                "visit-{index}"
            )));
            publish(&store, &scope, &format!("{}", index + 1).repeat(64)).await;
        }
        for _ in 0..24 {
            let _ = store.prune(None).await.unwrap();
        }
        assert_eq!(measured(&store), 6, "every scope was measured");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn symlinked_meta_is_not_modified_by_scoped_prune() {
        let tmp = tempfile::tempdir().unwrap();
        let victim = tempfile::tempdir().unwrap();
        let store = DiskInferenceCache::new(tmp.path());
        std::fs::create_dir_all(&store.root).unwrap();
        std::os::unix::fs::symlink(victim.path(), store.root.join(".meta"))
            .unwrap();
        let scope = CacheScope::from_canonical_root(Path::new("meta-prune"));
        publish(&store, &scope, &"a".repeat(64)).await;
        let _ = store.prune(Some(&scope)).await.unwrap();
        assert!(std::fs::read_dir(victim.path()).unwrap().next().is_none());
    }

    #[tokio::test]
    async fn missing_scope_is_subtracted_before_the_survivor_is_judged() {
        let tmp = tempfile::tempdir().unwrap();
        let mut store = DiskInferenceCache::with_config(
            tmp.path(),
            InferenceCacheConfig {
                max_scopes: 2,
                max_scan_scopes: 4,
                max_global_bytes: 1 << 30,
                stale_scope_age: Duration::from_secs(365 * 24 * 60 * 60),
                ..InferenceCacheConfig::default()
            },
        );
        let gone = CacheScope::from_canonical_root(Path::new("gone"));
        let kept = CacheScope::from_canonical_root(Path::new("kept"));
        publish(&store, &gone, &"a".repeat(64)).await;
        publish(&store, &kept, &"b".repeat(64)).await;
        for _ in 0..4 {
            let _ = store.prune(None).await.unwrap();
        }
        let kept_size: u64 = std::fs::read_to_string(
            store.root.join(".sizes").join(kept.as_str()),
        )
        .unwrap()
        .trim()
        .parse()
        .unwrap();
        store.config.max_global_bytes = kept_size + 1;
        std::fs::remove_dir_all(store.scope_dir(&gone)).unwrap();
        let _ = store.prune(None).await.unwrap();
        assert!(store.scope_dir(&kept).exists());
        let state: PruneState = serde_json::from_slice(
            &std::fs::read(store.root.join(".prune-state.json")).unwrap(),
        )
        .unwrap();
        let sizes: u64 = std::fs::read_dir(store.root.join(".sizes"))
            .unwrap()
            .map(|entry| {
                std::fs::read_to_string(entry.unwrap().path())
                    .unwrap()
                    .trim()
                    .parse::<u64>()
                    .unwrap()
            })
            .sum();
        assert_eq!(state.total_bytes, sizes);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn pending_accounting_rejects_paths_outside_the_cache() {
        let tmp = tempfile::tempdir().unwrap();
        let victim = tempfile::tempdir().unwrap();
        std::fs::write(victim.path().join("keep"), b"x").unwrap();
        let store = DiskInferenceCache::new(tmp.path());
        std::fs::create_dir_all(store.root.join(".meta")).unwrap();
        std::fs::write(
            store.root.join(".meta/accounting.pending"),
            serde_json::to_vec(&PendingAccounting {
                name: victim.path().join("keep").to_string_lossy().into_owned(),
                size: None,
            })
            .unwrap(),
        )
        .unwrap();
        let _ = store.recover_accounting().await;
        assert!(victim.path().join("keep").exists());
    }

    #[tokio::test]
    async fn corrupt_state_recovers_scope_count_from_the_index() {
        let tmp = tempfile::tempdir().unwrap();
        let mut store = DiskInferenceCache::with_config(
            tmp.path(),
            InferenceCacheConfig {
                max_scopes: 10,
                max_scan_scopes: 1,
                max_global_bytes: 1 << 30,
                stale_scope_age: Duration::from_secs(365 * 24 * 60 * 60),
                ..InferenceCacheConfig::default()
            },
        );
        for index in 0..3 {
            let scope = CacheScope::from_canonical_root(Path::new(&format!(
                "partial-{index}"
            )));
            publish(&store, &scope, &format!("{}", index + 1).repeat(64)).await;
        }
        let _ = store.prune(None).await.unwrap();
        std::fs::write(store.root.join(".prune-state.json"), b"not json")
            .unwrap();
        store.config.max_scopes = 2;
        let mut removed = 0;
        for _ in 0..3 {
            removed += store.prune(None).await.unwrap().scopes_removed;
        }
        assert!(removed >= 1, "the recovered index count enforced the cap");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn many_symlink_buckets_are_charged_and_bounded() {
        let tmp = tempfile::tempdir().unwrap();
        let victim = tempfile::tempdir().unwrap();
        let store = DiskInferenceCache::with_config(
            tmp.path(),
            InferenceCacheConfig {
                max_prune_entries: 2,
                ..InferenceCacheConfig::default()
            },
        );
        let scope = CacheScope::from_canonical_root(Path::new("buckets"));
        publish(&store, &scope, &"a".repeat(64)).await;
        let records = store.scope_dir(&scope).join("records");
        for index in 0..64 {
            let link = records.join(format!("{index:02}{}", "0".repeat(62)));
            let _ = std::os::unix::fs::symlink(victim.path(), link);
        }
        let _ = store.prune(Some(&scope)).await.unwrap();
        assert!(victim.path().is_dir());
    }

    #[tokio::test]
    async fn header_mismatch_forces_index_rebuild() {
        let tmp = tempfile::tempdir().unwrap();
        let mut store = DiskInferenceCache::with_config(
            tmp.path(),
            InferenceCacheConfig {
                max_scopes: 1,
                max_scan_scopes: 8,
                max_global_bytes: 1 << 30,
                stale_scope_age: Duration::from_secs(365 * 24 * 60 * 60),
                ..InferenceCacheConfig::default()
            },
        );
        for index in 0..2 {
            let scope = CacheScope::from_canonical_root(Path::new(&format!(
                "header-{index}"
            )));
            publish(&store, &scope, &format!("{}", index + 1).repeat(64)).await;
        }
        let index =
            std::fs::read_to_string(store.root.join(".meta/scopes")).unwrap();
        let names: Vec<&str> =
            index.lines().filter(|line| is_hash(line)).collect();
        std::fs::write(
            store.root.join(".meta/scopes"),
            format!("#1\n{}\n{}\n", names[0], names[1]),
        )
        .unwrap();
        store.config.max_scopes = 1;
        let report = store.prune(None).await.unwrap();
        assert!(
            report.scopes_removed >= 1,
            "mismatched header rebuilt the index and enforced the cap"
        );
    }

    #[tokio::test]
    async fn oversized_state_uses_the_cursor_offset() {
        let tmp = tempfile::tempdir().unwrap();
        let store = DiskInferenceCache::with_config(
            tmp.path(),
            InferenceCacheConfig {
                max_scopes: 100,
                max_scan_scopes: 1,
                ..InferenceCacheConfig::default()
            },
        );
        for index in 0..3 {
            let scope = CacheScope::from_canonical_root(Path::new(&format!(
                "cursor-{index}"
            )));
            publish(&store, &scope, &format!("{}", index + 1).repeat(64)).await;
        }
        let index =
            std::fs::read_to_string(store.root.join(".meta/scopes")).unwrap();
        let lines: Vec<&str> = index.lines().collect();
        let header = lines[0];
        let first = lines[1];
        let second = lines[2];
        // Start exactly at the second scope's hash.
        let offset = (header.len() + 1 + first.len() + 1) as u64;
        std::fs::write(store.root.join(".prune-cursor"), offset.to_string())
            .unwrap();
        std::fs::write(
            store.root.join(".prune-state.json"),
            vec![b'x'; 2 << 20],
        )
        .unwrap();
        let _ = store.prune(None).await.unwrap();
        let measured: Vec<String> =
            std::fs::read_dir(store.root.join(".sizes"))
                .unwrap()
                .map(|entry| {
                    entry.unwrap().file_name().to_string_lossy().into_owned()
                })
                .collect();
        assert!(!measured.contains(&first.to_owned()));
        assert!(measured.contains(&second.to_owned()));
    }

    #[tokio::test]
    async fn empty_deferred_directory_does_not_reset_the_sweep() {
        let tmp = tempfile::tempdir().unwrap();
        let store = DiskInferenceCache::with_config(
            tmp.path(),
            InferenceCacheConfig {
                max_scopes: 100,
                max_scan_scopes: 1,
                max_global_bytes: 1 << 30,
                stale_scope_age: Duration::from_secs(365 * 24 * 60 * 60),
                ..InferenceCacheConfig::default()
            },
        );
        for index in 0..3 {
            let scope = CacheScope::from_canonical_root(Path::new(&format!(
                "empty-deferred-{index}"
            )));
            publish(&store, &scope, &format!("{}", index + 1).repeat(64)).await;
        }
        std::fs::create_dir_all(store.root.join(".meta/deferred")).unwrap();
        for _ in 0..3 {
            let _ = store.prune(None).await.unwrap();
        }
        assert_eq!(measured(&store), 3);
    }

    #[tokio::test]
    async fn crlf_index_is_rejected_and_rebuilt_instead_of_skipped() {
        let tmp = tempfile::tempdir().unwrap();
        let store = DiskInferenceCache::new(tmp.path());
        let scope = CacheScope::from_canonical_root(Path::new("crlf"));
        publish(&store, &scope, &"a".repeat(64)).await;

        let names = store.read_scope_index().await.unwrap();
        let mut bytes = format!("#{}\r\n", names.len()).into_bytes();
        for name in &names {
            bytes.extend_from_slice(name.as_bytes());
            bytes.extend_from_slice(b"\r\n");
        }
        std::fs::write(store.root.join(".meta/scopes"), bytes).unwrap();
        assert!(store.read_scope_index().await.is_none());
        assert!(store.scope_count_bounded().await.is_none());

        let _ = store.prune(None).await.unwrap();
        let index =
            std::fs::read_to_string(store.root.join(".meta/scopes")).unwrap();
        assert!(!index.contains('\r'), "the index was rebuilt with LF lines");
        assert!(index.lines().any(|line| line == scope.as_str()));
        assert!(
            store.root.join(".sizes").join(scope.as_str()).exists(),
            "the scope was measured instead of skipped"
        );
    }

    #[tokio::test]
    async fn crlf_scope_line_after_lf_header_is_rejected_by_both_readers() {
        let tmp = tempfile::tempdir().unwrap();
        let store = DiskInferenceCache::new(tmp.path());
        let scope = CacheScope::from_canonical_root(Path::new("crlf-line"));
        publish(&store, &scope, &"a".repeat(64)).await;

        let names = store.read_scope_index().await.unwrap();
        let mut bytes = format!("#{}\n", names.len()).into_bytes();
        for name in &names {
            bytes.extend_from_slice(name.as_bytes());
            bytes.extend_from_slice(b"\r\n");
        }
        std::fs::write(store.root.join(".meta/scopes"), bytes).unwrap();

        // The header is valid LF; only the scope line carries CRLF.
        assert!(store.read_scope_index().await.is_none());
        assert!(store.scope_count_bounded().await.is_none());
        let (window, ended, _) = store.next_scope_window(0, 8).await;
        assert!(window.is_empty(), "the sweep did not accept a CRLF name");
        assert!(ended);

        let _ = store.prune(None).await.unwrap();
        let index =
            std::fs::read_to_string(store.root.join(".meta/scopes")).unwrap();
        assert!(!index.contains('\r'), "the index was rebuilt with LF lines");
        assert!(index.lines().any(|line| line == scope.as_str()));
    }

    #[tokio::test]
    async fn index_readers_agree_on_invalid_utf8_and_empty_indexes() {
        let tmp = tempfile::tempdir().unwrap();
        let store = DiskInferenceCache::new(tmp.path());
        std::fs::create_dir_all(store.root.join(".meta")).unwrap();
        std::fs::write(store.root.join(".meta/scopes"), b"#0\n").unwrap();
        assert_eq!(store.read_scope_index().await, Some(Vec::new()));
        assert_eq!(store.scope_count_bounded().await, Some(0));

        let mut bytes = b"#2\n".to_vec();
        bytes.extend_from_slice("a".repeat(64).as_bytes());
        bytes.push(b'\n');
        bytes.extend_from_slice(&[0xff, 0xfe]);
        bytes.push(b'\n');
        bytes.extend_from_slice("b".repeat(64).as_bytes());
        std::fs::write(store.root.join(".meta/scopes"), bytes).unwrap();
        assert!(store.read_scope_index().await.is_none());
        assert!(store.scope_count_bounded().await.is_none());
    }

    #[tokio::test]
    async fn rebuilt_index_generation_is_not_the_old_small_counter() {
        let tmp = tempfile::tempdir().unwrap();
        let store = DiskInferenceCache::new(tmp.path());
        let scope = CacheScope::from_canonical_root(Path::new("generation"));
        publish(&store, &scope, &"a".repeat(64)).await;
        // Simulate a state reconstructed from scratch, which used to reset the
        // generation to 0 before the next replacement incremented it to 1.
        let state_path = store.root.join(".prune-state.json");
        let mut state: PruneState =
            serde_json::from_slice(&std::fs::read(&state_path).unwrap())
                .unwrap();
        state.index_generation = 0;
        std::fs::write(&state_path, serde_json::to_vec(&state).unwrap())
            .unwrap();

        assert!(
            store.write_scope_index(&["f".repeat(64)]).await,
            "index replacement"
        );
        let after: PruneState =
            serde_json::from_slice(&std::fs::read(&state_path).unwrap())
                .unwrap();
        assert!(
            after.index_generation > 1,
            "generation must not be the reused 0 -> 1 counter"
        );
        let committed =
            store.save_sweep_state(Some("stale"), 1, 99, Some(1)).await;
        assert_eq!(committed, 0, "stale generation committed an offset");
        assert_eq!(
            std::fs::read_to_string(store.root.join(".prune-cursor")).unwrap(),
            "0"
        );
    }

    #[tokio::test]
    async fn unchanged_index_keeps_cursor_and_clears_deferred_markers() {
        let tmp = tempfile::tempdir().unwrap();
        let store = DiskInferenceCache::new(tmp.path());
        let scope = CacheScope::from_canonical_root(Path::new("unchanged"));
        publish(&store, &scope, &"a".repeat(64)).await;
        let state = store.accounting_state().await;
        store
            .save_sweep_state(
                Some(scope.as_str()),
                1,
                77,
                Some(state.index_generation),
            )
            .await;
        assert_eq!(
            std::fs::read_to_string(store.root.join(".prune-cursor")).unwrap(),
            "77"
        );

        store.defer_scope_index(scope.as_str()).await;
        let marker = store.root.join(".meta/deferred").join(scope.as_str());
        assert!(marker.exists());
        let count = store.ensure_scope_index().await;
        assert_eq!(count, 1);
        assert!(
            !marker.exists(),
            "the deferred marker was cleared after the merge"
        );
        assert_eq!(
            std::fs::read_to_string(store.root.join(".prune-cursor")).unwrap(),
            "77",
            "an unchanged index keeps its cursor"
        );
        assert_eq!(
            store.accounting_state().await.index_generation,
            state.index_generation
        );
    }

    #[tokio::test]
    async fn merge_ignores_concurrent_atomic_temp_files() {
        let tmp = tempfile::tempdir().unwrap();
        let store = DiskInferenceCache::new(tmp.path());
        let scope = CacheScope::from_canonical_root(Path::new("temp-merge"));
        publish(&store, &scope, &"a".repeat(64)).await;
        let deferred = store.root.join(".meta/deferred");
        std::fs::create_dir_all(&deferred).unwrap();
        let marker = deferred.join("b".repeat(64));
        std::fs::write(&marker, b"").unwrap();
        let temp = deferred.join(format!("{}.tmp-1-2", "c".repeat(64)));
        std::fs::write(&temp, b"half-written").unwrap();

        let mut names = store.read_scope_index().await.unwrap();
        let consumed = store.merge_deferred_index(&mut names).await;
        assert!(temp.exists(), "a concurrent temp write was deleted");
        assert!(names.contains(&"b".repeat(64)));
        assert_eq!(consumed, vec![marker]);
    }

    #[tokio::test]
    async fn deferred_names_merge_even_when_the_scope_is_already_indexed() {
        let tmp = tempfile::tempdir().unwrap();
        let store = DiskInferenceCache::new(tmp.path());
        let scope = CacheScope::from_canonical_root(Path::new("deferred"));
        publish(&store, &scope, &"a".repeat(64)).await;
        store.defer_scope_index(scope.as_str()).await;
        store.defer_scope_index("b".repeat(64).as_str()).await;
        store.add_scope_index(scope.as_str()).await;
        let index =
            std::fs::read_to_string(store.root.join(".meta/scopes")).unwrap();
        assert_eq!(
            index.lines().filter(|line| is_hash(line)).count(),
            2,
            "deferred names were persisted"
        );
    }

    #[tokio::test]
    async fn add_scope_defers_when_index_write_cannot_invalidate() {
        let tmp = tempfile::tempdir().unwrap();
        let store = DiskInferenceCache::new(tmp.path());
        let scope = CacheScope::from_canonical_root(Path::new("defer-write"));
        publish(&store, &scope, &"a".repeat(64)).await;
        let locks = store.root.join(".locks");
        std::fs::create_dir_all(&locks).unwrap();
        let _guard = omni_utils::lock::LockGuard::acquire_exclusive(
            locks.join("accounting.lock"),
        )
        .await
        .unwrap();
        let deferred = "b".repeat(64);
        store.add_scope_index(&deferred).await;
        assert!(
            store.root.join(".meta/deferred").join(&deferred).exists(),
            "scope was deferred after a failed index write"
        );
    }

    #[tokio::test]
    async fn committed_publication_resets_cursor_and_generation() {
        let tmp = tempfile::tempdir().unwrap();
        let store = DiskInferenceCache::new(tmp.path());
        let first = CacheScope::from_canonical_root(Path::new("commit-a"));
        publish(&store, &first, &"a".repeat(64)).await;
        let state = store.accounting_state().await;
        store
            .save_sweep_state(
                Some(first.as_str()),
                1,
                55,
                Some(state.index_generation),
            )
            .await;
        assert_eq!(
            std::fs::read_to_string(store.root.join(".prune-cursor")).unwrap(),
            "55"
        );

        let second = CacheScope::from_canonical_root(Path::new("commit-b"));
        store.add_scope_index(second.as_str()).await;
        let index =
            std::fs::read_to_string(store.root.join(".meta/scopes")).unwrap();
        assert_eq!(index.lines().filter(|line| is_hash(line)).count(), 2);
        assert_eq!(
            std::fs::read_to_string(store.root.join(".prune-cursor")).unwrap(),
            "0"
        );
        assert_ne!(
            store.accounting_state().await.index_generation,
            state.index_generation
        );
    }

    #[tokio::test]
    async fn deferred_publication_retains_registration_until_merged() {
        let tmp = tempfile::tempdir().unwrap();
        let store = DiskInferenceCache::new(tmp.path());
        let first = CacheScope::from_canonical_root(Path::new("defer-a"));
        publish(&store, &first, &"a".repeat(64)).await;
        let state = store.accounting_state().await;
        store
            .save_sweep_state(
                Some(first.as_str()),
                1,
                66,
                Some(state.index_generation),
            )
            .await;

        let locks = store.root.join(".locks");
        std::fs::create_dir_all(&locks).unwrap();
        let guard = omni_utils::lock::LockGuard::acquire_exclusive(
            locks.join("accounting.lock"),
        )
        .await
        .unwrap();
        let second = CacheScope::from_canonical_root(Path::new("defer-b"));
        store.add_scope_index(second.as_str()).await;
        let marker = store.root.join(".meta/deferred").join(second.as_str());
        assert!(marker.exists(), "registration was retained as a marker");
        let index =
            std::fs::read_to_string(store.root.join(".meta/scopes")).unwrap();
        assert_eq!(index.lines().filter(|line| is_hash(line)).count(), 1);
        drop(guard);

        assert_eq!(store.ensure_scope_index().await, 2);
        assert!(!marker.exists());
        let index =
            std::fs::read_to_string(store.root.join(".meta/scopes")).unwrap();
        assert_eq!(index.lines().filter(|line| is_hash(line)).count(), 2);
        assert_eq!(
            std::fs::read_to_string(store.root.join(".prune-cursor")).unwrap(),
            "0",
            "merging the deferred registration resets the cursor"
        );
    }

    #[tokio::test]
    async fn index_replacement_requires_cursor_and_state_invalidation() {
        for name in [".prune-cursor", ".prune-state.json"] {
            let tmp = tempfile::tempdir().unwrap();
            let store = DiskInferenceCache::new(tmp.path());
            let scope =
                CacheScope::from_canonical_root(Path::new("write-fail"));
            publish(&store, &scope, &"a".repeat(64)).await;
            let before =
                std::fs::read(store.root.join(".meta/scopes")).unwrap();
            let path = store.root.join(name);
            std::fs::remove_file(&path).unwrap();
            std::fs::create_dir_all(&path).unwrap();
            let replacement = vec!["f".repeat(64)];
            assert!(!store.write_scope_index(&replacement).await);
            let after = std::fs::read(store.root.join(".meta/scopes")).unwrap();
            assert_eq!(
                before, after,
                "index replaced without invalidating {name}"
            );
        }
    }

    #[tokio::test]
    async fn index_replacement_does_not_happen_without_accounting_lock() {
        let tmp = tempfile::tempdir().unwrap();
        let store = DiskInferenceCache::new(tmp.path());
        let scope = CacheScope::from_canonical_root(Path::new("locked-index"));
        publish(&store, &scope, &"a".repeat(64)).await;
        let before = std::fs::read(store.root.join(".meta/scopes")).unwrap();
        let locks = store.root.join(".locks");
        std::fs::create_dir_all(&locks).unwrap();
        let _guard = omni_utils::lock::LockGuard::acquire_exclusive(
            locks.join("accounting.lock"),
        )
        .await
        .unwrap();
        let replacement = vec!["f".repeat(64)];
        assert!(!store.write_scope_index(&replacement).await);
        let after = std::fs::read(store.root.join(".meta/scopes")).unwrap();
        assert_eq!(before, after, "index was replaced without invalidation");
    }

    #[tokio::test]
    async fn concurrent_publish_during_sweep_save_keeps_cursor_zero() {
        let tmp = tempfile::tempdir().unwrap();
        let store = DiskInferenceCache::new(tmp.path());
        let first = CacheScope::from_canonical_root(Path::new("race-a"));
        publish(&store, &first, &"a".repeat(64)).await;
        let state: PruneState = serde_json::from_slice(
            &std::fs::read(store.root.join(".prune-state.json")).unwrap(),
        )
        .unwrap();
        let second = CacheScope::from_canonical_root(Path::new("race-b"));
        let (_, ()) = tokio::join!(
            store.save_sweep_state(
                Some("a"),
                1,
                128,
                Some(state.index_generation),
            ),
            async {
                publish(&store, &second, &"b".repeat(64)).await;
            }
        );
        // The publish may have deferred instead of acquiring accounting.lock,
        // in which case the sweep legitimately commits 128. Merge first; that
        // is the point at which a deferred registration replaces the index.
        assert_eq!(store.ensure_scope_index().await, 2);
        assert_eq!(
            std::fs::read_to_string(store.root.join(".prune-cursor")).unwrap(),
            "0"
        );
        let state: PruneState = serde_json::from_slice(
            &std::fs::read(store.root.join(".prune-state.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(state.scan_offset, 0);
        let _ = store.prune(None).await.unwrap();
        let index =
            std::fs::read_to_string(store.root.join(".meta/scopes")).unwrap();
        let first = index.lines().find(|line| is_hash(line)).unwrap();
        let measured: Vec<String> =
            std::fs::read_dir(store.root.join(".sizes"))
                .unwrap()
                .map(|entry| {
                    entry.unwrap().file_name().to_string_lossy().into_owned()
                })
                .collect();
        assert!(
            measured.contains(&first.to_owned()),
            "the next sweep restarted at the first scope"
        );
    }

    #[tokio::test]
    async fn stale_sweep_generation_discards_its_offset() {
        let tmp = tempfile::tempdir().unwrap();
        let store = DiskInferenceCache::new(tmp.path());
        let first = CacheScope::from_canonical_root(Path::new("gen-a"));
        publish(&store, &first, &"a".repeat(64)).await;
        let state: PruneState = serde_json::from_slice(
            &std::fs::read(store.root.join(".prune-state.json")).unwrap(),
        )
        .unwrap();
        let generation = state.index_generation;
        let committed = store
            .save_sweep_state(Some("a"), 1, 128, Some(generation))
            .await;
        assert_eq!(committed, 128);
        let second = CacheScope::from_canonical_root(Path::new("gen-b"));
        publish(&store, &second, &"b".repeat(64)).await;
        let committed = store
            .save_sweep_state(Some("b"), 1, 256, Some(generation))
            .await;
        assert_eq!(committed, 0, "index changed during the sweep");
        let state: PruneState = serde_json::from_slice(
            &std::fs::read(store.root.join(".prune-state.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(state.scan_offset, 0);
        assert_eq!(
            std::fs::read_to_string(store.root.join(".prune-cursor")).unwrap(),
            "0"
        );
    }

    #[tokio::test]
    async fn sweep_state_does_not_overwrite_a_newer_scope_count() {
        let tmp = tempfile::tempdir().unwrap();
        let store = DiskInferenceCache::new(tmp.path());
        let first = CacheScope::from_canonical_root(Path::new("count-a"));
        publish(&store, &first, &"a".repeat(64)).await;
        let _ = store.save_sweep_state(Some("a"), 1, 0, None).await;
        let second = CacheScope::from_canonical_root(Path::new("count-b"));
        publish(&store, &second, &"b".repeat(64)).await;
        // A sweep that started before the second publish still carries count 1.
        let _ = store.save_sweep_state(Some("b"), 1, 0, None).await;
        let state: PruneState = serde_json::from_slice(
            &std::fs::read(store.root.join(".prune-state.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(state.scope_count, 2);
    }

    #[tokio::test]
    async fn scope_only_prune_reconciles_corrupt_state() {
        let tmp = tempfile::tempdir().unwrap();
        let store = DiskInferenceCache::new(tmp.path());
        let first = CacheScope::from_canonical_root(Path::new("first"));
        let second = CacheScope::from_canonical_root(Path::new("second"));
        publish(&store, &first, &"a".repeat(64)).await;
        publish(&store, &second, &"b".repeat(64)).await;
        for _ in 0..6 {
            let _ = store.prune(None).await.unwrap();
        }
        std::fs::write(store.root.join(".prune-state.json"), b"not json")
            .unwrap();
        let _ = store.prune(Some(&first)).await.unwrap();
        let state: PruneState = serde_json::from_slice(
            &std::fs::read(store.root.join(".prune-state.json")).unwrap(),
        )
        .unwrap();
        let sizes: u64 = std::fs::read_dir(store.root.join(".sizes"))
            .unwrap()
            .map(|entry| {
                std::fs::read_to_string(entry.unwrap().path())
                    .unwrap()
                    .trim()
                    .parse::<u64>()
                    .unwrap()
            })
            .sum();
        assert_eq!(state.total_bytes, sizes);
        assert!(sizes > 0);
    }

    #[tokio::test]
    async fn enumeration_failure_retains_journal_and_retries() {
        let tmp = tempfile::tempdir().unwrap();
        let store = DiskInferenceCache::new(tmp.path());
        let first = CacheScope::from_canonical_root(Path::new("enum-a"));
        let second = CacheScope::from_canonical_root(Path::new("enum-b"));
        for scope in [&first, &second] {
            std::fs::create_dir_all(store.scope_dir(scope)).unwrap();
            std::fs::create_dir_all(store.root.join(".sizes")).unwrap();
            std::fs::write(
                store.root.join(".sizes").join(scope.as_str()),
                b"5",
            )
            .unwrap();
        }
        std::fs::create_dir_all(store.root.join(".meta")).unwrap();
        std::fs::write(
            store.root.join(".meta/accounting.pending"),
            serde_json::to_vec(&PendingAccounting {
                name: first.as_str().to_owned(),
                size: Some(5),
            })
            .unwrap(),
        )
        .unwrap();
        store.set_test_reconcile_fault_after(Some(1));
        assert!(!store.recover_accounting().await);
        assert!(store.root.join(".meta/accounting.pending").exists());
        store.set_test_reconcile_fault_after(None);
        assert!(store.recover_accounting().await);
        assert!(!store.root.join(".meta/accounting.pending").exists());
    }

    #[tokio::test]
    async fn metadata_failure_retains_journal_and_retries() {
        let tmp = tempfile::tempdir().unwrap();
        let store = DiskInferenceCache::new(tmp.path());
        let first = CacheScope::from_canonical_root(Path::new("meta-a"));
        let second = CacheScope::from_canonical_root(Path::new("meta-b"));
        for scope in [&first, &second] {
            std::fs::create_dir_all(store.scope_dir(scope)).unwrap();
            std::fs::create_dir_all(store.root.join(".sizes")).unwrap();
            std::fs::write(
                store.root.join(".sizes").join(scope.as_str()),
                b"5",
            )
            .unwrap();
        }
        std::fs::create_dir_all(store.root.join(".meta")).unwrap();
        std::fs::write(
            store.root.join(".meta/accounting.pending"),
            serde_json::to_vec(&PendingAccounting {
                name: first.as_str().to_owned(),
                size: Some(5),
            })
            .unwrap(),
        )
        .unwrap();

        store.set_test_reconcile_metadata_fault_after(Some(1));
        assert!(!store.recover_accounting().await);
        assert!(store.root.join(".meta/accounting.pending").exists());
        store.set_test_reconcile_metadata_fault_after(None);
        assert!(store.recover_accounting().await);
        assert!(!store.root.join(".meta/accounting.pending").exists());
    }

    #[tokio::test]
    async fn size_directory_read_failure_retains_journal_and_retries() {
        let tmp = tempfile::tempdir().unwrap();
        let store = DiskInferenceCache::new(tmp.path());
        let scope = CacheScope::from_canonical_root(Path::new("dir-fail"));
        std::fs::create_dir_all(store.scope_dir(&scope)).unwrap();
        std::fs::create_dir_all(store.root.join(".meta")).unwrap();
        std::fs::write(store.root.join(".sizes"), b"not a directory").unwrap();
        std::fs::write(
            store.root.join(".meta/accounting.pending"),
            serde_json::to_vec(&PendingAccounting {
                name: scope.as_str().to_owned(),
                size: Some(7),
            })
            .unwrap(),
        )
        .unwrap();
        assert!(!store.recover_accounting().await);
        assert!(store.root.join(".meta/accounting.pending").exists());
        std::fs::remove_file(store.root.join(".sizes")).unwrap();
        std::fs::create_dir_all(store.root.join(".sizes")).unwrap();
        assert!(store.recover_accounting().await);
        assert!(!store.root.join(".meta/accounting.pending").exists());
    }

    #[tokio::test]
    async fn reconcile_failure_retains_journal_and_retry_succeeds() {
        let tmp = tempfile::tempdir().unwrap();
        let store = DiskInferenceCache::new(tmp.path());
        let broken = CacheScope::from_canonical_root(Path::new("broken-size"));
        let pending =
            CacheScope::from_canonical_root(Path::new("pending-size"));
        std::fs::create_dir_all(store.scope_dir(&broken)).unwrap();
        std::fs::create_dir_all(
            store.root.join(".sizes").join(broken.as_str()),
        )
        .unwrap();
        std::fs::create_dir_all(store.root.join(".meta")).unwrap();
        std::fs::write(
            store.root.join(".meta/accounting.pending"),
            serde_json::to_vec(&PendingAccounting {
                name: pending.as_str().to_owned(),
                size: Some(5),
            })
            .unwrap(),
        )
        .unwrap();
        assert!(!store.recover_accounting().await);
        assert!(store.root.join(".meta/accounting.pending").exists());
        std::fs::remove_dir_all(
            store.root.join(".sizes").join(broken.as_str()),
        )
        .unwrap();
        std::fs::write(store.root.join(".sizes").join(broken.as_str()), b"5")
            .unwrap();
        assert!(store.recover_accounting().await);
        assert!(!store.root.join(".meta/accounting.pending").exists());
    }

    #[tokio::test]
    async fn failed_size_removal_keeps_the_journal() {
        let tmp = tempfile::tempdir().unwrap();
        let store = DiskInferenceCache::new(tmp.path());
        let scope = CacheScope::from_canonical_root(Path::new("remove-fail"));
        publish(&store, &scope, &"a".repeat(64)).await;
        let size_path = store.root.join(".sizes").join(scope.as_str());
        let _ = std::fs::remove_file(&size_path);
        std::fs::create_dir_all(&size_path).unwrap();
        std::fs::write(size_path.join("keep"), b"x").unwrap();
        let _ = store.forget_scope_size(scope.as_str()).await;
        assert!(
            store.root.join(".meta/accounting.pending").exists(),
            "journal is retained when size removal fails"
        );
    }

    #[tokio::test]
    async fn failed_replay_blocks_new_accounting_updates() {
        let tmp = tempfile::tempdir().unwrap();
        let store = DiskInferenceCache::new(tmp.path());
        let blocked = CacheScope::from_canonical_root(Path::new("blocked"));
        let other = CacheScope::from_canonical_root(Path::new("other"));
        let size_path = store.root.join(".sizes").join(blocked.as_str());
        std::fs::create_dir_all(&size_path).unwrap();
        std::fs::write(size_path.join("keep"), b"x").unwrap();
        std::fs::create_dir_all(store.root.join(".meta")).unwrap();
        std::fs::write(
            store.root.join(".meta/accounting.pending"),
            serde_json::to_vec(&PendingAccounting {
                name: blocked.as_str().to_owned(),
                size: Some(10),
            })
            .unwrap(),
        )
        .unwrap();
        let _ = store.apply_scope_size(other.as_str(), 20).await;
        let pending: PendingAccounting = serde_json::from_slice(
            &std::fs::read(store.root.join(".meta/accounting.pending"))
                .unwrap(),
        )
        .unwrap();
        assert_eq!(pending.name, blocked.as_str());
        assert!(!store.root.join(".sizes").join(other.as_str()).exists());
    }

    #[tokio::test]
    async fn unreadable_journal_blocks_new_updates() {
        let tmp = tempfile::tempdir().unwrap();
        let store = DiskInferenceCache::new(tmp.path());
        let other = CacheScope::from_canonical_root(Path::new("other"));
        std::fs::create_dir_all(store.root.join(".meta/accounting.pending"))
            .unwrap();
        let _ = store.apply_scope_size(other.as_str(), 20).await;
        assert!(store.root.join(".meta/accounting.pending").is_dir());
        assert!(!store.root.join(".sizes").join(other.as_str()).exists());
    }

    #[tokio::test]
    async fn pending_accounting_repairs_a_stale_aggregate() {
        let tmp = tempfile::tempdir().unwrap();
        let store = DiskInferenceCache::new(tmp.path());
        let scope = CacheScope::from_canonical_root(Path::new("pending"));
        publish(&store, &scope, &"a".repeat(64)).await;
        let _ = store.prune(Some(&scope)).await.unwrap();
        let state_path = store.root.join(".prune-state.json");
        let mut state: PruneState =
            serde_json::from_slice(&std::fs::read(&state_path).unwrap())
                .unwrap();
        state.total_bytes = 0;
        std::fs::write(&state_path, serde_json::to_vec(&state).unwrap())
            .unwrap();
        let size = std::fs::read_to_string(
            store.root.join(".sizes").join(scope.as_str()),
        )
        .unwrap();
        let pending = PendingAccounting {
            name: scope.as_str().to_owned(),
            size: Some(size.trim().parse().unwrap()),
        };
        std::fs::write(
            store.root.join(".meta/accounting.pending"),
            serde_json::to_vec(&pending).unwrap(),
        )
        .unwrap();
        let _ = store.recover_accounting().await;
        let restored: PruneState =
            serde_json::from_slice(&std::fs::read(&state_path).unwrap())
                .unwrap();
        assert_eq!(restored.total_bytes, pending.size.unwrap());
    }

    #[tokio::test]
    async fn fresh_scope_at_the_cap_is_not_counted_twice() {
        let tmp = tempfile::tempdir().unwrap();
        let store = DiskInferenceCache::with_config(
            tmp.path(),
            InferenceCacheConfig {
                max_scopes: 1,
                max_scan_scopes: 1,
                max_global_bytes: 1 << 30,
                stale_scope_age: Duration::from_secs(365 * 24 * 60 * 60),
                ..InferenceCacheConfig::default()
            },
        );
        let scope = CacheScope::from_canonical_root(Path::new("fresh"));
        publish(&store, &scope, &"a".repeat(64)).await;
        let report = store.prune(None).await.unwrap();
        assert_eq!(report.scopes_removed, 0);
        assert!(store.scope_dir(&scope).exists());
    }

    #[tokio::test]
    async fn seven_records_are_pruned_across_repeated_sweeps() {
        let tmp = tempfile::tempdir().unwrap();
        let store = DiskInferenceCache::with_config(
            tmp.path(),
            InferenceCacheConfig {
                max_records: 2,
                max_prune_entries: 2,
                max_scope_bytes: 1 << 30,
                ..InferenceCacheConfig::default()
            },
        );
        let scope = scope(tmp.path());
        for index in 0..7 {
            publish(
                &store,
                &scope,
                &format!("{index:02}")
                    .chars()
                    .chain("a".repeat(62).chars())
                    .collect::<String>(),
            )
            .await;
        }
        for _ in 0..12 {
            let _ = store.prune(Some(&scope)).await.unwrap();
        }
        let mut records = 0usize;
        let records_dir = store.scope_dir(&scope).join("records");
        for bucket in std::fs::read_dir(&records_dir).unwrap() {
            for entry in std::fs::read_dir(bucket.unwrap().path()).unwrap() {
                if is_hash(&entry.unwrap().file_name().to_string_lossy()) {
                    records += 1;
                }
            }
        }
        assert!(records <= 2, "records remaining: {records}");
    }

    #[tokio::test]
    async fn record_cap_scans_across_more_buckets_than_the_window() {
        let tmp = tempfile::tempdir().unwrap();
        let store = DiskInferenceCache::with_config(
            tmp.path(),
            InferenceCacheConfig {
                max_records: 2,
                max_prune_entries: 2,
                max_scope_bytes: 1 << 30,
                ..InferenceCacheConfig::default()
            },
        );
        let scope = scope(tmp.path());
        for index in 0..3 {
            publish(
                &store,
                &scope,
                &format!("{index:02}")
                    .chars()
                    .chain("a".repeat(62).chars())
                    .collect::<String>(),
            )
            .await;
        }
        let report = store.prune(Some(&scope)).await.unwrap();
        assert_eq!(report.records_removed, 1);
    }

    #[tokio::test]
    async fn invalid_utf8_line_is_not_accepted_as_end_of_index() {
        let tmp = tempfile::tempdir().unwrap();
        let store = DiskInferenceCache::new(tmp.path());
        std::fs::create_dir_all(store.root.join(".meta")).unwrap();
        let mut bytes = b"#2\n".to_vec();
        bytes.extend_from_slice("a".repeat(64).as_bytes());
        bytes.push(b'\n');
        bytes.extend_from_slice(&[0xff, 0xfe]);
        bytes.push(b'\n');
        bytes.extend_from_slice("b".repeat(64).as_bytes());
        std::fs::write(store.root.join(".meta/scopes"), bytes).unwrap();
        assert!(store.scope_count_bounded().await.is_none());
    }

    #[tokio::test]
    async fn large_index_header_mismatch_is_detected() {
        let tmp = tempfile::tempdir().unwrap();
        let store = DiskInferenceCache::new(tmp.path());
        std::fs::create_dir_all(store.root.join(".meta")).unwrap();
        let mut index = String::from("#1\n");
        for i in 0..5000 {
            index.push_str(&format!("{i:064x}\n"));
        }
        assert!(index.len() > 256 * 1024);
        std::fs::write(store.root.join(".meta/scopes"), index).unwrap();
        assert!(store.scope_count_bounded().await.is_none());
    }

    #[tokio::test]
    async fn record_cap_counts_beyond_the_prune_window() {
        let tmp = tempfile::tempdir().unwrap();
        let store = DiskInferenceCache::with_config(
            tmp.path(),
            InferenceCacheConfig {
                max_records: 1,
                max_prune_entries: 2,
                max_scope_bytes: 1 << 30,
                ..InferenceCacheConfig::default()
            },
        );
        let scope = scope(tmp.path());
        // Same bucket: the window spends its budget on the bucket and one
        // record, but the second record must still count toward the cap.
        publish(&store, &scope, &"e".repeat(64)).await;
        publish(&store, &scope, &"f".repeat(64)).await;
        let report = store.prune(Some(&scope)).await.unwrap();
        assert_eq!(report.records_removed, 1);
    }

    #[tokio::test]
    async fn corrupt_state_rebuilds_byte_accounting_from_sizes() {
        let tmp = tempfile::tempdir().unwrap();
        let store = DiskInferenceCache::with_config(
            tmp.path(),
            InferenceCacheConfig {
                max_scopes: 100,
                max_scan_scopes: 1,
                max_global_bytes: 1 << 40,
                stale_scope_age: Duration::from_secs(365 * 24 * 60 * 60),
                ..InferenceCacheConfig::default()
            },
        );
        for index in 0..3 {
            let scope = CacheScope::from_canonical_root(Path::new(&format!(
                "corrupt-{index}"
            )));
            publish(&store, &scope, &format!("{}", index + 1).repeat(64)).await;
        }
        for _ in 0..12 {
            let _ = store.prune(None).await.unwrap();
        }
        std::fs::write(store.root.join(".prune-state.json"), b"not json")
            .unwrap();
        let _ = store.prune(None).await.unwrap();
        let state: PruneState = serde_json::from_slice(
            &std::fs::read(store.root.join(".prune-state.json")).unwrap(),
        )
        .unwrap();
        let sizes: u64 = std::fs::read_dir(store.root.join(".sizes"))
            .unwrap()
            .map(|entry| {
                std::fs::read_to_string(entry.unwrap().path())
                    .unwrap()
                    .trim()
                    .parse::<u64>()
                    .unwrap()
            })
            .sum();
        assert_eq!(state.total_bytes, sizes);
        assert!(state.scope_count >= 3);
    }

    #[tokio::test]
    async fn record_cap_removes_all_excess_records_in_one_prune() {
        let tmp = tempfile::tempdir().unwrap();
        let store = DiskInferenceCache::with_config(
            tmp.path(),
            InferenceCacheConfig {
                max_records: 2,
                max_prune_entries: 16,
                max_scope_bytes: 1 << 30,
                ..InferenceCacheConfig::default()
            },
        );
        let scope = scope(tmp.path());
        for index in 0..10 {
            publish(
                &store,
                &scope,
                &format!("{index:02}")
                    .chars()
                    .chain("a".repeat(62).chars())
                    .collect::<String>(),
            )
            .await;
        }
        let report = store.prune(Some(&scope)).await.unwrap();
        assert_eq!(report.records_removed, 8);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn cleanup_index_rejects_paths_outside_the_cache() {
        let tmp = tempfile::tempdir().unwrap();
        let victim = tempfile::tempdir().unwrap();
        std::fs::write(victim.path().join("keep"), b"x").unwrap();
        let store = DiskInferenceCache::new(tmp.path());
        let scope = scope(tmp.path());
        let id = "a".repeat(64);
        let refs = store.scope_dir(&scope).join("refs").join(&id);
        std::fs::create_dir_all(&refs).unwrap();
        let valid = "b".repeat(64);
        let deps = store.scope_dir(&scope).join("deps").join(&valid);
        std::fs::create_dir_all(&deps).unwrap();
        std::fs::write(deps.join(&id), b"").unwrap();
        std::fs::write(
            refs.join("cleanup.index"),
            serde_json::to_vec(&vec![
                victim.path().join("keep").to_string_lossy().into_owned(),
                valid.clone(),
            ])
            .unwrap(),
        )
        .unwrap();
        let mut budget = 16usize;
        let mut cursor = None;
        let (complete, _) = store
            .remove_record_refs(&scope, &id, &mut budget, &mut cursor)
            .await;
        assert!(complete);
        assert!(victim.path().join("keep").exists());
        assert!(!deps.join(&id).exists());
    }

    #[tokio::test]
    async fn legacy_cleanup_index_prevents_unordered_skips() {
        let tmp = tempfile::tempdir().unwrap();
        let store = DiskInferenceCache::new(tmp.path());
        let scope = scope(tmp.path());
        let id = "a".repeat(64);
        let refs = store.scope_dir(&scope).join("refs").join(&id);
        std::fs::create_dir_all(&refs).unwrap();
        let mut hashes: Vec<String> = (0..30)
            .map(|index| format!("{index:02}{}", "b".repeat(62)))
            .collect();
        hashes.sort();
        for hash in &hashes {
            let deps = store.scope_dir(&scope).join("deps").join(hash);
            std::fs::create_dir_all(&deps).unwrap();
            std::fs::write(deps.join(&id), b"").unwrap();
        }
        let mut cursor = None;
        for _ in 0..40 {
            let mut budget = 1usize;
            let (complete, next) = store
                .remove_record_refs(&scope, &id, &mut budget, &mut cursor)
                .await;
            cursor = next;
            if complete {
                break;
            }
        }
        for hash in &hashes {
            assert!(
                !store
                    .scope_dir(&scope)
                    .join("deps")
                    .join(hash)
                    .join(&id)
                    .exists()
            );
        }
    }

    #[tokio::test]
    async fn legacy_cleanup_removes_at_most_the_budget_in_one_pass() {
        let tmp = tempfile::tempdir().unwrap();
        let store = DiskInferenceCache::new(tmp.path());
        let scope = scope(tmp.path());
        let id = "d".repeat(64);
        let refs = store.scope_dir(&scope).join("refs").join(&id);
        std::fs::create_dir_all(&refs).unwrap();
        let mut hashes: Vec<String> = (0..5)
            .map(|index| format!("{index:02}{}", "e".repeat(62)))
            .collect();
        hashes.sort();
        for hash in &hashes {
            let deps = store.scope_dir(&scope).join("deps").join(hash);
            std::fs::create_dir_all(&deps).unwrap();
            std::fs::write(deps.join(&id), b"").unwrap();
        }
        let mut budget = 1usize;
        let mut cursor = None;
        let (complete, next) = store
            .remove_record_refs(&scope, &id, &mut budget, &mut cursor)
            .await;
        assert!(!complete);
        assert!(next.is_some());
        let remaining = hashes
            .iter()
            .filter(|hash| {
                store
                    .scope_dir(&scope)
                    .join("deps")
                    .join(hash)
                    .join(&id)
                    .exists()
            })
            .count();
        assert_eq!(remaining, 4, "exactly one posting was removed");
    }

    #[tokio::test]
    async fn legacy_cleanup_resumes_past_the_budget_for_multiple_records() {
        let tmp = tempfile::tempdir().unwrap();
        let store = DiskInferenceCache::new(tmp.path());
        let scope = scope(tmp.path());
        let ids = ["c".repeat(64), "e".repeat(64)];
        let mut hashes: Vec<String> = (0..5)
            .map(|index| format!("{index:02}{}", "d".repeat(62)))
            .collect();
        hashes.sort();
        for id in &ids {
            let refs = store.scope_dir(&scope).join("refs").join(id);
            std::fs::create_dir_all(&refs).unwrap();
            for hash in &hashes {
                let deps = store.scope_dir(&scope).join("deps").join(hash);
                std::fs::create_dir_all(&deps).unwrap();
                std::fs::write(deps.join(id), b"").unwrap();
            }
            store.add_pending_cleanup(&scope, id, None).await;
        }
        for _ in 0..10 {
            let mut budget = 2usize;
            store.resume_pending_cleanup(&scope, &mut budget).await;
        }
        for id in &ids {
            assert!(!store.scope_dir(&scope).join("refs").join(id).exists());
            for hash in &hashes {
                assert!(
                    !store
                        .scope_dir(&scope)
                        .join("deps")
                        .join(hash)
                        .join(id)
                        .exists()
                );
            }
        }
    }

    #[tokio::test]
    async fn manifest_cleanup_resumes_past_the_budget() {
        let tmp = tempfile::tempdir().unwrap();
        let store = DiskInferenceCache::new(tmp.path());
        let scope = scope(tmp.path());
        let id = "a".repeat(64);
        let refs = store.scope_dir(&scope).join("refs").join(&id);
        std::fs::create_dir_all(&refs).unwrap();
        let hashes: Vec<String> = (0..5)
            .map(|index| format!("{index:02}{}", "b".repeat(62)))
            .collect();
        std::fs::write(
            refs.join("deps.json"),
            serde_json::to_vec(&hashes).unwrap(),
        )
        .unwrap();
        for hash in &hashes {
            let deps = store.scope_dir(&scope).join("deps").join(hash);
            std::fs::create_dir_all(&deps).unwrap();
            std::fs::write(deps.join(&id), b"").unwrap();
        }
        let mut cursor = None;
        let mut complete = false;
        for _ in 0..5 {
            let mut budget = 2usize;
            let (done, next) = store
                .remove_record_refs(&scope, &id, &mut budget, &mut cursor)
                .await;
            cursor = next;
            if done {
                complete = true;
                break;
            }
        }
        assert!(complete);
        assert!(!refs.exists());
        for hash in &hashes {
            assert!(
                !store
                    .scope_dir(&scope)
                    .join("deps")
                    .join(hash)
                    .join(&id)
                    .exists()
            );
        }
    }

    #[tokio::test]
    async fn lookup_charges_bodies_that_fail_validation() {
        let tmp = tempfile::tempdir().unwrap();
        let store = DiskInferenceCache::new(tmp.path());
        let scope = scope(tmp.path());
        let hash = "7".repeat(64);
        let valid_body = b"valid";
        let corrupt_body = b"bad!!";
        let valid_header = header(&hash, valid_body);
        let corrupt_header = header(&hash, corrupt_body);
        for (header, body) in [
            (&valid_header, valid_body.as_slice()),
            (&corrupt_header, corrupt_body.as_slice()),
        ] {
            store
                .publish(PublishRequest {
                    scope: &scope,
                    lookup_hash: &hash,
                    header,
                    body,
                    evidence_paths: &[],
                })
                .await
                .unwrap();
        }
        let records = store.scope_dir(&scope).join("records");
        'corrupt: for bucket in std::fs::read_dir(&records).unwrap() {
            for record in std::fs::read_dir(bucket.unwrap().path()).unwrap() {
                let dir = record.unwrap().path();
                if std::fs::read(dir.join("record.json")).unwrap()
                    == corrupt_body
                {
                    std::fs::write(dir.join("record.json"), b"zz").unwrap();
                    break 'corrupt;
                }
            }
        }
        let mut one = lookup(&scope, &hash);
        one.max_total_bytes = corrupt_body.len() as u64;
        assert!(
            store.lookup(one).await.unwrap().is_empty(),
            "the rejected body consumed the allowance"
        );
        let mut both = lookup(&scope, &hash);
        both.max_total_bytes = (corrupt_body.len() + valid_body.len()) as u64;
        let found = store.lookup(both).await.unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].body, valid_body);
    }

    #[tokio::test]
    async fn global_prune_rotates_past_the_scan_window() {
        let tmp = tempfile::tempdir().unwrap();
        let store = DiskInferenceCache::with_config(
            tmp.path(),
            InferenceCacheConfig {
                max_scopes: 1,
                max_scan_scopes: 1,
                max_global_bytes: 1 << 30,
                stale_scope_age: Duration::from_secs(60 * 60 * 24 * 365),
                ..InferenceCacheConfig::default()
            },
        );
        for i in 0..3 {
            let scope = CacheScope::from_canonical_root(Path::new(&format!(
                "scope-{i}"
            )));
            publish(&store, &scope, &format!("{}", i + 1).repeat(64)).await;
        }
        for _ in 0..12 {
            let _ = store.prune(None).await.unwrap();
        }
        let remaining = std::fs::read_dir(&store.root)
            .unwrap()
            .filter_map(|entry| {
                let entry = entry.ok()?;
                let name = entry.file_name().to_string_lossy().into_owned();
                (!name.starts_with('.')).then_some(entry)
            })
            .count();
        assert!(remaining <= 1, "remaining scopes: {remaining}");
    }

    #[async_trait::async_trait]
    impl InferenceLockSys for system_traits::impls::InMemorySys {
        type Guard = ();

        async fn acquire_exclusive(
            &self,
            _path: PathBuf,
        ) -> std::io::Result<Self::Guard> {
            Ok(())
        }

        async fn try_acquire_exclusive(
            &self,
            _path: PathBuf,
        ) -> std::io::Result<Option<Self::Guard>> {
            Ok(Some(()))
        }
    }

    #[tokio::test]
    async fn store_runs_over_an_in_memory_system() {
        use system_traits::impls::InMemorySys;

        use system_traits::FsCreateDirAllAsync as _;

        let sys = InMemorySys::new_with_cwd("/workspace");
        sys.fs_create_dir_all_async("/workspace/cache")
            .await
            .unwrap();
        let store = DiskInferenceCache::with_sys("/workspace/cache", sys);
        let scope = CacheScope::from_canonical_root(Path::new("/workspace"));
        let body = br#"{"ok":true}"#;
        let header = header(&"9".repeat(64), body);
        store
            .publish(PublishRequest {
                scope: &scope,
                lookup_hash: &"9".repeat(64),
                header: &header,
                body,
                evidence_paths: &[],
            })
            .await
            .unwrap();

        let found =
            store.lookup(lookup(&scope, &"9".repeat(64))).await.unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].body, body);
    }

    #[tokio::test]
    async fn inference_dir_is_internal_to_the_task_cache() {
        assert!(crate::storage::is_internal_entry(INFERENCE_DIR));
        assert!(crate::storage::is_internal_entry(&format!(
            "{INFERENCE_DIR}/v1"
        )));
    }
}
