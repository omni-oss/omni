//! The tracked view: authorize, open beneath the root, and record what was
//! observed. Effective authority is `authorizer ∩ containment`; the view never
//! grants.

use std::{
    collections::HashMap,
    fs::{File, Metadata},
    io::Read as _,
    path::Path,
    sync::{Arc, Mutex},
};

use omni_path_utils::WorkspacePath;

use crate::{
    auth::{AuthDecision, InputAuthorizer},
    cancel::Cancellation,
    contain::{ContainedRoot, Want, entries},
    digest::{Blake3Digest, DigestSink},
    error::{EntryKind, InputError, NameProblem},
    evidence::{Evidence, FileIdentity, Observation, PathEvidence},
    name::{check_name, check_path},
};

const CHUNK: usize = 64 * 1024;

pub struct InputViewOptions {
    pub authorizer: Arc<dyn InputAuthorizer>,
    pub symlinks: SymlinkPolicy,
}

/// What to do with a symlink on a path. Only `Reject` is implemented.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SymlinkPolicy {
    /// Every symlink or reparse point is a containment error (D2).
    #[default]
    Reject,
    /// Reserved for a later plan; selecting it is
    /// [`InputError::SymlinkPolicyUnsupported`] and nothing is followed.
    FollowInRoot { max_hops: u8 },
}

/// `Missing` is a tracked result, not an error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Read {
    Found(Arc<[u8]>),
    Missing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Exists {
    File,
    Dir,
    Missing,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum List {
    Found(Listing),
    Missing,
}

/// One directory level, sorted by name, authorized entries only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listing {
    pub entries: Vec<(String, EntryKind)>,
}

#[derive(Default, Clone)]
struct State {
    captured: HashMap<WorkspacePath, Arc<[u8]>>,
    evidence: Evidence,
}

pub struct InputView {
    root: ContainedRoot,
    authorizer: Arc<dyn InputAuthorizer>,
    state: Mutex<State>,
}

/// What a fresh look at a file found.
enum FileOutcome {
    Missing,
    NotFile(EntryKind),
    File(Box<FileCapture>),
}

struct FileCapture {
    bytes: Vec<u8>,
    digest: crate::digest::Digest,
    metadata: Metadata,
}

/// What a fresh look at a directory found.
enum DirOutcome {
    Missing,
    NotDir(EntryKind),
    Dir(DirCapture),
}

struct DirCapture {
    entries: Vec<(String, EntryKind)>,
    id: FileIdentity,
}

mod revalidate;
pub use revalidate::{Change, ChangeKind, InputsChanged, Revalidation};

impl InputView {
    /// Holds a handle on `root`. Where containment is unsupported this is
    /// `ContainmentUnsupported` and nothing is read.
    pub fn open(
        root: &Path,
        options: InputViewOptions,
    ) -> Result<Self, InputError> {
        // Checked before the root is touched: no resolver, hop counter or
        // re-authorization of resolved paths exists, so nothing is followed.
        if options.symlinks != SymlinkPolicy::Reject {
            return Err(InputError::SymlinkPolicyUnsupported);
        }
        Ok(Self {
            root: ContainedRoot::open(root)?,
            authorizer: options.authorizer,
            state: Mutex::default(),
        })
    }

    /// Everything observed so far, ordered by path.
    pub fn evidence(&self) -> Evidence {
        self.lock().evidence.clone()
    }

    /// One path's current observation, if it has been observed.
    pub fn observation(&self, path: &WorkspacePath) -> Option<PathEvidence> {
        self.lock().evidence.paths.get(path).cloned()
    }

    /// Record bytes loaded outside the view (workspace config/bootstrap
    /// layers), so final revalidation covers them.
    pub fn track_loaded_file(
        &self,
        path: WorkspacePath,
        bytes: &[u8],
    ) -> Result<(), InputError> {
        let mut hasher = crate::digest::Blake3Digest::new();
        hasher.update(bytes);
        let digest = hasher.finalize();
        let observation = Observation::File {
            len: bytes.len() as u64,
            digest,
            id: None,
        };
        let mut state = self.lock();
        self.record_locked(&mut state, &path, observation)
    }

