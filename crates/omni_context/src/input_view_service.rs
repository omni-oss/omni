//! P08.2: an `InferenceInputs`/`TrackedInputs` adapter over F10's `InputView`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use omni_capabilities::{CapabilityRules, PathRoots, Root};
use omni_capability_sys::EvaluatingAuthorizer;
use omni_configurations::Workspace;
use omni_contained_read::CapabilityInputAuthorizer;
use omni_diagnostic::Diagnostic as _;
use omni_input_view::{
    AuthDecision, AuthError, Cancellation, DenyCause, Digest, DigestSink,
    EntryKind, Evidence, Exists, InputAuthorizer, InputBudget, InputError,
    InputLimits, InputView, InputViewOptions, Observation, Read, SymlinkPolicy,
};
use omni_plugin::{
    ExistsRequest, InputPath, InputRoot, ProjectDiscoveryError, ProjectRootId,
    ReadObservation, ReadRequest, TrackedInputs,
};
use omni_plugin_host::{
    CachedHook, EvidenceRecord, EvidenceValidation, InferenceInputs,
    InputValidationError, ObservationRecord,
};

/// The discovery read policy: the workspace `fs.read` rules, enforced as deny
/// rules. Only an explicit deny blocks a read; a path no rule mentions stays
/// readable, and with no workspace rules nothing is checked. Declared input
/// scopes are enforced separately.
pub struct WorkspaceReadPolicy(
    Option<CapabilityInputAuthorizer<EvaluatingAuthorizer<Workspace>>>,
);

impl WorkspaceReadPolicy {
    pub fn new(rules: CapabilityRules<Workspace>, root: PathBuf) -> Self {
        if rules.is_empty() {
            return Self(None);
        }
        let roots = PathRoots::new().with(Root::Workspace, root.clone());
        Self(Some(CapabilityInputAuthorizer::new(
            EvaluatingAuthorizer::new(rules, roots, ()),
            root,
        )))
    }
}

impl InputAuthorizer for WorkspaceReadPolicy {
    fn authorize_read(
        &self,
        path: &omni_path_utils::WorkspacePath,
    ) -> Result<AuthDecision, AuthError> {
        let Some(policy) = &self.0 else {
            return Ok(AuthDecision::Allow);
        };
        match policy.authorize_read(path)? {
            AuthDecision::Deny(reason)
                if reason.cause == DenyCause::NoMatch =>
            {
                Ok(AuthDecision::Allow)
            }
            decision => Ok(decision),
        }
    }
}

type EvidenceKey = (String, CachedHook, Option<ProjectRootId>);

#[cfg(test)]
thread_local! {
    static TEST_CONTAINMENT_UNSUPPORTED: std::cell::Cell<bool> =
        const { std::cell::Cell::new(false) };
}

#[cfg(test)]
pub(crate) fn set_test_containment_unsupported(value: bool) {
    TEST_CONTAINMENT_UNSUPPORTED.with(|cell| cell.set(value));
}

/// Forces `ContainmentUnsupported` until dropped, including on panic.
#[cfg(test)]
pub(crate) struct TestContainmentUnsupported;

#[cfg(test)]
impl TestContainmentUnsupported {
    pub(crate) fn new() -> Self {
        set_test_containment_unsupported(true);
        Self
    }
}

#[cfg(test)]
impl Drop for TestContainmentUnsupported {
    fn drop(&mut self) {
        set_test_containment_unsupported(false);
    }
}

#[allow(clippy::type_complexity)]
pub struct InputViewEvidence {
    root: std::path::PathBuf,
    view: Arc<InputView>,
    cancellation: Cancellation,
    evidence: Arc<Mutex<BTreeMap<EvidenceKey, EvidenceRecord>>>,
    current: Arc<Mutex<Option<(String, CachedHook)>>>,
    /// Roots assigned to an activation/hook during this pass. A batch
    /// invokes one hook for several roots, so this is a set, not the last root.
    assigned_roots:
        Arc<Mutex<BTreeMap<(String, CachedHook), BTreeSet<ProjectRootId>>>>,
    scopes: Arc<Mutex<BTreeMap<String, Vec<omni_plugin::InputScope>>>>,
    failures: Arc<Mutex<FailureLog>>,
    #[cfg(test)]
    chunk_hook: Option<(String, Arc<dyn Fn() + Send + Sync>)>,
}

/// The most input failures one pass keeps; the rest are counted.
const MAX_INPUT_FAILURES: usize = 64;

/// A typed input-view failure from a plugin-facing read, attributed to the
/// invocation that made it. The plugin-facing DTO has no code field, so the
/// code and the path travel here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InputFailure {
    pub activation: Option<String>,
    pub hook: Option<CachedHook>,
    pub root: Option<ProjectRootId>,
    pub code: &'static str,
    pub path: Option<String>,
    pub message: String,
}

#[derive(Default)]
struct FailureLog {
    failures: Vec<InputFailure>,
    omitted: u64,
}

/// Cancels the pass token when a dropped host-call future stops waiting for a
/// blocking read. Disarmed once the read completes.
struct CancelReadOnDrop(Option<Cancellation>);

impl CancelReadOnDrop {
    fn disarm(mut self) {
        self.0 = None;
    }
}

impl Drop for CancelReadOnDrop {
    fn drop(&mut self) {
        if let Some(cancellation) = self.0.take() {
            cancellation.cancel();
        }
    }
}

impl InputViewEvidence {
    #[allow(clippy::result_large_err)]
    pub fn open(root: &std::path::Path) -> Result<Self, InputError> {
        Self::open_with(
            root,
            InputLimits::default(),
            None,
            Cancellation::new(),
            CapabilityRules::default(),
        )
    }

