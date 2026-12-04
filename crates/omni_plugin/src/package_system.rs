//! The runtime package-system vocabulary carried by claims and queries.
//!
//! Core systems are closed and host-interpreted. Extensions are namespaced ids
//! owned by the emitting plugin. The wire value is always one string; the enum
//! exists so callers can branch on core systems without re-parsing.

use std::fmt;

use omni_plugin_configurations::PackageSystemId;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// The closed, host-interpreted package systems.
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    Hash,
    PartialOrd,
    Ord,
    Serialize,
    Deserialize,
    strum::AsRefStr,
    strum::Display,
)]
#[serde(rename_all = "kebab-case")]
#[strum(serialize_all = "kebab-case")]
pub enum PackageSystemCore {
    Npm,
    Cargo,
}

impl PackageSystemCore {
    /// The stable string form, shared with the wire and manifest vocabulary.
    pub fn as_str(&self) -> &str {
        self.as_ref()
    }

    fn from_id(value: &str) -> Option<Self> {
        match value {
            "npm" => Some(Self::Npm),
            "cargo" => Some(Self::Cargo),
            _ => None,
        }
    }
}

/// A namespaced third-party package system.
///
/// The invariant is that the value is a validated manifest extension id; the
/// only public constructor consumes a [`PackageSystemId`] that already passed
/// the manifest grammar.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ExtensionPackageSystem(String);

/// A validated [`PackageSystemId`] that is core, not an extension.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("package system `{0}` is a core system, not a namespaced extension")]
pub struct NotExtensionPackageSystem(pub String);

impl ExtensionPackageSystem {
    /// The canonical extension id.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The owning plugin's canonical name: the full id without a `:system`
    /// suffix, otherwise the part before the single colon.
    pub fn owner(&self) -> &str {
        match self.0.split_once(':') {
            Some((owner, _)) => owner,
            None => &self.0,
        }
    }

    /// Builds the value from a string already validated as an extension id.
    fn from_validated(value: &str) -> Self {
        debug_assert!(value.starts_with('@'));
        Self(value.to_owned())
    }
}

impl fmt::Display for ExtensionPackageSystem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl TryFrom<PackageSystemId> for ExtensionPackageSystem {
    type Error = NotExtensionPackageSystem;

    fn try_from(value: PackageSystemId) -> Result<Self, Self::Error> {
        if value.is_core() {
            return Err(NotExtensionPackageSystem(value.as_str().to_owned()));
        }
        Ok(Self::from_validated(value.as_str()))
    }
}

/// A core or namespaced-extension package system.
///
/// Not `Copy`: an extension owns a string. Ordering is by [`PackageSystem::as_str`]
/// in UTF-8 bytes, matching the contract's sort rule.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum PackageSystem {
    Core(PackageSystemCore),
    Extension(ExtensionPackageSystem),
}

impl PackageSystem {
    /// The canonical string form, identical to the manifest/wire value.
    pub fn as_str(&self) -> &str {
        match self {
            Self::Core(core) => core.as_str(),
            Self::Extension(extension) => extension.as_str(),
        }
    }

    /// The extension owner, or `None` for a core system.
    pub fn owner(&self) -> Option<&str> {
        match self {
            Self::Core(_) => None,
            Self::Extension(extension) => Some(extension.owner()),
        }
    }

    /// Whether this is one of the closed core systems.
    pub fn is_core(&self) -> bool {
        matches!(self, Self::Core(_))
    }
}

impl fmt::Display for PackageSystem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl PartialOrd for PackageSystem {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for PackageSystem {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.as_str().cmp(other.as_str())
    }
}

impl From<PackageSystemId> for PackageSystem {
    fn from(value: PackageSystemId) -> Self {
        match PackageSystemCore::from_id(value.as_str()) {
            Some(core) => Self::Core(core),
            None => Self::Extension(ExtensionPackageSystem::from_validated(
                value.as_str(),
            )),
        }
    }
}

