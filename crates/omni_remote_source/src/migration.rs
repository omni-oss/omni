//! RFC 0032 observation adapters for the workspace reference sets, the
//! source-store workspace registrations and the store-root `VERSION` marker.
//!
//! The documents keep their current `1.0.0` format and the marker keeps its
//! integer layout. This module only makes them observable by the shared
//! migration contract: it maps each version token, computes a content
//! revision, checks the additive chain sidecar for the documents, and exposes
//! a zero-step catalog. No transition is defined and no file is rewritten.

use std::path::{Path, PathBuf};

use omni_migration::{
    AuthorizedStep, BackendSupport, Catalog, CatalogId, Chain, ChainBinding,
    ChainName, Error, GuardedObservation, MigrationGuard, MigrationSession,
    MigrationStore, Revision, Stamp, Step, StepCapabilities, StepId,
    StepOutcome, StoreId, Version, open_lock,
};
use serde_json::Value;
use system_traits::{FsFileLock, FsRead, FsReadAsync};

use crate::{refs::RefSetData, registration::RegistrationData};

/// Chain name for the per-subsystem reference sets.
pub const REFS_CHAIN: ChainName = ChainName::new("source-refs");

/// Chain name for the workspace registrations in the shared store.
pub const REGISTRATION_CHAIN: ChainName = ChainName::new("source-registration");

/// Chain name for the store-root layout marker.
pub const STORE_CHAIN: ChainName = ChainName::new("source-store");

/// Catalog identity for the reference-set chain.
pub const REFS_CATALOG: CatalogId = CatalogId(0x0032_0002);

/// Catalog identity for the registration chain.
pub const REGISTRATION_CATALOG: CatalogId = CatalogId(0x0032_0003);

/// Catalog identity for the store-layout chain. It must not collide with the
/// lockfile (`0x0032_0001`) or either document chain above.
pub const STORE_CATALOG: CatalogId = CatalogId(0x0032_0004);

/// The marker file at the store root.
pub const STORE_VERSION_FILE: &str = "VERSION";

/// The store-wide advisory lock file at the store root.
///
/// It sits beside `VERSION` and `.layout.lock`, outside every content segment,
/// so one fixed name covers the whole store. Writers hold it shared; a
/// migration session holds it exclusively. The file is never removed: unlinking
/// a lock lets two holders lock different files at the same path.
pub const STORE_LOCK_FILE: &str = ".store.lock";

/// The only version these stores currently write.
pub const CURRENT: Version = Version(1);

/// Suffix of the sidecar that records the chain name.
pub const CHAIN_SUFFIX: &str = ".chain";

/// A step type for both zero-step chains. A future migration adds variants and
/// a real catalog edge.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NoStep {}

impl StepId for NoStep {
    fn stable_id(&self) -> u32 {
        match *self {}
    }
}

/// Which versioned JSON document an adapter observes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DocumentKind {
    RefSet,
    Registration,
}

impl DocumentKind {
    fn chain(self) -> ChainName {
        match self {
            Self::RefSet => REFS_CHAIN,
            Self::Registration => REGISTRATION_CHAIN,
        }
    }

    fn catalog(self) -> CatalogId {
        match self {
            Self::RefSet => REFS_CATALOG,
            Self::Registration => REGISTRATION_CATALOG,
        }
    }

    fn chain_bytes(self) -> &'static [u8] {
        match self {
            Self::RefSet => b"source-refs\n",
            Self::Registration => b"source-registration\n",
        }
    }

    fn validate(self, bytes: &[u8]) -> Result<(), Error> {
        match self {
            Self::RefSet => {
                let _: RefSetData = omni_file_data_serde::from_slice(
                    bytes,
                    omni_file_data_serde::Format::Json,
                )
                .map_err(|error| Error::MalformedDocument(error.to_string()))?;
            }
            Self::Registration => {
                let _: RegistrationData = omni_file_data_serde::from_slice(
                    bytes,
                    omni_file_data_serde::Format::Json,
                )
                .map_err(|error| Error::MalformedDocument(error.to_string()))?;
            }
        }
        Ok(())
    }
}

