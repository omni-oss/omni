use std::io;
use std::path::{Path, PathBuf};

use maps::UnorderedMap;
use omni_generator_configurations::OmniPath;
use omni_migration::MigrationGuard;
use serde::Serialize;
use sets::UnorderedSet;
use system_traits::{
    BaseFsOpen, FsCreateDirAllAsync, FsFileLock, FsMetadataAsync, FsOpen,
    FsReadAsync, FsRemoveFile, FsRename, OpenOptions,
};
use tokio::sync::Mutex;
use value_bag::{OwnedValueBag, ValueBag};

use crate::migration;

#[derive(Debug, Default)]
pub struct GenSession {
    inner: Mutex<GenSessionData>,
}

#[derive(Debug, Default, Clone, PartialEq)]
struct GenSessionData {
    generators: UnorderedMap<String, DataImpl>,
    shared: DataImpl,
}

impl GenSession {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(GenSessionData::default()),
        }
    }

    pub fn with_restored(
        generator_name: impl Into<String>,
        targets: UnorderedMap<String, OmniPath>,
        inputs: UnorderedMap<String, serde_json::Value>,
    ) -> Self {
        let generators = UnorderedMap::from_iter([(
            generator_name.into(),
            DataImpl { inputs, targets },
        )]);
        Self {
            inner: Mutex::new(GenSessionData {
                generators,
                shared: DataImpl::default(),
            }),
        }
    }

    pub async fn from_disk<TPath, TSys>(
        path: TPath,
        sys: &TSys,
    ) -> Result<Self, omni_file_data_serde::Error>
    where
        TSys: FsReadAsync + Send + Sync,
        TPath: AsRef<Path>,
    {
        // A session whose chain sidecar names another store is not a generator
        // session, even when its body would parse. Refuse before reading it so
        // callers never treat a foreign document as this workspace's session.
        check_chain(path.as_ref(), sys).await?;
        let result: SessionFile = read_session(path, sys).await?;
        let SessionFileV1_0_0 {
            generators, shared, ..
        } = result.into_v1();

        Ok(Self {
            inner: Mutex::new(GenSessionData { generators, shared }),
        })
    }
}

impl GenSession {
    pub async fn set_target(
        &self,
        generator: impl Into<String>,
        key: impl Into<String>,
        value: impl Into<OmniPath>,
    ) {
        self.inner
            .lock()
            .await
            .generators
            .entry(generator.into())
            .or_insert_with(DataImpl::default)
            .targets
            .insert(key.into(), value.into());
    }

    pub async fn get_target(
        &self,
        generator: impl AsRef<str>,
        key: impl AsRef<str>,
    ) -> Option<OmniPath> {
        self.inner
            .lock()
            .await
            .generators
            .get(generator.as_ref())
            .and_then(|d| d.targets.get(key.as_ref()))
            .cloned()
    }

    pub async fn set_input_raw(
        &self,
        generator: impl Into<String>,
        key: impl Into<String>,
        value: impl Into<serde_json::Value>,
    ) {
        self.inner
            .lock()
            .await
            .generators
            .entry(generator.into())
            .or_insert_with(DataImpl::default)
            .inputs
            .insert(key.into(), value.into());
    }

    pub async fn set_input(
        &self,
        generator: impl Into<String>,
        key: impl Into<String>,
        value: impl Serialize,
    ) -> Result<(), serde_json::Error> {
        self.inner
            .lock()
            .await
            .generators
            .entry(generator.into())
            .or_insert_with(DataImpl::default)
            .inputs
            .insert(key.into(), serde_json::to_value(value)?);
        Ok(())
    }

    pub async fn get_input_raw(
        &self,
        generator: impl AsRef<str>,
        key: impl AsRef<str>,
    ) -> Option<serde_json::Value> {
        self.inner
            .lock()
            .await
            .generators
            .get(generator.as_ref())
            .and_then(|d| d.inputs.get(key.as_ref()))
            .cloned()
    }

    pub async fn get_input<T: serde::de::DeserializeOwned>(
        &self,
        generator: impl AsRef<str>,
        key: impl AsRef<str>,
    ) -> Option<Result<T, serde_json::Error>> {
        self.inner
            .lock()
            .await
            .generators
            .get(generator.as_ref())
            .and_then(|d| d.inputs.get(key.as_ref()))
            .map(|p| serde_json::from_value(p.clone()))
    }

    pub async fn set_inputs_raw(
        &self,
        generator: impl Into<String>,
        inputs: UnorderedMap<String, serde_json::Value>,
    ) {
        self.inner
            .lock()
            .await
            .generators
            .entry(generator.into())
            .or_insert_with(DataImpl::default)
            .inputs = inputs;
    }

    pub async fn set_inputs(
        &self,
        generator: impl Into<String>,
        inputs: UnorderedMap<String, impl Serialize>,
    ) -> Result<(), serde_json::Error> {
        let mut transformed = UnorderedMap::default();
        for (key, value) in inputs {
            transformed.insert(key, serde_json::to_value(value)?);
        }

        self.set_inputs_raw(generator, transformed).await;

        Ok(())
    }

    pub async fn set_targets(
        &self,
        generator: impl Into<String>,
        targets: UnorderedMap<String, OmniPath>,
    ) {
        self.inner
            .lock()
            .await
            .generators
            .entry(generator.into())
            .or_insert_with(DataImpl::default)
            .targets = targets;
    }

    pub async fn merge(&self, other: GenSession) {
        let mut inner = self.inner.lock().await;
        let other = other.inner.lock().await;

        for (generator, other_data) in other.generators.iter() {
            let data = inner
                .generators
                .entry(generator.clone())
                .or_insert_with(DataImpl::default);
            data.targets.extend(other_data.targets.clone());
            data.inputs.extend(other_data.inputs.clone());
        }
    }

    /// Collapse the shared block and this generator's specific entry into one
    /// `DataImpl`, with the generator-specific values overriding shared.
    pub async fn resolved_for(&self, generator: impl AsRef<str>) -> DataImpl {
        let inner = self.inner.lock().await;
        let mut resolved = inner.shared.clone();
        if let Some(specific) = inner.generators.get(generator.as_ref()) {
            resolved.targets.extend(specific.targets.clone());
            resolved.inputs.extend(specific.inputs.clone());
        }
        resolved
    }

    /// Clone the shared block on its own (used to seed the baseline with the
    /// output directory file's own shared values).
    pub async fn shared_dataimpl(&self) -> DataImpl {
        self.inner.lock().await.shared.clone()
    }

    /// Fold a resolved `DataImpl` into this generator's entry, with the incoming
    /// (deeper) values overriding what is already present.
    pub async fn overlay_generator(
        &self,
        generator: impl Into<String>,
        data: DataImpl,
    ) {
        let mut inner = self.inner.lock().await;
        let entry = inner
            .generators
            .entry(generator.into())
            .or_insert_with(DataImpl::default);
        entry.targets.extend(data.targets);
        entry.inputs.extend(data.inputs);
    }

    pub async fn set_shared_target(
        &self,
        key: impl Into<String>,
        value: impl Into<OmniPath>,
    ) {
        self.inner
            .lock()
            .await
            .shared
            .targets
            .insert(key.into(), value.into());
    }

    pub async fn set_shared_input_raw(
        &self,
        key: impl Into<String>,
        value: impl Into<serde_json::Value>,
    ) {
        self.inner
            .lock()
            .await
            .shared
            .inputs
            .insert(key.into(), value.into());
    }

    pub async fn get_shared_target(
        &self,
        key: impl AsRef<str>,
    ) -> Option<OmniPath> {
        self.inner
            .lock()
            .await
            .shared
            .targets
            .get(key.as_ref())
            .cloned()
    }

    pub async fn get_shared_input_raw(
        &self,
        key: impl AsRef<str>,
    ) -> Option<serde_json::Value> {
        self.inner
            .lock()
            .await
            .shared
            .inputs
            .get(key.as_ref())
            .cloned()
    }

    pub async fn restore_targets(
        &self,
        generator: impl AsRef<str>,
        targets: &mut UnorderedMap<String, OmniPath>,
        override_existing: bool,
    ) {
        let inner = self.inner.lock().await;
        let data = inner.generators.get(generator.as_ref()).map(|d| &d.targets);

        if let Some(data) = data {
            for (k, v) in data {
                if override_existing || !targets.contains_key(k) {
                    targets.insert(k.clone(), v.clone());
                }
            }
        }
    }

    pub async fn restore_inputs(
        &self,
        generator: impl AsRef<str>,
        inputs: &mut UnorderedMap<String, serde_json::Value>,
        override_existing: bool,
    ) {
        let inner = self.inner.lock().await;
        let data = inner.generators.get(generator.as_ref()).map(|d| &d.inputs);

        if let Some(data) = data {
            for (k, v) in data {
                if override_existing || !inputs.contains_key(k) {
                    inputs.insert(k.clone(), v.clone());
                }
            }
        }
    }

    pub async fn restore_inputs_as_value_bag(
        &self,
        generator: impl AsRef<str>,
        inputs: &mut UnorderedMap<String, OwnedValueBag>,
        override_existing: bool,
    ) {
        let inner = self.inner.lock().await;
        let data = inner.generators.get(generator.as_ref()).map(|d| &d.inputs);

        if let Some(data) = data {
            for (k, v) in data {
                if override_existing || !inputs.contains_key(k) {
                    inputs.insert(
                        k.clone(),
                        ValueBag::capture_serde1(v).to_owned(),
                    );
                }
            }
        }
    }

    /// Persist this session to `path`.
    ///
    /// The write takes the session guard (`<path>.lock`) exclusively, publishes
    /// the document atomically, and then writes the additive chain sidecar.
    /// A failure leaves the previous session byte-for-byte; see the module
    /// docs on [`crate::migration`] for the guard and lock order.
    pub async fn write_to_disk<TPath, TSys>(
        &self,
        path: TPath,
        sys: &TSys,
    ) -> Result<(), omni_file_data_serde::Error>
    where
        TSys: FsCreateDirAllAsync
            + FsMetadataAsync
            + FsOpen
            + FsReadAsync
            + FsRemoveFile
            + FsRename
            + Clone
            + Send
            + Sync
            + 'static,
        <TSys as BaseFsOpen>::File: FsFileLock + Send + 'static,
        TPath: AsRef<Path>,
    {
        let path = path.as_ref();
        create_session_dir(path, sys).await?;
        let guard = acquire_session_guard(sys, path).await?;
        // Validate any existing document before replacing it: a malformed,
        // foreign or unknown-version session must not be silently overwritten.
        let _ = SessionFile::load_or_default(path, sys).await?;
        let inner = self.inner.lock().await;
        let out = SessionFile::V1_0_0(SessionFileV1_0_0 {
            root: false,
            generators: inner.generators.clone(),
            shared: inner.shared.clone(),
        });
        drop(inner);
        let format = session_format(path)?;
        let bytes = omni_file_data_serde::to_vec(&out, format)?;
        publish_session(sys, path.to_path_buf(), bytes, guard).await?;

        Ok(())
    }

    pub async fn unset_targets(
        &self,
        generator: impl Into<String>,
        keys: impl IntoIterator<Item = impl AsRef<str>>,
    ) {
        let mut inner = self.inner.lock().await;
        if let Some(data) = inner.generators.get_mut(generator.into().as_str())
        {
            for key in keys {
                data.targets.remove(key.as_ref());
            }
        }
    }

    pub async fn unset_inputs(
        &self,
        generator: impl Into<String>,
        keys: impl IntoIterator<Item = impl AsRef<str>>,
    ) {
        let mut inner = self.inner.lock().await;
        if let Some(data) = inner.generators.get_mut(generator.into().as_str())
        {
            for key in keys {
                data.inputs.remove(key.as_ref());
            }
        }
    }

    pub async fn is_empty(&self) -> bool {
        let inner = self.inner.lock().await;
        if inner.generators.is_empty() {
            return true;
        }

        for data in inner.generators.values() {
            if !data.targets.is_empty() || !data.inputs.is_empty() {
                return false;
            }
        }

        true
    }

    pub async fn has_changes<TPath, TSys>(
        &self,
        serialized_file_path: TPath,
        sys: &TSys,
    ) -> Result<bool, omni_file_data_serde::Error>
    where
        TSys: FsReadAsync + Send + Sync,
        TPath: AsRef<Path>,
    {
        check_chain(serialized_file_path.as_ref(), sys).await?;
        let inner = self.inner.lock().await;
        let original: SessionFile =
            read_session(serialized_file_path, sys).await?;
        let original = original.into_v1().generators;

        if inner.generators.len() != original.len() {
            return Ok(true);
        }

        for (generator, data) in inner.generators.iter() {
            let original = original.get(generator);
            if original.is_none() {
                return Ok(true);
            }
            let original = original.unwrap();

            if data.targets != original.targets
                || data.inputs != original.inputs
            {
                return Ok(true);
            }
        }

        Ok(false)
    }

