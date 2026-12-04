//! Protocol path identities.
//!
//! `WorkspacePath` reuses the shared workspace-path grammar and adds the
//! forbidden drive/scheme prefix rule plus the trailing-separator
//! classification. The other types have their own grammar where needed.

use std::fmt;
use std::path::Path;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::limits::{LimitProblem, Limits};

#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    thiserror::Error,
    strum::EnumDiscriminants,
)]
#[strum_discriminants(name(PathErrorKind), vis(pub))]
enum PathErrorInner {
    #[error("path is empty")]
    Empty,
    #[error("path is too long")]
    TooLong,
    #[error("path contains a NUL byte")]
    Nul,
    #[error("path contains a backslash")]
    Backslash,
    #[error("path starts with a drive prefix")]
    DrivePrefix,
    #[error("path starts with a scheme prefix")]
    SchemePrefix,
    #[error("path must be workspace-relative")]
    LeadingSeparator,
    #[error("path has a trailing separator")]
    TrailingSeparator,
    #[error("path contains an empty segment")]
    EmptySegment,
    #[error("path contains a dot segment")]
    DotSegment,
    #[error("path contains a parent segment")]
    ParentSegment,
    #[error("path escapes its root")]
    EscapesRoot,
    #[error("path is not UTF-8")]
    NotUtf8,
    #[error("path pattern is invalid")]
    InvalidPattern,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{inner}")]
pub struct PathError {
    pub kind: PathErrorKind,
    #[source]
    inner: PathErrorInner,
}

impl PathError {
    fn new(kind: PathErrorKind) -> Self {
        let inner = match kind {
            PathErrorKind::Empty => PathErrorInner::Empty,
            PathErrorKind::TooLong => PathErrorInner::TooLong,
            PathErrorKind::Nul => PathErrorInner::Nul,
            PathErrorKind::Backslash => PathErrorInner::Backslash,
            PathErrorKind::DrivePrefix => PathErrorInner::DrivePrefix,
            PathErrorKind::SchemePrefix => PathErrorInner::SchemePrefix,
            PathErrorKind::LeadingSeparator => PathErrorInner::LeadingSeparator,
            PathErrorKind::TrailingSeparator => {
                PathErrorInner::TrailingSeparator
            }
            PathErrorKind::EmptySegment => PathErrorInner::EmptySegment,
            PathErrorKind::DotSegment => PathErrorInner::DotSegment,
            PathErrorKind::ParentSegment => PathErrorInner::ParentSegment,
            PathErrorKind::EscapesRoot => PathErrorInner::EscapesRoot,
            PathErrorKind::NotUtf8 => PathErrorInner::NotUtf8,
            PathErrorKind::InvalidPattern => PathErrorInner::InvalidPattern,
        };
        Self { kind, inner }
    }
}

fn drive_prefix(value: &str) -> bool {
    let b = value.as_bytes();
    b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':'
}

fn scheme_prefix(value: &str) -> bool {
    if drive_prefix(value) {
        return false;
    }
    let Some(colon) = value.find(':') else {
        return false;
    };
    if value[..colon].contains('/') || colon == 0 {
        return false;
    }
    let mut chars = value[..colon].chars();
    let Some(first) = chars.next() else {
        return false;
    };
    first.is_ascii_alphabetic()
        && chars
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
}

fn check_forbidden_prefix(value: &str) -> Result<(), PathError> {
    if drive_prefix(value) {
        return Err(PathError::new(PathErrorKind::DrivePrefix));
    }
    if scheme_prefix(value) {
        return Err(PathError::new(PathErrorKind::SchemePrefix));
    }
    Ok(())
}

fn map_utils_workspace_path(
    err: omni_path_utils::WorkspacePathError,
) -> PathError {
    use omni_path_utils::WorkspacePathError as E;
    let kind = match err {
        E::Empty => PathErrorKind::Empty,
        E::TooLong { .. } => PathErrorKind::TooLong,
        E::Nul => PathErrorKind::Nul,
        E::Backslash(_) => PathErrorKind::Backslash,
        E::DrivePrefix(_) => PathErrorKind::DrivePrefix,
        E::Absolute(_) => PathErrorKind::LeadingSeparator,
        E::EmptySegment(_) => PathErrorKind::EmptySegment,
        E::DotSegment(_) => PathErrorKind::DotSegment,
        E::DotDotSegment(_) => PathErrorKind::ParentSegment,
        E::OutsideRoot { .. } => PathErrorKind::EscapesRoot,
        E::NotUtf8 => PathErrorKind::NotUtf8,
    };
    PathError::new(kind)
}

/// A normalized, `/`-separated, workspace-relative path.
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct WorkspacePath(omni_path_utils::WorkspacePath);

impl WorkspacePath {
    pub fn parse(value: &str) -> Result<Self, PathError> {
        Self::parse_with_max_len(
            value,
            omni_path_utils::DEFAULT_MAX_WORKSPACE_PATH_LEN,
        )
    }

