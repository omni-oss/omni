//! Synchronous filesystem and lock surface for production adapters.
//!
//! The contract itself stays storage-agnostic. Adapters use this small bundle
//! of [`system_traits`] operations so they can read, write and lock without an
//! async bridge. `RealSys` and the in-memory test systems already implement the
//! underlying traits.

use std::{io, path::Path};

use system_traits::{
    FsCreateDirAll, FsFileLock, FsFileLockMode, FsOpen, FsRead, FsWrite,
    OpenOptions,
};

/// The filesystem operations a production migration adapter needs.
///
/// This is a marker over the synchronous [`system_traits`] traits. A type that
/// can read, write, create directories and open files can back an adapter; the
/// opened file type must also support locking, which callers state on the
/// adapter's `impl` block.
pub trait MigrationSys: FsRead + FsWrite + FsCreateDirAll + FsOpen {}

impl<T> MigrationSys for T where T: FsRead + FsWrite + FsCreateDirAll + FsOpen {}

/// An exclusive advisory lock held by a migration session.
///
/// The lock is released when the file is dropped. The guard keeps the file
/// alive for the session's lifetime.
#[must_use = "dropping the guard releases the migration lock"]
pub struct MigrationGuard<F: FsFileLock> {
    file: F,
}

impl<F: FsFileLock> MigrationGuard<F> {
    /// Block until the exclusive lock is acquired.
    pub fn acquire_exclusive(mut file: F) -> io::Result<Self> {
        file.fs_file_lock(FsFileLockMode::Exclusive)?;
        Ok(Self { file })
    }

    /// Try the exclusive lock without waiting. `None` means contention.
    pub fn try_acquire_exclusive(mut file: F) -> io::Result<Option<Self>> {
        match file.fs_file_try_lock(FsFileLockMode::Exclusive) {
            Ok(()) => Ok(Some(Self { file })),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => Ok(None),
            Err(error) => Err(error),
        }
    }
}

impl<F: FsFileLock> Drop for MigrationGuard<F> {
    fn drop(&mut self) {
        let _ = self.file.fs_file_unlock();
    }
}

/// Open (creating) the lock file for an adapter.
pub fn open_lock<S>(
    sys: &S,
    path: &Path,
) -> io::Result<<S as system_traits::BaseFsOpen>::File>
where
    S: MigrationSys,
    <S as system_traits::BaseFsOpen>::File: FsFileLock,
{
    let mut options = OpenOptions::new();
    options.read = true;
    options.write = true;
    options.create = true;
    sys.fs_open(path, &options)
}
