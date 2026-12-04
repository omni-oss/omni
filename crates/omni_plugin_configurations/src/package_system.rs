//! Validated package-system identifiers declared by a plugin manifest.
//!
//! The wire value is one string. Core systems stay closed and host-interpreted;
//! third-party systems are namespaced extensions owned by the declaring plugin.
//! This type only enforces the manifest grammar; `omni_plugin` converts it to
//! the runtime contract enum.

use std::{fmt, str::FromStr};

use schemars::{JsonSchema, Schema, generate::SchemaGenerator};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// A bare core package system, the only values the host interprets itself.
const CORE_PACKAGE_SYSTEMS: [&str; 2] = ["npm", "cargo"];

/// The single failure mode of [`PackageSystemId`] parsing.
///
/// This is a source-free manifest declaration error, so it stays a plain
/// `thiserror` struct; the location is supplied by the caller.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("invalid package system id `{value}`: {reason}")]
pub struct PackageSystemIdError {
    pub value: String,
    pub reason: &'static str,
}

impl PackageSystemIdError {
    fn new(value: &str, reason: &'static str) -> Self {
        Self {
            value: value.to_owned(),
            reason,
        }
    }
}

/// A validated `package_system` value from a plugin manifest.
///
/// Accepted grammar, exactly the contract's core-or-namespaced-extension form:
///
/// ```text
/// npm | cargo
/// @scope/name
/// @scope/name:system
/// ```
///
/// A bare unknown id (`python`) is rejected: only the host's closed core set
/// may be unscoped. Scope and name use `[A-Za-z0-9._-]+`; the optional
/// `:system` suffix uses `[a-z0-9._-]+`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PackageSystemId(String);

impl PackageSystemId {
    /// The canonical string form.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Whether this is one of the host-interpreted core systems.
    pub fn is_core(&self) -> bool {
        CORE_PACKAGE_SYSTEMS.contains(&self.0.as_str())
    }

    /// The extension owner, or `None` for a core system.
    ///
    /// The owner is the full id when there is no `:system` suffix, otherwise
    /// the part before the single colon that introduces it.
    pub fn owner(&self) -> Option<&str> {
        if self.is_core() {
            return None;
        }
        Some(match self.0.split_once(':') {
            Some((owner, _)) => owner,
            None => self.0.as_str(),
        })
    }
}

impl fmt::Display for PackageSystemId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for PackageSystemId {
    type Err = PackageSystemIdError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        parse(value)?;
        Ok(Self(value.to_owned()))
    }
}

impl TryFrom<String> for PackageSystemId {
    type Error = PackageSystemIdError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        parse(&value)?;
        Ok(Self(value))
    }
}

impl TryFrom<&str> for PackageSystemId {
    type Error = PackageSystemIdError;

    fn try_from(value: &str) -> Result<Self, Self::Error> {
        value.parse()
    }
}

impl Serialize for PackageSystemId {
    fn serialize<S: Serializer>(
        &self,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for PackageSystemId {
    fn deserialize<D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        Self::try_from(value).map_err(serde::de::Error::custom)
    }
}

impl JsonSchema for PackageSystemId {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "PackageSystemId".into()
    }

    fn json_schema(generator: &mut SchemaGenerator) -> Schema {
        String::json_schema(generator)
    }
}

/// The package systems a module declares it may publish and query.
#[derive(
    Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Eq, Default,
)]
#[serde(deny_unknown_fields)]
pub struct PackageSystems {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub publishes: Vec<PackageSystemId>,

    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub consumes: Vec<PackageSystemId>,
}

impl PackageSystems {
    /// `skip_serializing_if` helper: omitted or empty means no systems.
    pub fn is_empty(&self) -> bool {
        self.publishes.is_empty() && self.consumes.is_empty()
    }
}

fn parse(value: &str) -> Result<(), PackageSystemIdError> {
    if CORE_PACKAGE_SYSTEMS.contains(&value) {
        return Ok(());
    }
    if value.starts_with("npm") || value.starts_with("cargo") {
        return Err(PackageSystemIdError::new(
            value,
            "core package systems are exactly `npm` or `cargo`",
        ));
    }
    parse_extension(value)
        .map_err(|reason| PackageSystemIdError::new(value, reason))
}