/// The zero-step catalog for a versioned JSON document.
#[derive(Clone, Copy, Debug)]
pub struct VersionedJsonCatalog {
    kind: DocumentKind,
}

impl VersionedJsonCatalog {
    pub fn new(kind: DocumentKind) -> Self {
        Self { kind }
    }

    fn binding(&self) -> ChainBinding {
        Chain::<NoStep>::new(CURRENT, &[])
            .expect("the static document chain is valid")
            .binding(self.kind.chain())
    }

    fn backend(&self) -> BackendSupport {
        // `atomic_file::write_batch` stages and replaces each document but does
        // not sync the parent directory.
        BackendSupport {
            durable: false,
            atomic_publish: true,
        }
    }
}

impl Catalog<NoStep> for VersionedJsonCatalog {
    fn id(&self) -> CatalogId {
        self.kind.catalog()
    }

    fn binding(&self) -> ChainBinding {
        self.binding()
    }

    fn backend(&self) -> BackendSupport {
        self.backend()
    }

    fn capabilities(&self, _step: Step<NoStep>) -> Option<StepCapabilities> {
        None
    }
}

/// A versioned JSON document as a migration store.
pub struct VersionedJsonStore<S> {
    sys: S,
    path: PathBuf,
    kind: DocumentKind,
    guard_path: PathBuf,
}

impl<S> VersionedJsonStore<S> {
    pub fn ref_set(
        sys: S,
        path: impl Into<PathBuf>,
        guard_path: impl Into<PathBuf>,
    ) -> Self {
        Self::new(sys, path, DocumentKind::RefSet, guard_path)
    }

    pub fn registration(
        sys: S,
        path: impl Into<PathBuf>,
        guard_path: impl Into<PathBuf>,
    ) -> Self {
        Self::new(sys, path, DocumentKind::Registration, guard_path)
    }

    pub fn new(
        sys: S,
        path: impl Into<PathBuf>,
        kind: DocumentKind,
        guard_path: impl Into<PathBuf>,
    ) -> Self {
        Self {
            sys,
            path: path.into(),
            kind,
            guard_path: guard_path.into(),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn kind(&self) -> DocumentKind {
        self.kind
    }
}

impl<S: FsRead> VersionedJsonStore<S> {
    /// Observe without taking the guard. These documents are individually
    /// atomically replaced, so a single read is coherent.
    pub fn observe(&self) -> Result<Stamp, Error> {
        read_stamp(&self.sys, &self.path, self.kind)
    }
}

impl<S: FsRead> Catalog<NoStep> for VersionedJsonStore<S> {
    fn id(&self) -> CatalogId {
        self.kind.catalog()
    }

    fn binding(&self) -> ChainBinding {
        VersionedJsonCatalog::new(self.kind).binding()
    }

    fn backend(&self) -> BackendSupport {
        VersionedJsonCatalog::new(self.kind).backend()
    }

    fn capabilities(&self, _step: Step<NoStep>) -> Option<StepCapabilities> {
        None
    }
}

impl<S> MigrationStore<NoStep> for VersionedJsonStore<S>
where
    S: omni_migration::MigrationSys,
    <S as system_traits::BaseFsOpen>::File: FsFileLock,
{
    type Session<'a>
        = VersionedJsonSession<'a, S>
    where
        Self: 'a;

    fn begin_migration(&self) -> Result<Self::Session<'_>, Error> {
        let file = open_lock(&self.sys, &self.guard_path)?;
        let guard = MigrationGuard::acquire_exclusive(file)?;
        Ok(VersionedJsonSession {
            store: self,
            _guard: guard,
        })
    }
}

/// A guarded session for one versioned JSON document.
pub struct VersionedJsonSession<'a, S>
where
    S: omni_migration::MigrationSys,
    <S as system_traits::BaseFsOpen>::File: FsFileLock,
{
    store: &'a VersionedJsonStore<S>,
    _guard: MigrationGuard<<S as system_traits::BaseFsOpen>::File>,
}

impl<S> Catalog<NoStep> for VersionedJsonSession<'_, S>
where
    S: omni_migration::MigrationSys,
    <S as system_traits::BaseFsOpen>::File: FsFileLock,
{
    fn id(&self) -> CatalogId {
        self.store.kind.catalog()
    }

    fn binding(&self) -> ChainBinding {
        VersionedJsonCatalog::new(self.store.kind).binding()
    }

    fn backend(&self) -> BackendSupport {
        VersionedJsonCatalog::new(self.store.kind).backend()
    }

    fn capabilities(&self, _step: Step<NoStep>) -> Option<StepCapabilities> {
        None
    }
}

impl<S> MigrationSession<NoStep> for VersionedJsonSession<'_, S>
where
    S: omni_migration::MigrationSys,
    <S as system_traits::BaseFsOpen>::File: FsFileLock,
{
    fn observe(&self) -> Result<GuardedObservation, Error> {
        Ok(GuardedObservation::Ready(self.store.observe()?))
    }

    fn probe(&self) -> BackendSupport {
        VersionedJsonCatalog::new(self.store.kind).backend()
    }

    fn apply(&mut self, _step: AuthorizedStep<NoStep>) -> StepOutcome {
        StepOutcome::NotCommitted(Error::MissingStep)
    }
}

/// `<store>/VERSION`: the marker whose integer names the store layout.
pub fn store_version_path(store_root: &Path) -> PathBuf {
    store_root.join(STORE_VERSION_FILE)
}

/// `<store>/.store.lock`: the store-wide writer/migration guard.
pub fn store_lock_path(store_root: &Path) -> PathBuf {
    store_root.join(STORE_LOCK_FILE)
}

/// The zero-step catalog for the store-root marker.
#[derive(Clone, Copy, Debug, Default)]
pub struct StoreVersionCatalog;

impl StoreVersionCatalog {
    pub fn new() -> Self {
        Self
    }

