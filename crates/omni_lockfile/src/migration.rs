//! RFC 0032 observation and a zero-step migration catalog for the workspace
//! source lockfile.
//!
//! The lockfile keeps its current `1.0.0` document. This module only makes it
//! observable by the shared migration contract: it reads the document, maps the
//! version tag, computes a content revision, and holds the existing advisory
//! lock in a session. No transition is defined and no document is rewritten.

use std::path::{Path, PathBuf};

use omni_migration::{
    AuthorizedStep, BackendSupport, Catalog, CatalogId, Chain, ChainBinding,
    ChainName, Error, GuardedObservation, MigrationGuard, MigrationSession,
    MigrationStore, Revision, Stamp, Step, StepCapabilities, StepId,
    StepOutcome, StoreId, Version, open_lock,
};
use serde_json::Value;
use system_traits::{FsFileLock, FsRead, FsReadAsync};

use crate::lockfile_data::LockfileData;

/// The chain this store belongs to. It is written beside the lockfile in a
/// `.chain` sidecar once the lockfile is next saved.
pub const CHAIN: ChainName = ChainName::new("source-pins");

/// The catalog identity for the zero-step source-lockfile chain.
pub const CATALOG: CatalogId = CatalogId(0x0032_0001);

/// The only lockfile version this build reads.
pub const CURRENT: Version = Version(1);

/// Suffix of the sidecar that records [`CHAIN`].
pub const CHAIN_SUFFIX: &str = ".chain";

/// The sidecar path for `path`.
pub fn chain_path_for(path: &Path) -> PathBuf {
    sidecar_path(path, CHAIN_SUFFIX)
}

/// The bytes a normal save writes to the chain sidecar.
pub fn chain_bytes() -> &'static [u8] {
    b"source-pins\n"
}

/// A step type for the zero-step chain. No value exists today; a future
/// migration adds variants and a real catalog edge.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SourceLockfileStep {}

impl StepId for SourceLockfileStep {
    fn stable_id(&self) -> u32 {
        match *self {}
    }
}

/// The read-only catalog for the source-lockfile chain.
#[derive(Clone, Copy, Debug, Default)]
pub struct SourceLockfileCatalog;

impl SourceLockfileCatalog {
    pub fn new() -> Self {
        Self
    }

    fn binding(&self) -> ChainBinding {
        source_chain().binding(CHAIN)
    }

    fn backend(&self) -> BackendSupport {
        // `atomic_file::write` stages and replaces the document but does not
        // sync the parent directory. Every future step is therefore refused
        // until the backend grows a parent sync.
        BackendSupport {
            durable: false,
            atomic_publish: true,
        }
    }
}

fn source_chain() -> Chain<'static, SourceLockfileStep> {
    Chain::new(CURRENT, &[]).expect("the static source-lockfile chain is valid")
}

impl Catalog<SourceLockfileStep> for SourceLockfileCatalog {
    fn id(&self) -> CatalogId {
        CATALOG
    }

    fn binding(&self) -> ChainBinding {
        self.binding()
    }

    fn backend(&self) -> BackendSupport {
        self.backend()
    }

    fn capabilities(
        &self,
        _step: Step<SourceLockfileStep>,
    ) -> Option<StepCapabilities> {
        None
    }
}

/// The source lockfile as a migration store.
pub struct SourceLockfileStore<S> {
    sys: S,
    path: PathBuf,
}

