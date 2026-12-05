// BaseEnvSetVar, BaseEnvVar
// BaseFsChown, BaseFsCloneFile, BaseFsCopy, BaseFsCreateDir,
// BaseFsCreateJunction, BaseFsHardLink, BaseFsMetadata, BaseFsOpen,
// BaseFsRead, BaseFsReadDir, BaseFsReadLink, BaseFsRemoveDir,
// BaseFsRemoveDirAll, BaseFsRemoveFile, BaseFsRename, BaseFsSetFileTimes,
// BaseFsSetPermissions, BaseFsSetSymlinkFileTimes, BaseFsSymlinkChown,
// BaseFsSymlinkDir, BaseFsSymlinkFile, BaseFsWrite, BoxableFsFile,
// CreateDirOptions, EnvCacheDir, EnvCurrentDir, EnvHomeDir, EnvProgramsDir,
// EnvSetCurrentDir, EnvSetUmask, EnvSetVar, EnvTempDir, EnvUmask, EnvVar,
// FileType, FsChown, FsCloneFile, FsCopy, FsCreateDir,
// FsCreateDirAll, FsCreateJunction, FsDirEntry, FsFile, FsFileAsRaw,
// FsFileIsTerminal, FsFileLock, FsFileLockMode, FsFileMetadata, FsFileSetLen,
// FsFileSetPermissions, FsFileSetTimes, FsFileSyncAll, FsFileSyncData,
// FsFileTimes, FsHardLink, FsMetadata, FsMetadataValue, FsOpen, FsRead,
// FsReadDir, FsReadLink, FsRemoveDir, FsRemoveDirAll, FsRemoveFile, FsRename,
// FsSetFileTimes, FsSetPermissions, FsSetSymlinkFileTimes, FsSymlinkChown,
// FsSymlinkDir, FsSymlinkFile, FsWrite, SystemRandom, SystemTimeNow,
// ThreadSleep,
//

use crate::shared::{
    CreateDirOptions, FileType, FsMetadataValue, boxed::BoxedFsMetadataValue,
};
use std::{
    borrow::Cow,
    fs,
    io::{self, Error, ErrorKind},
    path::{self, Path, PathBuf},
};

use async_trait::async_trait;

#[async_trait]
pub trait BaseEnvSetCurrentDirAsync {
    async fn base_env_set_current_dir_async(
        &self,
        path: &Path,
    ) -> io::Result<()>;
}

#[async_trait]
pub trait EnvSetCurrentDirAsync: BaseEnvSetCurrentDirAsync {
    async fn env_set_current_dir_async(
        &self,
        path: impl AsRef<Path> + Send,
    ) -> io::Result<()> {
        self.base_env_set_current_dir_async(path.as_ref()).await
    }
}

impl<T: BaseEnvSetCurrentDirAsync> EnvSetCurrentDirAsync for T {}

#[async_trait]
pub trait BaseFsWriteAsync {
    #[doc(hidden)]
    async fn base_fs_write_async(
        &self,
        path: &Path,
        data: &[u8],
    ) -> io::Result<()>;
}

#[async_trait]
pub trait FsWriteAsync: BaseFsWriteAsync {
    async fn fs_write_async(
        &self,
        path: impl AsRef<Path> + Send,
        data: impl AsRef<[u8]> + Send,
    ) -> io::Result<()> {
        self.base_fs_write_async(path.as_ref(), data.as_ref()).await
    }
}

impl<T: BaseFsWriteAsync> FsWriteAsync for T {}

#[async_trait]
pub trait BaseFsMetadataAsync {
    type Metadata: FsMetadataValue;

    #[doc(hidden)]
    async fn base_fs_metadata_async(
        &self,
        path: &Path,
    ) -> io::Result<Self::Metadata>;

    #[doc(hidden)]
    async fn base_fs_symlink_metadata_async(
        &self,
        path: &Path,
    ) -> io::Result<Self::Metadata>;

