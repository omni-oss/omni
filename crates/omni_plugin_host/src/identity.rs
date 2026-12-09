//! Semantic identity inputs for inference caching.
//!
//! P06 computes the canonical identity; P07 owns storage. Invocation ids, batch
//! order and completion order are deliberately absent.

use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::{Path, PathBuf},
};

use omni_plugin::{PackageSystem, ProducerContribution};
use omni_plugin_configurations::ArtifactSourceIdentity;
use serde::Serialize;

use crate::activation::{Activation, ActivationGraph};

/// The effective read-grant set and package-system sets for one consumer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GrantIdentity {
    pub activation: String,
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub published_claims: BTreeSet<String>,
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub consumed_claims: BTreeSet<String>,
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub published_systems: BTreeSet<String>,
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub consumed_systems: BTreeSet<String>,
    pub slots: Vec<SlotGrantIdentity>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SlotGrantIdentity {
    pub slot: String,
    pub declared_plugin: String,
    pub producer: String,
    pub read_claims: bool,
    pub read_contributions: bool,
    /// `consumer.consumes ∩ producer.publishes`, sorted.
    pub claim_kinds: BTreeSet<String>,
    /// `consumer.consumes ∩ producer.publishes` package systems, sorted.
    pub claim_systems: BTreeSet<String>,
}

/// A semantic producer-contribution view: direct slots, sorted, no invocation
/// metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProducerContributionIdentity {
    pub slot: String,
    pub activation: String,
    pub project: serde_json::Value,
}

/// The inference cache identity for one consumer at one root.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct InferenceCacheIdentity {
    pub grants: GrantIdentity,
    /// Frozen semantic producer-claim view consumed by dependent inference.
    pub claim_view: String,
    pub producer_contributions: Vec<ProducerContributionIdentity>,
}

impl InferenceCacheIdentity {
    pub fn fingerprint(&self) -> String {
        // `serde_json` over the deterministic struct/map order is the canonical
        // semantic input. P07 hashes this value; P06 does not.
        serde_json::to_string(self).expect("identity is serializable")
    }
}

/// Build the effective grant identity for one activation.
pub fn grant_identity(
    graph: &ActivationGraph,
    activation: &Activation,
) -> GrantIdentity {
    let mut slots = Vec::new();
    for binding in activation.bindings.values() {
        let producer = graph.get(&binding.producer);
        let claim_systems: BTreeSet<String> = producer
            .map(|producer| {
                let published: BTreeSet<String> = producer
                    .module
                    .package_systems
                    .publishes
                    .iter()
                    .map(|system| system.as_str().to_owned())
                    .collect();
                activation
                    .module
                    .package_systems
                    .consumes
                    .iter()
                    .filter(|system| published.contains(system.as_str()))
                    .map(|system| system.as_str().to_owned())
                    .collect()
            })
            .unwrap_or_default();
        let claim_kinds: BTreeSet<String> = producer
            .map(|producer| {
                let published: std::collections::HashSet<
                    omni_plugin_configurations::ClaimKind,
                > = producer.publishes_claims().iter().copied().collect();
                let intersected: Vec<omni_plugin_configurations::ClaimKind> =
                    activation
                        .consumes_claims()
                        .iter()
                        .copied()
                        .filter(|kind| published.contains(kind))
                        .collect();
                claim_names(&intersected)
            })
            .unwrap_or_default();
        slots.push(SlotGrantIdentity {
            slot: binding.slot.clone(),
            declared_plugin: binding.declared_plugin.clone(),
            producer: binding.producer.clone(),
            read_claims: binding.read_claims,
            read_contributions: binding.read_contributions,
            claim_kinds,
            claim_systems,
        });
    }
    slots.sort_by(|a, b| a.slot.cmp(&b.slot));

    GrantIdentity {
        activation: activation.effective_id.clone(),
        published_claims: claim_names(activation.publishes_claims()),
        consumed_claims: claim_names(activation.consumes_claims()),
        published_systems: activation
            .module
            .package_systems
            .publishes
            .iter()
            .map(|system| system.as_str().to_owned())
            .collect(),
        consumed_systems: activation
            .module
            .package_systems
            .consumes
            .iter()
            .map(|system| system.as_str().to_owned())
            .collect(),
        slots,
    }
}

fn claim_names(
    kinds: &[omni_plugin_configurations::ClaimKind],
) -> BTreeSet<String> {
    kinds
        .iter()
        .map(|kind| {
            let converted: omni_plugin::ClaimKind = (*kind).into();
            serde_json::to_string(&converted)
                .expect("claim kind serializes")
                .trim_matches('"')
                .to_owned()
        })
        .collect()
}