impl<S> SourceLockfileStore<S> {
    pub fn new(sys: S, path: impl Into<PathBuf>) -> Self {
        Self {
            sys,
            path: path.into(),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl<S: system_traits::FsRead> SourceLockfileStore<S> {
    /// Observe without taking the guard. The lockfile is one atomically
    /// replaced document, so a single read is coherent.
    pub fn observe(&self) -> Result<Stamp, Error> {
        read_stamp(&self.sys, &self.path)
    }
}

impl<S> MigrationStore<SourceLockfileStep> for SourceLockfileStore<S>
where
    S: omni_migration::MigrationSys,
    <S as system_traits::BaseFsOpen>::File: FsFileLock,
{
    type Session<'a>
        = SourceLockfileSession<'a, S>
    where
        Self: 'a;

    fn begin_migration(&self) -> Result<Self::Session<'_>, Error> {
        let lock_path = sidecar_path(&self.path, ".lock");
        let file = open_lock(&self.sys, &lock_path)?;
        let guard = MigrationGuard::acquire_exclusive(file)?;
        Ok(SourceLockfileSession {
            store: self,
            _guard: guard,
        })
    }
}

/// A guarded source-lockfile session.
pub struct SourceLockfileSession<'a, S>
where
    S: omni_migration::MigrationSys,
    <S as system_traits::BaseFsOpen>::File: FsFileLock,
{
    store: &'a SourceLockfileStore<S>,
    _guard: MigrationGuard<<S as system_traits::BaseFsOpen>::File>,
}

impl<S> Catalog<SourceLockfileStep> for SourceLockfileSession<'_, S>
where
    S: omni_migration::MigrationSys,
    <S as system_traits::BaseFsOpen>::File: FsFileLock,
{
    fn id(&self) -> CatalogId {
        CATALOG
    }

    fn binding(&self) -> ChainBinding {
        source_chain().binding(CHAIN)
    }

    fn backend(&self) -> BackendSupport {
        SourceLockfileCatalog.backend()
    }

    fn capabilities(
        &self,
        _step: Step<SourceLockfileStep>,
    ) -> Option<StepCapabilities> {
        None
    }
}

impl<S> MigrationSession<SourceLockfileStep> for SourceLockfileSession<'_, S>
where
    S: omni_migration::MigrationSys,
    <S as system_traits::BaseFsOpen>::File: FsFileLock,
{
    fn observe(&self) -> Result<GuardedObservation, Error> {
        Ok(GuardedObservation::Ready(self.store.observe()?))
    }

    fn probe(&self) -> BackendSupport {
        SourceLockfileCatalog.backend()
    }

    fn apply(
        &mut self,
        _step: AuthorizedStep<SourceLockfileStep>,
    ) -> StepOutcome {
        // The production catalog has no edge. A runner cannot reach this
        // without a test-only catalog.
        StepOutcome::NotCommitted(Error::MissingStep)
    }
}

/// Read and validate a lockfile into a migration stamp.
pub fn read_stamp(sys: &impl FsRead, path: &Path) -> Result<Stamp, Error> {
    check_chain(sys, path)?;
    let bytes = match sys.fs_read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(Error::MissingVersion);
        }
        Err(error) => return Err(Error::from(error)),
    };
    let format = omni_file_data_serde::ext_to_format(
        path.extension().unwrap_or_default(),
    )
    .map_err(|error| Error::MalformedDocument(error.to_string()))?;
    let value: Value = omni_file_data_serde::from_slice(&bytes, format)
        .map_err(|error| Error::MalformedDocument(error.to_string()))?;
    let version = lockfile_version(&value)?;
    let _: LockfileData = omni_file_data_serde::from_slice(&bytes, format)
        .map_err(|error| Error::MalformedDocument(error.to_string()))?;
    Ok(Stamp {
        store: store_id(path),
        chain: CHAIN,
        revision: Revision(revision(&bytes)),
        version,
    })
}

fn check_chain(sys: &impl FsRead, path: &Path) -> Result<(), Error> {
    let chain_path = sidecar_path(path, CHAIN_SUFFIX);
    match sys.fs_read(&chain_path) {
        Ok(bytes) => validate_chain_bytes(&bytes),
        // Existing stores were written before the chain sidecar existed. They
        // are the legacy source-pins chain until the next normal save records
        // the sidecar.
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(Error::from(error)),
    }
}

/// Ordinary async loaders use the same read-only chain check as observation.
pub async fn check_chain_async(
    sys: &(impl FsReadAsync + Sync),
    path: &Path,
) -> Result<(), Error> {
    let chain_path = sidecar_path(path, CHAIN_SUFFIX);
    match sys.fs_read_async(&chain_path).await {
        Ok(bytes) => validate_chain_bytes(&bytes),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(Error::from(error)),
    }
}

