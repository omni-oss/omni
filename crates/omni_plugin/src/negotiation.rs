//! Joint version negotiation with deterministic tie-breaks.

use std::collections::HashSet;
use std::collections::{BTreeMap, BTreeSet};

use omni_plugin_configurations::{
    Participation, PluginClaims, PluginHook, PluginManifest,
};
use semver::{Version, VersionReq};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FeatureSet(pub Vec<String>);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnvelopeSupport {
    pub envelope: Version,
    pub discovery_apis: Vec<Version>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostSupport {
    pub envelopes: Vec<EnvelopeSupport>,
    pub feature_sets: Vec<FeatureSet>,
    /// Advertised module names and versions. A required name the host does
    /// not advertise is a negotiation failure, never an implicit support claim.
    pub modules: BTreeMap<String, Vec<Version>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModuleRequirement {
    pub name: String,
    pub api: VersionReq,
    pub required: bool,
    pub requires_features: Vec<String>,
    pub hooks: Vec<PluginHook>,
    pub claims: PluginClaims,
    pub participation: Option<Participation>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlotRequirement {
    pub slot: String,
    pub declared_plugin: String,
    /// The resolved `(claims, contributions)` read grant. It is part of the
    /// negotiation/cache identity, so `read: all` and the equivalent detailed
    /// object share one value.
    pub read: (bool, bool),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActivationRequirement {
    pub activation_id: String,
    pub plugin_name: String,
    pub protocol: VersionReq,
    pub slots: Vec<SlotRequirement>,
    pub modules: Vec<ModuleRequirement>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BindingRequirement {
    pub consumer_activation: String,
    pub slot: String,
    pub producer_activation: String,
    pub producer_name: String,
}

impl BindingRequirement {
    pub fn from_manifest(
        consumer: &str,
        slot: &str,
        producer_activation: &str,
        producer: &PluginManifest,
    ) -> Result<Self, NegotiationError> {
        Ok(Self {
            consumer_activation: consumer.to_owned(),
            slot: slot.to_owned(),
            producer_activation: producer_activation.to_owned(),
            producer_name: producer.name.clone(),
        })
    }
}

impl ActivationRequirement {
    pub fn from_manifest(
        manifest: &PluginManifest,
        activation_id: String,
    ) -> Result<Self, NegotiationError> {
        let protocol =
            VersionReq::parse(&manifest.protocol).map_err(|source| {
                NegotiationError::InvalidProtocolRange {
                    activation: activation_id.clone(),
                    value: manifest.protocol.clone(),
                    source,
                }
            })?;
        let module = manifest.modules.project_discovery.as_ref();
        let modules = module
            .into_iter()
            .map(|module| {
                let api = VersionReq::parse(&module.api).map_err(|source| {
                    NegotiationError::InvalidApiRange {
                        activation: activation_id.clone(),
                        module: "project_discovery".into(),
                        value: module.api.clone(),
                        source,
                    }
                })?;
                Ok(ModuleRequirement {
                    name: "project_discovery".into(),
                    api,
                    required: module.required,
                    requires_features: module.requires_features.clone(),
                    hooks: module.hooks.clone(),
                    claims: module.claims.clone(),
                    participation: module.participation.clone(),
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        let slots = module
            .into_iter()
            .flat_map(|module| module.dependencies.iter())
            .map(|(slot, dependency)| SlotRequirement {
                slot: slot.clone(),
                declared_plugin: dependency.plugin.clone(),
                read: dependency.read.grants(),
            })
            .collect();
        Ok(Self {
            activation_id,
            plugin_name: manifest.name.clone(),
            protocol,
            slots,
            modules,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NegotiationRequest {
    pub activations: Vec<ActivationRequirement>,
    pub bindings: Vec<BindingRequirement>,
    pub host: HostSupport,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NegotiatedModule {
    pub name: String,
    pub api: Version,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NegotiatedActivation {
    pub activation_id: String,
    pub modules: Vec<NegotiatedModule>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkippedModule {
    pub activation_id: String,
    pub name: String,
    pub requested: VersionReq,
    pub reason: SkipReason,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkipReason {
    NoSupportedApi,
    UnsupportedModuleName,
    UnsupportedRequiredFeature,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NegotiatedSession {
    pub envelope: Version,
    pub api: Version,
    pub features: Vec<String>,
    pub activations: Vec<NegotiatedActivation>,
    pub skipped_optional: Vec<SkippedModule>,
}

#[derive(Debug, thiserror::Error)]
pub enum NegotiationError {
    #[error("activation `{id}` is declared more than once")]
    DuplicateActivation { id: String },
    #[error(
        "activation `{activation}` declares module `{module}` more than once"
    )]
    DuplicateModuleName { activation: String, module: String },
    #[error("unknown activation `{activation}`")]
    UnknownActivation { activation: String },
    #[error("activation `{consumer}` has no slot `{slot}`")]
    UnknownSlot { consumer: String, slot: String },
    #[error("unknown producer `{producer}` for `{consumer}` slot `{slot}`")]
    UnknownProducer {
        consumer: String,
        slot: String,
        producer: String,
    },
    #[error(
        "invalid protocol range `{value}` for activation `{activation}`: {source}"
    )]
    InvalidProtocolRange {
        activation: String,
        value: String,
        source: semver::Error,
    },
    #[error(
        "invalid API range `{value}` for `{module}` in activation `{activation}`: {source}"
    )]
    InvalidApiRange {
        activation: String,
        module: String,
        value: String,
        source: semver::Error,
    },
    #[error("no compatible envelope: {hint}")]
    NoCompatibleEnvelope { hint: String },
    #[error(
        "activation `{activation}` requires `{module}` {requested}, but the host supports {host_apis:?}"
    )]
    RequiredModuleUnsupported {
        activation: String,
        module: String,
        requested: String,
        host_apis: Vec<Version>,
        hint: String,
    },
    #[error(
        "activation `{activation}` requires feature `{feature}` for `{module}`, but the host offers {host_features:?}"
    )]
    RequiredFeatureUnsupported {
        activation: String,
        module: String,
        feature: String,
        host_features: Vec<String>,
        hint: String,
    },
    #[error(
        "activation `{activation}` requires features {requested:?} for `{module}`, but no host feature set contains all of them: {host_feature_sets:?}"
    )]
    RequiredFeatureCombinationUnsupported {
        activation: String,
        module: String,
        requested: Vec<String>,
        host_feature_sets: Vec<Vec<String>>,
        hint: String,
    },
    #[error(
        "binding from `{consumer}` slot `{slot}` to `{producer}` is incompatible"
    )]
    IncompatibleBinding {
        consumer: String,
        slot: String,
        producer: String,
    },
    #[error(
        "bound producer `{producer}` for `{consumer}` slot `{slot}` was skipped"
    )]
    SkippedProducerStillBound {
        consumer: String,
        slot: String,
        producer: String,
    },
    #[error(
        "bound producer `{producer}` for `{consumer}` slot `{slot}` has no project_discovery module"
    )]
    BindingProducerHasNoDiscovery {
        consumer: String,
        slot: String,
        producer: String,
    },
}