    pub async fn is_root_marked<TPath, TSys>(
        path: TPath,
        sys: &TSys,
    ) -> Result<bool, omni_file_data_serde::Error>
    where
        TSys: FsReadAsync + FsMetadataAsync + Send + Sync,
        TPath: AsRef<Path>,
    {
        Ok(SessionFile::load_or_default(path, sys)
            .await?
            .into_v1()
            .root)
    }

    pub async fn retain_delta_against(
        &self,
        baseline: &GenSession,
        pinned_inputs: &UnorderedSet<String>,
        pinned_targets: &UnorderedSet<String>,
    ) {
        let mut inner = self.inner.lock().await;
        let baseline = baseline.inner.lock().await;

        let generator_names: Vec<String> =
            inner.generators.keys().cloned().collect();

        for generator in generator_names {
            let Some(base) = baseline.generators.get(&generator) else {
                continue;
            };

            let entry = inner
                .generators
                .get_mut(&generator)
                .expect("generator name taken from this map");

            let target_keys: Vec<String> =
                entry.targets.keys().cloned().collect();
            for key in target_keys {
                if pinned_targets.contains(&key) {
                    continue;
                }
                if base.targets.get(&key) == entry.targets.get(&key) {
                    entry.targets.remove(&key);
                }
            }

            let input_keys: Vec<String> =
                entry.inputs.keys().cloned().collect();
            for key in input_keys {
                if pinned_inputs.contains(&key) {
                    continue;
                }
                if base.inputs.get(&key) == entry.inputs.get(&key) {
                    entry.inputs.remove(&key);
                }
            }

            if entry.targets.is_empty() && entry.inputs.is_empty() {
                inner.generators.remove(&generator);
            }
        }

        // An entry with no targets and no inputs carries nothing to persist,
        // even when the generator was absent from the baseline. Drop it so the
        // delta is truly empty and the save gate does not treat a data-less run
        // as a change.
        inner.generators.retain(|_, entry| {
            !(entry.targets.is_empty() && entry.inputs.is_empty())
        });
    }

    pub async fn delta_differs_from_disk<TPath, TSys>(
        &self,
        path: TPath,
        sys: &TSys,
    ) -> Result<bool, omni_file_data_serde::Error>
    where
        TSys: FsReadAsync + FsMetadataAsync + Send + Sync,
        TPath: AsRef<Path>,
    {
        let existing =
            SessionFile::load_or_default(&path, sys).await?.into_v1();
        let inner = self.inner.lock().await;
        Ok(inner.generators != existing.generators)
    }

    /// Write this session's delta, or prune an emptied non-root session.
    ///
    /// The whole read-modify-write runs under the session guard
    /// (`<session_file_path>.lock`), acquired exclusively: load the existing
    /// session, compare, then write or prune. A write is atomic and also
    /// refreshes the additive chain sidecar; a prune removes the document (and
    /// its sidecar). A failure leaves the previous session byte-for-byte.
    ///
    /// The guard is released before this method returns and is never held
    /// across a generator run or source-store work; see [`crate::migration`].
    pub async fn write_delta_or_prune<TSys>(
        &self,
        session_file_path: impl AsRef<Path>,
        gen_dir: impl AsRef<Path>,
        sys: &TSys,
    ) -> Result<DeltaSaveOutcome, omni_file_data_serde::Error>
    where
        TSys: FsCreateDirAllAsync
            + FsMetadataAsync
            + FsOpen
            + FsReadAsync
            + FsRemoveFile
            + FsRename
            + Clone
            + Send
            + Sync
            + 'static,
        <TSys as BaseFsOpen>::File: FsFileLock + Send + 'static,
    {
        let path = session_file_path.as_ref();
        // The guard lives beside the session, so its directory has to exist
        // before the read-modify-write can be serialized.
        create_session_dir(path, sys).await?;
        let guard = acquire_session_guard(sys, path).await?;
        let existing = SessionFile::load_or_default(path, sys).await?.into_v1();
        let inner = self.inner.lock().await;

        if inner.generators == existing.generators {
            drop(inner);
            if !sys.fs_exists_no_err_async(path).await {
                // An interrupted prune may have removed the document but
                // failed to remove the marker. Retry that cleanup, but never
                // create a session for an unchanged empty delta.
                let _ = prune_session(sys, path.to_path_buf(), guard).await?;
                return Ok(DeltaSaveOutcome::Unchanged);
            }
            let empty = existing.generators.is_empty()
                && existing.shared.is_empty()
                && !existing.root;
            if !empty && !sys.fs_exists_no_err_async(chain_path(path)).await {
                // The document is valid and unchanged; repair a sidecar that
                // an earlier best-effort write missed. Do not rewrite the
                // document itself.
                write_chain_sidecar(sys, path.to_path_buf(), guard).await?;
                return Ok(DeltaSaveOutcome::Unchanged);
            }
            return Ok(DeltaSaveOutcome::Unchanged);
        }

        let is_empty = inner
            .generators
            .values()
            .all(|d| d.targets.is_empty() && d.inputs.is_empty());

        if is_empty && existing.shared.is_empty() && !existing.root {
            // The session mutex is not needed for the removals; release it so
            // the documented file-guard-then-mutex order is not stretched over
            // the filesystem work.
            drop(inner);
            let removed = prune_session(sys, path.to_path_buf(), guard).await?;
            return Ok(if removed {
                DeltaSaveOutcome::Pruned
            } else {
                DeltaSaveOutcome::Unchanged
            });
        }

        let out = SessionFile::V1_0_0(SessionFileV1_0_0 {
            root: existing.root,
            generators: inner.generators.clone(),
            shared: existing.shared,
        });
        drop(inner);

        sys.fs_create_dir_all_async(gen_dir.as_ref()).await?;
        let format = session_format(path)?;
        let bytes = omni_file_data_serde::to_vec(&out, format)?;
        publish_session(sys, path.to_path_buf(), bytes, guard).await?;

        Ok(DeltaSaveOutcome::Wrote)
    }
}

/// The session guard file: `<session>.lock`.
fn guard_path(session_path: &Path) -> PathBuf {
    migration::guard_path_for(session_path)
}

/// The additive chain sidecar: `<session>.chain`.
fn chain_path(session_path: &Path) -> PathBuf {
    migration::chain_path_for(session_path)
}

/// Validate the session's chain sidecar through the caller's filesystem.
async fn check_chain<TSys>(
    path: &Path,
    sys: &TSys,
) -> Result<(), omni_file_data_serde::Error>
where
    TSys: FsReadAsync + Sync,
{
    migration::check_chain_async(sys, path)
        .await
        .map_err(|error| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "generator session chain sidecar was rejected: {error}"
                ),
            )
            .into()
        })
}

/// Ensure the directory that holds the session and its sidecars exists.
async fn create_session_dir<TSys>(path: &Path, sys: &TSys) -> io::Result<()>
where
    TSys: FsCreateDirAllAsync + Sync,
{
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    sys.fs_create_dir_all_async(parent).await
}

fn session_format(
    path: &Path,
) -> Result<omni_file_data_serde::Format, omni_file_data_serde::Error> {
    omni_file_data_serde::ext_to_format(path.extension().unwrap_or_default())
}

/// Read and parse a session document.
///
/// A string `version` other than the supported one is reported with the tag so
/// a run fails with an understandable error instead of serde's generic
/// "unknown variant". A malformed body still surfaces the parser's own error.
async fn read_session<TPath, TSys>(
    path: TPath,
    sys: &TSys,
) -> Result<SessionFile, omni_file_data_serde::Error>
where
    TSys: FsReadAsync + Send + Sync,
    TPath: AsRef<Path>,
{
    let path = path.as_ref();
    let bytes = sys.fs_read_async(path).await?;
    let format = session_format(path)?;
    check_session_version(path, &bytes, format)?;
    omni_file_data_serde::from_slice(&bytes, format)
}

fn check_session_version(
    path: &Path,
    bytes: &[u8],
    format: omni_file_data_serde::Format,
) -> Result<(), omni_file_data_serde::Error> {
    let Ok(value) =
        omni_file_data_serde::from_slice::<serde_json::Value>(bytes, format)
    else {
        // Let the parser report a malformed body itself.
        return Ok(());
    };
    let Some(version) = value.get("version").and_then(|value| value.as_str())
    else {
        return Ok(());
    };
    if version == "1.0.0" {
        return Ok(());
    }
    Err(io::Error::new(
        io::ErrorKind::InvalidData,
        format!(
            "unsupported generator session version `{version}` at {}",
            path.display()
        ),
    )
    .into())
}

type SessionGuard<TSys> = MigrationGuard<<TSys as BaseFsOpen>::File>;

/// How long to wait between non-blocking attempts to take the session guard.
const GUARD_RETRY_INTERVAL: std::time::Duration =
    std::time::Duration::from_millis(10);

/// Take the session guard exclusively, waiting for a peer that holds it.
///
/// Each attempt opens the lock file and tries a non-blocking exclusive lock in
/// a short blocking job, then sleeps on the async worker. No blocking-pool
/// worker is held while a peer owns the guard, so a concurrent
/// [`publish_session`] can finish and release it. The adapter in
/// [`crate::migration`] takes the same file through the sync `MigrationSys`
/// surface, so an ordinary save and a migration session exclude each other.
async fn acquire_session_guard<TSys>(
    sys: &TSys,
    session_path: &Path,
) -> io::Result<SessionGuard<TSys>>
where
    TSys: FsOpen + Clone + Send + 'static,
    <TSys as BaseFsOpen>::File: FsFileLock + Send + 'static,
{
    let lock_path = guard_path(session_path);
    loop {
        let sys = sys.clone();
        let path = lock_path.clone();
        let attempt = tokio::task::spawn_blocking(
            move || -> io::Result<Option<SessionGuard<TSys>>> {
                let mut options = OpenOptions::new();
                options.read = true;
                options.write = true;
                options.create = true;
                let file = sys.fs_open(&path, &options)?;
                MigrationGuard::try_acquire_exclusive(file)
            },
        )
        .await
        .map_err(io::Error::other)??;
        if let Some(guard) = attempt {
            return Ok(guard);
        }
        tokio::time::sleep(GUARD_RETRY_INTERVAL).await;
    }
}

/// Remove the session document and its sidecar while owning the guard.
///
/// The blocking closure keeps the guard until both removals finish, so a
/// cancelled caller cannot release it while a detached unlink is still
/// running. Returns whether the document was present and removed. The sidecar
/// removal is best-effort and retried by the next unchanged save.
async fn prune_session<TSys>(
    sys: &TSys,
    path: PathBuf,
    guard: SessionGuard<TSys>,
) -> io::Result<bool>
where
    TSys: BaseFsOpen + FsRemoveFile + Clone + Send + 'static,
    <TSys as BaseFsOpen>::File: Send + 'static,
{
    let sys = sys.clone();
    let chain = chain_path(&path);
    tokio::task::spawn_blocking(move || {
        let _guard = guard;
        let removed = match sys.fs_remove_file(&path) {
            Ok(()) => true,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
            Err(error) => return Err(error),
        };
        // Always retry the marker removal, even when the document was already
        // gone: an earlier prune may have removed the document and failed
        // here.
        if let Err(error) = sys.fs_remove_file(&chain)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!(
                %error,
                path = %chain.display(),
                "could not remove the generator-session chain sidecar"
            );
        }
        Ok(removed)
    })
    .await
    .map_err(io::Error::other)?
}

/// Write only the chain sidecar while owning the guard.
///
/// A valid unchanged document keeps its bytes; this repairs a marker that an
/// earlier best-effort write missed. The write is best-effort, like
/// [`publish_session`]'s sidecar.
async fn write_chain_sidecar<TSys>(
    sys: &TSys,
    path: PathBuf,
    guard: SessionGuard<TSys>,
) -> io::Result<()>
where
    TSys: FsOpen + FsRemoveFile + FsRename + Clone + Send + 'static,
    <TSys as BaseFsOpen>::File: Send + 'static,
{
    let sys = sys.clone();
    let chain = chain_path(&path);
    tokio::task::spawn_blocking(move || {
        let _guard = guard;
        if let Err(error) = omni_utils::atomic_file::write(
            &sys,
            &chain,
            migration::chain_bytes(),
        ) {
            tracing::warn!(
                %error,
                path = %chain.display(),
                "could not write the generator-session chain sidecar"
            );
        }
        Ok(())
    })
    .await
    .map_err(io::Error::other)?
}