    /// Record one observation without touching the filesystem.
    pub fn track_observation(
        &self,
        path: WorkspacePath,
        observation: Observation,
    ) -> Result<(), InputError> {
        let mut state = self.lock();
        self.record_locked(&mut state, &path, observation)
    }

    /// Merge already-validated evidence into the pass view.
    pub fn track_evidence(
        &self,
        evidence: &Evidence,
    ) -> Result<(), InputError> {
        // Stage the import: a bound failure part-way through must leave no
        // observations from the rejected record in the pass view.
        let mut state = self.lock();
        let mut staged = state.clone();
        for (path, entry) in &evidence.paths {
            for observation in &entry.observations {
                self.record_locked(&mut staged, path, observation.clone())?;
            }
        }
        *state = staged;
        Ok(())
    }

    pub fn read(
        &self,
        path: &WorkspacePath,
        cx: &Cancellation,
    ) -> Result<Read, InputError> {
        self.read_with(path, cx, &mut || {})
    }

    /// Like [`InputView::read`], but runs `after_chunk` after every chunk of a
    /// live file read. Test seam for cancelling mid-read; not a stable API.
    #[doc(hidden)]
    pub fn read_observing(
        &self,
        path: &WorkspacePath,
        cx: &Cancellation,
        after_chunk: &mut dyn FnMut(),
    ) -> Result<Read, InputError> {
        self.read_with(path, cx, after_chunk)
    }

    pub fn exists(
        &self,
        path: &WorkspacePath,
        cx: &Cancellation,
    ) -> Result<Exists, InputError> {
        self.begin(path, cx)?;
        let Some(kind) = self.capture_kind(path)? else {
            self.record(cx, path, Observation::Missing)?;
            return Ok(Exists::Missing);
        };
        let exists = match kind {
            EntryKind::File => Exists::File,
            EntryKind::Dir => Exists::Dir,
            other => {
                return Err(InputError::NotRegular {
                    path: path.clone(),
                    kind: other,
                });
            }
        };
        self.record(cx, path, Observation::Present(kind))?;
        Ok(exists)
    }

    pub fn list(
        &self,
        dir: &WorkspacePath,
        cx: &Cancellation,
    ) -> Result<List, InputError> {
        self.begin(dir, cx)?;
        let capture = match self.capture_dir(dir, cx)? {
            DirOutcome::Missing => {
                self.record(cx, dir, Observation::Missing)?;
                return Ok(List::Missing);
            }
            DirOutcome::NotDir(kind) => {
                return Err(InputError::NotDirectory {
                    path: dir.clone(),
                    kind,
                });
            }
            DirOutcome::Dir(capture) => capture,
        };
        let observation = Observation::Dir {
            entry_count: u32::try_from(capture.entries.len())
                .unwrap_or(u32::MAX),
            membership_digest: membership_digest(&capture.entries),
            id: Some(capture.id),
        };
        self.record(cx, dir, observation)?;
        Ok(List::Found(Listing {
            entries: capture.entries,
        }))
    }

    /// `after_chunk` runs after every chunk read; tests cancel from it.
    pub(crate) fn read_with(
        &self,
        path: &WorkspacePath,
        cx: &Cancellation,
        after_chunk: &mut dyn FnMut(),
    ) -> Result<Read, InputError> {
        self.begin(path, cx)?;
        let captured = self.lock().captured.get(path).cloned();
        if let Some(bytes) = captured {
            if cx.is_cancelled() {
                return Err(InputError::Cancelled);
            }
            return Ok(Read::Found(bytes));
        }
        match self.capture_file(path, cx, after_chunk)? {
            FileOutcome::Missing => {
                self.record(cx, path, Observation::Missing)?;
                Ok(Read::Missing)
            }
            FileOutcome::NotFile(kind) => Err(InputError::NotRegular {
                path: path.clone(),
                kind,
            }),
            FileOutcome::File(capture) => {
                let bytes: Arc<[u8]> = capture.bytes.into();
                let bytes = self.record_file(
                    cx,
                    path,
                    bytes,
                    capture.digest,
                    &capture.metadata,
                )?;
                Ok(Read::Found(bytes))
            }
        }
    }