    #[doc(hidden)]
    async fn base_fs_exists_async(&self, path: &Path) -> io::Result<bool> {
        match self.base_fs_symlink_metadata_async(path).await {
            Ok(_) => Ok(true),
            Err(err) => {
                if err.kind() == ErrorKind::NotFound {
                    Ok(false)
                } else {
                    Err(err)
                }
            }
        }
    }

    #[doc(hidden)]
    async fn base_fs_exists_no_err_async(&self, path: &Path) -> bool {
        self.base_fs_exists_async(path).await.unwrap_or(false)
    }
}

/// These two functions are so cloesly related that it becomes verbose to
/// separate them out into two traits.
#[async_trait]
pub trait FsMetadataAsync: BaseFsMetadataAsync {
    #[inline]
    async fn fs_metadata_async(
        &self,
        path: impl AsRef<Path> + Send,
    ) -> io::Result<Self::Metadata> {
        self.base_fs_metadata_async(path.as_ref()).await
    }

    #[inline]
    async fn fs_symlink_metadata_async(
        &self,
        path: impl AsRef<Path> + Send,
    ) -> io::Result<Self::Metadata> {
        self.base_fs_symlink_metadata_async(path.as_ref()).await
    }

    #[inline]
    async fn fs_is_file_async(
        &self,
        path: impl AsRef<Path> + Send,
    ) -> io::Result<bool> {
        Ok(self.fs_metadata_async(path).await?.file_type() == FileType::File)
    }

    #[inline]
    async fn fs_is_file_no_err_async(
        &self,
        path: impl AsRef<Path> + Send,
    ) -> bool {
        self.fs_is_file_async(path).await.unwrap_or(false)
    }

    #[inline]
    async fn fs_is_dir_async(
        &self,
        path: impl AsRef<Path> + Send,
    ) -> io::Result<bool> {
        Ok(self.fs_metadata_async(path).await?.file_type() == FileType::Dir)
    }

    #[inline]
    async fn fs_is_dir_no_err_async(
        &self,
        path: impl AsRef<Path> + Send,
    ) -> bool {
        self.fs_is_dir_async(path).await.unwrap_or(false)
    }

    #[inline]
    async fn fs_exists_async(
        &self,
        path: impl AsRef<Path> + Send,
    ) -> io::Result<bool> {
        self.base_fs_exists_async(path.as_ref()).await
    }

    #[inline]
    async fn fs_exists_no_err_async(
        &self,
        path: impl AsRef<Path> + Send,
    ) -> bool {
        self.base_fs_exists_no_err_async(path.as_ref()).await
    }

    #[inline]
    async fn fs_is_symlink_async(
        &self,
        path: impl AsRef<Path> + Send,
    ) -> io::Result<bool> {
        Ok(self.fs_symlink_metadata_async(path).await?.file_type()
            == FileType::Symlink)
    }

    #[inline]
    async fn fs_is_symlink_no_err_async(
        &self,
        path: impl AsRef<Path> + Send,
    ) -> bool {
        self.fs_is_symlink_async(path).await.unwrap_or(false)
    }
}

impl<T: BaseFsMetadataAsync> FsMetadataAsync for T {}

#[async_trait]
pub trait FsFileMetadataAsync {
    async fn fs_file_metadata_async(&self) -> io::Result<BoxedFsMetadataValue>;
}

#[async_trait]
pub trait BaseFsReadAsync {
    async fn base_fs_read_async(
        &self,
        path: &Path,
    ) -> io::Result<Cow<'static, [u8]>>;
}