/// Atomically publish `bytes` and then the additive chain sidecar.
///
/// `guard` is kept until the document replacement finishes, so a dropped
/// future cannot release it while a detached writer is still active. The
/// sidecar write is best-effort: a failure leaves the session readable as the
/// legacy chain and the next save retries the marker.
async fn publish_session<TSys>(
    sys: &TSys,
    path: PathBuf,
    bytes: Vec<u8>,
    guard: SessionGuard<TSys>,
) -> io::Result<()>
where
    TSys: FsOpen + FsRemoveFile + FsRename + Clone + Send + 'static,
    <TSys as BaseFsOpen>::File: Send + 'static,
{
    let sys = sys.clone();
    let chain = chain_path(&path);
    tokio::task::spawn_blocking(move || {
        let _guard = guard;
        omni_utils::atomic_file::write(&sys, &path, &bytes)?;
        if let Err(error) = omni_utils::atomic_file::write(
            &sys,
            &chain,
            migration::chain_bytes(),
        ) {
            tracing::warn!(
                %error,
                path = %chain.display(),
                "could not write the generator-session chain sidecar"
            );
        }
        Ok(())
    })
    .await
    .map_err(io::Error::other)?
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeltaSaveOutcome {
    Unchanged,
    Wrote,
    Pruned,
}

#[derive(
    Clone, serde::Serialize, serde::Deserialize, Default, Debug, PartialEq,
)]
pub struct DataImpl {
    #[serde(default)]
    targets: UnorderedMap<String, OmniPath>,
    #[serde(default, alias = "prompts")]
    inputs: UnorderedMap<String, serde_json::Value>,
}

impl DataImpl {
    fn is_empty(&self) -> bool {
        self.targets.is_empty() && self.inputs.is_empty()
    }
}

fn is_false(value: &bool) -> bool {
    !*value
}

fn map_is_empty<K, V>(map: &UnorderedMap<K, V>) -> bool {
    map.is_empty()
}

#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, PartialEq)]
#[serde(tag = "version", rename_all = "kebab-case")]
pub(crate) enum SessionFile {
    #[serde(rename = "1.0.0")]
    V1_0_0(SessionFileV1_0_0),
}

impl Default for SessionFile {
    fn default() -> Self {
        Self::V1_0_0(SessionFileV1_0_0::default())
    }
}

#[derive(
    serde::Serialize, serde::Deserialize, Debug, Clone, Default, PartialEq,
)]
pub(crate) struct SessionFileV1_0_0 {
    #[serde(default, skip_serializing_if = "is_false")]
    root: bool,
    #[serde(default, skip_serializing_if = "map_is_empty")]
    generators: UnorderedMap<String, DataImpl>,
    #[serde(default, skip_serializing_if = "DataImpl::is_empty")]
    shared: DataImpl,
}

impl SessionFile {
    fn into_v1(self) -> SessionFileV1_0_0 {
        match self {
            SessionFile::V1_0_0(v) => v,
        }
    }