    fn binding(&self) -> ChainBinding {
        store_chain().binding(STORE_CHAIN)
    }

    fn backend(&self) -> BackendSupport {
        // The marker is replaced with `atomic_file::write`, which stages and
        // renames but does not sync the parent directory.
        BackendSupport {
            durable: false,
            atomic_publish: true,
        }
    }
}

fn store_chain() -> Chain<'static, NoStep> {
    Chain::new(CURRENT, &[]).expect("the static store-layout chain is valid")
}

impl Catalog<NoStep> for StoreVersionCatalog {
    fn id(&self) -> CatalogId {
        STORE_CATALOG
    }

    fn binding(&self) -> ChainBinding {
        self.binding()
    }

    fn backend(&self) -> BackendSupport {
        self.backend()
    }

    fn capabilities(&self, _step: Step<NoStep>) -> Option<StepCapabilities> {
        None
    }
}

/// The store-root `VERSION` marker as a migration store.
pub struct StoreVersionStore<S> {
    sys: S,
    store_root: PathBuf,
}

impl<S> StoreVersionStore<S> {
    pub fn new(sys: S, store_root: impl Into<PathBuf>) -> Self {
        Self {
            sys,
            store_root: store_root.into(),
        }
    }

    pub fn store_root(&self) -> &Path {
        &self.store_root
    }

    /// The lock every writer joins shared and a session holds exclusively.
    pub fn lock_path(&self) -> PathBuf {
        store_lock_path(&self.store_root)
    }
}

impl<S: FsRead> StoreVersionStore<S> {
    /// Observe without taking the guard. The marker is one small file, and a
    /// single read is a coherent snapshot. A missing marker is
    /// `MissingVersion`; observation never creates it.
    pub fn observe(&self) -> Result<Stamp, Error> {
        read_store_stamp(&self.sys, &self.store_root)
    }
}

impl<S: FsRead> Catalog<NoStep> for StoreVersionStore<S> {
    fn id(&self) -> CatalogId {
        STORE_CATALOG
    }

    fn binding(&self) -> ChainBinding {
        StoreVersionCatalog.binding()
    }

    fn backend(&self) -> BackendSupport {
        StoreVersionCatalog.backend()
    }