/// Build the semantic prior-contribution identity in the resolved view order.
///
/// §7.3 makes the ordered producer view part of inference identity: two
/// activation-list orders with the same producer set are different views.
pub fn producer_contribution_identity(
    contributions: &[ProducerContribution],
) -> Vec<ProducerContributionIdentity> {
    contributions
        .iter()
        .map(|contribution| ProducerContributionIdentity {
            slot: contribution.slot.clone(),
            activation: contribution.activation.clone(),
            project: serde_json::to_value(&contribution.project)
                .expect("project contribution serializes"),
        })
        .collect()
}

/// Convenience: the effective package-system intersection for a slot.
pub fn slot_claim_systems(
    consumer_systems: &[PackageSystem],
    producer_systems: &[PackageSystem],
) -> BTreeSet<String> {
    let published: BTreeSet<&str> =
        producer_systems.iter().map(PackageSystem::as_str).collect();
    consumer_systems
        .iter()
        .filter(|system| published.contains(system.as_str()))
        .map(|system| system.as_str().to_owned())
        .collect()
}

// ---------------------------------------------------------------------------
// P07 semantic identity
// ---------------------------------------------------------------------------

/// The inference-cache record format. Bumping it is a cache-only cold start.
pub const INFERENCE_CACHE_FORMAT_VERSION: u32 = 1;
/// Host implementation identity. Bump when decoding, validation, restore or
/// identity construction changes, so a new binary cannot reuse old records.
pub const INFERENCE_HOST_IMPL_VERSION: u32 = 3;
/// Claim-compatibility mapping identity (P06 grant/package-system semantics).
pub const CLAIM_COMPATIBILITY_VERSION: u32 = 1;
/// Hook schema identity.
pub const HOOK_SCHEMA_VERSION: u32 = 1;

static BUILD_IDENTITY_AVAILABLE: std::sync::OnceLock<bool> =
    std::sync::OnceLock::new();
#[cfg(test)]
thread_local! {
    static TEST_IDENTITY_AVAILABLE: std::cell::Cell<i8> =
        const { std::cell::Cell::new(-1) };
}

#[cfg(test)]
pub(crate) fn set_test_identity_available(value: Option<bool>) {
    let value = match value {
        Some(true) => 1,
        Some(false) => 0,
        None => -1,
    };
    TEST_IDENTITY_AVAILABLE.with(|cell| cell.set(value));
}

/// Host build identity. The executable hash is always included, not only for
/// dirty trees: a dependency-only rebuild can change the binary without
/// rerunning this crate's build script, so `GIT_CLEAN` and the commit are not
/// enough to distinguish two builds.
pub fn host_build_id() -> String {
    build_id(
        crate::build::PKG_VERSION,
        crate::build::COMMIT_HASH,
        build_discriminator(),
    )
}

fn build_id(version: &str, commit: &str, discriminator: &str) -> String {
    format!("{version}+{commit}.{discriminator}")
}

/// The system surface used to identify the running executable.
///
/// It is a separate trait so a caller can supply a virtual executable (for
/// tests or sandboxes) without the identity code touching `std::env` or
/// `std::fs` directly.
pub trait BuildIdentitySys {
    fn current_exe(&self) -> io::Result<PathBuf>;
    fn read(&self, path: &Path) -> io::Result<Vec<u8>>;
}

/// The real process filesystem.
#[derive(Debug, Default, Clone, Copy)]
pub struct RealBuildIdentitySys;

impl BuildIdentitySys for RealBuildIdentitySys {
    fn current_exe(&self) -> io::Result<PathBuf> {
        std::env::current_exe()
    }

    fn read(&self, path: &Path) -> io::Result<Vec<u8>> {
        std::fs::read(path)
    }
}

fn build_discriminator() -> &'static str {
    static DISCRIMINATOR: std::sync::OnceLock<String> =
        std::sync::OnceLock::new();
    DISCRIMINATOR
        .get_or_init(|| build_discriminator_with(&RealBuildIdentitySys))
}

fn build_discriminator_with<S: BuildIdentitySys>(sys: &S) -> String {
    let Ok(executable) = sys.current_exe() else {
        BUILD_IDENTITY_AVAILABLE.get_or_init(|| identity_available_from(false));
        return fallback_discriminator();
    };
    match sys.read(&executable) {
        Ok(bytes) => {
            BUILD_IDENTITY_AVAILABLE
                .get_or_init(|| identity_available_from(true));
            hashed_discriminator(&bytes)
        }
        Err(_) => {
            BUILD_IDENTITY_AVAILABLE
                .get_or_init(|| identity_available_from(false));
            fallback_discriminator()
        }
    }
}