    async fn load_or_default<TPath, TSys>(
        path: TPath,
        sys: &TSys,
    ) -> Result<Self, omni_file_data_serde::Error>
    where
        TSys: FsReadAsync + FsMetadataAsync + Send + Sync,
        TPath: AsRef<Path>,
    {
        // The chain check runs before the existence check: a sidecar that
        // names another store blocks even when the session file is missing,
        // so an absent file is never silently treated as the default session
        // next to a foreign marker.
        check_chain(path.as_ref(), sys).await?;
        if !sys.fs_exists_no_err_async(path.as_ref()).await {
            return Ok(Self::default());
        }
        read_session(path, sys).await
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use omni_types::OmniPath;
    use serde::{Deserialize, Serialize};
    use system_traits::{
        FsCreateDirAll as _, FsWriteAsync, impls::InMemorySys, impls::RealSys,
    };
    use value_bag::{OwnedValueBag, ValueBag};

    use super::*;

    fn make_sys() -> (InMemorySys, &'static Path) {
        let sys = InMemorySys::default();
        sys.fs_create_dir_all(Path::new("/sessions"))
            .expect("create dir");
        (sys, Path::new("/sessions/session.json"))
    }

    // ── new() ────────────────────────────────────────────────────────────────

    #[tokio::test]
    async fn test_new_is_empty() {
        assert!(GenSession::new().is_empty().await);
    }

    #[tokio::test]
    async fn test_with_restored_stores_targets() {
        let mut targets = UnorderedMap::default();
        targets.insert("output".to_string(), OmniPath::new("dist/file.txt"));

        let session = GenSession::with_restored(
            "gen_a",
            targets,
            UnorderedMap::default(),
        );

        assert_eq!(
            session.get_target("gen_a", "output").await,
            Some(OmniPath::new("dist/file.txt"))
        );
    }

    #[tokio::test]
    async fn test_with_restored_stores_inputs() {
        let mut inputs = UnorderedMap::default();
        inputs.insert("name".to_string(), serde_json::json!("Alice"));

        let session =
            GenSession::with_restored("gen_a", UnorderedMap::default(), inputs);

        assert_eq!(
            session.get_input_raw("gen_a", "name").await,
            Some(serde_json::json!("Alice"))
        );
    }

    // ── with_restored() ──────────────────────────────────────────────────────

    #[tokio::test]
    async fn test_with_restored_is_not_empty() {
        let mut targets = UnorderedMap::default();
        targets.insert("out".to_string(), OmniPath::new("a.txt"));

        let session = GenSession::with_restored(
            "gen_a",
            targets,
            UnorderedMap::default(),
        );
        assert!(!session.is_empty().await);
    }

    // ── set_target / get_target ──────────────────────────────────────────────

    #[tokio::test]
    async fn test_set_get_target_basic() {
        let session = GenSession::new();
        session
            .set_target("gen_a", "output", OmniPath::new("dist/file.txt"))
            .await;

        assert_eq!(
            session.get_target("gen_a", "output").await,
            Some(OmniPath::new("dist/file.txt"))
        );
    }

    #[tokio::test]
    async fn test_get_target_missing_generator_returns_none() {
        let session = GenSession::new();
        assert_eq!(session.get_target("no_such_gen", "output").await, None);
    }

    #[tokio::test]
    async fn test_get_target_missing_key_returns_none() {
        let session = GenSession::new();
        session
            .set_target("gen_a", "output", OmniPath::new("dist/file.txt"))
            .await;
        assert_eq!(session.get_target("gen_a", "no_such_key").await, None);
    }

    #[tokio::test]
    async fn test_set_target_overwrites_existing() {
        let session = GenSession::new();
        session
            .set_target("gen_a", "output", OmniPath::new("v1.txt"))
            .await;
        session
            .set_target("gen_a", "output", OmniPath::new("v2.txt"))
            .await;

        assert_eq!(
            session.get_target("gen_a", "output").await,
            Some(OmniPath::new("v2.txt"))
        );
    }

    #[tokio::test]
    async fn test_set_target_multiple_generators_are_isolated() {
        let session = GenSession::new();
        session
            .set_target("gen_a", "out", OmniPath::new("a.txt"))
            .await;
        session
            .set_target("gen_b", "out", OmniPath::new("b.txt"))
            .await;

        assert_eq!(
            session.get_target("gen_a", "out").await,
            Some(OmniPath::new("a.txt"))
        );
        assert_eq!(
            session.get_target("gen_b", "out").await,
            Some(OmniPath::new("b.txt"))
        );
    }

    // ── set_input_raw / get_input_raw ─────────────────────────────────────────

    #[tokio::test]
    async fn test_set_get_input_raw_string() {
        let session = GenSession::new();
        session
            .set_input_raw("gen_a", "name", serde_json::json!("Alice"))
            .await;

        assert_eq!(
            session.get_input_raw("gen_a", "name").await,
            Some(serde_json::json!("Alice"))
        );
    }

    #[tokio::test]
    async fn test_set_get_input_raw_number() {
        let session = GenSession::new();
        session
            .set_input_raw("gen_a", "count", serde_json::json!(42))
            .await;

        assert_eq!(
            session.get_input_raw("gen_a", "count").await,
            Some(serde_json::json!(42))
        );
    }

    #[tokio::test]
    async fn test_set_get_input_raw_object() {
        let session = GenSession::new();
        let val = serde_json::json!({ "x": 1, "y": [true, null] });
        session.set_input_raw("gen_a", "cfg", val.clone()).await;

        assert_eq!(session.get_input_raw("gen_a", "cfg").await, Some(val));
    }

    #[tokio::test]
    async fn test_get_input_raw_missing_generator_returns_none() {
        let session = GenSession::new();
        assert_eq!(session.get_input_raw("no_gen", "key").await, None);
    }

    #[tokio::test]
    async fn test_get_input_raw_missing_key_returns_none() {
        let session = GenSession::new();
        session
            .set_input_raw("gen_a", "name", serde_json::json!("Alice"))
            .await;
        assert_eq!(session.get_input_raw("gen_a", "no_key").await, None);
    }

    #[tokio::test]
    async fn test_set_input_raw_overwrites_existing() {
        let session = GenSession::new();
        session
            .set_input_raw("gen_a", "k", serde_json::json!(1))
            .await;
        session
            .set_input_raw("gen_a", "k", serde_json::json!(2))
            .await;

        assert_eq!(
            session.get_input_raw("gen_a", "k").await,
            Some(serde_json::json!(2))
        );
    }

    // ── set_input / get_input (typed) ─────────────────────────────────────────

    #[derive(Debug, Serialize, Deserialize, PartialEq)]
    struct TestConfig {
        name: String,
        value: u32,
    }

    #[tokio::test]
    async fn test_set_get_input_typed_round_trip() {
        let session = GenSession::new();
        let cfg = TestConfig {
            name: "hello".to_string(),
            value: 99,
        };

        session.set_input("gen_a", "config", &cfg).await.unwrap();
        let got: TestConfig = session
            .get_input::<TestConfig>("gen_a", "config")
            .await
            .unwrap()
            .unwrap();

        assert_eq!(got, cfg);
    }

    #[tokio::test]
    async fn test_get_input_missing_generator_returns_none() {
        let session = GenSession::new();
        assert!(session.get_input::<String>("no_gen", "key").await.is_none());
    }

    #[tokio::test]
    async fn test_get_input_missing_key_returns_none() {
        let session = GenSession::new();
        session
            .set_input_raw("gen_a", "other", serde_json::json!("x"))
            .await;
        assert!(
            session
                .get_input::<String>("gen_a", "no_such_key")
                .await
                .is_none()
        );
    }

    #[tokio::test]
    async fn test_get_input_type_mismatch_returns_err() {
        let session = GenSession::new();
        // Store a plain number; try to deserialize as a struct.
        session
            .set_input_raw("gen_a", "num", serde_json::json!(42))
            .await;

        let result = session.get_input::<TestConfig>("gen_a", "num").await;
        assert!(result.is_some());
        assert!(result.unwrap().is_err());
    }

    // ── set_inputs / set_targets (bulk replace) ───────────────────────────────

    #[tokio::test]
    async fn test_set_inputs_bulk_replaces_all_existing() {
        let session = GenSession::new();
        session
            .set_input_raw("gen_a", "old_key", serde_json::json!("old"))
            .await;

        let mut new_inputs = UnorderedMap::default();
        new_inputs.insert("new_key".to_string(), serde_json::json!("new_val"));
        session
            .set_inputs("gen_a", new_inputs)
            .await
            .expect("should succeed");

        assert_eq!(session.get_input_raw("gen_a", "old_key").await, None);
        assert_eq!(
            session.get_input_raw("gen_a", "new_key").await,
            Some(serde_json::json!("new_val"))
        );
    }

    #[tokio::test]
    async fn test_set_targets_bulk_replaces_all_existing() {
        let session = GenSession::new();
        session
            .set_target("gen_a", "old_out", OmniPath::new("old.txt"))
            .await;

        let mut new_targets = UnorderedMap::default();
        new_targets.insert("new_out".to_string(), OmniPath::new("new.txt"));
        session.set_targets("gen_a", new_targets).await;

        assert_eq!(session.get_target("gen_a", "old_out").await, None);
        assert_eq!(
            session.get_target("gen_a", "new_out").await,
            Some(OmniPath::new("new.txt"))
        );
    }

    // ── merge() ───────────────────────────────────────────────────────────────

    #[tokio::test]
    async fn test_merge_combines_disjoint_generators() {
        let session = GenSession::new();
        session.set_target("a", "a", OmniPath::new("a")).await;
        session.set_target("b", "b", OmniPath::new("b")).await;

        let other = GenSession::new();
        other.set_target("a", "b", OmniPath::new("b")).await;
        other.set_target("c", "c", OmniPath::new("c")).await;

        session.merge(other).await;

        assert_eq!(
            session.get_target("a", "a").await,
            Some(OmniPath::new("a"))
        );
        assert_eq!(
            session.get_target("a", "b").await,
            Some(OmniPath::new("b"))
        );
        assert_eq!(
            session.get_target("b", "b").await,
            Some(OmniPath::new("b"))
        );
        assert_eq!(
            session.get_target("c", "c").await,
            Some(OmniPath::new("c"))
        );
    }

    #[tokio::test]
    async fn test_merge_same_key_other_wins() {
        let session = GenSession::new();
        session
            .set_target("gen_a", "out", OmniPath::new("original.txt"))
            .await;

        let other = GenSession::new();
        other
            .set_target("gen_a", "out", OmniPath::new("overridden.txt"))
            .await;

        session.merge(other).await;

        assert_eq!(
            session.get_target("gen_a", "out").await,
            Some(OmniPath::new("overridden.txt"))
        );
    }

    #[tokio::test]
    async fn test_merge_inputs_are_combined() {
        let session = GenSession::new();
        session
            .set_input_raw("gen_a", "x", serde_json::json!(1))
            .await;

        let other = GenSession::new();
        other
            .set_input_raw("gen_a", "y", serde_json::json!(2))
            .await;

        session.merge(other).await;

        assert_eq!(
            session.get_input_raw("gen_a", "x").await,
            Some(serde_json::json!(1))
        );
        assert_eq!(
            session.get_input_raw("gen_a", "y").await,
            Some(serde_json::json!(2))
        );
    }

    #[tokio::test]
    async fn test_merge_empty_other_is_no_op() {
        let session = GenSession::new();
        session
            .set_target("gen_a", "out", OmniPath::new("a.txt"))
            .await;

        session.merge(GenSession::new()).await;

        assert_eq!(
            session.get_target("gen_a", "out").await,
            Some(OmniPath::new("a.txt"))
        );
    }

    #[tokio::test]
    async fn test_merge_into_empty_session() {
        let session = GenSession::new();

        let other = GenSession::new();
        other
            .set_target("gen_a", "out", OmniPath::new("a.txt"))
            .await;
        other
            .set_input_raw("gen_a", "k", serde_json::json!("v"))
            .await;

        session.merge(other).await;

        assert_eq!(
            session.get_target("gen_a", "out").await,
            Some(OmniPath::new("a.txt"))
        );
        assert_eq!(
            session.get_input_raw("gen_a", "k").await,
            Some(serde_json::json!("v"))
        );
    }

    // ── restore_targets() ─────────────────────────────────────────────────────

    #[tokio::test]
    async fn test_restore_targets_fills_missing_keys() {
        let session = GenSession::new();
        session
            .set_target("gen_a", "out", OmniPath::new("session.txt"))
            .await;

        let mut targets = UnorderedMap::default();
        session.restore_targets("gen_a", &mut targets, false).await;

        assert_eq!(targets.get("out"), Some(&OmniPath::new("session.txt")));
    }

    #[tokio::test]
    async fn test_restore_targets_no_override_preserves_existing() {
        let session = GenSession::new();
        session
            .set_target("gen_a", "out", OmniPath::new("session.txt"))
            .await;

        let mut targets = UnorderedMap::default();
        targets.insert("out".to_string(), OmniPath::new("existing.txt"));
        session.restore_targets("gen_a", &mut targets, false).await;

        assert_eq!(targets.get("out"), Some(&OmniPath::new("existing.txt")));
    }

    #[tokio::test]
    async fn test_restore_targets_with_override_replaces_existing() {
        let session = GenSession::new();
        session
            .set_target("gen_a", "out", OmniPath::new("session.txt"))
            .await;

        let mut targets = UnorderedMap::default();
        targets.insert("out".to_string(), OmniPath::new("existing.txt"));
        session.restore_targets("gen_a", &mut targets, true).await;

        assert_eq!(targets.get("out"), Some(&OmniPath::new("session.txt")));
    }

    #[tokio::test]
    async fn test_restore_targets_missing_generator_is_no_op() {
        let session = GenSession::new();
        let mut targets = UnorderedMap::default();
        targets.insert("out".to_string(), OmniPath::new("existing.txt"));

        session
            .restore_targets("no_such_gen", &mut targets, true)
            .await;

        assert_eq!(targets.get("out"), Some(&OmniPath::new("existing.txt")));
    }

    #[tokio::test]
    async fn test_restore_targets_no_override_fills_missing_leaves_others() {
        let session = GenSession::new();
        session
            .set_target("gen_a", "from_session", OmniPath::new("s.txt"))
            .await;
        session
            .set_target("gen_a", "both", OmniPath::new("session_both.txt"))
            .await;

        let mut targets = UnorderedMap::default();
        targets.insert("both".to_string(), OmniPath::new("existing_both.txt"));

        session.restore_targets("gen_a", &mut targets, false).await;

        // Key only in session is filled in.
        assert_eq!(targets.get("from_session"), Some(&OmniPath::new("s.txt")));
        // Key present in both: existing wins (no override).
        assert_eq!(
            targets.get("both"),
            Some(&OmniPath::new("existing_both.txt"))
        );
    }

    // ── restore_inputs() ──────────────────────────────────────────────────────

    #[tokio::test]
    async fn test_restore_inputs_fills_missing_keys() {
        let session = GenSession::new();
        session
            .set_input_raw("gen_a", "name", serde_json::json!("Alice"))
            .await;

        let mut inputs = UnorderedMap::default();
        session.restore_inputs("gen_a", &mut inputs, false).await;

        assert_eq!(inputs.get("name"), Some(&serde_json::json!("Alice")));
    }

    #[tokio::test]
    async fn test_restore_inputs_no_override_preserves_existing() {
        let session = GenSession::new();
        session
            .set_input_raw("gen_a", "name", serde_json::json!("Alice"))
            .await;

        let mut inputs = UnorderedMap::default();
        inputs.insert("name".to_string(), serde_json::json!("Bob"));
        session.restore_inputs("gen_a", &mut inputs, false).await;

        assert_eq!(inputs.get("name"), Some(&serde_json::json!("Bob")));
    }

    #[tokio::test]
    async fn test_restore_inputs_with_override_replaces_existing() {
        let session = GenSession::new();
        session
            .set_input_raw("gen_a", "name", serde_json::json!("Alice"))
            .await;

        let mut inputs = UnorderedMap::default();
        inputs.insert("name".to_string(), serde_json::json!("Bob"));
        session.restore_inputs("gen_a", &mut inputs, true).await;

        assert_eq!(inputs.get("name"), Some(&serde_json::json!("Alice")));
    }

    #[tokio::test]
    async fn test_restore_inputs_missing_generator_is_no_op() {
        let session = GenSession::new();
        let mut inputs = UnorderedMap::default();
        inputs.insert("name".to_string(), serde_json::json!("Bob"));

        session
            .restore_inputs("no_such_gen", &mut inputs, true)
            .await;

        assert_eq!(inputs.get("name"), Some(&serde_json::json!("Bob")));
    }

    // ── restore_inputs_as_value_bag() ─────────────────────────────────────────

    #[tokio::test]
    async fn test_restore_inputs_as_value_bag_fills_missing() {
        let session = GenSession::new();
        session
            .set_input_raw("gen_a", "count", serde_json::json!(7))
            .await;

        let mut map: UnorderedMap<String, OwnedValueBag> =
            UnorderedMap::default();
        session
            .restore_inputs_as_value_bag("gen_a", &mut map, false)
            .await;

        assert!(map.contains_key("count"));
        let json = serde_json::to_value(&map["count"]).unwrap();
        assert_eq!(json, serde_json::json!(7));
    }

    #[tokio::test]
    async fn test_restore_inputs_as_value_bag_no_override_preserves_existing() {
        let session = GenSession::new();
        session
            .set_input_raw("gen_a", "count", serde_json::json!(99))
            .await;

        let existing =
            ValueBag::capture_serde1(&serde_json::json!(1)).to_owned();
        let mut map: UnorderedMap<String, OwnedValueBag> =
            UnorderedMap::default();
        map.insert("count".to_string(), existing);

        session
            .restore_inputs_as_value_bag("gen_a", &mut map, false)
            .await;

        let json = serde_json::to_value(&map["count"]).unwrap();
        assert_eq!(json, serde_json::json!(1));
    }

    #[tokio::test]
    async fn test_restore_inputs_as_value_bag_with_override() {
        let session = GenSession::new();
        session
            .set_input_raw("gen_a", "count", serde_json::json!(99))
            .await;

        let existing =
            ValueBag::capture_serde1(&serde_json::json!(1)).to_owned();
        let mut map: UnorderedMap<String, OwnedValueBag> =
            UnorderedMap::default();
        map.insert("count".to_string(), existing);

        session
            .restore_inputs_as_value_bag("gen_a", &mut map, true)
            .await;

        let json = serde_json::to_value(&map["count"]).unwrap();
        assert_eq!(json, serde_json::json!(99));
    }

    // ── unset_targets() ───────────────────────────────────────────────────────

    #[tokio::test]
    async fn test_unset_targets_removes_specified_key() {
        let session = GenSession::new();
        session
            .set_target("gen_a", "out", OmniPath::new("a.txt"))
            .await;
        session
            .set_target("gen_a", "other", OmniPath::new("b.txt"))
            .await;

        session.unset_targets("gen_a", ["out".to_string()]).await;

        assert_eq!(session.get_target("gen_a", "out").await, None);
        assert_eq!(
            session.get_target("gen_a", "other").await,
            Some(OmniPath::new("b.txt"))
        );
    }

    #[tokio::test]
    async fn test_unset_targets_missing_generator_does_not_panic() {
        let session = GenSession::new();
        session
            .unset_targets("no_such_gen", ["key".to_string()])
            .await;
    }

    #[tokio::test]
    async fn test_unset_targets_multiple_keys() {
        let session = GenSession::new();
        session
            .set_target("gen_a", "a", OmniPath::new("a.txt"))
            .await;
        session
            .set_target("gen_a", "b", OmniPath::new("b.txt"))
            .await;
        session
            .set_target("gen_a", "c", OmniPath::new("c.txt"))
            .await;

        session
            .unset_targets("gen_a", ["a".to_string(), "b".to_string()])
            .await;

        assert_eq!(session.get_target("gen_a", "a").await, None);
        assert_eq!(session.get_target("gen_a", "b").await, None);
        assert_eq!(
            session.get_target("gen_a", "c").await,
            Some(OmniPath::new("c.txt"))
        );
    }

    // ── unset_inputs() ────────────────────────────────────────────────────────

    #[tokio::test]
    async fn test_unset_inputs_removes_specified_key() {
        let session = GenSession::new();
        session
            .set_input_raw("gen_a", "x", serde_json::json!(1))
            .await;
        session
            .set_input_raw("gen_a", "y", serde_json::json!(2))
            .await;

        session.unset_inputs("gen_a", ["x".to_string()]).await;

        assert_eq!(session.get_input_raw("gen_a", "x").await, None);
        assert_eq!(
            session.get_input_raw("gen_a", "y").await,
            Some(serde_json::json!(2))
        );
    }

    #[tokio::test]
    async fn test_unset_inputs_missing_generator_does_not_panic() {
        let session = GenSession::new();
        session
            .unset_inputs("no_such_gen", ["key".to_string()])
            .await;
    }

    // ── is_empty() ────────────────────────────────────────────────────────────

    #[tokio::test]
    async fn test_is_empty_new_session() {
        assert!(GenSession::new().is_empty().await);
    }

    #[tokio::test]
    async fn test_is_empty_false_after_adding_target() {
        let session = GenSession::new();
        session
            .set_target("gen_a", "out", OmniPath::new("a.txt"))
            .await;
        assert!(!session.is_empty().await);
    }

    #[tokio::test]
    async fn test_is_empty_false_after_adding_input() {
        let session = GenSession::new();
        session
            .set_input_raw("gen_a", "k", serde_json::json!("v"))
            .await;
        assert!(!session.is_empty().await);
    }

    #[tokio::test]
    async fn test_is_empty_true_after_removing_only_target() {
        let session = GenSession::new();
        session
            .set_target("gen_a", "out", OmniPath::new("a.txt"))
            .await;
        session.unset_targets("gen_a", ["out".to_string()]).await;

        // Generator entry exists but has no targets or inputs.
        assert!(session.is_empty().await);
    }

    #[tokio::test]
    async fn test_is_empty_false_when_only_input_present() {
        let session = GenSession::new();
        session
            .set_target("gen_a", "out", OmniPath::new("a.txt"))
            .await;
        session.unset_targets("gen_a", ["out".to_string()]).await;
        session
            .set_input_raw("gen_a", "k", serde_json::json!("v"))
            .await;

        assert!(!session.is_empty().await);
    }

    // ── has_changes() ─────────────────────────────────────────────────────────

    #[tokio::test]
    async fn test_has_changes_false_when_data_matches_disk() {
        let (sys, path) = make_sys();
        let session = GenSession::new();
        session
            .set_target("gen_a", "out", OmniPath::new("a.txt"))
            .await;
        session
            .set_input_raw("gen_a", "k", serde_json::json!("v"))
            .await;
        session.write_to_disk(path, &sys).await.unwrap();

        assert!(!session.has_changes(path, &sys).await.unwrap());
    }

    #[tokio::test]
    async fn test_has_changes_false_for_empty_session_and_empty_disk() {
        let (sys, path) = make_sys();
        let session = GenSession::new();
        session.write_to_disk(path, &sys).await.unwrap();

        assert!(!session.has_changes(path, &sys).await.unwrap());
    }

    #[tokio::test]
    async fn test_has_changes_true_after_adding_target() {
        let (sys, path) = make_sys();
        let session = GenSession::new();
        session
            .set_target("gen_a", "out", OmniPath::new("a.txt"))
            .await;
        session.write_to_disk(path, &sys).await.unwrap();

        session
            .set_target("gen_a", "extra", OmniPath::new("extra.txt"))
            .await;
        assert!(session.has_changes(path, &sys).await.unwrap());
    }

    #[tokio::test]
    async fn test_has_changes_true_after_adding_input() {
        let (sys, path) = make_sys();
        let session = GenSession::new();
        session
            .set_target("gen_a", "out", OmniPath::new("a.txt"))
            .await;
        session.write_to_disk(path, &sys).await.unwrap();

        session
            .set_input_raw("gen_a", "k", serde_json::json!("new"))
            .await;
        assert!(session.has_changes(path, &sys).await.unwrap());
    }

    #[tokio::test]
    async fn test_has_changes_true_after_modifying_target_value() {
        let (sys, path) = make_sys();
        let session = GenSession::new();
        session
            .set_target("gen_a", "out", OmniPath::new("original.txt"))
            .await;
        session.write_to_disk(path, &sys).await.unwrap();

        session
            .set_target("gen_a", "out", OmniPath::new("modified.txt"))
            .await;
        assert!(session.has_changes(path, &sys).await.unwrap());
    }

    #[tokio::test]
    async fn test_has_changes_true_after_modifying_input_value() {
        let (sys, path) = make_sys();
        let session = GenSession::new();
        session
            .set_input_raw("gen_a", "k", serde_json::json!("original"))
            .await;
        session.write_to_disk(path, &sys).await.unwrap();

        session
            .set_input_raw("gen_a", "k", serde_json::json!("changed"))
            .await;
        assert!(session.has_changes(path, &sys).await.unwrap());
    }

    #[tokio::test]
    async fn test_has_changes_true_after_removing_target() {
        let (sys, path) = make_sys();
        let session = GenSession::new();
        session
            .set_target("gen_a", "out", OmniPath::new("a.txt"))
            .await;
        session.write_to_disk(path, &sys).await.unwrap();

        session.unset_targets("gen_a", ["out"]).await;
        assert!(session.has_changes(path, &sys).await.unwrap());
    }

    #[tokio::test]
    async fn test_has_changes_true_after_removing_input() {
        let (sys, path) = make_sys();
        let session = GenSession::new();
        session
            .set_input_raw("gen_a", "k", serde_json::json!("v"))
            .await;
        session.write_to_disk(path, &sys).await.unwrap();

        session.unset_inputs("gen_a", ["k"]).await;
        assert!(session.has_changes(path, &sys).await.unwrap());
    }

    #[tokio::test]
    async fn test_has_changes_true_after_adding_new_generator() {
        let (sys, path) = make_sys();
        let session = GenSession::new();
        session
            .set_target("gen_a", "out", OmniPath::new("a.txt"))
            .await;
        session.write_to_disk(path, &sys).await.unwrap();

        // gen_b is new – data.len() now exceeds what is on disk.
        session
            .set_target("gen_b", "out", OmniPath::new("b.txt"))
            .await;
        assert!(session.has_changes(path, &sys).await.unwrap());
    }

    #[tokio::test]
    async fn test_has_changes_returns_err_for_missing_file() {
        let sys = InMemorySys::default();
        let session = GenSession::new();
        session
            .set_target("gen_a", "out", OmniPath::new("a.txt"))
            .await;

        // File was never written – reading should fail.
        let result = session
            .has_changes(Path::new("/nonexistent.json"), &sys)
            .await;
        assert!(result.is_err());
    }

    // ── write_to_disk / from_disk ─────────────────────────────────────────────

    #[tokio::test]
    async fn test_disk_round_trip_json() {
        let (sys, path) = make_sys();
        let session = GenSession::new();
        session
            .set_target("gen_a", "out", OmniPath::new("dist/file.txt"))
            .await;
        session
            .set_input_raw("gen_a", "name", serde_json::json!("Alice"))
            .await;

        session.write_to_disk(path, &sys).await.unwrap();
        let loaded = GenSession::from_disk(path, &sys).await.unwrap();

        assert_eq!(
            loaded.get_target("gen_a", "out").await,
            Some(OmniPath::new("dist/file.txt"))
        );
        assert_eq!(
            loaded.get_input_raw("gen_a", "name").await,
            Some(serde_json::json!("Alice"))
        );
    }

    #[tokio::test]
    async fn test_disk_round_trip_multiple_generators() {
        let (sys, path) = make_sys();
        let session = GenSession::new();
        session
            .set_target("gen_a", "a_out", OmniPath::new("a.txt"))
            .await;
        session
            .set_target("gen_b", "b_out", OmniPath::new("b.txt"))
            .await;
        session
            .set_input_raw("gen_b", "mode", serde_json::json!("fast"))
            .await;

        session.write_to_disk(path, &sys).await.unwrap();
        let loaded = GenSession::from_disk(path, &sys).await.unwrap();

        assert_eq!(
            loaded.get_target("gen_a", "a_out").await,
            Some(OmniPath::new("a.txt"))
        );
        assert_eq!(
            loaded.get_target("gen_b", "b_out").await,
            Some(OmniPath::new("b.txt"))
        );
        assert_eq!(
            loaded.get_input_raw("gen_b", "mode").await,
            Some(serde_json::json!("fast"))
        );
    }

    #[tokio::test]
    async fn test_has_changes_false_for_just_loaded_session() {
        let (sys, path) = make_sys();
        let session = GenSession::new();
        session
            .set_target("gen_a", "out", OmniPath::new("dist/file.txt"))
            .await;
        session.write_to_disk(path, &sys).await.unwrap();

        let loaded = GenSession::from_disk(path, &sys).await.unwrap();
        assert!(!loaded.has_changes(path, &sys).await.unwrap());
    }

    #[tokio::test]
    async fn test_has_changes_true_for_loaded_then_mutated_session() {
        let (sys, path) = make_sys();
        let session = GenSession::new();
        session
            .set_target("gen_a", "out", OmniPath::new("dist/file.txt"))
            .await;
        session.write_to_disk(path, &sys).await.unwrap();

        let loaded = GenSession::from_disk(path, &sys).await.unwrap();
        loaded
            .set_target("gen_a", "new_key", OmniPath::new("other.txt"))
            .await;
        assert!(loaded.has_changes(path, &sys).await.unwrap());
    }

    #[tokio::test]
    async fn test_disk_round_trip_yaml() {
        let sys = InMemorySys::default();
        sys.fs_create_dir_all(Path::new("/sessions"))
            .expect("create dir");
        let path = Path::new("/sessions/session.yaml");

        let session = GenSession::new();
        session
            .set_target("gen_a", "out", OmniPath::new("build/result.txt"))
            .await;
        session
            .set_input_raw("gen_a", "env", serde_json::json!("production"))
            .await;

        session.write_to_disk(path, &sys).await.unwrap();
        let loaded = GenSession::from_disk(path, &sys).await.unwrap();

        assert_eq!(
            loaded.get_target("gen_a", "out").await,
            Some(OmniPath::new("build/result.txt"))
        );
        assert_eq!(
            loaded.get_input_raw("gen_a", "env").await,
            Some(serde_json::json!("production"))
        );
    }

    #[tokio::test]
    async fn test_disk_round_trip_preserves_complex_inputs() {
        let (sys, path) = make_sys();
        let session = GenSession::new();
        let complex = serde_json::json!({ "list": [1, "two", null], "nested": { "ok": true } });
        session.set_input_raw("gen_a", "cfg", complex.clone()).await;

        session.write_to_disk(path, &sys).await.unwrap();
        let loaded = GenSession::from_disk(path, &sys).await.unwrap();

        assert_eq!(loaded.get_input_raw("gen_a", "cfg").await, Some(complex));
    }

    // ── set_inputs_raw() ──────────────────────────────────────────────────────

    #[tokio::test]
    async fn test_set_inputs_raw_bulk_replaces_all_existing() {
        let session = GenSession::new();
        session
            .set_input_raw("gen_a", "old_key", serde_json::json!("old"))
            .await;

        let mut new_inputs = UnorderedMap::default();
        new_inputs.insert("new_key".to_string(), serde_json::json!("new_val"));
        session.set_inputs_raw("gen_a", new_inputs).await;

        assert_eq!(session.get_input_raw("gen_a", "old_key").await, None);
        assert_eq!(
            session.get_input_raw("gen_a", "new_key").await,
            Some(serde_json::json!("new_val"))
        );
    }

    #[tokio::test]
    async fn test_set_inputs_raw_creates_generator_if_absent() {
        let session = GenSession::new();
        let mut inputs = UnorderedMap::default();
        inputs.insert("k".to_string(), serde_json::json!(42));
        session.set_inputs_raw("gen_a", inputs).await;

        assert_eq!(
            session.get_input_raw("gen_a", "k").await,
            Some(serde_json::json!(42))
        );
    }

    #[tokio::test]
    async fn test_set_inputs_raw_with_empty_map_clears_inputs() {
        let session = GenSession::new();
        session
            .set_input_raw("gen_a", "k", serde_json::json!(1))
            .await;
        session
            .set_inputs_raw("gen_a", UnorderedMap::default())
            .await;

        assert_eq!(session.get_input_raw("gen_a", "k").await, None);
    }

    // ── set_inputs() typed overload ───────────────────────────────────────────

    #[tokio::test]
    async fn test_set_inputs_typed_serializes_struct_values() {
        let session = GenSession::new();
        let cfg = TestConfig {
            name: "world".to_string(),
            value: 7,
        };

        let mut inputs = UnorderedMap::default();
        inputs.insert("cfg".to_string(), cfg);
        session.set_inputs("gen_a", inputs).await.unwrap();

        let got: TestConfig = session
            .get_input::<TestConfig>("gen_a", "cfg")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            got,
            TestConfig {
                name: "world".to_string(),
                value: 7
            }
        );
    }

