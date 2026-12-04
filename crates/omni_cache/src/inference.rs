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
    collections::BTreeSet,
    io,
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use system_traits::{
    FsMetadataAsync as _, FsMetadataValue as _, FsReadDirAsync as _,
    FsRemoveDirAllAsync as _, FsRemoveFileAsync as _, impls::RealSys,
};

use crate::storage::{
    publish_staged_dir, read_bounded, reclaim_stale_staging_dirs,
    staging_dir_for, write_atomic,
};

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
}

#[async_trait]
pub trait InferenceCache: Send + Sync {
    /// Return candidates whose header matches the request, most recent first.
    async fn lookup(
        &self,
        request: LookupRequest<'_>,
    ) -> Result<Vec<CacheCandidate>, CacheIoError>;

    /// Publish one complete record. A failure never exposes an incomplete
    /// record or index entry.
    async fn publish(
        &self,
        request: PublishRequest<'_>,
    ) -> Result<(), CacheIoError>;

    /// Prune one scope, or every scope when `scope` is `None`.
    async fn prune(
        &self,
        scope: Option<&CacheScope>,
    ) -> Result<PruneReport, CacheIoError>;

    /// Mark a scope as recently used, even on a cache-only pass.
    async fn touch(&self, scope: &CacheScope) -> Result<(), CacheIoError>;
}

#[derive(Debug, Clone)]
pub struct DiskInferenceCache {
    root: PathBuf,
    config: InferenceCacheConfig,
}

impl DiskInferenceCache {
    pub fn new(cache_dir: impl Into<PathBuf>) -> Self {
        Self::with_config(cache_dir, InferenceCacheConfig::default())
    }

    pub fn with_config(
        cache_dir: impl Into<PathBuf>,
        config: InferenceCacheConfig,
    ) -> Self {
        Self {
            root: cache_dir.into().join(INFERENCE_DIR).join(FORMAT_DIR),
            config,
        }
    }

    pub fn config(&self) -> &InferenceCacheConfig {
        &self.config
    }

    fn scope_dir(&self, scope: &CacheScope) -> PathBuf {
        self.root.join(scope.as_str())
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
        tokio::fs::create_dir_all(&dir).await?;
        write_atomic(
            &RealSys,
            &dir.join(".last-used"),
            &now_nanos().to_le_bytes(),
        )
        .await
    }
}

#[async_trait]
impl InferenceCache for DiskInferenceCache {
    async fn lookup(
        &self,
        request: LookupRequest<'_>,
    ) -> Result<Vec<CacheCandidate>, CacheIoError> {
        if request.max_candidates == 0 || request.max_body_bytes == 0 {
            return Ok(Vec::new());
        }
        let index_path = self.index_path(request.scope, request.lookup_hash);
        let index_bytes = match read_bounded(
            &index_path,
            self.config.max_index_bytes,
        )
        .await
        {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(Vec::new());
            }
            Err(error) => return Err(error.into()),
        };
        let index: IndexRecord = match serde_json::from_slice(&index_bytes) {
            Ok(index) => index,
            Err(_) => return Ok(Vec::new()),
        };
        let max_candidates = request
            .max_candidates
            .min(self.config.max_candidates)
            .min(index.candidates.len());
        let mut out = Vec::new();
        let mut total = 0u64;
        for record_id in index.candidates.into_iter().take(max_candidates) {
            if !is_hash(&record_id) {
                continue;
            }
            let dir = self.record_dir(request.scope, &record_id);
            let header_bytes = match read_bounded(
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
            if header.format != request.format
                || header.host_impl != request.host_impl
                || header.lookup_hash != request.lookup_hash
                || header.body_len > request.max_body_bytes
                || header.body_len > self.config.max_record_bytes
            {
                continue;
            }
            if total.saturating_add(header.body_len) > request.max_total_bytes {
                break;
            }
            let body =
                match read_bounded(&dir.join("record.json"), header.body_len)
                    .await
                {
                    Ok(body) => body,
                    Err(_) => continue,
                };
            if body.len() as u64 != header.body_len
                || digest_hex(&body) != header.body_hash
            {
                continue;
            }
            total = total.saturating_add(body.len() as u64);
            out.push(CacheCandidate { header, body });
        }
        Ok(out)
    }