#[async_trait]
pub trait FsReadAsync: BaseFsReadAsync {
    #[inline]
    async fn fs_read_async(
        &self,
        path: impl AsRef<Path> + Send,
    ) -> io::Result<Cow<'static, [u8]>> {
        self.base_fs_read_async(path.as_ref()).await
    }

    async fn fs_read_to_string_async(
        &self,
        path: impl AsRef<Path> + Send,
    ) -> io::Result<Cow<'static, str>> {
        let bytes = self.fs_read_async(path).await?;
        match bytes {
            Cow::Borrowed(bytes) => str::from_utf8(bytes)
                .map(Cow::Borrowed)
                .map_err(|e| e.to_string()),
            Cow::Owned(bytes) => String::from_utf8(bytes)
                .map(Cow::Owned)
                .map_err(|e| e.to_string()),
        }
        .map_err(|error_text| Error::new(ErrorKind::InvalidData, error_text))
    }

    async fn fs_read_to_string_lossy_async(
        &self,
        path: impl AsRef<Path> + Send,
    ) -> io::Result<Cow<'static, str>> {
        // Like String::from_utf8_lossy but operates on owned values
        #[inline(always)]
        fn string_from_utf8_lossy(buf: Vec<u8>) -> String {
            match String::from_utf8_lossy(&buf) {
                // buf contained non-utf8 chars than have been patched
                Cow::Owned(s) => s,
                // SAFETY: if Borrowed then the buf only contains utf8 chars,
                // we do this instead of .into_owned() to avoid copying the input buf
                Cow::Borrowed(_) => unsafe { String::from_utf8_unchecked(buf) },
            }
        }

        let bytes = self.fs_read_async(path).await?;
        match bytes {
            Cow::Borrowed(bytes) => Ok(String::from_utf8_lossy(bytes)),
            Cow::Owned(bytes) => Ok(Cow::Owned(string_from_utf8_lossy(bytes))),
        }
    }
}

impl<T: BaseFsReadAsync> FsReadAsync for T {}

/// Reads at most `max_len + 1` bytes starting at `offset`.
///
/// Returning one byte past the limit lets callers distinguish "exactly
/// `max_len` bytes" from "larger than `max_len`" without reading the whole
/// file. Implementations must never allocate more than `max_len + 1` bytes.
#[async_trait]
pub trait BaseFsReadAtAsync {
    #[doc(hidden)]
    async fn base_fs_read_at_async(
        &self,
        path: &Path,
        offset: u64,
        max_len: u64,
    ) -> io::Result<Vec<u8>>;
}

#[async_trait]
pub trait FsReadAtAsync: BaseFsReadAtAsync {
    async fn fs_read_at_async(
        &self,
        path: impl AsRef<Path> + Send,
        offset: u64,
        max_len: u64,
    ) -> io::Result<Vec<u8>> {
        self.base_fs_read_at_async(path.as_ref(), offset, max_len)
            .await
    }
}

impl<T: BaseFsReadAtAsync> FsReadAtAsync for T {}

#[async_trait]
pub trait EnvCurrentDirAsync {
    async fn env_current_dir_async(&self) -> io::Result<PathBuf>;
}

#[async_trait]
pub trait BaseFsCreateDirAsync {
    #[doc(hidden)]
    async fn base_fs_create_dir_async(
        &self,
        path: &Path,
        options: &CreateDirOptions,
    ) -> io::Result<()>;
}

#[async_trait]
pub trait FsCreateDirAsync: BaseFsCreateDirAsync {
    async fn fs_create_dir_async(
        &self,
        path: impl AsRef<Path> + Send,
        options: &CreateDirOptions,
    ) -> io::Result<()> {
        self.base_fs_create_dir_async(path.as_ref(), options).await
    }
}

impl<T: BaseFsCreateDirAsync> FsCreateDirAsync for T {}

// == FsCreateDirAll ==

#[async_trait]
pub trait FsCreateDirAllAsync: BaseFsCreateDirAsync {
    async fn fs_create_dir_all_async(
        &self,
        path: impl AsRef<Path> + Send,
    ) -> io::Result<()> {
        self.base_fs_create_dir_async(
            path.as_ref(),
            &CreateDirOptions::new_recursive(),
        )
        .await
    }
}

impl<T: BaseFsCreateDirAsync> FsCreateDirAllAsync for T {}