    pub fn parse_with_max_len(
        value: &str,
        max_len: usize,
    ) -> Result<Self, PathError> {
        if value.is_empty() {
            return Err(PathError::new(PathErrorKind::Empty));
        }
        if value.ends_with('/') {
            return Err(PathError::new(PathErrorKind::TrailingSeparator));
        }
        check_forbidden_prefix(value)?;
        omni_path_utils::WorkspacePath::parse_with_max_len(value, max_len)
            .map(Self)
            .map_err(map_utils_workspace_path)
    }

    /// Parses the path grammar without applying a host byte budget.
    ///
    /// Wire decoding cannot know the host's configured `max_path_bytes`, and the
    /// shared grammar's 4096-byte default is not the plugin contract's limit.
    /// Decoded values are bounded afterwards by [`Self::validate`] and the
    /// envelope validators, so a value admitted by a larger host limit can
    /// round-trip through serde.
    fn parse_wire(value: &str) -> Result<Self, PathError> {
        Self::parse_with_max_len(value, usize::MAX)
    }

    pub fn from_os_path(root: &Path, path: &Path) -> Result<Self, PathError> {
        let p = omni_path_utils::WorkspacePath::from_os_path(root, path)
            .map_err(map_utils_workspace_path)?;
        Self::from_utils_workspace_path(p)
    }

    pub fn from_windows_path(
        root: &str,
        path: &str,
    ) -> Result<Self, PathError> {
        let p = omni_path_utils::WorkspacePath::from_windows_path(root, path)
            .map_err(map_utils_workspace_path)?;
        Self::from_utils_workspace_path(p)
    }

    pub fn from_unix_path(root: &str, path: &str) -> Result<Self, PathError> {
        let p = omni_path_utils::WorkspacePath::from_unix_path(root, path)
            .map_err(map_utils_workspace_path)?;
        Self::from_utils_workspace_path(p)
    }

    fn from_utils_workspace_path(
        p: omni_path_utils::WorkspacePath,
    ) -> Result<Self, PathError> {
        check_forbidden_prefix(p.as_str())?;
        Ok(Self(p))
    }

    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }

    pub fn is_root(&self) -> bool {
        self.0.is_root()
    }

    pub fn as_utils_workspace_path(&self) -> &omni_path_utils::WorkspacePath {
        &self.0
    }

    pub fn into_utils_workspace_path(self) -> omni_path_utils::WorkspacePath {
        self.0
    }

    pub fn validate(&self, limits: &Limits) -> Result<(), LimitProblem> {
        let max = limits
            .require(crate::limits::LimitId::MaxPathBytes)
            .map_err(|_| LimitProblem::Missing {
                limit: crate::limits::LimitId::MaxPathBytes,
            })?;
        let len = self.as_str().len() as u64;
        if len > max {
            Err(LimitProblem::Exceeded(crate::limits::LimitViolation {
                limit: crate::limits::LimitId::MaxPathBytes,
                configured: max,
                observed: len,
            }))
        } else {
            Ok(())
        }
    }
}

impl TryFrom<String> for WorkspacePath {
    type Error = PathError;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::parse_wire(&value)
    }
}

impl From<WorkspacePath> for String {
    fn from(value: WorkspacePath) -> Self {
        value.as_str().to_owned()
    }
}

impl TryFrom<omni_path_utils::WorkspacePath> for WorkspacePath {
    type Error = PathError;
    fn try_from(
        value: omni_path_utils::WorkspacePath,
    ) -> Result<Self, Self::Error> {
        Self::from_utils_workspace_path(value)
    }
}

impl fmt::Display for WorkspacePath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl fmt::Debug for WorkspacePath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "WorkspacePath({:?})", self.as_str())
    }
}