    /// Opens a pass view that charges `budget` (shared by the command) and
    /// observes `cancellation` (shared by the pass).
    #[allow(clippy::result_large_err)]
    pub fn open_with(
        root: &std::path::Path,
        limits: InputLimits,
        budget: Option<Arc<InputBudget>>,
        cancellation: Cancellation,
        rules: CapabilityRules<Workspace>,
    ) -> Result<Self, InputError> {
        #[cfg(test)]
        if TEST_CONTAINMENT_UNSUPPORTED.with(|cell| cell.get()) {
            return Err(InputError::ContainmentUnsupported);
        }
        let view = InputView::open(
            root,
            InputViewOptions {
                authorizer: Arc::new(WorkspaceReadPolicy::new(
                    rules,
                    root.to_path_buf(),
                )),
                limits,
                symlinks: SymlinkPolicy::Reject,
                budget,
            },
        )?;
        Ok(Self {
            root: root.to_path_buf(),
            view: Arc::new(view),
            cancellation,
            evidence: Arc::new(Mutex::new(BTreeMap::new())),
            current: Arc::new(Mutex::new(None)),
            assigned_roots: Arc::new(Mutex::new(BTreeMap::new())),
            scopes: Arc::new(Mutex::new(BTreeMap::new())),
            failures: Arc::new(Mutex::new(FailureLog::default())),
            #[cfg(test)]
            chunk_hook: None,
        })
    }

    pub fn view(&self) -> &InputView {
        &self.view
    }

    pub fn root(&self) -> &std::path::Path {
        &self.root
    }

    /// A blocking read moved off the async worker. The guard cancels the
    /// pass token if the future is dropped before the read completes, so a
    /// dropped host call does not leave a thread reading indefinitely.
    async fn read_offloaded(
        &self,
        path: &omni_path_utils::WorkspacePath,
    ) -> Result<Read, InputError> {
        let view = Arc::clone(&self.view);
        let cancellation = self.cancellation.clone();
        let path = path.clone();
        #[cfg(test)]
        let chunk_hook = self
            .chunk_hook
            .as_ref()
            .filter(|(name, _)| name == path.as_str())
            .map(|(_, hook)| Arc::clone(hook));
        let guard = CancelReadOnDrop(Some(self.cancellation.clone()));
        let joined = tokio::task::spawn_blocking(move || {
            #[cfg(test)]
            if let Some(hook) = chunk_hook {
                return view
                    .read_observing(&path, &cancellation, &mut || hook());
            }
            view.read(&path, &cancellation)
        })
        .await;
        let result = match joined {
            Ok(result) => result,
            Err(_) => Err(InputError::Cancelled),
        };
        guard.disarm();
        result
    }

    /// The async sibling of [`Self::read_workspace_file`] for callers on the
    /// async path. The synchronous method stays for host-owned callers.
    pub async fn read_workspace_file_async(
        &self,
        path: &omni_path_utils::WorkspacePath,
    ) -> Result<Read, InputError> {
        self.read_offloaded(path).await
    }

    /// Test-only: runs `hook` after each chunk of a live read of `path`.
    #[cfg(test)]
    pub(crate) fn with_chunk_hook_for_test(
        mut self,
        path: &str,
        hook: Arc<dyn Fn() + Send + Sync>,
    ) -> Self {
        self.chunk_hook = Some((path.to_owned(), hook));
        self
    }

    /// Reads a host-owned workspace file through the pass view. The bytes are
    /// view evidence, but no activation or root bucket is touched.
    pub fn read_workspace_file(
        &self,
        path: &omni_path_utils::WorkspacePath,
    ) -> Result<Read, InputError> {
        #[cfg(test)]
        if let Some((_, hook)) = self
            .chunk_hook
            .as_ref()
            .filter(|(name, _)| name == path.as_str())
        {
            return self.view.read_observing(
                path,
                &self.cancellation,
                &mut || hook(),
            );
        }
        self.view.read(path, &self.cancellation)
    }

    /// Observes a directory's membership through the pass view, so a later
    /// create or delete inside it is a revalidation change. Returns the entry
    /// names the view authorizes, so callers filter that same charged listing.
    pub fn observe_membership(
        &self,
        dir: &omni_path_utils::WorkspacePath,
    ) -> Result<Vec<String>, InputError> {
        match self.view.list(dir, &self.cancellation)? {
            omni_input_view::List::Found(listing) => {
                Ok(listing.entries.into_iter().map(|(name, _)| name).collect())
            }
            omni_input_view::List::Missing => Ok(Vec::new()),
        }
    }

    /// Takes the input failures recorded during this pass, in order, and the
    /// number dropped past the bound.
    pub fn take_input_failures(&self) -> (Vec<InputFailure>, u64) {
        let mut log = self.failures.lock().expect("input failures poisoned");
        let failures = std::mem::take(&mut log.failures);
        let omitted = std::mem::take(&mut log.omitted);
        (failures, omitted)
    }

    fn fail(
        &self,
        root: &ProjectRootId,
        path: Option<&str>,
        error: &InputError,
    ) {
        self.push_failure(root, error.code(), path, error.to_string());
    }

    /// A read outside the invocation's declared input scope.
    fn deny(
        &self,
        root: &ProjectRootId,
        path: &InputPath,
    ) -> ProjectDiscoveryError {
        let text = path.as_str();
        let message = format!(
            "read of `{text}` is outside the activation's input scopes"
        );
        self.push_failure(
            root,
            "input_view.denied",
            Some(&text),
            message.clone(),
        );
        discovery_error(message)
    }

    fn push_failure(
        &self,
        root: &ProjectRootId,
        code: &'static str,
        path: Option<&str>,
        message: String,
    ) {
        let current = self
            .current
            .lock()
            .expect("input evidence poisoned")
            .clone();
        let mut log = self.failures.lock().expect("input failures poisoned");
        if log.failures.len() >= MAX_INPUT_FAILURES {
            log.omitted += 1;
            return;
        }
        log.failures.push(InputFailure {
            activation: current
                .as_ref()
                .map(|(activation, _)| activation.clone()),
            hook: current.map(|(_, hook)| hook),
            root: Some(root.clone()),
            code,
            path: path.map(str::to_owned),
            message,
        });
    }

    /// Install the declared input scopes per activation. An activation with no
    /// entry is unrestricted; a declared entry is a closed allowlist.
    pub fn set_scopes(
        &self,
        scopes: BTreeMap<String, Vec<omni_plugin::InputScope>>,
    ) {
        *self.scopes.lock().expect("input scopes poisoned") = scopes;
    }