#[async_trait]
pub trait BaseFsCanonicalizeAsync {
    async fn base_fs_canonicalize_async(
        &self,
        path: &Path,
    ) -> io::Result<PathBuf>;
}

#[async_trait]
pub trait FsCanonicalizeAsync: BaseFsCanonicalizeAsync {
    #[inline]
    async fn fs_canonicalize_async(
        &self,
        path: impl AsRef<Path> + Send,
    ) -> io::Result<PathBuf> {
        self.base_fs_canonicalize_async(path.as_ref()).await
    }
}

impl<T: BaseFsCanonicalizeAsync> FsCanonicalizeAsync for T {}

#[async_trait]
pub trait BaseFsRemoveDirAllAsync {
    #[doc(hidden)]
    async fn base_fs_remove_dir_all_async(&self, path: &Path)
    -> io::Result<()>;
}

#[async_trait]

pub trait FsRemoveDirAllAsync: BaseFsRemoveDirAllAsync {
    async fn fs_remove_dir_all_async(
        &self,
        path: impl AsRef<Path> + Send,
    ) -> io::Result<()> {
        self.base_fs_remove_dir_all_async(path.as_ref()).await
    }
}

#[async_trait]
impl<T: BaseFsRemoveDirAllAsync> FsRemoveDirAllAsync for T {}

#[async_trait]
pub trait BaseFsRemoveFileAsync {
    #[doc(hidden)]
    async fn base_fs_remove_file_async(&self, path: &Path) -> io::Result<()>;
}

#[async_trait]
pub trait FsRemoveFileAsync: BaseFsRemoveFileAsync {
    async fn fs_remove_file_async(
        &self,
        path: impl AsRef<Path> + Send,
    ) -> io::Result<()> {
        self.base_fs_remove_file_async(path.as_ref()).await
    }
}

impl<T: BaseFsRemoveFileAsync> FsRemoveFileAsync for T {}

#[async_trait]
pub trait BaseFsRemoveDirAsync {
    #[doc(hidden)]
    async fn base_fs_remove_dir_async(&self, path: &Path) -> io::Result<()>;
}

#[async_trait]
pub trait FsRemoveDirAsync: BaseFsRemoveDirAsync {
    async fn fs_remove_dir_async(
        &self,
        path: impl AsRef<Path> + Send,
    ) -> io::Result<()> {
        self.base_fs_remove_dir_async(path.as_ref()).await
    }
}

impl<T: BaseFsRemoveDirAsync> FsRemoveDirAsync for T {}

#[async_trait]
pub trait BaseFsRenameAsync {
    #[doc(hidden)]
    async fn base_fs_rename_async(
        &self,
        from: &Path,
        to: &Path,
    ) -> io::Result<()>;
}

#[async_trait]
pub trait FsRenameAsync: BaseFsRenameAsync {
    async fn fs_rename_async(
        &self,
        from: impl AsRef<Path> + Send,
        to: impl AsRef<Path> + Send,
    ) -> io::Result<()> {
        self.base_fs_rename_async(from.as_ref(), to.as_ref()).await
    }
}

impl<T: BaseFsRenameAsync> FsRenameAsync for T {}

#[async_trait]
pub trait BaseFsHardLinkAsync {
    #[doc(hidden)]
    async fn base_fs_hard_link_async(
        &self,
        src: &Path,
        dst: &Path,
    ) -> io::Result<()>;
}

#[async_trait]
pub trait FsHardLinkAsync: BaseFsHardLinkAsync {
    async fn fs_hard_link_async(
        &self,
        src: impl AsRef<Path> + Send,
        dst: impl AsRef<Path> + Send,
    ) -> io::Result<()> {
        self.base_fs_hard_link_async(src.as_ref(), dst.as_ref())
            .await
    }
}

impl<T: BaseFsHardLinkAsync> FsHardLinkAsync for T {}

// == FsReflink ==