    #[tokio::test]
    async fn test_set_inputs_typed_returns_ok_for_serializable_values() {
        let session = GenSession::new();
        let mut inputs: UnorderedMap<String, serde_json::Value> =
            UnorderedMap::default();
        inputs.insert("k".to_string(), serde_json::json!(99));
        assert!(session.set_inputs("gen_a", inputs).await.is_ok());
    }

    // ── restore_inputs_as_value_bag() – missing generator ─────────────────────

    #[tokio::test]
    async fn test_restore_inputs_as_value_bag_missing_generator_is_no_op() {
        let session = GenSession::new();
        let existing =
            ValueBag::capture_serde1(&serde_json::json!("kept")).to_owned();
        let mut map: UnorderedMap<String, OwnedValueBag> =
            UnorderedMap::default();
        map.insert("k".to_string(), existing);

        session
            .restore_inputs_as_value_bag("no_such_gen", &mut map, true)
            .await;

        // Map is unchanged.
        assert!(map.contains_key("k"));
        assert_eq!(map.len(), 1);
    }

    // ── has_changes() after merge ─────────────────────────────────────────────

    #[tokio::test]
    async fn test_has_changes_true_after_merge_adds_data() {
        let (sys, path) = make_sys();
        let session = GenSession::new();
        session.write_to_disk(path, &sys).await.unwrap();

        let other = GenSession::new();
        other
            .set_target("gen_a", "out", OmniPath::new("a.txt"))
            .await;
        session.merge(other).await;

        // Disk is empty; session now has gen_a.
        assert!(session.has_changes(path, &sys).await.unwrap());
    }