    fn authorized(&self, path: &InputPath, root: &ProjectRootId) -> bool {
        let current = self.current.lock().expect("input scopes poisoned");
        let Some((activation, hook)) = current.as_ref() else {
            // Without a known activation we cannot attribute a read. Fail
            // closed when scopes are declared rather than skip them.
            return self
                .scopes
                .lock()
                .expect("input scopes poisoned")
                .is_empty();
        };
        let assigned =
            self.assigned_roots.lock().expect("input scopes poisoned");
        if let Some(roots) = assigned.get(&(activation.clone(), *hook))
            && !roots.is_empty()
            && !roots.contains(root)
        {
            return false;
        }
        drop(assigned);
        self.authorized_path(activation, path)
    }

    fn authorized_path(&self, activation: &str, path: &InputPath) -> bool {
        let scopes = self.scopes.lock().expect("input scopes poisoned");
        let Some(scopes) = scopes.get(activation) else {
            return true;
        };
        scopes.iter().any(|scope| {
            scope.include.iter().any(|pattern| pattern.contains(path))
                && !scope.exclude.iter().any(|pattern| pattern.contains(path))
        })
    }

    fn authorized_evidence(
        &self,
        activation: &str,
        root: Option<&ProjectRootId>,
        evidence: &EvidenceRecord,
    ) -> bool {
        evidence.paths.iter().all(|entry| {
            // Format-2 records always carry the typed path. Bind it to the
            // observed workspace path so a planted record cannot authorize one
            // file and revalidate another.
            let Some(input_path) = &entry.input_path else {
                return false;
            };
            let Ok(path) = InputPath::parse(input_path) else {
                return false;
            };
            let authorizing = entry
                .authorizing_root
                .as_ref()
                .and_then(|root| ProjectRootId::try_from(root.clone()).ok());
            let Some(expected) =
                resolve_input_path(authorizing.as_ref().or(root), &path)
            else {
                return false;
            };
            if expected != entry.path {
                return false;
            }
            self.authorized_path(activation, &path)
        })
    }

    #[allow(clippy::result_large_err)]
    fn root_path(
        &self,
        root: &ProjectRootId,
        path: &InputPath,
    ) -> Result<omni_path_utils::WorkspacePath, ProjectDiscoveryError> {
        let suffix = path.suffix().as_str();
        let joined = match path.root() {
            InputRoot::Workspace => suffix.to_owned(),
            InputRoot::Project => {
                let root = root.path();
                if root.is_root() {
                    suffix.to_owned()
                } else {
                    format!("{}/{suffix}", root.as_str())
                }
            }
        };
        omni_path_utils::WorkspacePath::parse(&joined).map_err(|error| {
            discovery_error(format!("invalid input path `{joined}`: {error}"))
        })
    }

    fn record(
        &self,
        root: &ProjectRootId,
        origin: &ProjectRootId,
        path: &str,
        input_path: Option<String>,
        observation: ObservationRecord,
    ) {
        let current = self.current.lock().expect("input evidence poisoned");
        let Some((activation, hook)) = current.clone() else {
            return;
        };
        drop(current);
        let assigned = self
            .assigned_roots
            .lock()
            .expect("input evidence poisoned")
            .get(&(activation.clone(), hook))
            .cloned()
            .filter(|roots| !roots.is_empty());
        let roots: Vec<ProjectRootId> = assigned
            .map(|roots| roots.into_iter().collect())
            .unwrap_or_else(|| vec![root.clone()]);
        let mut evidence =
            self.evidence.lock().expect("input evidence poisoned");
        // One batch read may feed several results; attribute it to every root
        // in the batch so no result loses the dependency.
        for root in roots {
            // A `@project` read belongs to the invoking root only when the
            // observed path is actually under the attributed root. For a
            // sibling result, record the root-independent workspace path.
            // Keep the typed path and record the root that authorized it. A
            // sibling result can then resolve `@project/...` against the
            // originating root and match the observed workspace path.
            let typed = input_path.clone();
            let authorizing = Some(origin.as_str().to_owned());
            let entry = evidence
                .entry((activation.clone(), hook, Some(root)))
                .or_default();
            entry.push_input_for(path, typed, authorizing, observation.clone());
            entry.canonicalize();
        }
    }
}

#[async_trait]
impl TrackedInputs for InputViewEvidence {
    async fn read(
        &self,
        request: ReadRequest,
    ) -> Result<ReadObservation, ProjectDiscoveryError> {
        if !self.authorized(&request.path, &request.root) {
            return Err(self.deny(&request.root, &request.path));
        }
        let path = self.root_path(&request.root, &request.path)?;
        match self.read_offloaded(&path).await {
            Ok(Read::Found(bytes)) => {
                self.record(
                    &request.root,
                    &request.root,
                    path.as_str(),
                    Some(request.path.as_str()),
                    ObservationRecord::File {
                        len: bytes.len() as u64,
                        digest: digest_hex(&bytes),
                    },
                );
                Ok(ReadObservation::Found {
                    path: omni_plugin::WorkspacePath::try_from(
                        path.as_str().to_owned(),
                    )
                    .map_err(|error| discovery_error(error.to_string()))?,
                    bytes: bytes.to_vec(),
                })
            }
            Ok(Read::Missing) => {
                self.record(
                    &request.root,
                    &request.root,
                    path.as_str(),
                    Some(request.path.as_str()),
                    ObservationRecord::Missing,
                );
                Ok(ReadObservation::Missing {
                    path: omni_plugin::WorkspacePath::try_from(
                        path.as_str().to_owned(),
                    )
                    .map_err(|error| discovery_error(error.to_string()))?,
                })
            }
            Err(error) => {
                self.fail(&request.root, Some(path.as_str()), &error);
                Err(input_error(error))
            }
        }
    }