/// Copy-on-write clone of a single file (a "reflink"): the destination gets its
/// own inode that shares data blocks with the source until either is written.
///
/// Implementations fail instead of falling back to a copy, so callers decide
/// what to do when the volume cannot clone (for example
/// [`io::ErrorKind::Unsupported`] or [`io::ErrorKind::CrossesDevices`]).
/// Directories are not supported; clone file by file.
#[async_trait]
pub trait BaseFsReflinkAsync {
    #[doc(hidden)]
    async fn base_fs_reflink_async(
        &self,
        src: &Path,
        dst: &Path,
    ) -> io::Result<()>;
}

#[async_trait]
pub trait FsReflinkAsync: BaseFsReflinkAsync {
    async fn fs_reflink_async(
        &self,
        src: impl AsRef<Path> + Send,
        dst: impl AsRef<Path> + Send,
    ) -> io::Result<()> {
        self.base_fs_reflink_async(src.as_ref(), dst.as_ref()).await
    }
}

impl<T: BaseFsReflinkAsync> FsReflinkAsync for T {}

// == FsSymlinkFile ==

#[async_trait]
pub trait BaseFsSymlinkFileAsync {
    #[doc(hidden)]
    async fn base_fs_symlink_file_async(
        &self,
        original: &Path,
        link: &Path,
    ) -> io::Result<()>;
}

#[async_trait]
pub trait FsSymlinkFileAsync: BaseFsSymlinkFileAsync {
    async fn fs_symlink_file_async(
        &self,
        original: impl AsRef<Path> + Send,
        link: impl AsRef<Path> + Send,
    ) -> io::Result<()> {
        self.base_fs_symlink_file_async(original.as_ref(), link.as_ref())
            .await
    }
}

impl<T: BaseFsSymlinkFileAsync> FsSymlinkFileAsync for T {}

// == FsSymlinkDir ==

#[async_trait]
pub trait BaseFsSymlinkDirAsync {
    #[doc(hidden)]
    async fn base_fs_symlink_dir_async(
        &self,
        original: &Path,
        link: &Path,
    ) -> io::Result<()>;
}

#[async_trait]
pub trait FsSymlinkDirAsync: BaseFsSymlinkDirAsync {
    async fn fs_symlink_dir_async(
        &self,
        original: impl AsRef<Path> + Send,
        link: impl AsRef<Path> + Send,
    ) -> io::Result<()> {
        self.base_fs_symlink_dir_async(original.as_ref(), link.as_ref())
            .await
    }
}

impl<T: BaseFsSymlinkDirAsync> FsSymlinkDirAsync for T {}

// == FsCreateJunction ==

#[async_trait]
pub trait BaseFsCreateJunctionAsync {
    #[doc(hidden)]
    async fn base_fs_create_junction_async(
        &self,
        original: &Path,
        junction: &Path,
    ) -> io::Result<()>;
}

#[async_trait]
pub trait FsCreateJunctionAsync: BaseFsCreateJunctionAsync {
    /// Creates an NTFS junction.
    async fn fs_create_junction_async(
        &self,
        original: impl AsRef<Path> + Send,
        junction: impl AsRef<Path> + Send,
    ) -> io::Result<()> {
        self.base_fs_create_junction_async(original.as_ref(), junction.as_ref())
            .await
    }
}

impl<T: BaseFsCreateJunctionAsync> FsCreateJunctionAsync for T {}

// == FsReadLink ==

#[async_trait]
pub trait BaseFsReadLinkAsync {
    #[doc(hidden)]
    async fn base_fs_read_link_async(&self, path: &Path)
    -> io::Result<PathBuf>;
}

#[async_trait]
pub trait FsReadLinkAsync: BaseFsReadLinkAsync {
    async fn fs_read_link_async(
        &self,
        path: impl AsRef<Path> + Send,
    ) -> io::Result<PathBuf> {
        self.base_fs_read_link_async(path.as_ref()).await
    }
}

impl<T: BaseFsReadLinkAsync> FsReadLinkAsync for T {}

// == FsCopy ==

