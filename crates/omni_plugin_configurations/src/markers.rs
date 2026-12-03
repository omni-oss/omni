//! Static marker declarations used by the shared discovery walk.
//!
//! These are host-facing data, not workspace configuration: a builtin or an
//! external manifest supplies them, and the host resolves them to the walk.
//! They are deliberately not serialized or included in any configuration
//! schema.

/// How a marker hit is used at discovery time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum MarkerKind {
    /// A marker whose hit requests a candidate project root.
    Project,
    /// A marker that is evidence about a root but never creates one. Lockfiles
    /// and workspace declarations use this kind.
    Evidence,
}

/// One marker declared by an enabled activation.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct MarkerDeclaration {
    /// Effective activation id that declared the marker.
    pub activation: String,
    /// Literal file name, compared exactly.
    pub marker: String,
    pub kind: MarkerKind,
}

impl MarkerDeclaration {
    pub fn new(
        activation: impl Into<String>,
        marker: impl Into<String>,
        kind: MarkerKind,
    ) -> Self {
        Self {
            activation: activation.into(),
            marker: marker.into(),
            kind,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marker_declarations_are_stable_data() {
        let declaration =
            MarkerDeclaration::new("js", "package.json", MarkerKind::Project);
        assert_eq!(declaration.activation, "js");
        assert_eq!(declaration.marker, "package.json");
        assert_eq!(declaration.kind, MarkerKind::Project);
        assert_ne!(MarkerKind::Project, MarkerKind::Evidence);
    }
}