    async fn exists(
        &self,
        request: ExistsRequest,
    ) -> Result<bool, ProjectDiscoveryError> {
        if !self.authorized(&request.path, &request.root) {
            return Err(self.deny(&request.root, &request.path));
        }
        let path = self.root_path(&request.root, &request.path)?;
        match self.view.exists(&path, &self.cancellation) {
            Ok(Exists::Missing) => {
                self.record(
                    &request.root,
                    &request.root,
                    path.as_str(),
                    Some(request.path.as_str()),
                    ObservationRecord::Missing,
                );
                Ok(false)
            }
            Ok(exists) => {
                let kind = match exists {
                    Exists::File => "file",
                    Exists::Dir => "dir",
                    Exists::Missing => unreachable!(),
                };
                self.record(
                    &request.root,
                    &request.root,
                    path.as_str(),
                    Some(request.path.as_str()),
                    ObservationRecord::Present { kind: kind.into() },
                );
                Ok(true)
            }
            Err(error) => {
                self.fail(&request.root, Some(path.as_str()), &error);
                Err(input_error(error))
            }
        }
    }
}

#[async_trait]
impl InferenceInputs for InputViewEvidence {
    fn begin_invocation(
        &self,
        activation: &str,
        hook: CachedHook,
        root: Option<&ProjectRootId>,
    ) {
        *self.current.lock().expect("input evidence poisoned") =
            Some((activation.to_owned(), hook));
        let mut assigned =
            self.assigned_roots.lock().expect("input evidence poisoned");
        let roots = assigned.entry((activation.to_owned(), hook)).or_default();
        roots.clear();
        if let Some(root) = root {
            roots.insert(root.clone());
            self.evidence
                .lock()
                .expect("input evidence poisoned")
                .insert(
                    (activation.to_owned(), hook, Some(root.clone())),
                    EvidenceRecord::default(),
                );
        }
    }

    fn begin_batch(
        &self,
        activation: &str,
        hook: CachedHook,
        roots: &[ProjectRootId],
    ) {
        *self.current.lock().expect("input evidence poisoned") =
            Some((activation.to_owned(), hook));
        self.assigned_roots
            .lock()
            .expect("input evidence poisoned")
            .insert(
                (activation.to_owned(), hook),
                roots.iter().cloned().collect(),
            );
    }

    fn evidence_for(
        &self,
        activation: &str,
        hook: CachedHook,
        root: Option<&ProjectRootId>,
    ) -> EvidenceRecord {
        self.evidence
            .lock()
            .expect("input evidence poisoned")
            .get(&(activation.to_owned(), hook, root.cloned()))
            .cloned()
            .unwrap_or_default()
    }

    async fn validate_evidence(
        &self,
        activation: &str,
        _hook: CachedHook,
        root: Option<&ProjectRootId>,
        evidence: &EvidenceRecord,
    ) -> Result<EvidenceValidation, InputValidationError> {
        if !self.authorized_evidence(activation, root, evidence) {
            return Err(InputValidationError::Limit(
                "cached evidence is outside the activation's input scopes"
                    .into(),
            ));
        }
        let evidence = to_input_evidence(evidence)?;
        match self.view.validate_evidence(&evidence, &self.cancellation) {
            Ok(omni_input_view::Revalidation::Unchanged) => {
                Ok(EvidenceValidation::Unchanged)
            }
            Ok(omni_input_view::Revalidation::Changed { changes, .. }) => {
                Ok(EvidenceValidation::Changed {
                    changes: changes
                        .into_iter()
                        .map(|change| change.path.as_str().to_owned())
                        .collect(),
                })
            }
            Err(InputError::Cancelled) => Err(InputValidationError::Cancelled),
            // A per-record view bound is a reuse miss, not a stage failure.
            Err(InputError::Budget(_)) => Err(InputValidationError::Limit(
                "input view budget exhausted".into(),
            )),
            Err(error) => Err(input_validation_error(error)),
        }
    }

    async fn track_validated(
        &self,
        activation: &str,
        _hook: CachedHook,
        root: Option<&ProjectRootId>,
        evidence: &EvidenceRecord,
    ) -> Result<(), InputValidationError> {
        if !self.authorized_evidence(activation, root, evidence) {
            return Err(InputValidationError::Limit(
                "cached evidence is outside the activation's input scopes"
                    .into(),
            ));
        }
        let evidence = to_input_evidence(evidence)?;
        self.view
            .track_evidence(&evidence)
            .map_err(input_validation_error)
    }
}

/// Apply files are read through the pass view, so their bytes are evidence
/// and final revalidation sees a later change. The reads are host-owned and
/// are not attributed to the activation or root of the current invocation.
pub struct TrackedApplyRead<'a> {
    inputs: &'a InputViewEvidence,
}

impl<'a> TrackedApplyRead<'a> {
    pub fn new(inputs: &'a InputViewEvidence) -> Self {
        Self { inputs }
    }
}

#[async_trait]
impl system_traits::BaseFsReadAsync for TrackedApplyRead<'_> {
    async fn base_fs_read_async(
        &self,
        path: &std::path::Path,
    ) -> std::io::Result<std::borrow::Cow<'static, [u8]>> {
        let relative = omni_path_utils::WorkspacePath::from_os_path(
            self.inputs.root(),
            path,
        )
        .map_err(|error| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                error.to_string(),
            )
        })?;
        match self.inputs.read_workspace_file_async(&relative).await {
            Ok(Read::Found(bytes)) => {
                Ok(std::borrow::Cow::Owned(bytes.to_vec()))
            }
            Ok(Read::Missing) => {
                Err(std::io::Error::from(std::io::ErrorKind::NotFound))
            }
            Err(error) => Err(std::io::Error::other(error)),
        }
    }
}

/// Resolve a typed input path for a record root to the workspace path the
/// adapter observed.
fn resolve_input_path(
    root: Option<&ProjectRootId>,
    path: &InputPath,
) -> Option<String> {
    match path.root() {
        InputRoot::Workspace => Some(path.suffix().as_str().to_owned()),
        InputRoot::Project => {
            let root = root?;
            if root.path().is_root() {
                Some(path.suffix().as_str().to_owned())
            } else {
                Some(format!("{}/{}", root.path().as_str(), path.suffix()))
            }
        }
    }
}

