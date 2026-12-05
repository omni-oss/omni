//! P08.2: an `InferenceInputs`/`TrackedInputs` adapter over F10's `InputView`.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use omni_input_view::{
    AuthDecision, AuthError, Cancellation, Digest, DigestSink, EntryKind,
    Evidence, Exists, InputAuthorizer, InputError, InputLimits, InputView,
    InputViewOptions, Observation, Read, SymlinkPolicy,
};
use omni_plugin::{
    ExistsRequest, InputPath, InputRoot, ProjectDiscoveryError, ProjectRootId,
    ReadObservation, ReadRequest, TrackedInputs,
};
use omni_plugin_host::{
    CachedHook, EvidenceRecord, EvidenceValidation, InferenceInputs,
    InputValidationError, ObservationRecord,
};

/// The default discovery authorizer. Input scopes are enforced by the
/// composition root; this adapter only proves the F10 containment/read path.
#[derive(Debug, Default)]
pub struct AllowAllInputs;

impl InputAuthorizer for AllowAllInputs {
    fn authorize_read(
        &self,
        _path: &omni_path_utils::WorkspacePath,
    ) -> Result<AuthDecision, AuthError> {
        Ok(AuthDecision::Allow)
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

pub struct InputViewEvidence {
    root: std::path::PathBuf,
    view: Arc<InputView>,
    evidence: Mutex<BTreeMap<EvidenceKey, EvidenceRecord>>,
    current: Mutex<Option<(String, CachedHook)>>,
    /// Roots assigned to an activation/hook during this pass. A batch
    /// invokes one hook for several roots, so this is a set, not the last root.
    assigned_roots:
        Mutex<BTreeMap<(String, CachedHook), BTreeSet<ProjectRootId>>>,
    scopes: Mutex<BTreeMap<String, Vec<omni_plugin::InputScope>>>,
}

impl InputViewEvidence {
    #[allow(clippy::result_large_err)]
    pub fn open(root: &std::path::Path) -> Result<Self, InputError> {
        #[cfg(test)]
        if TEST_CONTAINMENT_UNSUPPORTED.with(|cell| cell.get()) {
            return Err(InputError::ContainmentUnsupported);
        }
        let view = InputView::open(
            root,
            InputViewOptions {
                authorizer: Arc::new(AllowAllInputs),
                limits: InputLimits::default(),
                symlinks: SymlinkPolicy::Reject,
            },
        )?;
        Ok(Self {
            root: root.to_path_buf(),
            view: Arc::new(view),
            evidence: Mutex::new(BTreeMap::new()),
            current: Mutex::new(None),
            assigned_roots: Mutex::new(BTreeMap::new()),
            scopes: Mutex::new(BTreeMap::new()),
        })
    }

    pub fn view(&self) -> &InputView {
        &self.view
    }

    pub fn root(&self) -> &std::path::Path {
        &self.root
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
            return Err(discovery_error(format!(
                "read of `{}` is outside the activation's input scopes",
                request.path.as_str()
            )));
        }
        let path = self.root_path(&request.root, &request.path)?;
        let cancellation = Cancellation::new();
        match self.view.read(&path, &cancellation) {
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
            Err(error) => Err(input_error(error)),
        }
    }

    async fn exists(
        &self,
        request: ExistsRequest,
    ) -> Result<bool, ProjectDiscoveryError> {
        if !self.authorized(&request.path, &request.root) {
            return Err(discovery_error(format!(
                "read of `{}` is outside the activation's input scopes",
                request.path.as_str()
            )));
        }
        let path = self.root_path(&request.root, &request.path)?;
        let cancellation = Cancellation::new();
        match self.view.exists(&path, &cancellation) {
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
            Err(error) => Err(input_error(error)),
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
        match self.view.validate_evidence(&evidence, &Cancellation::new()) {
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
    discovery_error(error.to_string())
}

fn input_validation_error(error: InputError) -> InputValidationError {
    match error {
        InputError::Cancelled => InputValidationError::Cancelled,
        // A per-record evidence bound is a reuse miss; a command budget
        // exhaustion is signalled separately by the host ledger.
        InputError::Budget(_) => InputValidationError::Limit(error.to_string()),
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
}