    /// The kind of what is at `path` right now, or `None` when absent.
    fn capture_kind(
        &self,
        path: &WorkspacePath,
    ) -> Result<Option<EntryKind>, InputError> {
        Ok(self.probe(path)?.map(|(_, metadata)| kind_of(&metadata)))
    }

    /// Opens and reads the file at `path` (already admitted by `begin`).
    fn capture_file(
        &self,
        path: &WorkspacePath,
        cx: &Cancellation,
        after_chunk: &mut dyn FnMut(),
    ) -> Result<FileOutcome, InputError> {
        let Some((probe_handle, metadata)) = self.probe(path)? else {
            return Ok(FileOutcome::Missing);
        };
        match kind_of(&metadata) {
            EntryKind::File => {}
            other => return Ok(FileOutcome::NotFile(other)),
        }
        let file = if ContainedRoot::PROBE_FIRST {
            match self.root.open_path(path, Want::File)? {
                Some(file) => file,
                None => return Ok(FileOutcome::Missing),
            }
        } else {
            probe_handle
        };
        let metadata = handle_metadata(&file, path)?;
        match kind_of(&metadata) {
            EntryKind::File => {}
            other => return Ok(FileOutcome::NotFile(other)),
        }
        if cx.is_cancelled() {
            return Err(InputError::Cancelled);
        }
        let (bytes, digest) = self.read_all(file, path, cx, after_chunk)?;
        Ok(FileOutcome::File(Box::new(FileCapture {
            bytes,
            digest,
            metadata,
        })))
    }

    /// Lists the directory at `dir` (already admitted by `begin`): every entry
    /// is authorized before it is returned, and denied ones are omitted.
    fn capture_dir(
        &self,
        dir: &WorkspacePath,
        cx: &Cancellation,
    ) -> Result<DirOutcome, InputError> {
        let Some((probe, metadata)) = self.probe(dir)? else {
            return Ok(DirOutcome::Missing);
        };
        match kind_of(&metadata) {
            EntryKind::Dir => {}
            other => return Ok(DirOutcome::NotDir(other)),
        }
        let handle = if ContainedRoot::PROBE_FIRST {
            match self.root.open_path(dir, Want::Dir)? {
                Some(handle) => handle,
                None => {
                    // `ENOTDIR` also covers the path having become a file
                    // since the probe: look again before claiming it is
                    // absent.
                    return Ok(match self.probe(dir)? {
                        Some((_, now)) => DirOutcome::NotDir(kind_of(&now)),
                        None => DirOutcome::Missing,
                    });
                }
            }
        } else {
            probe
        };
        let id = identity(&handle_metadata(&handle, dir)?);

        let mut found: Vec<(String, EntryKind)> = Vec::new();
        let reader = entries(handle).map_err(|error| io_error(dir, &error))?;
        for entry in reader {
            if cx.is_cancelled() {
                return Err(InputError::Cancelled);
            }
            let entry = entry.map_err(|error| io_error(dir, &error))?;
            // A name that cannot be a workspace path at all (not UTF-8, a
            // backslash, a drive prefix) cannot be authorized, so it fails the
            // list. Every other entry is authorized first, so a denied entry
            // is omitted whatever its name, and only an allowed entry with a
            // name D9 rejects fails the list.
            let Ok(name) = entry.name else {
                return Err(InputError::UnsupportedName {
                    path: entry_path(dir, "<name that is not valid UTF-8>"),
                    problem: NameProblem::NotRepresentable,
                });
            };
            let Ok(child) = dir.join(&name) else {
                return Err(InputError::UnsupportedName {
                    path: entry_path(dir, &name),
                    problem: NameProblem::NotRepresentable,
                });
            };
            match self.authorize(&child)? {
                AuthDecision::Deny(_) => continue,
                AuthDecision::Allow => {}
            }
            check_name(&name).map_err(|problem| {
                InputError::UnsupportedName {
                    path: entry_path(dir, &name),
                    problem,
                }
            })?;
            found.push((name, entry.kind));
        }
        found.sort_by(|a, b| a.0.cmp(&b.0));
        if cx.is_cancelled() {
            return Err(InputError::Cancelled);
        }
        Ok(DirOutcome::Dir(DirCapture { entries: found, id }))
    }