    #[tokio::test]
    async fn test_has_changes_true_after_merge_adds_new_generator() {
        let (sys, path) = make_sys();
        let session = GenSession::new();
        session
            .set_target("gen_a", "out", OmniPath::new("a.txt"))
            .await;
        session.write_to_disk(path, &sys).await.unwrap();

        let other = GenSession::new();
        other
            .set_target("gen_b", "out", OmniPath::new("b.txt"))
            .await;
        session.merge(other).await;

        assert!(session.has_changes(path, &sys).await.unwrap());
    }

    // ── is_empty() – multi-generator ──────────────────────────────────────────

    #[tokio::test]
    async fn test_is_empty_false_when_only_second_generator_has_data() {
        let session = GenSession::new();
        // gen_a gets a target that is then removed (empty entry remains).
        session
            .set_target("gen_a", "out", OmniPath::new("a.txt"))
            .await;
        session.unset_targets("gen_a", ["out"]).await;
        // gen_b has live data.
        session
            .set_target("gen_b", "out", OmniPath::new("b.txt"))
            .await;

        assert!(!session.is_empty().await);
    }

    #[tokio::test]
    async fn test_is_empty_true_when_all_generators_are_empty() {
        let session = GenSession::new();
        session
            .set_target("gen_a", "a", OmniPath::new("a.txt"))
            .await;
        session
            .set_target("gen_b", "b", OmniPath::new("b.txt"))
            .await;
        session.unset_targets("gen_a", ["a"]).await;
        session.unset_targets("gen_b", ["b"]).await;

        assert!(session.is_empty().await);
    }

    // ── SessionFile envelope: versioned format, root, shared ─────────────────

    #[tokio::test]
    async fn test_legacy_bare_map_fails_to_parse() {
        let (sys, path) = make_sys();
        let legacy =
            br#"{ "gen_a": { "targets": {}, "inputs": { "k": "v" } } }"#;
        sys.fs_write_async(path, legacy.to_vec()).await.unwrap();

        assert!(SessionFile::load_or_default(path, &sys).await.is_err());
        assert!(GenSession::from_disk(path, &sys).await.is_err());
    }

    #[tokio::test]
    async fn test_rev1_flattened_file_fails_to_parse() {
        let (sys, path) = make_sys();
        let rev1 = br#"{ "root": true, "gen_a": { "inputs": { "k": "v" } } }"#;
        sys.fs_write_async(path, rev1.to_vec()).await.unwrap();

        assert!(SessionFile::load_or_default(path, &sys).await.is_err());
    }