/// Whether the running binary can supply a real build identity. When false,
/// the host must not read or write disk inference records: the fallback value
/// is process-unique but is not a guarantee against identity reuse.
pub fn host_build_identity_available() -> bool {
    #[cfg(test)]
    if let Some(value) = TEST_IDENTITY_AVAILABLE.with(|cell| match cell.get() {
        0 => Some(false),
        1 => Some(true),
        _ => None,
    }) {
        return value;
    }
    let _ = build_discriminator();
    *BUILD_IDENTITY_AVAILABLE.get_or_init(|| false)
}

fn identity_available_from(executable_read: bool) -> bool {
    executable_read
}

/// If the running binary cannot be read, disable reuse by giving this process
/// a unique identity rather than sharing one with a different build.
fn fallback_discriminator() -> String {
    use std::hash::{BuildHasher as _, Hasher as _};
    let mut hasher =
        std::collections::hash_map::RandomState::new().build_hasher();
    hasher.write_u128(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0),
    );
    hasher.write_u32(std::process::id());
    format!("unavailable-{:016x}", hasher.finish())
}

fn hashed_discriminator(bytes: &[u8]) -> String {
    blake3::hash(bytes).to_hex().to_string()
}

/// A verified artifact identity: the manifest and every module byte actually
/// loaded, hashed together. The constructor is the only way to build one, so
/// a caller cannot pass a bare version string as a digest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArtifactIdentity {
    manifest: [u8; 32],
    modules: BTreeMap<String, [u8; 32]>,
    entry: String,
}

const ARTIFACT_SOURCE_DOMAIN: &[u8] = b"omni.artifact-source\0\x01";

impl ArtifactIdentity {
    /// Hash the exact manifest and module bytes the loader will execute.
    pub fn from_captured(
        manifest: &[u8],
        modules: impl IntoIterator<Item = (String, Vec<u8>)>,
        entry: &str,
    ) -> Self {
        let mut hasher = blake3::Hasher::new();
        hasher.update(b"omni.artifact-manifest\0\x01");
        hasher.update(manifest);
        Self::from_manifest_digest(
            *hasher.finalize().as_bytes(),
            modules,
            entry,
        )
    }

    /// Hash the captured closure together with the resolved source.
    ///
    /// The source tag includes the immutable git pin and normalized
    /// subdirectory, so two commits or subdirectories with identical bytes do
    /// not collide. `from_captured` keeps its original encoding for existing
    /// callers.
    pub fn from_captured_source(
        source: ArtifactSourceIdentity,
        manifest: &[u8],
        modules: impl IntoIterator<Item = (String, Vec<u8>)>,
        entry: &str,
    ) -> Self {
        let mut hasher = blake3::Hasher::new();
        hasher.update(ARTIFACT_SOURCE_DOMAIN);
        match &source {
            ArtifactSourceIdentity::Local => {
                hasher.update(&0u64.to_le_bytes());
                hasher.update(&0u64.to_le_bytes());
                hasher.update(&0u64.to_le_bytes());
            }
            ArtifactSourceIdentity::Git { pin, subdir } => {
                hasher.update(&1u64.to_le_bytes());
                hasher.update(&(pin.len() as u64).to_le_bytes());
                hasher.update(pin.as_bytes());
                let subdir = subdir.as_deref().unwrap_or("");
                hasher.update(&(subdir.len() as u64).to_le_bytes());
                hasher.update(subdir.as_bytes());
            }
        }
        hasher.update(b"omni.artifact-manifest\0\x01");
        hasher.update(manifest);
        Self::from_manifest_digest(
            *hasher.finalize().as_bytes(),
            modules,
            entry,
        )
    }

    fn from_manifest_digest(
        manifest: [u8; 32],
        modules: impl IntoIterator<Item = (String, Vec<u8>)>,
        entry: &str,
    ) -> Self {
        let mut module_digests = BTreeMap::new();
        for (name, bytes) in modules {
            let mut hasher = blake3::Hasher::new();
            hasher.update(b"omni.artifact-module\0\x01");
            hasher.update(&(name.len() as u64).to_le_bytes());
            hasher.update(name.as_bytes());
            hasher.update(&bytes);
            debug_assert!(
                !module_digests.contains_key(&name),
                "artifact module names must be unique"
            );
            module_digests.insert(name, *hasher.finalize().as_bytes());
        }
        Self {
            manifest,
            modules: module_digests,
            entry: entry.to_owned(),
        }
    }

    pub fn entry(&self) -> &str {
        &self.entry
    }