/// Splits and validates `@scope/name[:system]`. The caller has already excluded
/// the core ids.
fn parse_extension(value: &str) -> Result<(), &'static str> {
    let Some(rest) = value.strip_prefix('@') else {
        return Err(
            "use `npm`, `cargo` or a namespaced `@scope/name[:system]` extension",
        );
    };

    let path = match rest.split_once(':') {
        Some((path, suffix)) => {
            if suffix.is_empty() {
                return Err("extension system suffix must not be empty");
            }
            if suffix.contains(':') {
                return Err("extension system has more than one colon");
            }
            if !suffix.chars().all(|c| {
                c.is_ascii_lowercase()
                    || c.is_ascii_digit()
                    || matches!(c, '.' | '_' | '-')
            }) {
                return Err("extension system suffix uses `[a-z0-9._-]` only");
            }
            path
        }
        None => rest,
    };

    let mut parts = path.split('/');
    let (Some(scope), Some(name), None) =
        (parts.next(), parts.next(), parts.next())
    else {
        return Err("extension needs exactly one `@scope/name` segment pair");
    };
    if !valid_segment(scope) || !valid_segment(name) {
        return Err("extension scope and name use `[A-Za-z0-9._-]+`");
    }
    Ok(())
}

fn valid_segment(segment: &str) -> bool {
    !segment.is_empty()
        && segment
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

#[cfg(test)]
mod tests {
    use super::*;
    use schemars::schema_for;

    #[test]
    fn core_and_extension_ids_are_valid() {
        for value in [
            "npm",
            "cargo",
            "@acme/python",
            "@acme/tooling:python",
            "@acme/tooling:python-v2",
        ] {
            let id = PackageSystemId::try_from(value)
                .unwrap_or_else(|e| panic!("{value}: {e}"));
            assert_eq!(id.as_str(), value);
        }
    }

    #[test]
    fn owner_is_the_extension_namespace() {
        assert_eq!(PackageSystemId::try_from("npm").unwrap().owner(), None);
        assert_eq!(PackageSystemId::try_from("cargo").unwrap().owner(), None);
        assert_eq!(
            PackageSystemId::try_from("@acme/python").unwrap().owner(),
            Some("@acme/python")
        );
        assert_eq!(
            PackageSystemId::try_from("@acme/tooling:python")
                .unwrap()
                .owner(),
            Some("@acme/tooling")
        );
    }

    #[test]
    fn malformed_ids_are_rejected() {
        for value in [
            "python",
            "@acme/tooling::python",
            "@acme/tooling:python:extra",
            "@acme/python:UPPER",
            "@acme/python:",
            "@acme//python",
            "@/python",
            "@acme/",
            " npm",
            "npm ",
            "@acme/py thon",
        ] {
            assert!(
                PackageSystemId::try_from(value).is_err(),
                "must reject {value:?}"
            );
        }
    }

    #[test]
    fn serde_is_a_plain_string() {
        let id = PackageSystemId::try_from("@acme/tooling:python").unwrap();
        let json = serde_json::to_string(&id).unwrap();
        assert_eq!(json, r#""@acme/tooling:python""#);
        let back: PackageSystemId = serde_json::from_str(&json).unwrap();
        assert_eq!(back, id);

        assert!(
            serde_json::from_str::<PackageSystemId>(r#""python""#).is_err()
        );
        assert!(
            serde_json::from_str::<PackageSystemId>(r#""@acme/tooling::x""#)
                .is_err()
        );
    }

    #[test]
    fn package_systems_default_to_empty_and_reject_null() {
        let systems: PackageSystems = serde_json::from_str("{}").unwrap();
        assert!(systems.is_empty());
        assert!(serde_json::from_str::<PackageSystems>("null").is_err());
        assert!(
            serde_json::from_str::<PackageSystems>(r#"{"publishes":null}"#)
                .is_err()
        );
        assert!(
            serde_json::from_str::<PackageSystems>(r#"{"consumes":null}"#)
                .is_err()
        );
    }

    #[test]
    fn schema_is_string_shaped() {
        let id = serde_json::to_value(schema_for!(PackageSystemId)).unwrap();
        assert_eq!(id["type"], "string");

        let systems =
            serde_json::to_value(schema_for!(PackageSystems)).unwrap();
        assert_eq!(systems["type"], "object");
        assert_eq!(systems["properties"]["publishes"]["type"], "array");
        assert_eq!(
            systems["properties"]["publishes"]["items"]["$ref"],
            "#/$defs/PackageSystemId"
        );
        assert_eq!(systems["$defs"]["PackageSystemId"]["type"], "string");
        assert_eq!(systems["properties"]["consumes"]["type"], "array");
        assert_eq!(systems["additionalProperties"], false);
    }
}
