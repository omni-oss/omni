//! Structured task origin (RFC 0024 P08.3).
//!
//! A task key stays `(project, task)`. Origin is a cache-key input: the
//! originating activation for plugin-inferred tasks, and `Explicit` for
//! explicit tasks.

#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
#[cfg_attr(
    feature = "serde",
    derive(serde::Serialize, serde::Deserialize),
    serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)
)]
pub enum TaskOrigin {
    #[default]
    Explicit,
    Plugin {
        activation: String,
    },
}

/// Borrowed origin used inside `Copy` collector info structs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TaskOriginRef<'a> {
    Explicit,
    Plugin(&'a str),
}

impl TaskOrigin {
    pub fn as_ref(&self) -> TaskOriginRef<'_> {
        match self {
            Self::Explicit => TaskOriginRef::Explicit,
            Self::Plugin { activation } => TaskOriginRef::Plugin(activation),
        }
    }
}

impl<'a> TaskOriginRef<'a> {
    pub fn activation(self) -> Option<&'a str> {
        match self {
            Self::Explicit => None,
            Self::Plugin(activation) => Some(activation),
        }
    }
}