fn normalize_features(features: &[String]) -> Vec<String> {
    let mut out: Vec<String> = features.to_vec();
    out.sort();
    out.dedup();
    out
}

pub fn negotiate(
    request: &NegotiationRequest,
) -> Result<NegotiatedSession, NegotiationError> {
    let mut ids = HashSet::new();
    for activation in &request.activations {
        if !ids.insert(activation.activation_id.clone()) {
            return Err(NegotiationError::DuplicateActivation {
                id: activation.activation_id.clone(),
            });
        }
        let mut names = HashSet::new();
        for module in &activation.modules {
            if !names.insert(module.name.clone()) {
                return Err(NegotiationError::DuplicateModuleName {
                    activation: activation.activation_id.clone(),
                    module: module.name.clone(),
                });
            }
        }
    }
    let by_id: BTreeMap<&str, &ActivationRequirement> = request
        .activations
        .iter()
        .map(|a| (a.activation_id.as_str(), a))
        .collect();
    for binding in &request.bindings {
        let Some(consumer) = by_id.get(binding.consumer_activation.as_str())
        else {
            return Err(NegotiationError::UnknownActivation {
                activation: binding.consumer_activation.clone(),
            });
        };
        if !consumer.slots.iter().any(|s| s.slot == binding.slot) {
            return Err(NegotiationError::UnknownSlot {
                consumer: binding.consumer_activation.clone(),
                slot: binding.slot.clone(),
            });
        }
        let Some(producer) = by_id.get(binding.producer_activation.as_str())
        else {
            return Err(NegotiationError::UnknownProducer {
                consumer: binding.consumer_activation.clone(),
                slot: binding.slot.clone(),
                producer: binding.producer_activation.clone(),
            });
        };
        let declared = consumer
            .slots
            .iter()
            .find(|s| s.slot == binding.slot)
            .map(|s| s.declared_plugin.as_str())
            .unwrap_or_default();
        if producer.plugin_name != binding.producer_name
            || declared != binding.producer_name
        {
            return Err(NegotiationError::IncompatibleBinding {
                consumer: binding.consumer_activation.clone(),
                slot: binding.slot.clone(),
                producer: binding.producer_activation.clone(),
            });
        }
    }

    let mut envelopes = request.host.envelopes.clone();
    envelopes.sort_by(|a, b| b.envelope.cmp(&a.envelope));
    let mut best_error: Option<NegotiationError> = None;

    for support in envelopes {
        if !request
            .activations
            .iter()
            .all(|a| a.protocol.matches(&support.envelope))
        {
            continue;
        }
        let mut apis = support.discovery_apis.clone();
        apis.sort_by(|a, b| b.cmp(a));
        for api in apis {
            match try_candidate(&api, &support, request) {
                Ok(session) => return Ok(session),
                Err(error) => {
                    if best_error.is_none() {
                        best_error = Some(error);
                    }
                }
            }
        }
    }

    Err(
        best_error.unwrap_or_else(|| NegotiationError::NoCompatibleEnvelope {
            hint:
                "no host envelope satisfies every activation's protocol range"
                    .into(),
        }),
    )
}