impl From<&PackageSystem> for PackageSystemId {
    fn from(value: &PackageSystem) -> Self {
        PackageSystemId::try_from(value.as_str().to_owned())
            .expect("PackageSystem always holds a validated package system id")
    }
}

impl Serialize for PackageSystem {
    fn serialize<S: Serializer>(
        &self,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        PackageSystemId::from(self).serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for PackageSystem {
    fn deserialize<D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Self, D::Error> {
        Ok(PackageSystem::from(PackageSystemId::deserialize(
            deserializer,
        )?))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeSet, HashSet};

    use super::*;

    fn system(value: &str) -> PackageSystem {
        PackageSystem::from(PackageSystemId::try_from(value).unwrap())
    }

    #[test]
    fn core_and_extensions_round_trip_as_one_string() {
        for value in ["npm", "cargo", "@acme/python", "@acme/tooling:python"] {
            let system = system(value);
            let json = serde_json::to_string(&system).unwrap();
            assert_eq!(json, format!("\"{value}\""));
            let back: PackageSystem = serde_json::from_str(&json).unwrap();
            assert_eq!(back, system);
            assert_eq!(back.as_str(), value);
        }
        assert_eq!(
            serde_json::to_string(&PackageSystem::Core(
                PackageSystemCore::Cargo
            ))
            .unwrap(),
            "\"cargo\""
        );
    }

    #[test]
    fn unknown_or_malformed_ids_are_deserialization_errors() {
        for value in [
            "python",
            "@acme/tooling::python",
            "@acme/tooling:python:extra",
            "@/python",
        ] {
            assert!(
                serde_json::from_str::<PackageSystem>(&format!("\"{value}\""))
                    .is_err(),
                "must reject {value:?}"
            );
        }
    }

    #[test]
    fn cores_are_closed_and_extensions_report_their_owner() {
        assert!(matches!(
            system("npm"),
            PackageSystem::Core(PackageSystemCore::Npm)
        ));
        assert!(matches!(
            system("cargo"),
            PackageSystem::Core(PackageSystemCore::Cargo)
        ));
        assert_eq!(system("npm").owner(), None);
        assert_eq!(system("cargo").owner(), None);
        assert_eq!(system("@acme/python").owner(), Some("@acme/python"));
        assert_eq!(
            system("@acme/tooling:python").owner(),
            Some("@acme/tooling")
        );
        assert!(system("npm").is_core());
        assert!(!system("@acme/python").is_core());

        let extension = ExtensionPackageSystem::try_from(
            PackageSystemId::try_from("@acme/tooling:python").unwrap(),
        )
        .unwrap();
        assert_eq!(extension.owner(), "@acme/tooling");
        assert!(
            ExtensionPackageSystem::try_from(
                PackageSystemId::try_from("cargo").unwrap()
            )
            .is_err()
        );
    }

    #[test]
    fn ordering_is_by_utf8_bytes() {
        let values = ["npm", "@acme/tooling:python", "cargo", "@acme/python"];
        let ordered: Vec<String> = values
            .into_iter()
            .map(system)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .map(|system| system.as_str().to_owned())
            .collect();
        assert_eq!(
            ordered,
            vec!["@acme/python", "@acme/tooling:python", "cargo", "npm"]
        );
    }

    #[test]
    fn equality_and_hash_work_in_sets_and_maps() {
        let mut set = HashSet::new();
        set.insert(system("npm"));
        set.insert(system("npm"));
        set.insert(system("@acme/python"));
        assert_eq!(set.len(), 2);
        assert!(set.contains(&system("npm")));

        let mut map = std::collections::BTreeMap::new();
        map.insert(system("cargo"), "c");
        map.insert(system("@acme/python"), "e");
        assert_eq!(
            map.keys().map(PackageSystem::as_str).collect::<Vec<_>>(),
            vec!["@acme/python", "cargo"]
        );
    }
}