    /// Lowercase hex of the captured manifest digest.
    pub fn manifest_digest_hex(&self) -> String {
        blake3::Hash::from(self.manifest).to_hex().to_string()
    }

    /// Lowercase hex of every captured module digest, ordered by module name.
    pub fn module_digests_hex(
        &self,
    ) -> impl Iterator<Item = (String, String)> + '_ {
        self.modules.iter().map(|(name, digest)| {
            (
                name.clone(),
                blake3::Hash::from(*digest).to_hex().to_string(),
            )
        })
    }

    fn encode(&self, encoder: &mut CanonicalEncoder) {
        encoder.bytes(&self.manifest);
        encoder.u64(self.modules.len() as u64);
        for (name, digest) in &self.modules {
            encoder.str(name);
            encoder.bytes(digest);
        }
        encoder.str(&self.entry);
    }
}

/// Composition-root identity inputs that the host cannot derive itself.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HostIdentityInputs {
    /// Canonical capability/read profile. `None` disables inference caching.
    pub permission_profile: Option<String>,
    /// Canonical input-view limits (`InputLimits`).
    pub input_limits: String,
}

impl HostIdentityInputs {
    pub fn cache_enabled(&self) -> bool {
        self.permission_profile
            .as_deref()
            .is_some_and(|profile| !profile.is_empty())
            && !self.input_limits.is_empty()
    }
}

/// One hook invocation's semantic identity. Batch membership, invocation ids,
/// completion order and timings are deliberately absent.
pub struct HookIdentityInputs<'a> {
    pub hook: &'a str,
    pub activation: &'a str,
    pub canonical_name: &'a str,
    pub artifact: &'a ArtifactIdentity,
    pub options: &'a BTreeMap<String, serde_json::Value>,
    pub protocol: &'a semver::Version,
    pub api: &'a semver::Version,
    pub features: &'a [String],
    pub limits: &'a omni_plugin::Limits,
    pub budget: &'a crate::budget::BudgetConfig,
    pub identity: &'a HostIdentityInputs,
    pub grants: &'a GrantIdentity,
    pub authorization: &'a str,
    pub claim_view: &'a str,
    pub producer_contributions: &'a [ProducerContributionIdentity],
    pub input_scopes: &'a [omni_plugin::InputScope],
    pub state: &'a omni_plugin::StateSnapshot,
    pub target: Option<&'a omni_plugin::ProjectRootId>,
    pub markers: &'a [omni_plugin::WorkspacePath],
    /// The authorized/narrowed index the filter actually sees.
    pub index_snapshot: Option<&'a str>,
    /// The catalog the resolver actually sees.
    pub catalog_snapshot: Option<&'a str>,
}

impl HookIdentityInputs<'_> {
    /// Canonical fingerprint. Any changed semantic input changes the hash; the
    /// encoding and all domain tags are versioned.
    pub fn fingerprint(&self) -> String {
        self.fingerprint_with_build(&host_build_id())
    }

    fn fingerprint_with_build(&self, build: &str) -> String {
        let mut encoder = CanonicalEncoder::new(b"omni.inference-cache\0\x03");
        encoder.u64(INFERENCE_CACHE_FORMAT_VERSION as u64);
        encoder.u64(INFERENCE_HOST_IMPL_VERSION as u64);
        encoder.u64(CLAIM_COMPATIBILITY_VERSION as u64);
        encoder.u64(HOOK_SCHEMA_VERSION as u64);
        encoder.str(build);
        encoder.str(self.hook);
        encoder.str(self.activation);
        encoder.str(self.canonical_name);
        self.artifact.encode(&mut encoder);
        encoder.json(self.options);
        encoder.str(&self.protocol.to_string());
        encoder.str(&self.api.to_string());
        encoder.u64(self.features.len() as u64);
        for feature in self.features {
            encoder.str(feature);
        }
        let mut limits: Vec<(String, u64)> = self
            .limits
            .iter()
            .map(|(id, value)| (id.as_ref().to_owned(), value))
            .collect();
        limits.sort();
        encoder.u64(limits.len() as u64);
        for (id, value) in limits {
            encoder.str(&id);
            encoder.u64(value);
        }
        encoder.str(self.identity.permission_profile.as_deref().unwrap_or(""));
        encoder.str(&self.identity.input_limits);
        encoder.u64(self.budget.host_units);
        encoder.u64(self.budget.plugin_units);
        encoder.u64(self.budget.max_attempts);
        encoder.u64(self.budget.max_split_depth as u64);
        encoder.u64(self.budget.max_memory_bytes);
        encoder.json(self.grants);
        encoder.str(self.authorization);
        encoder.str(self.claim_view);
        encoder.u64(self.producer_contributions.len() as u64);
        for contribution in self.producer_contributions {
            encoder.json(contribution);
        }
        let mut scopes: Vec<Vec<u8>> = self
            .input_scopes
            .iter()
            .map(|scope| {
                serde_json::to_vec(scope).expect("input scope serializes")
            })
            .collect();
        scopes.sort();
        encoder.u64(scopes.len() as u64);
        for scope in scopes {
            encoder.bytes(&scope);
        }
        encoder.json(self.state);
        encoder.option_str(self.target.map(|root| root.as_str()));
        let mut markers: Vec<&str> =
            self.markers.iter().map(|marker| marker.as_str()).collect();
        markers.sort_unstable();
        encoder.u64(markers.len() as u64);
        for marker in markers {
            encoder.str(marker);
        }
        encoder.option_str(self.index_snapshot);
        encoder.option_str(self.catalog_snapshot);
        encoder.finish()
    }
}