fn try_candidate(
    api: &Version,
    _support: &EnvelopeSupport,
    request: &NegotiationRequest,
) -> Result<NegotiatedSession, NegotiationError> {
    let mut required_features = BTreeSet::new();
    for activation in &request.activations {
        for module in &activation.modules {
            let advertised = request
                .host
                .modules
                .get(&module.name)
                .is_some_and(|versions| versions.contains(api));
            if module.required && (!module.api.matches(api) || !advertised) {
                return Err(NegotiationError::RequiredModuleUnsupported {
                    activation: activation.activation_id.clone(),
                    module: module.name.clone(),
                    requested: module.api.to_string(),
                    host_apis: vec![api.clone()],
                    hint: "select a supported API range".into(),
                });
            }
            if module.required {
                for feature in &module.requires_features {
                    required_features.insert(feature.clone());
                }
            }
        }
    }

    let mut feature_sets = request.host.feature_sets.clone();
    if feature_sets.is_empty() {
        feature_sets.push(FeatureSet(Vec::new()));
    }
    feature_sets.sort_by(|a, b| {
        let a_set: BTreeSet<&String> = a.0.iter().collect();
        let b_set: BTreeSet<&String> = b.0.iter().collect();
        a_set.cmp(&b_set)
    });
    if !required_features.is_empty()
        && !feature_sets.iter().any(|set| {
            let provided: BTreeSet<&String> = set.0.iter().collect();
            required_features.iter().all(|f| provided.contains(f))
        })
    {
        let host_features: BTreeSet<String> = feature_sets
            .iter()
            .flat_map(|set| set.0.iter().cloned())
            .collect();
        let missing = required_features
            .iter()
            .find(|feature| !host_features.contains(*feature))
            .cloned();
        let (activation, module) = if let Some(feature) = &missing {
            request
                .activations
                .iter()
                .find_map(|a| {
                    a.modules
                        .iter()
                        .find(|c| {
                            c.required && c.requires_features.contains(feature)
                        })
                        .map(|c| (a.activation_id.clone(), c.name.clone()))
                })
                .unwrap_or_default()
        } else {
            request
                .activations
                .iter()
                .find_map(|a| {
                    a.modules
                        .iter()
                        .find(|c| c.required && !c.requires_features.is_empty())
                        .map(|c| (a.activation_id.clone(), c.name.clone()))
                })
                .unwrap_or_default()
        };
        return Err(match missing {
            Some(feature) => NegotiationError::RequiredFeatureUnsupported {
                activation,
                module,
                feature,
                host_features: host_features.into_iter().collect(),
                hint: "enable the required feature".into(),
            },
            None => {
                NegotiationError::RequiredFeatureCombinationUnsupported {
                    activation,
                    module,
                    requested: required_features.iter().cloned().collect(),
                    host_feature_sets: feature_sets
                        .iter()
                        .map(|set| set.0.clone())
                        .collect(),
                    hint: "enable a host feature set containing the required                            combination"
                        .into(),
                }
            }
        });
    }

    let mut best: Option<(usize, usize, NegotiatedSession)> = None;
    let mut binding_error: Option<NegotiationError> = None;
    for feature_set in &feature_sets {
        let provided: BTreeSet<&String> = feature_set.0.iter().collect();
        if !required_features.iter().all(|f| provided.contains(f)) {
            continue;
        }
        let extras =
            feature_set.0.len().saturating_sub(required_features.len());
        let mut activations = Vec::new();
        let mut skipped = Vec::new();
        for activation in &request.activations {
            let mut selected = Vec::new();
            for module in &activation.modules {
                let advertised = request
                    .host
                    .modules
                    .get(&module.name)
                    .is_some_and(|versions| versions.contains(api));
                if !module.api.matches(api) || !advertised {
                    if module.required {
                        return Err(
                            NegotiationError::RequiredModuleUnsupported {
                                activation: activation.activation_id.clone(),
                                module: module.name.clone(),
                                requested: module.api.to_string(),
                                host_apis: vec![api.clone()],
                                hint: "select a supported API range".into(),
                            },
                        );
                    }
                    skipped.push(SkippedModule {
                        activation_id: activation.activation_id.clone(),
                        name: module.name.clone(),
                        requested: module.api.clone(),
                        reason: SkipReason::NoSupportedApi,
                    });
                    continue;
                }
                let missing = module
                    .requires_features
                    .iter()
                    .find(|f| !provided.contains(f));
                if let Some(feature) = missing {
                    if module.required {
                        return Err(
                            NegotiationError::RequiredFeatureUnsupported {
                                activation: activation.activation_id.clone(),
                                module: module.name.clone(),
                                feature: feature.clone(),
                                host_features: feature_set.0.clone(),
                                hint: "enable the required feature".into(),
                            },
                        );
                    }
                    skipped.push(SkippedModule {
                        activation_id: activation.activation_id.clone(),
                        name: module.name.clone(),
                        requested: module.api.clone(),
                        reason: SkipReason::UnsupportedRequiredFeature,
                    });
                    continue;
                }
                selected.push(NegotiatedModule {
                    name: module.name.clone(),
                    api: api.clone(),
                });
            }
            activations.push(NegotiatedActivation {
                activation_id: activation.activation_id.clone(),
                modules: selected,
            });
        }
        let mut invalid_binding = None;
        for binding in &request.bindings {
            if skipped.iter().any(|s| {
                s.activation_id == binding.producer_activation
                    && s.name == "project_discovery"
            }) {
                invalid_binding =
                    Some(NegotiationError::SkippedProducerStillBound {
                        consumer: binding.consumer_activation.clone(),
                        slot: binding.slot.clone(),
                        producer: binding.producer_activation.clone(),
                    });
                break;
            }
            let producer_selected = activations.iter().any(|activation| {
                activation.activation_id == binding.producer_activation
                    && activation
                        .modules
                        .iter()
                        .any(|module| module.name == "project_discovery")
            });
            if !producer_selected {
                invalid_binding =
                    Some(NegotiationError::BindingProducerHasNoDiscovery {
                        consumer: binding.consumer_activation.clone(),
                        slot: binding.slot.clone(),
                        producer: binding.producer_activation.clone(),
                    });
                break;
            }
        }
        if let Some(error) = invalid_binding {
            if binding_error.is_none() {
                binding_error = Some(error);
            }
            continue;
        }
        skipped.sort_by(|a, b| {
            a.activation_id
                .cmp(&b.activation_id)
                .then_with(|| a.name.cmp(&b.name))
        });
        activations.sort_by(|a, b| a.activation_id.cmp(&b.activation_id));
        let features = normalize_features(&feature_set.0);
        let candidate = NegotiatedSession {
            envelope: _support.envelope.clone(),
            api: api.clone(),
            features,
            activations,
            skipped_optional: skipped.clone(),
        };
        let key = (skipped.len(), extras);
        let replace = match &best {
            None => true,
            Some((best_skips, best_extras, best_session)) => {
                key < (*best_skips, *best_extras)
                    || (key == (*best_skips, *best_extras)
                        && candidate.features < best_session.features)
            }
        };
        if replace {
            best = Some((key.0, key.1, candidate));
        }
    }

    if let Some((_, _, session)) = best {
        return Ok(session);
    }
    if let Some(error) = binding_error {
        return Err(error);
    }
    Err(NegotiationError::NoCompatibleEnvelope {
        hint: "no host feature set contains every required feature".into(),
    })
}