/// The shared path type has no serde implementation, so this cannot be a
/// transparent derive; serialize the normalized string directly.
impl Serialize for WorkspacePath {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for WorkspacePath {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Self::parse_wire(&s).map_err(serde::de::Error::custom)
    }
}

/// Identity of a project root.
///
/// Wraps [`omni_path_utils::ProjectRootId`] so the plugin wire grammar and
/// serde rules apply without adding foreign impls to the shared type. Use the
/// `*_utils_project_root_id` conversions to cross the boundary.
#[derive(
    Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Serialize, Deserialize,
)]
#[serde(try_from = "String", into = "String")]
pub struct ProjectRootId(WorkspacePath);

impl ProjectRootId {
    pub fn new(path: WorkspacePath) -> Self {
        Self(path)
    }
    pub fn path(&self) -> &WorkspacePath {
        &self.0
    }
    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }
    pub fn to_utils_project_root_id(&self) -> omni_path_utils::ProjectRootId {
        omni_path_utils::ProjectRootId::new(
            self.0.clone().into_utils_workspace_path(),
        )
    }
    pub fn into_utils_project_root_id(self) -> omni_path_utils::ProjectRootId {
        omni_path_utils::ProjectRootId::new(self.0.into_utils_workspace_path())
    }
}

impl TryFrom<String> for ProjectRootId {
    type Error = PathError;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        WorkspacePath::parse_wire(&value).map(Self)
    }
}

impl From<ProjectRootId> for String {
    fn from(value: ProjectRootId) -> Self {
        value.0.as_str().to_owned()
    }
}

impl TryFrom<omni_path_utils::ProjectRootId> for ProjectRootId {
    type Error = PathError;
    fn try_from(
        value: omni_path_utils::ProjectRootId,
    ) -> Result<Self, Self::Error> {
        WorkspacePath::try_from(value.into_path()).map(Self)
    }
}

impl From<ProjectRootId> for omni_path_utils::ProjectRootId {
    fn from(value: ProjectRootId) -> Self {
        value.into_utils_project_root_id()
    }
}

impl fmt::Display for ProjectRootId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Declaration-relative metadata: `..` is retained, `.`/empty segments removed.
#[derive(
    Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Serialize, Deserialize,
)]
#[serde(try_from = "String", into = "String")]
pub struct DeclaredRelativePath(String);

impl DeclaredRelativePath {
    pub fn parse(value: &str) -> Result<Self, PathError> {
        if value.is_empty() {
            return Err(PathError::new(PathErrorKind::Empty));
        }
        if value.contains('\0') {
            return Err(PathError::new(PathErrorKind::Nul));
        }
        if value.contains('\\') {
            return Err(PathError::new(PathErrorKind::Backslash));
        }
        if value.starts_with('/') {
            return Err(PathError::new(PathErrorKind::LeadingSeparator));
        }
        check_forbidden_prefix(value)?;
        let kept: Vec<&str> = value
            .split('/')
            .filter(|s| !s.is_empty() && *s != ".")
            .collect();
        let normalized = if kept.is_empty() {
            ".".to_owned()
        } else {
            kept.join("/")
        };
        check_forbidden_prefix(&normalized)?;
        Ok(Self(normalized))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for DeclaredRelativePath {
    type Error = PathError;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::parse(&value)
    }
}

impl From<DeclaredRelativePath> for String {
    fn from(value: DeclaredRelativePath) -> Self {
        value.0
    }
}

impl fmt::Display for DeclaredRelativePath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A rooted `@project/...` or `@workspace/...` input address.
#[derive(
    Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Serialize, Deserialize,
)]
#[serde(try_from = "String", into = "String")]
pub struct InputPath {
    root: InputRoot,
    suffix: WorkspacePath,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub enum InputRoot {
    Project,
    Workspace,
}

impl InputPath {
    pub fn parse(value: &str) -> Result<Self, PathError> {
        let (root, rest) = if let Some(rest) = value.strip_prefix("@project/") {
            (InputRoot::Project, rest)
        } else if let Some(rest) = value.strip_prefix("@workspace/") {
            (InputRoot::Workspace, rest)
        } else {
            return Err(PathError::new(PathErrorKind::LeadingSeparator));
        };
        let suffix = WorkspacePath::parse(rest)?;
        if suffix.is_root() {
            return Err(PathError::new(PathErrorKind::Empty));
        }
        Ok(Self { root, suffix })
    }