fn validate_chain_bytes(bytes: &[u8]) -> Result<(), Error> {
    let text = std::str::from_utf8(bytes).map_err(|_| Error::MalformedChain)?;
    if text.trim() == CHAIN.as_str() {
        Ok(())
    } else {
        Err(Error::ChainMismatch)
    }
}

fn lockfile_version(value: &Value) -> Result<Version, Error> {
    let version = value
        .get("version")
        .ok_or(Error::MissingVersion)?
        .as_str()
        .ok_or(Error::MalformedVersion)?;
    if version == "1.0.0" {
        return Ok(CURRENT);
    }
    if is_version_tag(version) {
        Err(Error::UnknownTag)
    } else {
        Err(Error::MalformedVersion)
    }
}

fn is_version_tag(text: &str) -> bool {
    let parts: Vec<&str> = text.split('.').collect();
    parts.len() == 3
        && parts.iter().all(|part| {
            !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit())
        })
}

fn revision(bytes: &[u8]) -> u64 {
    let hash = blake3::hash(bytes);
    u64::from_le_bytes(hash.as_bytes()[..8].try_into().expect("8 bytes"))
}

fn store_id(path: &Path) -> StoreId {
    let hash = blake3::hash(path.as_os_str().as_encoded_bytes());
    StoreId(u64::from_le_bytes(
        hash.as_bytes()[..8].try_into().expect("8 bytes"),
    ))
}