    fn read_all(
        &self,
        file: File,
        path: &WorkspacePath,
        cx: &Cancellation,
        after_chunk: &mut dyn FnMut(),
    ) -> Result<(Vec<u8>, crate::digest::Digest), InputError> {
        let mut bytes = Vec::new();
        let mut sink = Blake3Digest::new();
        let mut reader = file;
        let mut chunk = vec![0u8; CHUNK];
        loop {
            if cx.is_cancelled() {
                return Err(InputError::Cancelled);
            }
            let read = reader
                .read(&mut chunk)
                .map_err(|error| io_error(path, &error))?;
            if read == 0 {
                break;
            }
            bytes.try_reserve(read).map_err(|_| InputError::Io {
                path: path.clone(),
                kind: std::io::ErrorKind::OutOfMemory,
            })?;
            sink.update(&chunk[..read]);
            bytes.extend_from_slice(&chunk[..read]);
            after_chunk();
        }
        Ok((bytes, sink.finalize()))
    }

    /// Checks cancellation, path shape, names and authorization, in that
    /// order, before any filesystem access.
    fn begin(
        &self,
        path: &WorkspacePath,
        cx: &Cancellation,
    ) -> Result<(), InputError> {
        if cx.is_cancelled() {
            return Err(InputError::Cancelled);
        }
        check_path(path)?;
        match self.authorize(path)? {
            // The authorizer may have cancelled while deciding.
            AuthDecision::Allow if cx.is_cancelled() => {
                Err(InputError::Cancelled)
            }
            AuthDecision::Allow => Ok(()),
            AuthDecision::Deny(reason) => Err(InputError::Denied(reason)),
        }
    }

    fn authorize(
        &self,
        path: &WorkspacePath,
    ) -> Result<AuthDecision, InputError> {
        self.authorizer
            .authorize_read(path)
            .map_err(|_| InputError::PolicyUnavailable)
    }

    /// A side-effect-free open that reports the kind (`O_PATH` on Linux). Off
    /// Linux the probe open is the real open and its handle is reused. It also
    /// accepts the workspace root, which `read` then refuses as a directory.
    fn probe(
        &self,
        path: &WorkspacePath,
    ) -> Result<Option<(File, Metadata)>, InputError> {
        let Some(file) = self.root.open_path(path, Want::Probe)? else {
            return Ok(None);
        };
        let metadata = handle_metadata(&file, path)?;
        Ok(Some((file, metadata)))
    }

    /// Records the file observation and keeps the first capture: if another
    /// read of the same path finished first, its bytes win and are returned,
    /// so every caller sees one snapshot per path (a later divergence is a
    /// revalidation finding).
    fn record_file(
        &self,
        cx: &Cancellation,
        path: &WorkspacePath,
        bytes: Arc<[u8]>,
        digest: crate::digest::Digest,
        metadata: &Metadata,
    ) -> Result<Arc<[u8]>, InputError> {
        let mut state = self.lock();
        if cx.is_cancelled() {
            return Err(InputError::Cancelled);
        }
        if let Some(existing) = state.captured.get(path) {
            return Ok(existing.clone());
        }
        self.record_locked(
            &mut state,
            path,
            Observation::File {
                len: bytes.len() as u64,
                digest,
                id: Some(identity(metadata)),
            },
        )?;
        state.captured.insert(path.clone(), bytes.clone());
        Ok(bytes)
    }

    /// Evidence is only published for a call that was not cancelled, so a
    /// cancellation that arrives after admission still records nothing.
    fn record(
        &self,
        cx: &Cancellation,
        path: &WorkspacePath,
        observation: Observation,
    ) -> Result<(), InputError> {
        let mut state = self.lock();
        if cx.is_cancelled() {
            return Err(InputError::Cancelled);
        }
        self.record_locked(&mut state, path, observation)
    }

    fn record_locked(
        &self,
        state: &mut State,
        path: &WorkspacePath,
        observation: Observation,
    ) -> Result<(), InputError> {
        // A path is only added once its first observation is accepted, so a
        // refused observation leaves no empty entry behind.
        if let Some(entry) = state.evidence.paths.get_mut(path) {
            entry.record(observation);
        } else {
            let mut entry = PathEvidence::default();
            entry.record(observation);
            state.evidence.paths.insert(path.clone(), entry);
        }
        Ok(())
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        lock(&self.state)
    }
}