    fn parse_wire(value: &str) -> Result<Self, PathError> {
        let (root, rest) = if let Some(rest) = value.strip_prefix("@project/") {
            (InputRoot::Project, rest)
        } else if let Some(rest) = value.strip_prefix("@workspace/") {
            (InputRoot::Workspace, rest)
        } else {
            return Err(PathError::new(PathErrorKind::LeadingSeparator));
        };
        let suffix = WorkspacePath::parse_wire(rest)?;
        if suffix.is_root() {
            return Err(PathError::new(PathErrorKind::Empty));
        }
        Ok(Self { root, suffix })
    }

    pub fn as_str(&self) -> String {
        let prefix = match self.root {
            InputRoot::Project => "@project/",
            InputRoot::Workspace => "@workspace/",
        };
        format!("{prefix}{}", self.suffix.as_str())
    }

    pub fn root(&self) -> InputRoot {
        self.root
    }

    pub fn suffix(&self) -> &WorkspacePath {
        &self.suffix
    }

    pub fn validate(&self, limits: &Limits) -> Result<(), LimitProblem> {
        self.suffix.validate(limits)
    }
}

impl TryFrom<String> for InputPath {
    type Error = PathError;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::parse_wire(&value)
    }
}

impl From<InputPath> for String {
    fn from(value: InputPath) -> Self {
        value.as_str()
    }
}

impl fmt::Display for InputPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.as_str())
    }
}

/// A rooted include/exclude glob expression.
#[derive(
    Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Serialize, Deserialize,
)]
#[serde(try_from = "String", into = "String")]
pub struct PathPattern(String);

impl PathPattern {
    pub fn parse(value: &str) -> Result<Self, PathError> {
        let rest = value
            .strip_prefix("@project/")
            .or_else(|| value.strip_prefix("@workspace/"))
            .ok_or_else(|| PathError::new(PathErrorKind::LeadingSeparator))?;
        if rest.is_empty() {
            return Err(PathError::new(PathErrorKind::Empty));
        }
        if rest.contains('\0') {
            return Err(PathError::new(PathErrorKind::Nul));
        }
        if rest
            .split('/')
            .any(|segment| segment == "." || segment == "..")
        {
            return Err(PathError::new(PathErrorKind::ParentSegment));
        }
        globset::Glob::new(value)
            .map_err(|_| PathError::new(PathErrorKind::InvalidPattern))?;
        Ok(Self(value.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn contains(&self, input: &InputPath) -> bool {
        globset::Glob::new(&self.0)
            .map(|g| g.compile_matcher().is_match(input.as_str()))
            .unwrap_or(false)
    }
}

impl TryFrom<String> for PathPattern {
    type Error = PathError;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::parse(&value)
    }
}

impl From<PathPattern> for String {
    fn from(value: PathPattern) -> Self {
        value.0
    }
}

impl fmt::Display for PathPattern {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A raw ecosystem task name.
#[derive(
    Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Serialize, Deserialize,
)]
#[serde(try_from = "String", into = "String")]
pub struct LocalTaskName(String);

impl LocalTaskName {
    pub fn parse(value: &str) -> Result<Self, PathError> {
        if value.is_empty() {
            return Err(PathError::new(PathErrorKind::Empty));
        }
        if value.contains('\0') {
            return Err(PathError::new(PathErrorKind::Nul));
        }
        Ok(Self(value.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn validate(&self, limits: &Limits) -> Result<(), LimitProblem> {
        let max = limits
            .require(crate::limits::LimitId::MaxTaskNameBytes)
            .map_err(|_| LimitProblem::Missing {
                limit: crate::limits::LimitId::MaxTaskNameBytes,
            })?;
        let len = self.0.len() as u64;
        if len > max {
            Err(LimitProblem::Exceeded(crate::limits::LimitViolation {
                limit: crate::limits::LimitId::MaxTaskNameBytes,
                configured: max,
                observed: len,
            }))
        } else {
            Ok(())
        }
    }
}

impl TryFrom<String> for LocalTaskName {
    type Error = PathError;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::parse(&value)
    }
}

impl From<LocalTaskName> for String {
    fn from(value: LocalTaskName) -> Self {
        value.0
    }
}

impl fmt::Display for LocalTaskName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A host-effective task key in the observe view.
///
/// Unlike [`LocalTaskName`], this may already be qualified (for example
/// `frontend::build`). It is host-authored, so the contract only fixes its
/// string identity and does not interpret the qualifier.
#[derive(
    Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Serialize, Deserialize,
)]
#[serde(try_from = "String", into = "String")]
pub struct FinalTaskKey(LocalTaskName);

impl FinalTaskKey {
    pub fn parse(value: &str) -> Result<Self, PathError> {
        LocalTaskName::parse(value).map(Self)
    }

    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }
}