#[async_trait]
pub trait BaseFsCopyAsync {
    #[doc(hidden)]
    async fn base_fs_copy_async(
        &self,
        from: &Path,
        to: &Path,
    ) -> io::Result<u64>;
}

#[async_trait]
pub trait FsCopyAsync: BaseFsCopyAsync {
    async fn fs_copy_async(
        &self,
        from: impl AsRef<Path> + Send,
        to: impl AsRef<Path> + Send,
    ) -> io::Result<u64> {
        self.base_fs_copy_async(from.as_ref(), to.as_ref()).await
    }
}

impl<T: BaseFsCopyAsync> FsCopyAsync for T {}

// == FsReadDir ==

/// Async, simplified read-dir trait.
///
/// Returns the full paths of the entries within the given directory.
/// This intentionally returns owned paths (rather than streaming
/// [`FsDirEntry`](sys_traits::FsDirEntry) values) to keep the trait object
/// safe across async boundaries.
#[async_trait]
pub trait BaseFsReadDirAsync {
    #[doc(hidden)]
    async fn base_fs_read_dir_async(
        &self,
        path: &Path,
    ) -> io::Result<Vec<PathBuf>>;
}

#[async_trait]
pub trait FsReadDirAsync: BaseFsReadDirAsync {
    async fn fs_read_dir_async(
        &self,
        path: impl AsRef<Path> + Send,
    ) -> io::Result<Vec<PathBuf>> {
        self.base_fs_read_dir_async(path.as_ref()).await
    }
}

impl<T: BaseFsReadDirAsync> FsReadDirAsync for T {}

// == FsAppend ==

/// Async append-to-file trait.
///
/// Implementations should create the file if it doesn't already exist and
/// append the given bytes to its contents.
#[async_trait]
pub trait BaseFsAppendAsync {
    #[doc(hidden)]
    async fn base_fs_append_async(
        &self,
        path: &Path,
        data: &[u8],
    ) -> io::Result<()>;
}

#[async_trait]
pub trait FsAppendAsync: BaseFsAppendAsync {
    async fn fs_append_async(
        &self,
        path: impl AsRef<Path> + Send,
        data: impl AsRef<[u8]> + Send,
    ) -> io::Result<()> {
        self.base_fs_append_async(path.as_ref(), data.as_ref())
            .await
    }
}

impl<T: BaseFsAppendAsync> FsAppendAsync for T {}

// == FsGlob ==

/// Matches glob patterns against a set of files the system knows about.
///
/// This is the "base" trait that implementors provide; prefer the ergonomic
/// [`FsGlobAsync`] for calling it. Unlike the other filesystem traits here,
/// globbing is only meaningful for systems that expose a discrete set of files
/// (for example an overlay that tracks pending in-memory writes), so it is
/// modelled as its own trait rather than folded into a broader bound.
#[async_trait]
pub trait BaseFsGlobAsync {
    /// Returns every known file whose path matches one of `patterns`, with the
    /// patterns anchored under `root_dir`.
    ///
    /// A pattern prefixed with `!` is treated as an exclusion.
    #[doc(hidden)]
    async fn base_fs_glob_async(
        &self,
        root_dir: &Path,
        patterns: &[&str],
    ) -> io::Result<Vec<PathBuf>>;
}

/// Ergonomic wrapper over [`BaseFsGlobAsync`] that accepts any path-like
/// `root_dir` and any slice of string-like `patterns`.
#[async_trait]
pub trait FsGlobAsync: BaseFsGlobAsync {
    async fn fs_glob_async<P: AsRef<str> + Sync>(
        &self,
        root_dir: impl AsRef<Path> + Send,
        patterns: &[P],
    ) -> io::Result<Vec<PathBuf>> {
        let patterns: Vec<&str> = patterns.iter().map(|p| p.as_ref()).collect();
        self.base_fs_glob_async(root_dir.as_ref(), &patterns).await
    }
}

impl<T: BaseFsGlobAsync> FsGlobAsync for T {}