    fn capabilities(&self, _step: Step<NoStep>) -> Option<StepCapabilities> {
        None
    }
}

impl<S> MigrationStore<NoStep> for StoreVersionStore<S>
where
    S: omni_migration::MigrationSys,
    <S as system_traits::BaseFsOpen>::File: FsFileLock,
{
    type Session<'a>
        = StoreVersionSession<'a, S>
    where
        Self: 'a;

    fn begin_migration(&self) -> Result<Self::Session<'_>, Error> {
        let file = open_lock(&self.sys, &self.lock_path())?;
        let guard = MigrationGuard::acquire_exclusive(file)?;
        Ok(StoreVersionSession {
            store: self,
            _guard: guard,
        })
    }
}

/// A guarded session for the store-root marker.
pub struct StoreVersionSession<'a, S>
where
    S: omni_migration::MigrationSys,
    <S as system_traits::BaseFsOpen>::File: FsFileLock,
{
    store: &'a StoreVersionStore<S>,
    _guard: MigrationGuard<<S as system_traits::BaseFsOpen>::File>,
}

impl<S> Catalog<NoStep> for StoreVersionSession<'_, S>
where
    S: omni_migration::MigrationSys,
    <S as system_traits::BaseFsOpen>::File: FsFileLock,
{
    fn id(&self) -> CatalogId {
        STORE_CATALOG
    }

    fn binding(&self) -> ChainBinding {
        StoreVersionCatalog.binding()
    }

    fn backend(&self) -> BackendSupport {
        StoreVersionCatalog.backend()
    }

    fn capabilities(&self, _step: Step<NoStep>) -> Option<StepCapabilities> {
        None
    }
}

impl<S> MigrationSession<NoStep> for StoreVersionSession<'_, S>
where
    S: omni_migration::MigrationSys,
    <S as system_traits::BaseFsOpen>::File: FsFileLock,
{
    fn observe(&self) -> Result<GuardedObservation, Error> {
        Ok(GuardedObservation::Ready(self.store.observe()?))
    }

    fn probe(&self) -> BackendSupport {
        StoreVersionCatalog.backend()
    }

    fn apply(&mut self, _step: AuthorizedStep<NoStep>) -> StepOutcome {
        StepOutcome::NotCommitted(Error::MissingStep)
    }
}

/// Read the root `VERSION` marker into a migration stamp.
///
/// A missing marker is `MissingVersion`: read-only access treats that as an
/// acceptable legacy store, and ordinary writers create the marker, but
/// observation never writes. The revision hashes only the marker bytes, so it
/// is the observed marker-content revision, not a digest of the store.
pub fn read_store_stamp(
    sys: &impl FsRead,
    store_root: &Path,
) -> Result<Stamp, Error> {
    let bytes = match sys.fs_read(store_version_path(store_root)) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(Error::MissingVersion);
        }
        Err(error) => return Err(Error::from(error)),
    };
    store_stamp(store_root, &bytes)
}

/// Ordinary async accessors use the same parsing as the sync adapter.
pub(crate) async fn observe_store_async(
    sys: &(impl FsReadAsync + Sync),
    store_root: &Path,
) -> Result<Stamp, Error> {
    let bytes = match sys.fs_read_async(store_version_path(store_root)).await {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(Error::MissingVersion);
        }
        Err(error) => return Err(Error::from(error)),
    };
    store_stamp(store_root, &bytes)
}

fn store_stamp(store_root: &Path, bytes: &[u8]) -> Result<Stamp, Error> {
    let text =
        std::str::from_utf8(bytes).map_err(|_| Error::MalformedVersion)?;
    let found: u32 =
        text.trim().parse().map_err(|_| Error::MalformedVersion)?;
    if found > CURRENT.0 {
        return Err(Error::UnknownVersion(Version(found)));
    }
    // Only `1` is current. A well-formed `0` is below this chain, but the
    // existing layout guard accepts it, so it is observed honestly as
    // `Version(0)` and any plan against this chain refuses it.
    Ok(Stamp {
        store: store_id(store_root),
        chain: STORE_CHAIN,
        revision: Revision(revision(bytes)),
        version: Version(found),
    })
}