/// A name read from disk, made safe to print: control characters (a newline or
/// an ANSI escape in a file name) must not forge or garble terminal and log
/// output.
pub(crate) fn printable(name: &str) -> String {
    name.chars()
        .flat_map(|c| {
            if c.is_control() {
                c.escape_default().collect::<Vec<_>>()
            } else {
                vec![c]
            }
        })
        .collect()
}

fn entry_path(dir: &WorkspacePath, name: &str) -> String {
    let name = printable(name);
    if dir.is_root() {
        name
    } else {
        format!("{}/{name}", printable(dir.as_str()))
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn membership_digest(entries: &[(String, EntryKind)]) -> crate::digest::Digest {
    let mut digest = Blake3Digest::new();
    for (name, kind) in entries {
        digest.update(&(name.len() as u64).to_le_bytes());
        digest.update(name.as_bytes());
        digest.update(&[kind_byte(*kind)]);
    }
    digest.finalize()
}

fn handle_metadata(
    file: &File,
    path: &WorkspacePath,
) -> Result<Metadata, InputError> {
    file.metadata().map_err(|error| io_error(path, &error))
}

fn io_error(path: &WorkspacePath, error: &std::io::Error) -> InputError {
    InputError::Io {
        path: path.clone(),
        kind: error.kind(),
    }
}

fn kind_of(metadata: &Metadata) -> EntryKind {
    let file_type = metadata.file_type();
    if file_type.is_file() {
        EntryKind::File
    } else if file_type.is_dir() {
        EntryKind::Dir
    } else if file_type.is_symlink() {
        EntryKind::Symlink
    } else {
        EntryKind::Other
    }
}

fn kind_byte(kind: EntryKind) -> u8 {
    match kind {
        EntryKind::File => 0,
        EntryKind::Dir => 1,
        EntryKind::Symlink => 2,
        EntryKind::Other => 3,
    }
}

#[cfg(unix)]
fn identity(metadata: &Metadata) -> FileIdentity {
    use std::os::unix::fs::MetadataExt;
    let nanos = |secs: i64, nsec: i64| {
        Some(i128::from(secs) * 1_000_000_000 + i128::from(nsec))
    };
    FileIdentity {
        dev: Some(metadata.dev()),
        ino: Some(metadata.ino()),
        size: metadata.len(),
        mtime_ns: nanos(metadata.mtime(), metadata.mtime_nsec()),
        ctime_ns: nanos(metadata.ctime(), metadata.ctime_nsec()),
    }
}

#[cfg(not(unix))]
fn identity(metadata: &Metadata) -> FileIdentity {
    let mtime_ns = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|duration| duration.as_nanos() as i128);
    FileIdentity {
        dev: None,
        ino: None,
        size: metadata.len(),
        mtime_ns,
        ctime_ns: None,
    }
}

#[cfg(all(test, any(target_os = "linux", windows)))]
mod tests;

#[cfg(all(test, not(any(target_os = "linux", windows))))]
mod unsupported_tests {
    use super::*;

    struct Never;

    impl InputAuthorizer for Never {
        fn authorize_read(
            &self,
            _: &WorkspacePath,
        ) -> Result<AuthDecision, crate::auth::AuthError> {
            Err(crate::auth::AuthError)
        }
    }

    fn options(symlinks: SymlinkPolicy) -> InputViewOptions {
        InputViewOptions {
            authorizer: Arc::new(Never),
            symlinks,
        }
    }

    #[test]
    fn open_is_unsupported_without_touching_the_filesystem() {
        let root = Path::new("/does/not/exist");
        assert!(matches!(
            InputView::open(root, options(SymlinkPolicy::Reject)),
            Err(InputError::ContainmentUnsupported)
        ));
        assert!(matches!(
            InputView::open(
                root,
                options(SymlinkPolicy::FollowInRoot { max_hops: 1 })
            ),
            Err(InputError::SymlinkPolicyUnsupported)
        ));
    }
}