    async fn publish(
        &self,
        request: PublishRequest<'_>,
    ) -> Result<(), CacheIoError> {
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

        let record_id = record_id(&header_bytes, request.body);
        let final_dir = self.record_dir(request.scope, &record_id);
        let staging = staging_dir_for(&final_dir);
        let sys = RealSys;
        tokio::fs::create_dir_all(&staging).await?;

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
        let _ = write_atomic(
            &sys,
            &self
                .scope_dir(request.scope)
                .join("refs")
                .join(&record_id)
                .join(request.lookup_hash),
            &[],
        )
        .await;

        self.update_index(request.scope, request.lookup_hash, &record_id)
            .await?;

        // Postings and the last-used marker are best effort: they support
        // inspection/pruning and must never invalidate a published record.
        for path in request.evidence_paths {
            let postings = self
                .scope_dir(request.scope)
                .join("deps")
                .join(digest_hex(path.as_bytes()));
            let _ = write_atomic(&sys, &postings.join(&record_id), &[]).await;
        }
        let _ = self.touch_scope(request.scope).await;
        Ok(())
    }

    async fn prune(
        &self,
        scope: Option<&CacheScope>,
    ) -> Result<PruneReport, CacheIoError> {
        if let Some(scope) = scope {
            return self.prune_scope(scope).await;
        }

        let sys = RealSys;
        let _guard = omni_utils::lock::LockGuard::acquire_exclusive(
            self.root.join(".locks").join("prune.lock"),
        )
        .await?;

        let mut report = PruneReport::default();
        let mut scopes = Vec::new();
        let mut total = 0u64;
        let mut entries = match sys.fs_read_dir_async(&self.root).await {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(report);
            }
            Err(error) => return Err(error.into()),
        };
        for entry in entries.drain(..).take(self.config.max_scan_scopes) {
            let name =
                entry.file_name().map(|n| n.to_string_lossy().into_owned());
            let Some(name) = name else { continue };
            if name.starts_with('.') {
                continue;
            }
            let size = dir_size(&sys, &entry).await;
            total = total.saturating_add(size);
            let modified = last_used(&sys, &entry).await;
            scopes.push((entry, size, modified));
        }

        let now = SystemTime::now();
        scopes.sort_by_key(|(_, _, modified)| *modified);
        for (path, size, modified) in &scopes {
            let stale = now
                .duration_since(*modified)
                .map(|age| age >= self.config.stale_scope_age)
                .unwrap_or(false);
            let over_count = scopes.len() > self.config.max_scopes;
            let over_bytes = total > self.config.max_global_bytes;
            if (stale || over_count || over_bytes)
                && sys.fs_remove_dir_all_async(path).await.is_ok()
            {
                report.scopes_removed += 1;
                report.bytes_removed =
                    report.bytes_removed.saturating_add(*size);
                total = total.saturating_sub(*size);
            }
        }