/// Read and validate a document into a migration stamp.
pub fn read_stamp(
    sys: &impl FsRead,
    path: &Path,
    kind: DocumentKind,
) -> Result<Stamp, Error> {
    check_chain(sys, path, kind.chain())?;
    let bytes = match sys.fs_read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(Error::MissingVersion);
        }
        Err(error) => return Err(Error::from(error)),
    };
    let value: Value = serde_json::from_slice(&bytes)
        .map_err(|error| Error::MalformedDocument(error.to_string()))?;
    let version = document_version(&value)?;
    kind.validate(&bytes)?;
    Ok(Stamp {
        store: store_id(path),
        chain: kind.chain(),
        revision: Revision(revision(&bytes)),
        version,
    })
}

fn check_chain(
    sys: &impl FsRead,
    path: &Path,
    expected: ChainName,
) -> Result<(), Error> {
    let chain_path = chain_path(path);
    match sys.fs_read(&chain_path) {
        Ok(bytes) => validate_chain_bytes(&bytes, expected),
        // Existing documents were written before the chain sidecar existed.
        // They are the adapter's legacy chain until the next normal write.
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(Error::from(error)),
    }
}

/// Ordinary async readers use the same read-only chain check as observation.
pub(crate) async fn check_chain_async(
    sys: &(impl FsReadAsync + Sync),
    path: &Path,
    expected: ChainName,
) -> Result<(), Error> {
    let chain_path = chain_path(path);
    match sys.fs_read_async(&chain_path).await {
        Ok(bytes) => validate_chain_bytes(&bytes, expected),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(Error::from(error)),
    }
}

fn validate_chain_bytes(
    bytes: &[u8],
    expected: ChainName,
) -> Result<(), Error> {
    let text = std::str::from_utf8(bytes).map_err(|_| Error::MalformedChain)?;
    if text.trim() == expected.as_str() {
        Ok(())
    } else {
        Err(Error::ChainMismatch)
    }
}

/// The sidecar path for `path`.
pub(crate) fn chain_path(path: &Path) -> PathBuf {
    let mut name = path
        .file_name()
        .map(|name| name.to_os_string())
        .unwrap_or_default();
    name.push(CHAIN_SUFFIX);
    path.with_file_name(name)
}

/// The bytes a normal reference-set write puts in its sidecar.
pub(crate) fn ref_set_chain_bytes() -> &'static [u8] {
    DocumentKind::RefSet.chain_bytes()
}

/// The bytes a normal registration write puts in its sidecar.
pub(crate) fn registration_chain_bytes() -> &'static [u8] {
    DocumentKind::Registration.chain_bytes()
}