fn to_input_evidence(
    evidence: &EvidenceRecord,
) -> Result<Evidence, InputValidationError> {
    let mut out = Evidence::default();
    for entry in &evidence.paths {
        let path = omni_path_utils::WorkspacePath::parse(&entry.path)
            .map_err(|error| InputValidationError::Limit(error.to_string()))?;
        let observation = match &entry.observation {
            ObservationRecord::File { len, digest } => Observation::File {
                len: *len,
                digest: Digest::from_bytes(parse_digest(digest)?),
                id: None,
            },
            ObservationRecord::Missing => Observation::Missing,
            ObservationRecord::Present { kind } => {
                Observation::Present(parse_kind(kind)?)
            }
            ObservationRecord::Dir {
                entry_count,
                membership_digest,
            } => Observation::Dir {
                entry_count: *entry_count,
                membership_digest: Digest::from_bytes(parse_digest(
                    membership_digest,
                )?),
                id: None,
            },
        };
        let entry = out.paths.entry(path).or_default();
        if !entry.record(observation, usize::MAX) {
            return Err(InputValidationError::Limit(
                "evidence has too many observations for one path".into(),
            ));
        }
        if entry.conflict {
            return Err(InputValidationError::Limit(
                "cached evidence contains contradictory observations".into(),
            ));
        }
    }
    Ok(out)
}

fn parse_digest(value: &str) -> Result<[u8; 32], InputValidationError> {
    if value.len() != 64 {
        return Err(InputValidationError::Limit(
            "evidence digest is not 32 bytes".into(),
        ));
    }
    let mut out = [0u8; 32];
    for (index, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&value[index * 2..index * 2 + 2], 16)
            .map_err(|error| InputValidationError::Limit(error.to_string()))?;
    }
    Ok(out)
}

fn parse_kind(value: &str) -> Result<EntryKind, InputValidationError> {
    match value {
        "file" => Ok(EntryKind::File),
        "dir" => Ok(EntryKind::Dir),
        "symlink" => Ok(EntryKind::Symlink),
        "other" => Ok(EntryKind::Other),
        other => Err(InputValidationError::Limit(format!(
            "unknown evidence kind `{other}`"
        ))),
    }
}