fn sidecar_path(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path
        .file_name()
        .map(|name| name.to_os_string())
        .unwrap_or_default();
    name.push(suffix);
    path.with_file_name(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use omni_migration::StoreState;
    use system_traits::impls::RealSys;

    fn write_lockfile(dir: &Path, body: &str) -> PathBuf {
        let path = dir.join("lock.json");
        std::fs::write(&path, body).unwrap();
        path
    }

    #[test]
    fn a_legacy_lockfile_observes_as_version_one_without_writing() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_lockfile(
            dir.path(),
            r#"{"version":"1.0.0","sources":{"git":{"https://h/r.git":{"main":{"pin":"c1"}}}}}"#,
        );
        let before = std::fs::read(&path).unwrap();
        let store = SourceLockfileStore::new(RealSys, path.clone());

        let stamp = store.observe().unwrap();

        assert_eq!(stamp.version, CURRENT);
        assert_eq!(stamp.chain, CHAIN);
        assert_eq!(std::fs::read(&path).unwrap(), before);
        assert!(!sidecar_path(&path, CHAIN_SUFFIX).exists());
    }

    #[test]
    fn a_chain_sidecar_is_verified() {
        let dir = tempfile::tempdir().unwrap();
        let path =
            write_lockfile(dir.path(), r#"{"version":"1.0.0","sources":{}}"#);
        std::fs::write(sidecar_path(&path, CHAIN_SUFFIX), "source-pins\n")
            .unwrap();
        assert_eq!(
            SourceLockfileStore::new(RealSys, path.clone())
                .observe()
                .unwrap()
                .version,
            CURRENT
        );

        std::fs::write(sidecar_path(&path, CHAIN_SUFFIX), "source-refs\n")
            .unwrap();
        let error = SourceLockfileStore::new(RealSys, path)
            .observe()
            .unwrap_err();
        assert_eq!(error, Error::ChainMismatch);
    }

    #[test]
    fn a_newer_version_is_unknown_not_malformed() {
        let dir = tempfile::tempdir().unwrap();
        let path =
            write_lockfile(dir.path(), r#"{"version":"2.0.0","sources":{}}"#);
        assert_eq!(
            SourceLockfileStore::new(RealSys, path)
                .observe()
                .unwrap_err(),
            Error::UnknownTag
        );
    }

    #[test]
    fn missing_and_malformed_versions_are_distinct() {
        let dir = tempfile::tempdir().unwrap();
        let missing = write_lockfile(dir.path(), r#"{"sources":{}}"#);
        assert_eq!(
            SourceLockfileStore::new(RealSys, missing)
                .observe()
                .unwrap_err(),
            Error::MissingVersion
        );

        let malformed =
            write_lockfile(dir.path(), r#"{"version":7,"sources":{}}"#);
        assert_eq!(
            SourceLockfileStore::new(RealSys, malformed)
                .observe()
                .unwrap_err(),
            Error::MalformedVersion
        );
    }

    #[test]
    fn a_changed_document_changes_the_revision() {
        let dir = tempfile::tempdir().unwrap();
        let path =
            write_lockfile(dir.path(), r#"{"version":"1.0.0","sources":{}}"#);
        let first = SourceLockfileStore::new(RealSys, path.clone())
            .observe()
            .unwrap();
        std::fs::write(&path, r#"{"version":"1.0.0","sources":{"git":{}}}"#)
            .unwrap();
        let second = SourceLockfileStore::new(RealSys, path).observe().unwrap();
        assert_ne!(first.revision, second.revision);
    }

    #[test]
    fn a_session_observes_under_the_existing_advisory_lock() {
        let dir = tempfile::tempdir().unwrap();
        let path =
            write_lockfile(dir.path(), r#"{"version":"1.0.0","sources":{}}"#);
        let store = SourceLockfileStore::new(RealSys, path);
        let session = store.begin_migration().unwrap();
        let observed = session.observe().unwrap();
        assert!(matches!(
            observed,
            GuardedObservation::Ready(Stamp {
                version: CURRENT,
                ..
            })
        ));
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    enum TestStep {
        Upgrade,
    }

    impl StepId for TestStep {
        fn stable_id(&self) -> u32 {
            1
        }
    }

    struct TestCatalog;

    impl Catalog<TestStep> for TestCatalog {
        fn id(&self) -> CatalogId {
            CatalogId(99)
        }

        fn binding(&self) -> ChainBinding {
            Chain::new(
                CURRENT,
                &[omni_migration::Transition {
                    previous: CURRENT,
                    version: Version(2),
                    upgrade: TestStep::Upgrade,
                    downgrade: None,
                }],
            )
            .unwrap()
            .binding(CHAIN)
        }

        fn backend(&self) -> BackendSupport {
            BackendSupport::FULL
        }

        fn capabilities(
            &self,
            _step: Step<TestStep>,
        ) -> Option<StepCapabilities> {
            Some(StepCapabilities {
                atomic: true,
                lossless: true,
                derivable: false,
            })
        }
    }

    #[test]
    fn a_future_step_can_be_planned_against_the_observed_stamp() {
        let dir = tempfile::tempdir().unwrap();
        let path =
            write_lockfile(dir.path(), r#"{"version":"1.0.0","sources":{}}"#);
        let stamp = SourceLockfileStore::new(RealSys, path).observe().unwrap();
        let chain = Chain::new(
            CURRENT,
            &[omni_migration::Transition {
                previous: CURRENT,
                version: Version(2),
                upgrade: TestStep::Upgrade,
                downgrade: None,
            }],
        )
        .unwrap();
        let plan = omni_migration::build_plan(
            &chain,
            &TestCatalog,
            stamp,
            Version(2),
            omni_migration::Direction::Upgrade,
            omni_migration::Policy::default(),
        )
        .unwrap();
        assert_eq!(plan.steps().len(), 1);
    }

    #[test]
    fn a_current_observation_gates_as_up_to_date() {
        let dir = tempfile::tempdir().unwrap();
        let path =
            write_lockfile(dir.path(), r#"{"version":"1.0.0","sources":{}}"#);
        let stamp = SourceLockfileStore::new(RealSys, path).observe().unwrap();
        let check = omni_migration::gate_access(
            StoreState::Ready(stamp.version),
            CURRENT,
            |_| -> Result<(), Error> {
                panic!("the cold path must not run for a current store")
            },
        )
        .unwrap();
        assert!(matches!(check, omni_migration::Check::UpToDate));
    }
}