fn document_version(value: &Value) -> Result<Version, Error> {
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

#[cfg(test)]
mod tests {
    use super::*;
    use system_traits::impls::RealSys;

    fn write_doc(dir: &Path, name: &str, body: &str) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, body).unwrap();
        path
    }

    #[test]
    fn a_legacy_ref_set_observes_as_version_one_without_writing() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_doc(
            dir.path(),
            "generator.json",
            r#"{"version":"1.0.0","sources":{"git":{"https://h/r.git":{"main":{"pin":"c1"}}}}}"#,
        );
        let before = std::fs::read(&path).unwrap();
        let store = VersionedJsonStore::ref_set(
            RealSys,
            &path,
            dir.path().join("guard.lock"),
        );

        let stamp = store.observe().unwrap();

        assert_eq!(stamp.version, CURRENT);
        assert_eq!(stamp.chain, REFS_CHAIN);
        assert_eq!(std::fs::read(&path).unwrap(), before);
        assert!(!chain_path(&path).exists());
    }

    #[test]
    fn a_registration_observes_as_version_one() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_doc(
            dir.path(),
            "registration.json",
            r#"{"version":"1.0.0","lockfile_path":"/ws/lock.json","last_seen":1}"#,
        );
        let store = VersionedJsonStore::registration(
            RealSys,
            &path,
            dir.path().join("guard.lock"),
        );
        let stamp = store.observe().unwrap();
        assert_eq!(stamp.version, CURRENT);
        assert_eq!(stamp.chain, REGISTRATION_CHAIN);
    }

    #[test]
    fn a_foreign_chain_sidecar_is_a_mismatch() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_doc(
            dir.path(),
            "generator.json",
            r#"{"version":"1.0.0","sources":{}}"#,
        );
        std::fs::write(chain_path(&path), "source-pins\n").unwrap();
        let store = VersionedJsonStore::ref_set(
            RealSys,
            &path,
            dir.path().join("guard.lock"),
        );
        assert_eq!(store.observe().unwrap_err(), Error::ChainMismatch);
    }

    #[test]
    fn a_newer_version_is_unknown_not_malformed() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_doc(
            dir.path(),
            "generator.json",
            r#"{"version":"2.0.0","sources":{}}"#,
        );
        let store = VersionedJsonStore::ref_set(
            RealSys,
            &path,
            dir.path().join("guard.lock"),
        );
        assert_eq!(store.observe().unwrap_err(), Error::UnknownTag);
    }

    #[test]
    fn a_malformed_body_is_a_document_error() {
        let dir = tempfile::tempdir().unwrap();
        let path =
            write_doc(dir.path(), "generator.json", r#"{"version":"1.0.0"}"#);
        let store = VersionedJsonStore::ref_set(
            RealSys,
            &path,
            dir.path().join("guard.lock"),
        );
        assert!(matches!(
            store.observe().unwrap_err(),
            Error::MalformedDocument(_)
        ));
    }

    #[test]
    fn a_ref_set_session_observes_under_its_guard() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_doc(
            dir.path(),
            "generator.json",
            r#"{"version":"1.0.0","sources":{}}"#,
        );
        let store = VersionedJsonStore::ref_set(
            RealSys,
            &path,
            dir.path().join("guard.lock"),
        );
        let session = store.begin_migration().unwrap();
        assert!(matches!(
            session.observe().unwrap(),
            GuardedObservation::Ready(Stamp {
                version: CURRENT,
                ..
            })
        ));
    }

    #[test]
    fn the_sidecar_paths_and_bytes_match_the_writer() {
        let path = Path::new("/ws/.omni/sources/refs/generator.json");
        assert_eq!(
            chain_path(path),
            Path::new("/ws/.omni/sources/refs/generator.json.chain")
        );
        assert_eq!(ref_set_chain_bytes(), b"source-refs\n");
        assert_eq!(registration_chain_bytes(), b"source-registration\n");
    }

    #[test]
    fn the_ref_set_catalog_has_no_steps() {
        let catalog = VersionedJsonCatalog::new(DocumentKind::RefSet);
        assert_eq!(catalog.id(), REFS_CATALOG);
        assert_eq!(catalog.binding().name, REFS_CHAIN);
    }

    #[test]
    fn a_ref_set_and_a_lockfile_reject_each_others_chain() {
        use omni_lockfile::migration::{
            CHAIN as LOCKFILE_CHAIN, SourceLockfileStore,
        };

        let dir = tempfile::tempdir().unwrap();
        let path = write_doc(
            dir.path(),
            "generator.json",
            r#"{"version":"1.0.0","sources":{}}"#,
        );
        std::fs::write(chain_path(&path), b"source-pins\n").unwrap();

        let refs = VersionedJsonStore::ref_set(
            RealSys,
            &path,
            dir.path().join("guard.lock"),
        );
        assert_eq!(refs.observe().unwrap_err(), Error::ChainMismatch);

        let lock_path = write_doc(
            dir.path(),
            "lock.json",
            r#"{"version":"1.0.0","sources":{}}"#,
        );
        std::fs::write(chain_path(&lock_path), b"source-refs\n").unwrap();
        let lockfile = SourceLockfileStore::new(RealSys, &lock_path);
        assert_eq!(lockfile.observe().unwrap_err(), Error::ChainMismatch);
        assert_ne!(LOCKFILE_CHAIN, REFS_CHAIN);
    }

    fn write_store_marker(store: &Path, body: &str) -> PathBuf {
        std::fs::create_dir_all(store).unwrap();
        let path = store.join(STORE_VERSION_FILE);
        std::fs::write(&path, body).unwrap();
        path
    }

    fn root_entries(store: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(store)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn a_store_marker_observes_as_version_one_without_writing() {
        let dir = tempfile::tempdir().unwrap();
        let store_root = dir.path().join("store");
        let marker = write_store_marker(&store_root, "1\n");
        let before = std::fs::read(&marker).unwrap();
        let modified = std::fs::metadata(&marker).unwrap().modified().unwrap();
        let entries = root_entries(&store_root);

        let stamp = StoreVersionStore::new(RealSys, &store_root)
            .observe()
            .unwrap();

        assert_eq!(stamp.version, CURRENT);
        assert_eq!(stamp.chain, STORE_CHAIN);
        assert_eq!(std::fs::read(&marker).unwrap(), before);
        assert_eq!(
            std::fs::metadata(&marker).unwrap().modified().unwrap(),
            modified
        );
        assert_eq!(root_entries(&store_root), entries);
        assert!(!store_lock_path(&store_root).exists());
    }

    #[test]
    fn a_store_session_observes_under_the_store_guard() {
        let dir = tempfile::tempdir().unwrap();
        let store_root = dir.path().join("store");
        let marker = write_store_marker(&store_root, "1\n");
        let before = std::fs::read(&marker).unwrap();
        let store = StoreVersionStore::new(RealSys, &store_root);

        let session = store.begin_migration().unwrap();

        assert_eq!(
            session.observe().unwrap(),
            GuardedObservation::Ready(store.observe().unwrap())
        );
        assert_eq!(std::fs::read(&marker).unwrap(), before);
        assert!(store_lock_path(&store_root).is_file());
    }

    #[test]
    fn a_missing_store_marker_is_missing_and_creates_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let store_root = dir.path().join("store");
        let store = StoreVersionStore::new(RealSys, &store_root);

        assert_eq!(store.observe().unwrap_err(), Error::MissingVersion);

        assert!(!store_root.exists(), "observation created the store root");
    }

    #[test]
    fn a_malformed_store_marker_is_refused_without_a_write() {
        let dir = tempfile::tempdir().unwrap();
        let store_root = dir.path().join("store");
        let marker = write_store_marker(&store_root, "one\n");
        let before = std::fs::read(&marker).unwrap();

        assert_eq!(
            StoreVersionStore::new(RealSys, &store_root)
                .observe()
                .unwrap_err(),
            Error::MalformedVersion
        );
        assert_eq!(std::fs::read(&marker).unwrap(), before);
    }

    #[test]
    fn a_newer_store_marker_is_unknown_not_malformed() {
        let dir = tempfile::tempdir().unwrap();
        let store_root = dir.path().join("store");
        write_store_marker(&store_root, "2\n");

        assert_eq!(
            StoreVersionStore::new(RealSys, &store_root)
                .observe()
                .unwrap_err(),
            Error::UnknownVersion(Version(2))
        );
    }

    #[test]
    fn a_changed_store_marker_changes_the_revision() {
        let dir = tempfile::tempdir().unwrap();
        let store_root = dir.path().join("store");
        let marker = write_store_marker(&store_root, "0\n");
        let first = StoreVersionStore::new(RealSys, &store_root)
            .observe()
            .unwrap();
        std::fs::write(&marker, "1\n").unwrap();
        let second = StoreVersionStore::new(RealSys, &store_root)
            .observe()
            .unwrap();
        assert_eq!(second.version, CURRENT);
        assert_ne!(first.revision, second.revision);
    }

    #[test]
    fn the_store_catalog_and_chain_are_distinct() {
        let catalog = StoreVersionCatalog::new();
        assert_eq!(catalog.id(), STORE_CATALOG);
        assert_eq!(catalog.binding().name, STORE_CHAIN);
        for other in [REFS_CHAIN, REGISTRATION_CHAIN] {
            assert_ne!(STORE_CHAIN, other);
        }
        assert_eq!(STORE_CATALOG, CatalogId(0x0032_0004));
    }
}