fn digest_hex(bytes: &[u8]) -> String {
    let mut hasher = omni_input_view::Blake3Digest::new();
    hasher.update(bytes);
    hasher
        .finalize()
        .as_bytes()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn input_error(error: InputError) -> ProjectDiscoveryError {
    match error {
        InputError::Cancelled => ProjectDiscoveryError {
            kind: omni_plugin::ErrorKind::Cancelled,
            ..discovery_error("input discovery was cancelled".into())
        },
        other => discovery_error(other.to_string()),
    }
}

fn input_validation_error(error: InputError) -> InputValidationError {
    match error {
        InputError::Cancelled => InputValidationError::Cancelled,
        // A per-record evidence bound is a reuse miss; a command budget
        // exhaustion is fatal, so the host can report it as a budget stage.
        InputError::Budget(_) => InputValidationError::Limit(error.to_string()),
        InputError::CommandBudget(_) => {
            InputValidationError::Budget(error.to_string())
        }
        other => InputValidationError::Unavailable(other.to_string()),
    }
}

fn discovery_error(message: String) -> ProjectDiscoveryError {
    ProjectDiscoveryError {
        kind: omni_plugin::ErrorKind::InputUnavailable,
        message,
        root: None,
        path: None,
        detail: None,
        format: None,
        version: None,
    }
}

/// Opens a test input view, skipping the test on platforms without verified
/// containment (macOS today). Uses the same capability name as F10's tests so
/// a lane that must prove containment can require it.
#[cfg(test)]
pub(crate) fn test_input_evidence(
    root: &std::path::Path,
) -> Option<InputViewEvidence> {
    match InputViewEvidence::open(root) {
        Ok(inputs) => Some(inputs),
        Err(InputError::ContainmentUnsupported) => {
            let _ = omni_test_capabilities::gate(
                "openat2",
                false,
                "containment is unsupported on this target",
            );
            None
        }
        Err(error) => panic!("input view: {error}"),
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use omni_plugin::{InputPath, ProjectRootId, TrackedInputs};

    use super::*;

    fn root() -> ProjectRootId {
        ProjectRootId::try_from("p".to_owned()).unwrap()
    }

    #[test]
    fn test_input_evidence_skips_unsupported_containment() {
        let tmp = tempfile::tempdir().unwrap();
        let _unsupported = TestContainmentUnsupported::new();
        assert!(test_input_evidence(tmp.path()).is_none());
    }

    #[test]
    fn cancel_read_on_drop_cancels_unless_disarmed() {
        let cancelled = Cancellation::new();
        drop(CancelReadOnDrop(Some(cancelled.clone())));
        assert!(cancelled.is_cancelled());

        let disarmed = Cancellation::new();
        CancelReadOnDrop(Some(disarmed.clone())).disarm();
        assert!(!disarmed.is_cancelled());
    }

    #[tokio::test]
    async fn discovery_reads_honor_the_workspace_fs_read_denies() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("app/secret")).unwrap();
        std::fs::write(tmp.path().join("app/secret/key"), b"k").unwrap();
        std::fs::write(tmp.path().join("app/open.txt"), b"o").unwrap();
        let rules = serde_json::from_str(
            r#"[{"access":"deny","domain":"fs.read","patterns":["@workspace/app/secret/**"]}]"#,
        )
        .unwrap();
        let root = std::fs::canonicalize(tmp.path()).unwrap();
        let inputs = match InputViewEvidence::open_with(
            &root,
            InputLimits::default(),
            None,
            Cancellation::new(),
            rules,
        ) {
            Ok(inputs) => inputs,
            Err(InputError::ContainmentUnsupported) => return,
            Err(error) => panic!("open: {error}"),
        };
        let root = ProjectRootId::try_from("app".to_owned()).unwrap();
        let secret = InputPath::parse("@workspace/app/secret/key").unwrap();
        assert!(
            inputs
                .read(ReadRequest {
                    root: root.clone(),
                    path: secret.clone(),
                })
                .await
                .is_err()
        );
        let (failures, _) = inputs.take_input_failures();
        assert_eq!(failures.first().map(|f| f.code), Some("input_view.denied"));
        assert!(
            inputs
                .exists(ExistsRequest {
                    root: root.clone(),
                    path: secret,
                })
                .await
                .is_err()
        );
        let open = inputs
            .read(ReadRequest {
                root,
                path: InputPath::parse("@workspace/app/open.txt").unwrap(),
            })
            .await;
        assert!(matches!(open, Ok(ReadObservation::Found { .. })));
    }

    #[tokio::test]
    async fn read_evidence_round_trips_and_detects_content_change() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("a.txt"), b"one").unwrap();
        let Some(inputs) = test_input_evidence(tmp.path()) else {
            return;
        };
        let root = root();
        inputs.begin_invocation("a", CachedHook::InferProjects, Some(&root));
        let request = ReadRequest {
            root: root.clone(),
            path: InputPath::parse("@workspace/a.txt").unwrap(),
        };
        let found = inputs.read(request).await.unwrap();
        assert!(matches!(found, ReadObservation::Found { .. }));
        let evidence =
            inputs.evidence_for("a", CachedHook::InferProjects, Some(&root));
        assert!(!evidence.is_empty());
        assert!(matches!(
            inputs
                .validate_evidence(
                    "a",
                    CachedHook::InferProjects,
                    Some(&root),
                    &evidence,
                )
                .await
                .unwrap(),
            EvidenceValidation::Unchanged
        ));

        std::fs::write(tmp.path().join("a.txt"), b"two").unwrap();
        assert!(matches!(
            inputs
                .validate_evidence(
                    "a",
                    CachedHook::InferProjects,
                    Some(&root),
                    &evidence,
                )
                .await
                .unwrap(),
            EvidenceValidation::Changed { .. }
        ));
    }

    fn scope(include: &str) -> BTreeMap<String, Vec<omni_plugin::InputScope>> {
        BTreeMap::from([(
            "a".to_owned(),
            vec![omni_plugin::InputScope {
                include: vec![
                    omni_plugin::PathPattern::parse(include).unwrap(),
                ],
                exclude: Vec::new(),
            }],
        )])
    }

    #[tokio::test]
    async fn declared_scopes_deny_out_of_scope_reads() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("allowed.txt"), b"one").unwrap();
        std::fs::write(tmp.path().join("other.txt"), b"two").unwrap();
        let Some(inputs) = test_input_evidence(tmp.path()) else {
            return;
        };
        inputs.set_scopes(scope("@project/allowed.txt"));
        let root = root();
        inputs.begin_invocation("a", CachedHook::InferProjects, Some(&root));
        assert!(
            inputs
                .read(ReadRequest {
                    root: root.clone(),
                    path: InputPath::parse("@project/allowed.txt").unwrap(),
                })
                .await
                .is_ok()
        );
        assert!(
            inputs
                .read(ReadRequest {
                    root: root.clone(),
                    path: InputPath::parse("@project/other.txt").unwrap(),
                })
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn reads_are_denied_for_a_root_other_than_the_assigned_one() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("a.txt"), b"one").unwrap();
        let Some(inputs) = test_input_evidence(tmp.path()) else {
            return;
        };
        let assigned = root();
        inputs.begin_invocation(
            "a",
            CachedHook::InferProjects,
            Some(&assigned),
        );
        let other = ProjectRootId::try_from("q".to_owned()).unwrap();
        assert!(
            inputs
                .read(ReadRequest {
                    root: other,
                    path: InputPath::parse("@project/a.txt").unwrap(),
                })
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn every_root_in_one_batch_may_read_its_inputs() {
        let tmp = tempfile::tempdir().unwrap();
        for root in ["p", "q"] {
            std::fs::create_dir_all(tmp.path().join(root)).unwrap();
            std::fs::write(tmp.path().join(root).join("f.txt"), b"one")
                .unwrap();
        }
        let Some(inputs) = test_input_evidence(tmp.path()) else {
            return;
        };
        inputs.set_scopes(scope("@project/**"));
        let p = root();
        let q = ProjectRootId::try_from("q".to_owned()).unwrap();
        inputs.begin_batch(
            "a",
            CachedHook::InferProjects,
            &[p.clone(), q.clone()],
        );
        for root in [&p, &q] {
            assert!(
                inputs
                    .read(ReadRequest {
                        root: root.clone(),
                        path: InputPath::parse("@project/f.txt").unwrap(),
                    })
                    .await
                    .is_ok()
            );
        }
    }

    #[tokio::test]
    async fn a_previous_batch_root_is_not_authorized() {
        let tmp = tempfile::tempdir().unwrap();
        for root in ["p", "q"] {
            std::fs::create_dir_all(tmp.path().join(root)).unwrap();
            std::fs::write(tmp.path().join(root).join("f.txt"), b"one")
                .unwrap();
        }
        let Some(inputs) = test_input_evidence(tmp.path()) else {
            return;
        };
        inputs.set_scopes(scope("@project/**"));
        let p = root();
        let q = ProjectRootId::try_from("q".to_owned()).unwrap();
        inputs.begin_batch(
            "a",
            CachedHook::InferProjects,
            &[p.clone(), q.clone()],
        );
        inputs.begin_batch(
            "a",
            CachedHook::InferProjects,
            std::slice::from_ref(&p),
        );
        assert!(
            inputs
                .read(ReadRequest {
                    root: q,
                    path: InputPath::parse("@project/f.txt").unwrap(),
                })
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn project_inputs_at_the_workspace_root_resolve_without_a_dot() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("package.json"), b"{}").unwrap();
        let Some(inputs) = test_input_evidence(tmp.path()) else {
            return;
        };
        let root = ProjectRootId::try_from(".".to_owned()).unwrap();
        inputs.begin_invocation("a", CachedHook::InferProjects, Some(&root));
        let found = inputs
            .read(ReadRequest {
                root,
                path: InputPath::parse("@project/package.json").unwrap(),
            })
            .await
            .unwrap();
        assert!(matches!(found, ReadObservation::Found { .. }));
    }

    #[tokio::test]
    async fn a_batch_read_is_attributed_to_every_assigned_root() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("p")).unwrap();
        std::fs::write(tmp.path().join("p/f.txt"), b"one").unwrap();
        let Some(inputs) = test_input_evidence(tmp.path()) else {
            return;
        };
        inputs.set_scopes(scope("@project/**"));
        let p = root();
        let q = ProjectRootId::try_from("q".to_owned()).unwrap();
        inputs.begin_batch(
            "a",
            CachedHook::InferProjects,
            &[p.clone(), q.clone()],
        );
        inputs
            .read(ReadRequest {
                root: p.clone(),
                path: InputPath::parse("@project/f.txt").unwrap(),
            })
            .await
            .unwrap();
        let evidence =
            inputs.evidence_for("a", CachedHook::InferProjects, Some(&q));
        assert!(
            !evidence.is_empty(),
            "the batch result for q depends on the read attributed to p"
        );
        assert!(matches!(
            inputs
                .validate_evidence(
                    "a",
                    CachedHook::InferProjects,
                    Some(&q),
                    &evidence,
                )
                .await
                .unwrap(),
            EvidenceValidation::Unchanged
        ));
    }

    #[tokio::test]
    async fn cached_evidence_must_bind_input_path_to_observed_path() {
        let tmp = tempfile::tempdir().unwrap();
        let Some(inputs) = test_input_evidence(tmp.path()) else {
            return;
        };
        inputs.set_scopes(scope("@project/allowed.txt"));
        let root = root();
        let mut mismatch = EvidenceRecord::default();
        mismatch.push_input(
            "p/other.txt",
            Some("@project/allowed.txt".into()),
            ObservationRecord::Missing,
        );
        assert!(matches!(
            inputs
                .validate_evidence(
                    "a",
                    CachedHook::InferProjects,
                    Some(&root),
                    &mismatch,
                )
                .await,
            Err(InputValidationError::Limit(_))
        ));
        let mut matching = EvidenceRecord::default();
        matching.push_input(
            "p/allowed.txt",
            Some("@project/allowed.txt".into()),
            ObservationRecord::Missing,
        );
        assert!(matches!(
            inputs
                .validate_evidence(
                    "a",
                    CachedHook::InferProjects,
                    Some(&root),
                    &matching,
                )
                .await
                .unwrap(),
            EvidenceValidation::Unchanged
        ));
    }

    #[tokio::test]
    async fn cached_evidence_outside_the_declared_scope_is_rejected() {
        let tmp = tempfile::tempdir().unwrap();
        let Some(inputs) = test_input_evidence(tmp.path()) else {
            return;
        };
        inputs.set_scopes(scope("@project/allowed.txt"));
        let root = root();
        let mut evidence = EvidenceRecord::default();
        evidence.push("p/secret.txt", ObservationRecord::Missing);
        assert!(matches!(
            inputs
                .validate_evidence(
                    "a",
                    CachedHook::InferProjects,
                    Some(&root),
                    &evidence,
                )
                .await,
            Err(InputValidationError::Limit(_))
        ));
        assert!(matches!(
            inputs
                .track_validated(
                    "a",
                    CachedHook::InferProjects,
                    Some(&root),
                    &evidence,
                )
                .await,
            Err(InputValidationError::Limit(_))
        ));
    }

    #[test]
    fn scoped_reads_fail_closed_without_an_invocation() {
        let tmp = tempfile::tempdir().unwrap();
        let Some(inputs) = test_input_evidence(tmp.path()) else {
            return;
        };
        inputs.set_scopes(scope("@project/allowed.txt"));
        assert!(!inputs.authorized(
            &InputPath::parse("@project/allowed.txt").unwrap(),
            &root()
        ));
        inputs.begin_invocation("a", CachedHook::InferProjects, Some(&root()));
        assert!(inputs.authorized(
            &InputPath::parse("@project/allowed.txt").unwrap(),
            &root()
        ));
    }

    #[test]
    fn tracked_bootstrap_bytes_detect_edits() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("workspace.omni.yaml"), b"one").unwrap();
        let Some(inputs) = test_input_evidence(tmp.path()) else {
            return;
        };
        inputs
            .view()
            .track_loaded_file(
                omni_path_utils::WorkspacePath::parse("workspace.omni.yaml")
                    .unwrap(),
                b"one",
            )
            .unwrap();
        assert!(matches!(
            inputs.view().revalidate(&Cancellation::new()).unwrap(),
            omni_input_view::Revalidation::Unchanged
        ));
        std::fs::write(tmp.path().join("workspace.omni.yaml"), b"two").unwrap();
        assert!(
            inputs
                .view()
                .revalidate(&Cancellation::new())
                .unwrap()
                .is_changed()
        );
        let _ = Path::new("");
    }

    fn open_or_skip(
        root: &Path,
        budget: Option<Arc<InputBudget>>,
        cancellation: Cancellation,
    ) -> Option<InputViewEvidence> {
        match InputViewEvidence::open_with(
            root,
            InputLimits::default(),
            budget,
            cancellation,
            CapabilityRules::default(),
        ) {
            Ok(inputs) => Some(inputs),
            Err(InputError::ContainmentUnsupported) => None,
            Err(error) => panic!("input view: {error}"),
        }
    }

    #[tokio::test]
    async fn an_exhausted_command_budget_is_fatal_not_a_cache_miss() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("a.txt"), b"one").unwrap();
        let budget = Arc::new(InputBudget::new(InputLimits {
            max_operations: 0,
            ..InputLimits::default()
        }));
        let Some(inputs) =
            open_or_skip(tmp.path(), Some(budget), Cancellation::new())
        else {
            return;
        };
        let mut evidence = EvidenceRecord::default();
        evidence.push_input(
            "p/a.txt",
            Some("@project/a.txt".into()),
            ObservationRecord::Missing,
        );
        let root = root();
        assert!(matches!(
            inputs
                .validate_evidence(
                    "a",
                    CachedHook::InferProjects,
                    Some(&root),
                    &evidence,
                )
                .await,
            Err(InputValidationError::Budget(_))
        ));
    }

    #[tokio::test]
    async fn cancellation_during_cache_hit_validation_is_cancelled() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("a.txt"), b"one").unwrap();
        let cancellation = Cancellation::new();
        let Some(inputs) = open_or_skip(tmp.path(), None, cancellation.clone())
        else {
            return;
        };
        let mut evidence = EvidenceRecord::default();
        evidence.push_input(
            "p/a.txt",
            Some("@project/a.txt".into()),
            ObservationRecord::Missing,
        );
        let root = root();
        cancellation.cancel();
        assert!(matches!(
            inputs
                .validate_evidence(
                    "a",
                    CachedHook::InferProjects,
                    Some(&root),
                    &evidence,
                )
                .await,
            Err(InputValidationError::Cancelled)
        ));
    }

    #[tokio::test]
    async fn a_plugin_read_observes_the_shared_cancellation() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("a.txt"), b"one").unwrap();
        let cancellation = Cancellation::new();
        let Some(inputs) = open_or_skip(tmp.path(), None, cancellation.clone())
        else {
            return;
        };
        let root = root();
        inputs.begin_invocation("a", CachedHook::InferProjects, Some(&root));
        cancellation.cancel();
        let error = inputs
            .read(ReadRequest {
                root,
                path: InputPath::parse("@project/a.txt").unwrap(),
            })
            .await
            .unwrap_err();
        assert_eq!(error.kind, omni_plugin::ErrorKind::Cancelled);
    }

    #[tokio::test]
    async fn input_failures_keep_their_code_path_and_attribution() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("p/dir")).unwrap();
        let Some(inputs) = test_input_evidence(tmp.path()) else {
            return;
        };
        let root = root();
        inputs.begin_invocation("a", CachedHook::InferProjects, Some(&root));
        inputs
            .read(ReadRequest {
                root: root.clone(),
                path: InputPath::parse("@project/dir").unwrap(),
            })
            .await
            .unwrap_err();
        let (failures, omitted) = inputs.take_input_failures();
        assert_eq!(omitted, 0);
        assert_eq!(failures.len(), 1);
        assert_eq!(failures[0].code, "input_view.not_regular");
        assert_eq!(failures[0].path.as_deref(), Some("p/dir"));
        assert_eq!(failures[0].activation.as_deref(), Some("a"));
        assert_eq!(failures[0].hook, Some(CachedHook::InferProjects));
        assert_eq!(failures[0].root, Some(root.clone()));

        for _ in 0..(MAX_INPUT_FAILURES + 6) {
            inputs
                .read(ReadRequest {
                    root: root.clone(),
                    path: InputPath::parse("@project/dir").unwrap(),
                })
                .await
                .unwrap_err();
        }
        let (failures, omitted) = inputs.take_input_failures();
        assert_eq!(failures.len(), MAX_INPUT_FAILURES);
        assert_eq!(omitted, 6);
    }

    #[test]
    fn observed_membership_detects_a_created_entry() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("d")).unwrap();
        std::fs::write(tmp.path().join("d/one"), b"1").unwrap();
        let Some(inputs) = test_input_evidence(tmp.path()) else {
            return;
        };
        let dir = omni_path_utils::WorkspacePath::parse("d").unwrap();
        inputs.observe_membership(&dir).unwrap();
        assert!(
            !inputs
                .view()
                .revalidate(&Cancellation::new())
                .unwrap()
                .is_changed()
        );
        std::fs::write(tmp.path().join("d/two"), b"2").unwrap();
        assert!(
            inputs
                .view()
                .revalidate(&Cancellation::new())
                .unwrap()
                .is_changed()
        );
    }

    #[tokio::test]
    async fn apply_closure_reads_are_tracked_and_a_later_edit_is_detected() {
        let tmp = tempfile::tempdir().unwrap();
        let root_dir = tmp.path();
        let write = |rel: &str, contents: &str| {
            let path = root_dir.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, contents).unwrap();
        };
        write(
            "configs/base/common.omni.yaml",
            "tasks:\n  build:\n    description: base\n",
        );
        write(
            "configs/javascript.omni.yaml",
            "extends: ./base/common.omni.yaml\ntasks:\n  build:\n    description: applied\n",
        );
        let Some(inputs) = test_input_evidence(root_dir) else {
            return;
        };
        let inferred = BTreeMap::from([(
            "frontend".to_owned(),
            BTreeSet::from([omni_plugin_host::qualify_task(
                "frontend", "build",
            )
            .unwrap()]),
        )]);
        let selection = omni_plugin_host::ApplySelection {
            activation: "frontend".into(),
            files: vec!["./configs/javascript.omni.yaml".into()],
            declaring_file: root_dir.join("workspace.omni.yaml"),
        };
        let report = omni_plugin_host::apply_files(
            &TrackedApplyRead::new(&inputs),
            root_dir,
            &root_dir.join("packages/web"),
            &inferred,
            std::slice::from_ref(&selection),
        )
        .await
        .unwrap();
        assert_eq!(report.layers.len(), 2);

        let evidence = inputs.view().evidence();
        for file in [
            "configs/javascript.omni.yaml",
            "configs/base/common.omni.yaml",
        ] {
            let path = omni_path_utils::WorkspacePath::parse(file).unwrap();
            assert!(evidence.paths.contains_key(&path), "{file} is tracked");
        }
        assert!(
            !inputs
                .view()
                .revalidate(&Cancellation::new())
                .unwrap()
                .is_changed()
        );

        write(
            "configs/base/common.omni.yaml",
            "tasks:\n  build:\n    description: edited\n",
        );
        assert!(
            inputs
                .view()
                .revalidate(&Cancellation::new())
                .unwrap()
                .is_changed()
        );
    }

    #[tokio::test]
    async fn apply_reads_do_not_add_evidence_to_the_current_invocation() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("apply.omni.yaml"), b"{}").unwrap();
        let Some(inputs) = test_input_evidence(tmp.path()) else {
            return;
        };
        let root = root();
        inputs.begin_invocation("a", CachedHook::InferProjects, Some(&root));
        let path = tmp.path().join("apply.omni.yaml");
        let bytes = system_traits::BaseFsReadAsync::base_fs_read_async(
            &TrackedApplyRead::new(&inputs),
            &path,
        )
        .await
        .unwrap();
        assert_eq!(bytes.as_ref(), b"{}");
        assert!(
            inputs
                .evidence_for("a", CachedHook::InferProjects, Some(&root))
                .is_empty()
        );
        assert!(inputs.view().evidence().paths.contains_key(
            &omni_path_utils::WorkspacePath::parse("apply.omni.yaml").unwrap()
        ));
    }
}