        // Enforce each remaining scope's own cap, bounded by max_scan_scopes.
        for (path, _, _) in scopes.iter().take(self.config.max_scan_scopes) {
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

impl DiskInferenceCache {
    async fn update_index(
        &self,
        scope: &CacheScope,
        lookup: &str,
        record_id: &str,
    ) -> io::Result<()> {
        let path = self.index_path(scope, lookup);
        if let Some(parent) = path.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        let mut index =
            match read_bounded(&path, self.config.max_index_bytes).await {
                Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_default(),
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    IndexRecord::default()
                }
                Err(error) => return Err(error),
            };
        index.candidates.retain(|candidate| candidate != record_id);
        index.candidates.insert(0, record_id.to_owned());
        index.candidates.truncate(self.config.max_candidates.max(1));
        let bytes = serde_json::to_vec(&index)
            .map_err(|error| io::Error::other(error.to_string()))?;
        write_atomic(&RealSys, &path, &bytes).await
    }

    async fn prune_scope(
        &self,
        scope: &CacheScope,
    ) -> Result<PruneReport, CacheIoError> {
        let _guard = omni_utils::lock::LockGuard::acquire_exclusive(
            self.scope_dir(scope).join(".locks").join("prune.lock"),
        )
        .await?;
        self.prune_scope_unlocked(scope).await
    }

    async fn prune_scope_unlocked(
        &self,
        scope: &CacheScope,
    ) -> Result<PruneReport, CacheIoError> {
        let sys = RealSys;
        let records_dir = self.scope_dir(scope).join("records");
        let mut report = PruneReport::default();
        let mut records = Vec::new();
        let mut total = 0u64;
        let mut buckets = match sys.fs_read_dir_async(&records_dir).await {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(report);
            }
            Err(error) => return Err(error.into()),
        };
        for bucket in buckets.drain(..).take(self.config.max_prune_entries) {
            let mut entries = match sys.fs_read_dir_async(&bucket).await {
                Ok(entries) => entries,
                Err(_) => continue,
            };
            for entry in entries.drain(..).take(self.config.max_prune_entries) {
                let name = entry
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned());
                let Some(name) = name else { continue };
                if name.starts_with('.') {
                    continue;
                }
                let size = dir_size(&sys, &entry).await;
                total = total.saturating_add(size);
                let modified = last_used(&sys, &entry).await;
                records.push((entry, size, modified));
            }
        }
        records.sort_by_key(|(_, _, modified)| *modified);
        let now = SystemTime::now();
        let mut keep = records.len();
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
                if let Some(id) =
                    path.file_name().and_then(|name| name.to_str())
                {
                    self.remove_record_refs(scope, id).await;
                }
            }
        }
        self.rebuild_indexes(scope).await;
        reclaim_stale_staging_dirs(
            &sys,
            &self.scope_dir(scope).join("records"),
            Duration::from_secs(60 * 60),
        )
        .await;
        Ok(report)
    }

    async fn remove_record_refs(&self, scope: &CacheScope, id: &str) {
        let sys = RealSys;
        let _ = sys
            .fs_remove_file_async(self.scope_dir(scope).join("refs").join(id))
            .await;
        let deps = self.scope_dir(scope).join("deps");
        let Ok(buckets) = sys.fs_read_dir_async(&deps).await else {
            return;
        };
        for bucket in buckets {
            let _ = sys.fs_remove_file_async(bucket.join(id)).await;
        }
    }

    async fn rebuild_indexes(&self, scope: &CacheScope) {
        let sys = RealSys;
        let lookup = self.scope_dir(scope).join("lookup");
        let Ok(buckets) = sys.fs_read_dir_async(&lookup).await else {
            return;
        };
        for bucket in buckets {
            let Ok(entries) = sys.fs_read_dir_async(&bucket).await else {
                continue;
            };
            for entry in entries {
                let path = entry.join("index.json");
                let Ok(bytes) =
                    read_bounded(&path, self.config.max_index_bytes).await
                else {
                    continue;
                };
                let Ok(mut index) =
                    serde_json::from_slice::<IndexRecord>(&bytes)
                else {
                    continue;
                };
                let before = index.candidates.len();
                let mut kept = Vec::with_capacity(before);
                for candidate in index.candidates {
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
                if kept.len() != before {
                    index.candidates = kept;
                    if let Ok(bytes) = serde_json::to_vec(&index) {
                        let _ = write_atomic(&sys, &path, &bytes).await;
                    }
                }
            }
        }
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct IndexRecord {
    #[serde(default)]
    candidates: Vec<String>,
}

fn bucket(hash: &str) -> &str {
    hash.get(..2).unwrap_or("00")
}

fn is_hash(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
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

async fn dir_size(sys: &RealSys, path: &Path) -> u64 {
    let mut total = 0u64;
    let Ok(mut entries) = sys.fs_read_dir_async(path).await else {
        return total;
    };
    for entry in entries.drain(..) {
        if let Ok(meta) = sys.fs_symlink_metadata_async(&entry).await {
            if meta.file_type().is_dir() {
                // One bounded level is enough for a record directory; this is
                // accounting, not a recursive walk.
                if let Ok(mut inner) = sys.fs_read_dir_async(&entry).await {
                    for child in inner.drain(..) {
                        if let Ok(meta) =
                            sys.fs_symlink_metadata_async(&child).await
                        {
                            total = total.saturating_add(meta.len());
                        }
                    }
                }
            } else {
                total = total.saturating_add(meta.len());
            }
        }
    }
    total
}

async fn last_used(sys: &RealSys, path: &Path) -> SystemTime {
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
    entries: std::sync::Mutex<
        std::collections::BTreeMap<String, Vec<CacheCandidate>>,
    >,
    published: std::sync::Mutex<BTreeSet<String>>,
}

#[async_trait]
impl InferenceCache for MemoryInferenceCache {
    async fn lookup(
        &self,
        request: LookupRequest<'_>,
    ) -> Result<Vec<CacheCandidate>, CacheIoError> {
        Ok(self
            .entries
            .lock()
            .expect("memory cache poisoned")
            .get(request.lookup_hash)
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .filter(|candidate| {
                candidate.header.format == request.format
                    && candidate.header.host_impl == request.host_impl
            })
            .take(request.max_candidates.min(4))
            .collect())
    }

    async fn publish(
        &self,
        request: PublishRequest<'_>,
    ) -> Result<(), CacheIoError> {
        if request.header.body_len != request.body.len() as u64
            || request.header.body_hash != digest_hex(request.body)
        {
            return Err(CacheIoError::InvalidRequest(
                "header does not match the body".into(),
            ));
        }
        self.entries
            .lock()
            .expect("memory cache poisoned")
            .entry(request.lookup_hash.to_owned())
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
        _scope: Option<&CacheScope>,
    ) -> Result<PruneReport, CacheIoError> {
        let removed = self.entries.lock().expect("memory cache poisoned").len();
        self.entries.lock().expect("memory cache poisoned").clear();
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

    fn lookup<'a>(scope: &'a CacheScope, hash: &'a str) -> LookupRequest<'a> {
        LookupRequest {
            scope,
            format: 1,
            host_impl: "host-1",
            lookup_hash: hash,
            max_candidates: 4,
            max_body_bytes: 1 << 20,
            max_total_bytes: 4 << 20,
        }
    }

    #[tokio::test]
    async fn publish_and_lookup_round_trip() {
        let tmp = tempfile::tempdir().unwrap();
        let store = DiskInferenceCache::new(tmp.path());
        let scope = scope(tmp.path());
        let body = br#"{"ok":true}"#;
        let header = header(1, "host-1", "lookup-1", body);
        store
            .publish(PublishRequest {
                scope: &scope,
                lookup_hash: "lookup-1",
                header: &header,
                body,
                evidence_paths: &["package.json".into()],
            })
            .await
            .unwrap();

        let found = store.lookup(lookup(&scope, "lookup-1")).await.unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].body, body);
        assert_eq!(found[0].header, header);
        assert!(
            store
                .lookup(lookup(&scope, "other"))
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
        let header = header(1, "host-1", "lookup", body);
        store
            .publish(PublishRequest {
                scope: &scope,
                lookup_hash: "lookup",
                header: &header,
                body,
                evidence_paths: &[],
            })
            .await
            .unwrap();

        let mut request = lookup(&scope, "lookup");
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
                .lookup(lookup(&scope, "lookup"))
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
        let header = header(1, "host-1", "lookup", body);
        let error = store
            .publish(PublishRequest {
                scope: &scope,
                lookup_hash: "lookup",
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
        let header = header(1, "host-1", "lookup", body);
        store
            .publish(PublishRequest {
                scope: &a,
                lookup_hash: "lookup",
                header: &header,
                body,
                evidence_paths: &[],
            })
            .await
            .unwrap();
        assert!(store.lookup(lookup(&b, "lookup")).await.unwrap().is_empty());
        assert_eq!(store.lookup(lookup(&a, "lookup")).await.unwrap().len(), 1);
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
        for (hash, body) in [("a", b"one".as_slice()), ("b", b"two".as_slice())]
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
        let mut found = store.lookup(lookup(&scope, "a")).await.unwrap();
        found.extend(store.lookup(lookup(&scope, "b")).await.unwrap());
        assert_eq!(found.len(), 1);
    }

    #[tokio::test]
    async fn memory_store_round_trips_and_tracks_publication() {
        let store = MemoryInferenceCache::default();
        let scope = CacheScope::from_canonical_root(Path::new("/w"));
        let body = b"body";
        let header = header(1, "host-1", "lookup", body);
        store
            .publish(PublishRequest {
                scope: &scope,
                lookup_hash: "lookup",
                header: &header,
                body,
                evidence_paths: &[],
            })
            .await
            .unwrap();
        assert_eq!(
            store.lookup(lookup(&scope, "lookup")).await.unwrap().len(),
            1
        );
        assert_eq!(store.published_keys(), vec!["lookup".to_owned()]);
    }
}