impl TryFrom<String> for FinalTaskKey {
    type Error = PathError;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::parse(&value)
    }
}

impl From<FinalTaskKey> for String {
    fn from(value: FinalTaskKey) -> Self {
        value.0.into()
    }
}

impl fmt::Display for FinalTaskKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_path_grammar() {
        assert_eq!(WorkspacePath::parse("p/q").unwrap().as_str(), "p/q");
        assert_eq!(WorkspacePath::parse(".").unwrap().as_str(), ".");
        assert_eq!(
            WorkspacePath::parse("p\\q").unwrap_err().kind,
            PathErrorKind::Backslash
        );
        assert_eq!(
            WorkspacePath::parse("p/../q").unwrap_err().kind,
            PathErrorKind::ParentSegment
        );
        assert_eq!(
            WorkspacePath::parse("./p").unwrap_err().kind,
            PathErrorKind::DotSegment
        );
        assert_eq!(
            WorkspacePath::parse("/p").unwrap_err().kind,
            PathErrorKind::LeadingSeparator
        );
        assert_eq!(
            WorkspacePath::parse("p//q").unwrap_err().kind,
            PathErrorKind::EmptySegment
        );
        assert_eq!(
            WorkspacePath::parse("p/").unwrap_err().kind,
            PathErrorKind::TrailingSeparator
        );
        assert_eq!(
            WorkspacePath::parse("").unwrap_err().kind,
            PathErrorKind::Empty
        );
        assert_eq!(
            WorkspacePath::parse("p/\0q").unwrap_err().kind,
            PathErrorKind::Nul
        );
        assert_eq!(
            WorkspacePath::parse("C:shared").unwrap_err().kind,
            PathErrorKind::DrivePrefix
        );
        assert_eq!(
            WorkspacePath::parse("file:manifest").unwrap_err().kind,
            PathErrorKind::SchemePrefix
        );
        assert_eq!(
            WorkspacePath::parse("packages/a:b").unwrap().as_str(),
            "packages/a:b"
        );
    }

    #[test]
    fn long_path_round_trips_through_serde() {
        let long = "a".repeat(4097);
        let path = WorkspacePath::parse_with_max_len(&long, 8192).unwrap();
        let json = serde_json::to_string(&path).unwrap();
        let back: WorkspacePath = serde_json::from_str(&json).unwrap();
        assert_eq!(back, path);

        let root = ProjectRootId::new(path);
        let json = serde_json::to_string(&root).unwrap();
        let back: ProjectRootId = serde_json::from_str(&json).unwrap();
        assert_eq!(back, root);
    }

    #[test]
    fn os_constructors() {
        assert_eq!(
            WorkspacePath::from_windows_path("C:\\repo", "C:\\repo\\p\\q")
                .unwrap()
                .as_str(),
            "p/q"
        );
        assert_eq!(
            WorkspacePath::from_unix_path("/repo", "/repo/p/q")
                .unwrap()
                .as_str(),
            "p/q"
        );
        assert_eq!(
            WorkspacePath::from_windows_path("C:\\repo", "D:\\other\\p")
                .unwrap_err()
                .kind,
            PathErrorKind::EscapesRoot
        );
    }

    #[test]
    fn declared_relative() {
        assert_eq!(
            DeclaredRelativePath::parse("../shared").unwrap().as_str(),
            "../shared"
        );
        assert_eq!(DeclaredRelativePath::parse(".").unwrap().as_str(), ".");
        assert_eq!(
            DeclaredRelativePath::parse("./a//b").unwrap().as_str(),
            "a/b"
        );
        assert_eq!(
            DeclaredRelativePath::parse("a/../b").unwrap().as_str(),
            "a/../b"
        );
        assert_eq!(
            DeclaredRelativePath::parse("./C:/shared").unwrap_err().kind,
            PathErrorKind::DrivePrefix
        );
    }

    #[test]
    fn input_paths() {
        assert_eq!(
            InputPath::parse("@project/pkg.json").unwrap().as_str(),
            "@project/pkg.json"
        );
        assert!(InputPath::parse("@project").is_err());
        assert!(InputPath::parse("@project/.").is_err());
    }
}