    #[tokio::test]
    async fn test_empty_envelope_serializes_with_version_only() {
        let json = serde_json::to_string(&SessionFile::default()).unwrap();
        assert_eq!(json, r#"{"version":"1.0.0"}"#);
    }

    #[tokio::test]
    async fn test_versioned_envelope_round_trip() {
        let full = SessionFile::V1_0_0(SessionFileV1_0_0 {
            root: true,
            generators: UnorderedMap::from_iter([(
                "react-lib".to_string(),
                DataImpl {
                    targets: UnorderedMap::default(),
                    inputs: UnorderedMap::from_iter([(
                        "name".to_string(),
                        serde_json::json!("widgets"),
                    )]),
                },
            )]),
            shared: DataImpl {
                targets: UnorderedMap::default(),
                inputs: UnorderedMap::from_iter([(
                    "scope".to_string(),
                    serde_json::json!("@acme"),
                )]),
            },
        });

        let json = serde_json::to_string(&full).unwrap();
        assert!(json.contains(r#""version":"1.0.0""#));

        let back: SessionFile = serde_json::from_str(&json).unwrap();
        assert_eq!(back, full);
    }

    #[tokio::test]
    async fn test_root_is_omitted_when_false_and_emitted_when_true() {
        let without_root = SessionFile::default();
        let json = serde_json::to_string(&without_root).unwrap();
        assert!(!json.contains("root"));

        let with_root = SessionFile::V1_0_0(SessionFileV1_0_0 {
            root: true,
            generators: UnorderedMap::default(),
            shared: DataImpl::default(),
        });
        let json = serde_json::to_string(&with_root).unwrap();
        assert!(json.contains(r#""root":true"#));
    }

    #[tokio::test]
    async fn test_hand_written_entry_without_targets_parses() {
        let (sys, path) = make_sys();
        let raw = br#"{ "version": "1.0.0", "root": true, "generators": { "scaffold": { "inputs": { "scope": "@acme" } } } }"#;
        sys.fs_write_async(path, raw.to_vec()).await.unwrap();

        let file = SessionFile::load_or_default(path, &sys)
            .await
            .unwrap()
            .into_v1();
        assert!(file.root);
        let entry = file.generators.get("scaffold").unwrap();
        assert!(entry.targets.is_empty());
        assert_eq!(
            entry.inputs.get("scope"),
            Some(&serde_json::json!("@acme"))
        );
    }

    #[tokio::test]
    async fn test_shared_block_parses_and_round_trips() {
        let (sys, path) = make_sys();
        let raw = br#"{ "version": "1.0.0", "generators": { "gen_a": { "inputs": { "name": "widget" } } }, "shared": { "inputs": { "scope": "@acme" } } }"#;
        sys.fs_write_async(path, raw.to_vec()).await.unwrap();

        let session = GenSession::from_disk(path, &sys).await.unwrap();
        assert_eq!(
            session.get_input_raw("gen_a", "name").await,
            Some(serde_json::json!("widget"))
        );
        assert_eq!(
            session.get_shared_input_raw("scope").await,
            Some(serde_json::json!("@acme"))
        );
    }

    #[tokio::test]
    async fn test_generator_named_like_reserved_keys_round_trips() {
        let (sys, path) = make_sys();
        let session = GenSession::new();
        for name in ["root", "version", "shared", "generators"] {
            session
                .set_input_raw(name, "k", serde_json::json!(name))
                .await;
        }
        session.write_to_disk(path, &sys).await.unwrap();

        let reloaded = GenSession::from_disk(path, &sys).await.unwrap();
        for name in ["root", "version", "shared", "generators"] {
            assert_eq!(
                reloaded.get_input_raw(name, "k").await,
                Some(serde_json::json!(name))
            );
        }
    }

    #[tokio::test]
    async fn test_has_changes_reads_versioned_file() {
        let (sys, path) = make_sys();
        let raw = br#"{ "version": "1.0.0", "root": true, "generators": { "gen_a": { "inputs": { "k": "v" } } } }"#;
        sys.fs_write_async(path, raw.to_vec()).await.unwrap();

        let session = GenSession::from_disk(path, &sys).await.unwrap();
        assert!(!session.has_changes(path, &sys).await.unwrap());

        session
            .set_input_raw("gen_a", "k", serde_json::json!("changed"))
            .await;
        assert!(session.has_changes(path, &sys).await.unwrap());
    }

    // ── resolved_for() / overlay_generator() / cascade ────────────────────────

    #[tokio::test]
    async fn test_resolved_for_shared_only() {
        let session = GenSession::new();
        session
            .set_shared_input_raw("scope", serde_json::json!("@acme"))
            .await;

        let resolved = session.resolved_for("gen_a").await;
        assert_eq!(
            resolved.inputs.get("scope"),
            Some(&serde_json::json!("@acme"))
        );
    }

    #[tokio::test]
    async fn test_resolved_for_specific_overrides_shared_within_file() {
        let session = GenSession::new();
        session
            .set_shared_input_raw("color", serde_json::json!("shared"))
            .await;
        session
            .set_input_raw("gen_a", "color", serde_json::json!("specific"))
            .await;

        let resolved = session.resolved_for("gen_a").await;
        assert_eq!(
            resolved.inputs.get("color"),
            Some(&serde_json::json!("specific"))
        );
    }

    #[tokio::test]
    async fn test_resolved_for_no_data_is_empty() {
        let session = GenSession::new();
        assert!(session.resolved_for("gen_a").await.is_empty());
    }

    #[tokio::test]
    async fn test_cascade_nearer_shared_beats_farther_specific() {
        let farther = GenSession::new();
        farther
            .set_input_raw(
                "gen_a",
                "color",
                serde_json::json!("farther-specific"),
            )
            .await;

        let nearer = GenSession::new();
        nearer
            .set_shared_input_raw("color", serde_json::json!("nearer-shared"))
            .await;

        let effective = GenSession::new();
        effective
            .overlay_generator("gen_a", farther.resolved_for("gen_a").await)
            .await;
        effective
            .overlay_generator("gen_a", nearer.resolved_for("gen_a").await)
            .await;

        assert_eq!(
            effective.get_input_raw("gen_a", "color").await,
            Some(serde_json::json!("nearer-shared"))
        );
    }

    #[tokio::test]
    async fn test_root_and_shared_survive_delta_save() {
        let (sys, path) = make_sys();
        let raw = br#"{ "version": "1.0.0", "root": true, "generators": { "gen_a": { "inputs": { "k": "v" } } }, "shared": { "inputs": { "scope": "@acme" } } }"#;
        sys.fs_write_async(path, raw.to_vec()).await.unwrap();

        let session = GenSession::new();
        let outcome = session
            .write_delta_or_prune(path, Path::new("/sessions"), &sys)
            .await
            .unwrap();
        assert_eq!(outcome, DeltaSaveOutcome::Wrote);

        let reloaded = SessionFile::load_or_default(path, &sys)
            .await
            .unwrap()
            .into_v1();
        assert!(reloaded.root);
        assert!(reloaded.generators.is_empty());
        assert_eq!(
            reloaded.shared.inputs.get("scope"),
            Some(&serde_json::json!("@acme"))
        );
    }

    #[tokio::test]
    async fn test_prune_retains_shared_only_file() {
        let (sys, path) = make_sys();
        let raw = br#"{ "version": "1.0.0", "generators": { "gen_a": { "inputs": { "k": "v" } } }, "shared": { "inputs": { "scope": "@acme" } } }"#;
        sys.fs_write_async(path, raw.to_vec()).await.unwrap();

        let session = GenSession::new();
        let outcome = session
            .write_delta_or_prune(path, Path::new("/sessions"), &sys)
            .await
            .unwrap();
        assert_eq!(outcome, DeltaSaveOutcome::Wrote);
        assert!(sys.fs_exists_no_err_async(path).await);

        let reloaded = SessionFile::load_or_default(path, &sys)
            .await
            .unwrap()
            .into_v1();
        assert!(reloaded.generators.is_empty());
        assert_eq!(
            reloaded.shared.inputs.get("scope"),
            Some(&serde_json::json!("@acme"))
        );
    }

    // ── is_root_marked() ──────────────────────────────────────────────────────

    #[tokio::test]
    async fn test_is_root_marked_true() {
        let (sys, path) = make_sys();
        let raw = br#"{ "version": "1.0.0", "root": true }"#;
        sys.fs_write_async(path, raw.to_vec()).await.unwrap();
        assert!(GenSession::is_root_marked(path, &sys).await.unwrap());
    }

    #[tokio::test]
    async fn test_is_root_marked_false_for_bare_file() {
        let (sys, path) = make_sys();
        let raw = br#"{ "version": "1.0.0", "generators": { "gen_a": { "inputs": {} } } }"#;
        sys.fs_write_async(path, raw.to_vec()).await.unwrap();
        assert!(!GenSession::is_root_marked(path, &sys).await.unwrap());
    }

    #[tokio::test]
    async fn test_is_root_marked_false_on_missing_file() {
        let sys = InMemorySys::default();
        assert!(
            !GenSession::is_root_marked(Path::new("/nope.json"), &sys)
                .await
                .unwrap()
        );
    }

    // ── retain_delta_against() ────────────────────────────────────────────────

    fn empty_set() -> UnorderedSet<String> {
        UnorderedSet::default()
    }

    #[tokio::test]
    async fn test_delta_drops_inherited_keeps_local_prunes_emptied() {
        let baseline = GenSession::new();
        baseline
            .set_input_raw("gen_a", "scope", serde_json::json!("@acme"))
            .await;
        baseline
            .set_input_raw("gen_b", "only", serde_json::json!("base"))
            .await;

        let session = GenSession::new();
        session
            .set_input_raw("gen_a", "scope", serde_json::json!("@acme"))
            .await;
        session
            .set_input_raw("gen_a", "name", serde_json::json!("widget"))
            .await;
        session
            .set_input_raw("gen_b", "only", serde_json::json!("base"))
            .await;

        session
            .retain_delta_against(&baseline, &empty_set(), &empty_set())
            .await;

        assert_eq!(session.get_input_raw("gen_a", "scope").await, None);
        assert_eq!(
            session.get_input_raw("gen_a", "name").await,
            Some(serde_json::json!("widget"))
        );
        assert_eq!(session.get_input_raw("gen_b", "only").await, None);
    }

    #[tokio::test]
    async fn test_delta_pins_explicit_value_even_when_equal_to_baseline() {
        let baseline = GenSession::new();
        baseline
            .set_input_raw("gen_a", "scope", serde_json::json!("@acme"))
            .await;

        let session = GenSession::new();
        session
            .set_input_raw("gen_a", "scope", serde_json::json!("@acme"))
            .await;

        let mut pinned_inputs = UnorderedSet::default();
        pinned_inputs.insert("scope".to_string());

        session
            .retain_delta_against(&baseline, &pinned_inputs, &empty_set())
            .await;

        assert_eq!(
            session.get_input_raw("gen_a", "scope").await,
            Some(serde_json::json!("@acme"))
        );
    }

    #[tokio::test]
    async fn test_delta_removes_generator_when_all_keys_inherited() {
        let baseline = GenSession::new();
        baseline
            .set_target("gen_a", "dest", OmniPath::new("src"))
            .await;
        baseline
            .set_input_raw("gen_a", "scope", serde_json::json!("@acme"))
            .await;

        let session = GenSession::new();
        session
            .set_target("gen_a", "dest", OmniPath::new("src"))
            .await;
        session
            .set_input_raw("gen_a", "scope", serde_json::json!("@acme"))
            .await;

        session
            .retain_delta_against(&baseline, &empty_set(), &empty_set())
            .await;

        assert!(session.is_empty().await);
    }

    #[tokio::test]
    async fn test_delta_keeps_value_that_differs_even_if_textually_close() {
        let baseline = GenSession::new();
        baseline
            .set_target("gen_a", "dest", OmniPath::new("./src"))
            .await;

        let session = GenSession::new();
        session
            .set_target("gen_a", "dest", OmniPath::new("src"))
            .await;

        session
            .retain_delta_against(&baseline, &empty_set(), &empty_set())
            .await;

        assert_eq!(
            session.get_target("gen_a", "dest").await,
            Some(OmniPath::new("src"))
        );
    }

    #[tokio::test]
    async fn test_delta_keeps_generator_absent_from_baseline() {
        let baseline = GenSession::new();

        let session = GenSession::new();
        session
            .set_input_raw("gen_a", "scope", serde_json::json!("@acme"))
            .await;

        session
            .retain_delta_against(&baseline, &empty_set(), &empty_set())
            .await;

        assert_eq!(
            session.get_input_raw("gen_a", "scope").await,
            Some(serde_json::json!("@acme"))
        );
    }

    #[tokio::test]
    async fn test_delta_drops_empty_entry_absent_from_baseline() {
        let sys = InMemorySys::default();
        let path = Path::new("/repo/.omni/generator.json");

        let baseline = GenSession::new();
        let session = GenSession::new();
        // A generator that produced no remembered inputs and no targets leaves
        // an empty entry behind.
        session
            .set_input_raw("gen_a", "k", serde_json::json!("v"))
            .await;
        session.unset_inputs("gen_a", ["k"]).await;

        session
            .retain_delta_against(&baseline, &empty_set(), &empty_set())
            .await;

        // The empty entry is dropped, so an absent file is not a difference and
        // nothing is written or pruned.
        assert!(!session.delta_differs_from_disk(path, &sys).await.unwrap());
        let outcome = session
            .write_delta_or_prune(path, Path::new("/repo/.omni"), &sys)
            .await
            .unwrap();
        assert_eq!(outcome, DeltaSaveOutcome::Unchanged);
        assert!(!sys.fs_exists_no_err_async(path).await);
    }

    #[tokio::test]
    async fn test_write_delta_prune_of_absent_file_is_unchanged() {
        let sys = InMemorySys::default();
        let path = Path::new("/repo/.omni/generator.json");

        // An effectively-empty session (empty entry) against a file that does
        // not exist must not error trying to remove a missing file.
        let session = GenSession::new();
        session
            .set_input_raw("gen_a", "k", serde_json::json!("v"))
            .await;
        session.unset_inputs("gen_a", ["k"]).await;

        let outcome = session
            .write_delta_or_prune(path, Path::new("/repo/.omni"), &sys)
            .await
            .unwrap();
        assert_eq!(outcome, DeltaSaveOutcome::Unchanged);
        assert!(!sys.fs_exists_no_err_async(path).await);
    }

    // ── write_delta_or_prune() / delta_differs_from_disk() ────────────────────

    #[tokio::test]
    async fn test_write_delta_writes_and_creates_dir() {
        let sys = InMemorySys::default();
        let gen_dir = Path::new("/repo/pkg/.omni");
        let path = Path::new("/repo/pkg/.omni/generator.json");

        let session = GenSession::new();
        session
            .set_input_raw("gen_a", "name", serde_json::json!("widget"))
            .await;

        assert!(session.delta_differs_from_disk(path, &sys).await.unwrap());
        let outcome = session
            .write_delta_or_prune(path, gen_dir, &sys)
            .await
            .unwrap();
        assert_eq!(outcome, DeltaSaveOutcome::Wrote);
        assert!(sys.fs_exists_no_err_async(path).await);
    }

    #[tokio::test]
    async fn test_write_delta_unchanged_when_matching_disk() {
        let (sys, path) = make_sys();
        let raw = br#"{ "version": "1.0.0", "generators": { "gen_a": { "inputs": { "k": "v" } } } }"#;
        sys.fs_write_async(path, raw.to_vec()).await.unwrap();

        let session = GenSession::new();
        session
            .set_input_raw("gen_a", "k", serde_json::json!("v"))
            .await;

        assert!(!session.delta_differs_from_disk(path, &sys).await.unwrap());
        let outcome = session
            .write_delta_or_prune(path, Path::new("/sessions"), &sys)
            .await
            .unwrap();
        assert_eq!(outcome, DeltaSaveOutcome::Unchanged);
    }

    #[tokio::test]
    async fn test_write_delta_prunes_emptied_non_root_file() {
        let (sys, path) = make_sys();
        let raw = br#"{ "version": "1.0.0", "generators": { "gen_a": { "inputs": { "k": "v" } } } }"#;
        sys.fs_write_async(path, raw.to_vec()).await.unwrap();

        let session = GenSession::new();

        let outcome = session
            .write_delta_or_prune(path, Path::new("/sessions"), &sys)
            .await
            .unwrap();
        assert_eq!(outcome, DeltaSaveOutcome::Pruned);
        assert!(!sys.fs_exists_no_err_async(path).await);
    }

    #[tokio::test]
    async fn test_write_delta_preserves_root_seal_when_generators_emptied() {
        let (sys, path) = make_sys();
        let raw = br#"{ "version": "1.0.0", "root": true, "generators": { "gen_a": { "inputs": { "k": "v" } } } }"#;
        sys.fs_write_async(path, raw.to_vec()).await.unwrap();

        let session = GenSession::new();

        let outcome = session
            .write_delta_or_prune(path, Path::new("/sessions"), &sys)
            .await
            .unwrap();
        assert_eq!(outcome, DeltaSaveOutcome::Wrote);
        assert!(sys.fs_exists_no_err_async(path).await);

        let reloaded = SessionFile::load_or_default(path, &sys)
            .await
            .unwrap()
            .into_v1();
        assert!(reloaded.root);
        assert!(reloaded.generators.is_empty());
    }

    // ── RFC 0032: chain sidecar, guard and atomic save ────────────────────────

    #[tokio::test]
    async fn test_save_writes_the_chain_sidecar_and_the_same_json_version() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(".omni/generator.json");
        let sys = RealSys;

        let session = GenSession::new();
        session
            .set_target("gen_a", "out", OmniPath::new("a.txt"))
            .await;
        let outcome = session
            .write_delta_or_prune(&path, dir.path().join(".omni"), &sys)
            .await
            .unwrap();

        assert_eq!(outcome, DeltaSaveOutcome::Wrote);
        let bytes = std::fs::read(&path).unwrap();
        let text = String::from_utf8(bytes.clone()).unwrap();
        assert!(text.contains(r#""version": "1.0.0""#), "{text}");
        assert_eq!(
            std::fs::read(crate::migration::chain_path_for(&path)).unwrap(),
            crate::migration::chain_bytes()
        );
        assert!(crate::migration::guard_path_for(&path).exists());

        let loaded = GenSession::from_disk(&path, &sys).await.unwrap();
        assert_eq!(
            loaded.get_target("gen_a", "out").await,
            Some(OmniPath::new("a.txt"))
        );
        assert_eq!(
            std::fs::read(&path).unwrap(),
            bytes,
            "loading does not rewrite the session"
        );
    }

    #[tokio::test]
    async fn test_prune_removes_the_session_and_its_chain_sidecar_under_the_guard()
     {
        let dir = tempfile::tempdir().unwrap();
        let gen_dir = dir.path().join(".omni");
        std::fs::create_dir_all(&gen_dir).unwrap();
        let path = gen_dir.join("generator.json");
        let raw = br#"{ "version": "1.0.0", "generators": { "gen_a": { "inputs": { "k": "v" } } } }"#;
        std::fs::write(&path, raw).unwrap();
        std::fs::write(
            crate::migration::chain_path_for(&path),
            crate::migration::chain_bytes(),
        )
        .unwrap();

        let session = GenSession::new();
        let outcome = session
            .write_delta_or_prune(&path, &gen_dir, &RealSys)
            .await
            .unwrap();

        assert_eq!(outcome, DeltaSaveOutcome::Pruned);
        assert!(!path.exists());
        assert!(!crate::migration::chain_path_for(&path).exists());
    }

    #[tokio::test]
    async fn test_a_foreign_chain_sidecar_blocks_load_and_save() {
        let dir = tempfile::tempdir().unwrap();
        let gen_dir = dir.path().join(".omni");
        std::fs::create_dir_all(&gen_dir).unwrap();
        let path = gen_dir.join("generator.json");
        let raw = br#"{ "version": "1.0.0", "generators": { "gen_a": { "inputs": { "k": "v" } } } }"#;
        std::fs::write(&path, raw).unwrap();
        std::fs::write(
            crate::migration::chain_path_for(&path),
            b"source-pins\n",
        )
        .unwrap();

        assert!(GenSession::from_disk(&path, &RealSys).await.is_err());
        assert!(SessionFile::load_or_default(&path, &RealSys).await.is_err());

        let mut targets = UnorderedMap::default();
        targets.insert("out".to_string(), OmniPath::new("a.txt"));
        let session = GenSession::with_restored(
            "gen_a",
            targets,
            UnorderedMap::default(),
        );
        let before = std::fs::read(&path).unwrap();
        assert!(
            session
                .write_delta_or_prune(&path, &gen_dir, &RealSys)
                .await
                .is_err()
        );
        assert_eq!(std::fs::read(&path).unwrap(), before);
        assert!(session.write_to_disk(&path, &RealSys).await.is_err());
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }

    #[tokio::test]
    async fn test_a_malformed_session_fails_without_a_write() {
        let dir = tempfile::tempdir().unwrap();
        let gen_dir = dir.path().join(".omni");
        std::fs::create_dir_all(&gen_dir).unwrap();
        let path = gen_dir.join("generator.json");
        let raw = br#"{ "version": "1.0.0""#;
        std::fs::write(&path, raw).unwrap();
        let before = std::fs::read(&path).unwrap();

        let session = GenSession::new();
        session
            .set_input_raw("gen_a", "k", serde_json::json!("v"))
            .await;
        assert!(
            session
                .write_delta_or_prune(&path, &gen_dir, &RealSys)
                .await
                .is_err()
        );
        assert_eq!(std::fs::read(&path).unwrap(), before);
        assert!(!crate::migration::chain_path_for(&path).exists());
    }

    #[tokio::test]
    async fn test_an_unknown_newer_version_fails_without_a_write() {
        let dir = tempfile::tempdir().unwrap();
        let gen_dir = dir.path().join(".omni");
        std::fs::create_dir_all(&gen_dir).unwrap();
        let path = gen_dir.join("generator.json");
        let raw = br#"{ "version": "2.0.0", "generators": {} }"#;
        std::fs::write(&path, raw).unwrap();
        let before = std::fs::read(&path).unwrap();

        let session = GenSession::new();
        session
            .set_input_raw("gen_a", "k", serde_json::json!("v"))
            .await;
        let error = session
            .write_delta_or_prune(&path, &gen_dir, &RealSys)
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("2.0.0"),
            "the error should name the unsupported version: {error}"
        );
        let error = GenSession::from_disk(&path, &RealSys)
            .await
            .expect_err("an unknown version must fail the load");
        assert!(
            error.to_string().contains("2.0.0"),
            "the error should name the unsupported version: {error}"
        );
        assert_eq!(std::fs::read(&path).unwrap(), before);
        assert!(!crate::migration::chain_path_for(&path).exists());
    }

    #[tokio::test]
    async fn test_a_missing_session_loads_as_default_and_writes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested/.omni/generator.json");

        let loaded =
            SessionFile::load_or_default(&path, &RealSys).await.unwrap();
        assert_eq!(loaded, SessionFile::default());
        assert!(!dir.path().join("nested").exists());
        assert!(!crate::migration::chain_path_for(&path).exists());
        assert!(!crate::migration::guard_path_for(&path).exists());
    }

    #[tokio::test]
    async fn test_a_save_waits_for_the_session_guard() {
        let dir = tempfile::tempdir().unwrap();
        let gen_dir = dir.path().join(".omni");
        std::fs::create_dir_all(&gen_dir).unwrap();
        let path = gen_dir.join("generator.json");

        let lock_path = crate::migration::guard_path_for(&path);
        let file = omni_migration::open_lock(&RealSys, &lock_path).unwrap();
        let guard =
            omni_migration::MigrationGuard::acquire_exclusive(file).unwrap();

        let session = std::sync::Arc::new(GenSession::new());
        session
            .set_input_raw("gen_a", "k", serde_json::json!("v"))
            .await;
        let task_path = path.clone();
        let task_dir = gen_dir.clone();
        let task_session = session.clone();
        let mut task = tokio::spawn(async move {
            task_session
                .write_delta_or_prune(&task_path, &task_dir, &RealSys)
                .await
        });

        assert!(
            tokio::time::timeout(
                std::time::Duration::from_millis(150),
                &mut task,
            )
            .await
            .is_err(),
            "the save must wait while the session holds the guard"
        );

        drop(guard);
        let outcome = task.await.unwrap().unwrap();
        assert_eq!(outcome, DeltaSaveOutcome::Wrote);
    }

    // ── RFC 0032: failed atomic save ─────────────────────────────────────────

    /// A real filesystem whose rename can be made to fail, so a save can be
    /// interrupted between staging and publication.
    #[derive(Clone)]
    struct FlakySys {
        inner: RealSys,
        fail_rename: std::sync::Arc<std::sync::atomic::AtomicBool>,
        pause_remove: std::sync::Arc<std::sync::atomic::AtomicBool>,
        remove_entered: std::sync::Arc<tokio::sync::Notify>,
        remove_release:
            std::sync::Arc<(std::sync::Mutex<bool>, std::sync::Condvar)>,
    }

    impl FlakySys {
        fn new() -> Self {
            Self {
                inner: RealSys,
                fail_rename: std::sync::Arc::new(
                    std::sync::atomic::AtomicBool::new(false),
                ),
                pause_remove: std::sync::Arc::new(
                    std::sync::atomic::AtomicBool::new(false),
                ),
                remove_entered: std::sync::Arc::new(tokio::sync::Notify::new()),
                remove_release: std::sync::Arc::new((
                    std::sync::Mutex::new(false),
                    std::sync::Condvar::new(),
                )),
            }
        }

        fn fail_renames(&self, fail: bool) {
            self.fail_rename
                .store(fail, std::sync::atomic::Ordering::SeqCst);
        }

        fn pause_remove(&self) {
            self.pause_remove
                .store(true, std::sync::atomic::Ordering::SeqCst);
        }

        fn release_remove(&self) {
            let (lock, condvar) = &*self.remove_release;
            *lock.lock().unwrap() = true;
            condvar.notify_all();
        }
    }

    impl system_traits::BaseFsOpen for FlakySys {
        type File = <RealSys as system_traits::BaseFsOpen>::File;

        fn base_fs_open(
            &self,
            path: &Path,
            options: &system_traits::OpenOptions,
        ) -> std::io::Result<Self::File> {
            self.inner.base_fs_open(path, options)
        }
    }

    impl system_traits::BaseFsRename for FlakySys {
        fn base_fs_rename(
            &self,
            from: &Path,
            to: &Path,
        ) -> std::io::Result<()> {
            if self.fail_rename.load(std::sync::atomic::Ordering::SeqCst) {
                return Err(std::io::Error::other("injected rename failure"));
            }
            self.inner.base_fs_rename(from, to)
        }
    }

    impl system_traits::BaseFsRemoveFile for FlakySys {
        fn base_fs_remove_file(&self, path: &Path) -> std::io::Result<()> {
            if self
                .pause_remove
                .swap(false, std::sync::atomic::Ordering::SeqCst)
            {
                self.remove_entered.notify_one();
                let (lock, condvar) = &*self.remove_release;
                let released = condvar
                    .wait_timeout_while(
                        lock.lock().unwrap(),
                        std::time::Duration::from_secs(5),
                        |released| !*released,
                    )
                    .unwrap();
                assert!(*released.0, "the prune removal was not released");
            }
            self.inner.base_fs_remove_file(path)
        }
    }

    #[async_trait::async_trait]
    impl system_traits::BaseFsReadAsync for FlakySys {
        async fn base_fs_read_async(
            &self,
            path: &Path,
        ) -> std::io::Result<std::borrow::Cow<'static, [u8]>> {
            self.inner.base_fs_read_async(path).await
        }
    }

    #[async_trait::async_trait]
    impl system_traits::BaseFsMetadataAsync for FlakySys {
        type Metadata =
            <RealSys as system_traits::BaseFsMetadataAsync>::Metadata;

        async fn base_fs_metadata_async(
            &self,
            path: &Path,
        ) -> std::io::Result<Self::Metadata> {
            self.inner.base_fs_metadata_async(path).await
        }

        async fn base_fs_symlink_metadata_async(
            &self,
            path: &Path,
        ) -> std::io::Result<Self::Metadata> {
            self.inner.base_fs_symlink_metadata_async(path).await
        }
    }

    #[async_trait::async_trait]
    impl system_traits::BaseFsCreateDirAsync for FlakySys {
        async fn base_fs_create_dir_async(
            &self,
            path: &Path,
            options: &system_traits::CreateDirOptions,
        ) -> std::io::Result<()> {
            self.inner.base_fs_create_dir_async(path, options).await
        }
    }

    #[async_trait::async_trait]
    impl system_traits::BaseFsRemoveFileAsync for FlakySys {
        async fn base_fs_remove_file_async(
            &self,
            path: &Path,
        ) -> std::io::Result<()> {
            self.inner.base_fs_remove_file_async(path).await
        }
    }

    #[tokio::test]
    async fn test_a_failed_save_leaves_the_previous_session_byte_for_byte() {
        let dir = tempfile::tempdir().unwrap();
        let gen_dir = dir.path().join(".omni");
        let path = gen_dir.join("generator.json");
        let sys = FlakySys::new();

        let session = GenSession::new();
        session
            .set_target("gen_a", "out", OmniPath::new("a.txt"))
            .await;
        session
            .write_delta_or_prune(&path, &gen_dir, &sys)
            .await
            .unwrap();
        let before = std::fs::read(&path).unwrap();
        let chain_before =
            std::fs::read(crate::migration::chain_path_for(&path)).unwrap();

        sys.fail_renames(true);
        session
            .set_target("gen_a", "out", OmniPath::new("changed.txt"))
            .await;
        let error = session
            .write_delta_or_prune(&path, &gen_dir, &sys)
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("rename"),
            "unexpected error: {error}"
        );
        assert_eq!(
            std::fs::read(&path).unwrap(),
            before,
            "a failed save must not replace or truncate the session"
        );
        assert_eq!(
            std::fs::read(crate::migration::chain_path_for(&path)).unwrap(),
            chain_before
        );
        assert!(
            std::fs::read_dir(&gen_dir)
                .unwrap()
                .filter_map(Result::ok)
                .all(|entry| {
                    !entry
                        .file_name()
                        .to_string_lossy()
                        .starts_with(".omni-atomic-")
                }),
            "the staging file is cleaned up"
        );

        sys.fail_renames(false);
        let outcome = session
            .write_delta_or_prune(&path, &gen_dir, &sys)
            .await
            .unwrap();
        assert_eq!(outcome, DeltaSaveOutcome::Wrote);
    }

    #[tokio::test]
    async fn test_a_cancelled_prune_keeps_the_guard_until_removals_finish() {
        let dir = tempfile::tempdir().unwrap();
        let gen_dir = dir.path().join(".omni");
        std::fs::create_dir_all(&gen_dir).unwrap();
        let path = gen_dir.join("generator.json");
        std::fs::write(
            &path,
            br#"{ "version": "1.0.0", "generators": { "gen_a": { "inputs": { "k": "v" } } } }"#,
        )
        .unwrap();
        std::fs::write(
            crate::migration::chain_path_for(&path),
            crate::migration::chain_bytes(),
        )
        .unwrap();

        let sys = FlakySys::new();
        sys.pause_remove();
        let session = std::sync::Arc::new(GenSession::new());
        let task_path = path.clone();
        let task_dir = gen_dir.clone();
        let task_sys = sys.clone();
        let task_session = session.clone();
        let task = tokio::spawn(async move {
            task_session
                .write_delta_or_prune(&task_path, &task_dir, &task_sys)
                .await
        });

        tokio::time::timeout(
            std::time::Duration::from_secs(5),
            sys.remove_entered.notified(),
        )
        .await
        .expect("the prune should start removing the session");

        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());

        // The detached blocking closure still owns the guard, so a peer cannot
        // start mutating between the unlinks.
        let guard_path = crate::migration::guard_path_for(&path);
        let file = omni_migration::open_lock(&RealSys, &guard_path).unwrap();
        assert!(
            omni_migration::MigrationGuard::try_acquire_exclusive(file)
                .unwrap()
                .is_none(),
            "the cancelled prune must keep its guard until removals finish"
        );

        sys.release_remove();

        let mut reacquired = None;
        for _ in 0..200 {
            let file =
                omni_migration::open_lock(&RealSys, &guard_path).unwrap();
            if let Some(guard) =
                omni_migration::MigrationGuard::try_acquire_exclusive(file)
                    .unwrap()
            {
                reacquired = Some(guard);
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        assert!(reacquired.is_some(), "the prune should release the guard");
        drop(reacquired);

        assert!(!path.exists());
        assert!(!crate::migration::chain_path_for(&path).exists());
    }

    #[tokio::test]
    async fn test_an_empty_retry_removes_a_stale_sidecar() {
        let dir = tempfile::tempdir().unwrap();
        let gen_dir = dir.path().join(".omni");
        std::fs::create_dir_all(&gen_dir).unwrap();
        let path = gen_dir.join("generator.json");
        std::fs::write(
            crate::migration::chain_path_for(&path),
            crate::migration::chain_bytes(),
        )
        .unwrap();

        let session = GenSession::new();
        let outcome = session
            .write_delta_or_prune(&path, &gen_dir, &RealSys)
            .await
            .unwrap();

        assert_eq!(outcome, DeltaSaveOutcome::Unchanged);
        assert!(!path.exists());
        assert!(!crate::migration::chain_path_for(&path).exists());
    }

    #[tokio::test]
    async fn test_an_unchanged_save_repairs_a_missing_sidecar() {
        let dir = tempfile::tempdir().unwrap();
        let gen_dir = dir.path().join(".omni");
        std::fs::create_dir_all(&gen_dir).unwrap();
        let path = gen_dir.join("generator.json");
        std::fs::write(
            &path,
            br#"{ "version": "1.0.0", "generators": { "gen_a": { "inputs": { "k": "v" } } } }"#,
        )
        .unwrap();
        let before = std::fs::read(&path).unwrap();

        let session = GenSession::new();
        session
            .set_input_raw("gen_a", "k", serde_json::json!("v"))
            .await;
        let outcome = session
            .write_delta_or_prune(&path, &gen_dir, &RealSys)
            .await
            .unwrap();

        assert_eq!(outcome, DeltaSaveOutcome::Unchanged);
        assert_eq!(
            std::fs::read(&path).unwrap(),
            before,
            "an unchanged save must not rewrite the document"
        );
        assert_eq!(
            std::fs::read(crate::migration::chain_path_for(&path)).unwrap(),
            crate::migration::chain_bytes()
        );
    }
}