/// A minimal, explicit canonical encoder: every variable-length value is
/// length-framed and every map/set is sorted by its encoded form upstream.
struct CanonicalEncoder {
    bytes: Vec<u8>,
}

impl CanonicalEncoder {
    fn new(domain: &[u8]) -> Self {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(domain);
        Self { bytes }
    }

    fn u64(&mut self, value: u64) {
        self.bytes.extend_from_slice(&value.to_le_bytes());
    }

    fn bytes(&mut self, value: &[u8]) {
        self.u64(value.len() as u64);
        self.bytes.extend_from_slice(value);
    }

    fn str(&mut self, value: &str) {
        self.bytes(value.as_bytes());
    }

    fn option_str(&mut self, value: Option<&str>) {
        match value {
            Some(value) => {
                self.u64(1);
                self.str(value);
            }
            None => self.u64(0),
        }
    }

    fn json<T: Serialize>(&mut self, value: &T) {
        let bytes =
            serde_json::to_vec(value).expect("identity input is serializable");
        self.bytes(&bytes);
    }

    fn finish(self) -> String {
        blake3::hash(&self.bytes).to_hex().to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use omni_plugin::{InputScope, Limits, StateSnapshot, WorkspacePath};

    struct Fixture {
        artifact: ArtifactIdentity,
        options: BTreeMap<String, serde_json::Value>,
        limits: Limits,
        budget: crate::budget::BudgetConfig,
        identity: HostIdentityInputs,
        grants: GrantIdentity,
        authorization: String,
        claim_view: String,
        producer: Vec<ProducerContributionIdentity>,
        scopes: Vec<InputScope>,
        state: StateSnapshot,
        target: omni_plugin::ProjectRootId,
        markers: Vec<WorkspacePath>,
    }

    impl Fixture {
        fn new() -> Self {
            let mut limits = Limits::new();
            limits
                .set(omni_plugin::LimitId::MaxOutputBytes, 1024)
                .unwrap();
            Self {
                artifact: ArtifactIdentity::from_captured(
                    b"manifest",
                    [("entry.js".to_owned(), b"module".to_vec())],
                    "entry.js",
                ),
                options: BTreeMap::from([("key".into(), serde_json::json!(1))]),
                limits,
                budget: crate::budget::BudgetConfig::new(10, 10, 2, 1),
                identity: HostIdentityInputs {
                    permission_profile: Some("profile".into()),
                    input_limits: "input-limits".into(),
                },
                grants: GrantIdentity {
                    activation: "a".into(),
                    published_claims: BTreeSet::new(),
                    consumed_claims: BTreeSet::new(),
                    published_systems: BTreeSet::new(),
                    consumed_systems: BTreeSet::new(),
                    slots: Vec::new(),
                },
                authorization: "auth".into(),
                claim_view: "claims".into(),
                producer: vec![ProducerContributionIdentity {
                    slot: "s".into(),
                    activation: "p".into(),
                    project: serde_json::json!({"name": "p"}),
                }],
                scopes: vec![InputScope {
                    include: vec![
                        omni_plugin::PathPattern::parse("@project/src/**")
                            .unwrap(),
                    ],
                    exclude: Vec::new(),
                }],
                state: StateSnapshot::default(),
                target: omni_plugin::ProjectRootId::try_from("root".to_owned())
                    .unwrap(),
                markers: vec![WorkspacePath::parse("package.json").unwrap()],
            }
        }

        fn inputs<'a>(
            &'a self,
            hook: &'a str,
            protocol: &'a semver::Version,
            api: &'a semver::Version,
            features: &'a [String],
        ) -> HookIdentityInputs<'a> {
            HookIdentityInputs {
                hook,
                activation: "a",
                canonical_name: "@t/a",
                artifact: &self.artifact,
                options: &self.options,
                protocol,
                api,
                features,
                limits: &self.limits,
                budget: &self.budget,
                identity: &self.identity,
                grants: &self.grants,
                authorization: &self.authorization,
                claim_view: &self.claim_view,
                producer_contributions: &self.producer,
                input_scopes: &self.scopes,
                state: &self.state,
                target: Some(&self.target),
                markers: &self.markers,
                index_snapshot: Some("index"),
                catalog_snapshot: Some("catalog"),
            }
        }
    }

    fn version() -> semver::Version {
        semver::Version::new(0, 1, 0)
    }

    type Mutation = Box<dyn Fn(&mut Fixture)>;

    fn fp(fixture: &Fixture) -> String {
        let protocol = version();
        let api = version();
        fixture
            .inputs("infer-projects", &protocol, &api, &[])
            .fingerprint_with_build("test-build")
    }

    #[test]
    fn identical_semantic_inputs_hash_identically() {
        let fixture = Fixture::new();
        assert_eq!(fp(&fixture), fp(&fixture));
        assert_ne!(fp(&fixture), {
            let mut other = Fixture::new();
            other.authorization = "other-auth".into();
            fp(&other)
        });
    }

    #[test]
    fn build_discriminator_tracks_binary_bytes() {
        let first = hashed_discriminator(b"build-a");
        let second = hashed_discriminator(b"build-b");
        assert_ne!(first, second);
        // The discriminator is part of the identity even for a clean build, so
        // a dependency-only rebuild still changes the cache identity.
        assert_ne!(format!("1+abc.{}", first), format!("1+abc.{}", second));
        let id = host_build_id();
        assert!(id.contains('.'), "{id}");
        assert_eq!(id, host_build_id());
        // With no executable identity the fallback must not repeat across
        // processes even with the same timestamp/PID inputs.
        assert_ne!(fallback_discriminator(), fallback_discriminator());
    }

    #[test]
    fn dependency_rebuild_changes_identity_with_fixed_build_metadata() {
        let first = build_id(
            "1.2.3",
            "abcdef",
            &hashed_discriminator(b"dependency-v1"),
        );
        let second = build_id(
            "1.2.3",
            "abcdef",
            &hashed_discriminator(b"dependency-v2"),
        );
        assert_ne!(first, second);
    }

    #[test]
    fn identity_gate_rejects_an_unreadable_executable() {
        assert!(!identity_available_from(false));
        assert!(identity_available_from(true));
        set_test_identity_available(Some(false));
        assert!(!host_build_identity_available());
        set_test_identity_available(Some(true));
        assert!(host_build_identity_available());
        set_test_identity_available(None);
    }

    #[test]
    fn signed_zero_options_have_distinct_identities() {
        let mut positive = Fixture::new();
        positive.options.insert("n".into(), serde_json::json!(0.0));
        let mut negative = Fixture::new();
        negative.options.insert("n".into(), serde_json::json!(-0.0));
        assert_ne!(fp(&positive), fp(&negative));
    }

    #[test]
    fn every_semantic_dimension_moves_the_hash() {
        let base = fp(&Fixture::new());
        let mutations: Vec<Mutation> = vec![
            Box::new(|f| {
                f.artifact = ArtifactIdentity::from_captured(
                    b"manifest2",
                    [("entry.js".to_owned(), b"module".to_vec())],
                    "entry.js",
                )
            }),
            Box::new(|f| {
                f.options.insert("key".into(), serde_json::json!(2));
            }),
            Box::new(|f| {
                f.limits
                    .set(omni_plugin::LimitId::MaxOutputBytes, 2048)
                    .unwrap();
            }),
            Box::new(|f| f.budget.max_memory_bytes += 1),
            Box::new(|f| f.budget.host_units += 1),
            Box::new(|f| {
                f.grants.published_claims.insert("kind".into());
            }),
            Box::new(|f| {
                f.producer[0].slot = "other".into();
            }),
            Box::new(|f| {
                f.state.roots.insert(
                    omni_plugin::ProjectRootId::try_from("other".to_owned())
                        .unwrap(),
                    omni_plugin::StateValue {
                        version: 1,
                        bytes: vec![1],
                    },
                );
            }),
            Box::new(|f| {
                f.scopes[0].exclude.push(
                    omni_plugin::PathPattern::parse("@project/tmp/**").unwrap(),
                );
            }),
            Box::new(|f| {
                f.identity.permission_profile = Some("narrower".into());
            }),
            Box::new(|f| f.identity.input_limits = "other".into()),
            Box::new(|f| f.grants.activation = "b".into()),
            Box::new(|f| f.authorization = "other".into()),
            Box::new(|f| f.claim_view = "other".into()),
            Box::new(|f| {
                f.producer[0].project = serde_json::json!({"name": "q"});
            }),
            Box::new(|f| {
                f.scopes[0].include.push(
                    omni_plugin::PathPattern::parse("@project/src/**").unwrap(),
                );
            }),
            Box::new(|f| {
                f.state.workspace = Some(omni_plugin::StateValue {
                    version: 1,
                    bytes: vec![1],
                });
            }),
            Box::new(|f| {
                f.target =
                    omni_plugin::ProjectRootId::try_from("other".to_owned())
                        .unwrap();
            }),
            Box::new(|f| {
                f.markers.push(WorkspacePath::parse("Cargo.toml").unwrap());
            }),
        ];
        for mutate in mutations {
            let mut fixture = Fixture::new();
            mutate(&mut fixture);
            assert_ne!(base, fp(&fixture));
        }
    }

    #[test]
    fn hook_and_negotiated_versions_move_the_hash() {
        let fixture = Fixture::new();
        let protocol = version();
        let api = version();
        let base = fixture
            .inputs("infer-projects", &protocol, &api, &[])
            .fingerprint_with_build("test-build");
        let other_hook = fixture
            .inputs("filter-candidates", &protocol, &api, &[])
            .fingerprint_with_build("test-build");
        let newer_api = semver::Version::new(0, 2, 0);
        let other_api = fixture
            .inputs("infer-projects", &protocol, &newer_api, &[])
            .fingerprint_with_build("test-build");
        let other_features = fixture
            .inputs("infer-projects", &protocol, &api, &["feature".to_owned()])
            .fingerprint_with_build("test-build");
        assert_ne!(base, other_hook);
        assert_ne!(base, other_api);
        assert_ne!(base, other_features);
    }

    #[test]
    fn golden_identity_vector() {
        let fixture = Fixture::new();
        let protocol = version();
        let api = version();
        assert_eq!(
            fixture
                .inputs("infer-projects", &protocol, &api, &[])
                .fingerprint_with_build("test-build"),
            "9bb147a9553ab138a685ecf588491b564d4fa9e550130baffc606030f1d09df7"
        );
    }

    #[test]
    fn build_identity_and_format_versions_are_pinned_inputs() {
        let fixture = Fixture::new();
        let protocol = version();
        let api = version();
        let inputs = fixture.inputs("infer-projects", &protocol, &api, &[]);
        assert_ne!(
            inputs.fingerprint_with_build("build-a"),
            inputs.fingerprint_with_build("build-b")
        );
        // The constants are the cache's cold-start boundary.
        assert_eq!(INFERENCE_CACHE_FORMAT_VERSION, 1);
        assert_eq!(INFERENCE_HOST_IMPL_VERSION, 3);
        assert_eq!(CLAIM_COMPATIBILITY_VERSION, 1);
        assert_eq!(HOOK_SCHEMA_VERSION, 1);
    }

    #[test]
    fn source_bound_identity_includes_pin_subdir_and_manifest() {
        let modules = || [("dist/plugin.wasm".to_owned(), b"module".to_vec())];
        let local = ArtifactIdentity::from_captured_source(
            ArtifactSourceIdentity::Local,
            b"manifest",
            modules(),
            "dist/plugin.wasm",
        );
        let git_root = ArtifactIdentity::from_captured_source(
            ArtifactSourceIdentity::Git {
                pin: "p1".into(),
                subdir: None,
            },
            b"manifest",
            modules(),
            "dist/plugin.wasm",
        );
        let git_subdir = ArtifactIdentity::from_captured_source(
            ArtifactSourceIdentity::Git {
                pin: "p1".into(),
                subdir: Some("plugins/frontend".into()),
            },
            b"manifest",
            modules(),
            "dist/plugin.wasm",
        );
        let other_pin = ArtifactIdentity::from_captured_source(
            ArtifactSourceIdentity::Git {
                pin: "p2".into(),
                subdir: Some("plugins/frontend".into()),
            },
            b"manifest",
            modules(),
            "dist/plugin.wasm",
        );
        let other_manifest = ArtifactIdentity::from_captured_source(
            ArtifactSourceIdentity::Git {
                pin: "p1".into(),
                subdir: Some("plugins/frontend".into()),
            },
            b"manifest-v2",
            modules(),
            "dist/plugin.wasm",
        );
        let other_entry = ArtifactIdentity::from_captured_source(
            ArtifactSourceIdentity::Git {
                pin: "p1".into(),
                subdir: Some("plugins/frontend".into()),
            },
            b"manifest",
            [
                ("a".to_owned(), b"1".to_vec()),
                ("b".to_owned(), b"2".to_vec()),
            ],
            "b",
        );
        let entry_a = ArtifactIdentity::from_captured_source(
            ArtifactSourceIdentity::Git {
                pin: "p1".into(),
                subdir: Some("plugins/frontend".into()),
            },
            b"manifest",
            [
                ("a".to_owned(), b"1".to_vec()),
                ("b".to_owned(), b"2".to_vec()),
            ],
            "a",
        );
        let module_order_a = ArtifactIdentity::from_captured_source(
            ArtifactSourceIdentity::Git {
                pin: "p1".into(),
                subdir: Some("plugins/frontend".into()),
            },
            b"manifest",
            [
                ("a".to_owned(), b"1".to_vec()),
                ("b".to_owned(), b"2".to_vec()),
            ],
            "a",
        );
        let module_order_b = ArtifactIdentity::from_captured_source(
            ArtifactSourceIdentity::Git {
                pin: "p1".into(),
                subdir: Some("plugins/frontend".into()),
            },
            b"manifest",
            [
                ("b".to_owned(), b"2".to_vec()),
                ("a".to_owned(), b"1".to_vec()),
            ],
            "a",
        );
        assert_ne!(local, git_root);
        assert_ne!(git_root, git_subdir);
        assert_ne!(git_subdir, other_pin);
        assert_ne!(git_subdir, other_manifest);
        assert_ne!(entry_a, other_entry);
        assert_eq!(module_order_a, module_order_b);
        // The source-free constructor keeps its old identity.
        assert_eq!(
            ArtifactIdentity::from_captured(
                b"manifest",
                modules(),
                "dist/plugin.wasm"
            ),
            ArtifactIdentity::from_captured(
                b"manifest",
                modules(),
                "dist/plugin.wasm"
            )
        );
        assert_ne!(
            local,
            ArtifactIdentity::from_captured(
                b"manifest",
                modules(),
                "dist/plugin.wasm"
            )
        );
        assert_eq!(ARTIFACT_SOURCE_DOMAIN, b"omni.artifact-source\0\x01");
    }

    #[test]
    fn source_bound_golden_vector() {
        let identity = ArtifactIdentity::from_captured_source(
            ArtifactSourceIdentity::Git {
                pin: "p1".into(),
                subdir: Some("plugins/frontend".into()),
            },
            b"manifest",
            [
                ("dist/plugin.wasm".to_owned(), b"module".to_vec()),
                ("extra".to_owned(), b"x".to_vec()),
            ],
            "dist/plugin.wasm",
        );
        let mut encoder = CanonicalEncoder::new(b"test");
        identity.encode(&mut encoder);
        assert_eq!(
            encoder.finish(),
            "0ea068f50d869eb477f011f4ae12966d04781cfe1d92540bfa13557e7ff33f32"
        );
    }

    #[test]
    fn source_free_identity_encoding_is_pinned() {
        let identity = ArtifactIdentity::from_captured(
            b"manifest",
            [("dist/plugin.wasm".to_owned(), b"module".to_vec())],
            "dist/plugin.wasm",
        );
        let mut encoder = CanonicalEncoder::new(b"test");
        identity.encode(&mut encoder);
        assert_eq!(
            encoder.finish(),
            "26f24906001b41d519f6ff56b98a987aeaeadcb5b8f194bde72d8a4d5c7782ce"
        );
    }

    #[test]
    fn artifact_identity_hashes_captured_bytes_only() {
        let a = ArtifactIdentity::from_captured(
            b"m",
            [("a".to_owned(), b"x".to_vec())],
            "a",
        );
        let b = ArtifactIdentity::from_captured(
            b"m",
            [("a".to_owned(), b"x".to_vec())],
            "a",
        );
        let c = ArtifactIdentity::from_captured(
            b"m",
            [("a".to_owned(), b"y".to_vec())],
            "a",
        );
        assert_eq!(a, b);
        assert_ne!(a, c);
        let two_a = ArtifactIdentity::from_captured(
            b"m",
            [
                ("a".to_owned(), b"x".to_vec()),
                ("b".to_owned(), b"y".to_vec()),
            ],
            "a",
        );
        let two_b = ArtifactIdentity::from_captured(
            b"m",
            [
                ("b".to_owned(), b"y".to_vec()),
                ("a".to_owned(), b"x".to_vec()),
            ],
            "a",
        );
        assert_eq!(two_a, two_b, "module map order is neutral");
    }
}
