//! Structured task origin (RFC 0024 P08.3).
//!
//! A task key stays `(project, task)`. Origin is a cache-key input: the
//! originating activation for plugin-inferred tasks, and `Handwritten` for
//! explicit tasks.

#[derive(
    Debug,
    Clone,
    Default,
    PartialEq,
    Eq,
    Hash,
    serde::Serialize,
    serde::Deserialize,
)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub enum TaskOrigin {
    #[default]
    Handwritten,
    Plugin {
        activation: String,
    },
}

/// Borrowed origin used inside `Copy` collector info structs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TaskOriginRef<'a> {
    Handwritten,
    Plugin(&'a str),
}

impl TaskOrigin {
    pub fn as_ref(&self) -> TaskOriginRef<'_> {
        match self {
            Self::Handwritten => TaskOriginRef::Handwritten,
            Self::Plugin { activation } => TaskOriginRef::Plugin(activation),
        }
    }
}

impl<'a> TaskOriginRef<'a> {
    pub fn activation(self) -> Option<&'a str> {
        match self {
            Self::Handwritten => None,
            Self::Plugin(activation) => Some(activation),
        }
    }
}
