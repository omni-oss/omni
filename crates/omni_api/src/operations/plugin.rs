//! P12 plugin inspection API operations.

#[cfg(feature = "plugin-host")]
use omni_configurations::RedactCategory;
use omni_context::LoadedContext;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Why inspection data is or is not available.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "kebab-case")]
pub enum PluginAvailability {
    NoRuntime,
    NotPublished,
    Available,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct PluginListRequest {}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct PluginListEntry {
    pub effective_id: String,
    pub canonical_name: String,
    pub version: String,
    pub runtime: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact_entry: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact_manifest_digest: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub negotiated_api: Option<String>,
    pub inference_cache_eligible: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inference_cache_reason: Option<String>,
    pub root_count: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct PluginListResponse {
    pub availability: PluginAvailability,
    pub plugins: Vec<PluginListEntry>,
    pub omitted: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct PluginInspectRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activation: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct PluginMetricsView {
    pub graph_builds: u64,
    pub negotiations: u64,
    pub dispatches: u64,
    pub inference_lookups: u64,
    pub inference_hits: u64,
    pub inference_misses: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct PluginNoticeView {
    pub code: String,
    pub severity: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activation: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hook: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    pub count: u32,
}

/// Schema'd wire mirror of the internal plugin inspection data.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct PluginInspectionView {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub negotiation: Option<PluginNegotiationView>,
    pub activations: Vec<PluginActivationView>,
    pub roots: Vec<PluginRootView>,
    pub claims: ClaimSummaryView,
    pub limits: PluginLimitsView,
    pub omitted: PluginInspectionOmittedView,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct PluginNegotiationView {
    pub envelope: String,
    pub api: String,
    pub features: Vec<String>,
    pub skipped_modules: Vec<SkippedModuleView>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SkippedModuleView {
    pub activation: String,
    pub module: String,
    pub requested: String,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct PluginActivationView {
    pub effective_id: String,
    pub canonical_name: String,
    pub version: String,
    pub runtime: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact: Option<ArtifactView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub negotiated_api: Option<String>,
    pub required: bool,
    pub declared_scopes: Vec<InputScopeView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub declared_scopes_error: Option<String>,
    pub declared: ModuleDeclarationView,
    pub effective: ModuleDeclarationView,
    pub dependencies: Vec<DependencySlotView>,
    pub assigned_root_count: u64,
    pub inference_cache: InferenceCacheView,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ArtifactView {
    pub manifest_digest: String,
    pub modules: Vec<ArtifactModuleView>,
    pub entry: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ArtifactModuleView {
    pub name: String,
    pub digest: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct InputScopeView {
    pub include: Vec<String>,
    pub exclude: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ModuleDeclarationView {
    pub package_systems: PackageSystemsView,
    pub claims: ClaimKindsView,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct PackageSystemsView {
    pub publishes: Vec<String>,
    pub consumes: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ClaimKindsView {
    pub publishes: Vec<String>,
    pub consumes: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct DependencySlotView {
    pub slot: String,
    pub declared_plugin: String,
    pub producer: String,
    pub declared: ReadGrantView,
    pub effective: ReadGrantView,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema)]
pub struct ReadGrantView {
    pub claims: bool,
    pub contributions: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct InferenceCacheView {
    pub eligible: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct PluginRootView {
    pub root: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_name: Option<String>,
    pub dispositions: Vec<ActivationDispositionView>,
    pub field_provenance: Vec<FieldProvenanceView>,
    pub apply_skips: Vec<ApplySkipView>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ActivationDispositionView {
    pub activation: String,
    pub filter: String,
    pub inference: String,
    pub cache: CacheOutcomeView,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema)]
pub struct CacheOutcomeView {
    pub hits: u64,
    pub misses: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct FieldProvenanceView {
    pub field: String,
    pub tier: String,
    pub winner: String,
    pub overridden: Vec<OverriddenContributorView>,
    pub overridden_omitted: u64,
    pub masked_by_explicit: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ApplySkipView {
    pub activation: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    pub task: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ClaimSummaryView {
    pub groups: Vec<ClaimGroupView>,
    pub omitted_groups: u64,
    pub omitted_samples: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ClaimGroupView {
    pub activation: String,
    pub kind: String,
    pub count: u64,
    pub sample_roots: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct PluginLimitsView {
    pub effective: std::collections::BTreeMap<String, u64>,
    pub input: InputLimitsView,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct InputLimitsView {
    pub max_path_bytes: usize,
    pub max_path_depth: usize,
    pub max_file_bytes: u64,
    pub max_total_bytes: u64,
    pub max_tracked_inputs: usize,
    pub max_dir_entries: usize,
    pub max_total_dir_entries: usize,
    pub max_dir_scan_entries: usize,
    pub max_operations: usize,
    pub max_reported_changes: usize,
    pub max_observations_per_path: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct PluginInspectionOmittedView {
    pub activations: u64,
    pub skipped_modules: u64,
    pub features: u64,
    pub artifact_modules: u64,
    pub dependencies: u64,
    pub scopes: u64,
    pub scope_patterns: u64,
    pub package_systems: u64,
    pub roots: u64,
    pub dispositions: u64,
    pub provenance: u64,
    pub provenance_paths: u64,
    pub overridden: u64,
    pub claim_groups: u64,
    pub claim_samples: u64,
    pub apply_skips: u64,
    pub apply_skip_paths: u64,
}

impl From<&omni_context::plugin_inspection::PluginInspection>
    for PluginInspectionView
{
    fn from(
        inspection: &omni_context::plugin_inspection::PluginInspection,
    ) -> Self {
        Self {
            negotiation: inspection.negotiation.as_ref().map(|negotiation| {
                PluginNegotiationView {
                    envelope: negotiation.envelope.clone(),
                    api: negotiation.api.clone(),
                    features: negotiation.features.clone(),
                    skipped_modules: negotiation
                        .skipped_modules
                        .iter()
                        .map(|module| SkippedModuleView {
                            activation: module.activation.clone(),
                            module: module.module.clone(),
                            requested: module.requested.clone(),
                            reason: module.reason.clone(),
                        })
                        .collect(),
                }
            }),
            activations: inspection
                .activations
                .iter()
                .map(|activation| PluginActivationView {
                    effective_id: activation.effective_id.clone(),
                    canonical_name: activation.canonical_name.clone(),
                    version: activation.version.clone(),
                    runtime: activation.runtime.clone(),
                    artifact: activation.artifact.as_ref().map(|artifact| {
                        ArtifactView {
                            manifest_digest: artifact.manifest_digest.clone(),
                            modules: artifact
                                .modules
                                .iter()
                                .map(|module| ArtifactModuleView {
                                    name: module.name.clone(),
                                    digest: module.digest.clone(),
                                })
                                .collect(),
                            entry: artifact.entry.clone(),
                        }
                    }),
                    negotiated_api: activation.negotiated_api.clone(),
                    required: activation.required,
                    declared_scopes: activation
                        .declared_scopes
                        .iter()
                        .map(|scope| InputScopeView {
                            include: scope
                                .include
                                .iter()
                                .map(|pattern| pattern.as_str().to_owned())
                                .collect(),
                            exclude: scope
                                .exclude
                                .iter()
                                .map(|pattern| pattern.as_str().to_owned())
                                .collect(),
                        })
                        .collect(),
                    declared_scopes_error: activation
                        .declared_scopes_error
                        .clone(),
                    declared: ModuleDeclarationView::from(&activation.declared),
                    effective: ModuleDeclarationView::from(
                        &activation.effective,
                    ),
                    dependencies: activation
                        .dependencies
                        .iter()
                        .map(|slot| DependencySlotView {
                            slot: slot.slot.clone(),
                            declared_plugin: slot.declared_plugin.clone(),
                            producer: slot.producer.clone(),
                            declared: ReadGrantView {
                                claims: slot.declared.claims,
                                contributions: slot.declared.contributions,
                            },
                            effective: ReadGrantView {
                                claims: slot.effective.claims,
                                contributions: slot.effective.contributions,
                            },
                        })
                        .collect(),
                    assigned_root_count: activation.assigned_root_count,
                    inference_cache: InferenceCacheView {
                        eligible: activation.inference_cache.eligible,
                        reason: activation.inference_cache.reason.clone(),
                    },
                })
                .collect(),
            roots: inspection
                .roots
                .iter()
                .map(|root| PluginRootView {
                    root: root.root.clone(),
                    project_name: root.project_name.clone(),
                    dispositions: root
                        .dispositions
                        .iter()
                        .map(|row| ActivationDispositionView {
                            activation: row.activation.clone(),
                            filter: row.filter.clone(),
                            inference: row.inference.clone(),
                            cache: CacheOutcomeView {
                                hits: row.cache.hits,
                                misses: row.cache.misses,
                            },
                        })
                        .collect(),
                    field_provenance: root
                        .field_provenance
                        .iter()
                        .map(|record| FieldProvenanceView {
                            field: record.field.clone(),
                            tier: record.tier.clone(),
                            winner: record.winner.clone(),
                            overridden: record
                                .overridden
                                .iter()
                                .map(|item| OverriddenContributorView {
                                    contributor: item.contributor.clone(),
                                    file: item.file.clone(),
                                })
                                .collect(),
                            overridden_omitted: record.overridden_omitted,
                            masked_by_explicit: record.masked_by_explicit,
                        })
                        .collect(),
                    apply_skips: root
                        .apply_skips
                        .iter()
                        .map(|skip| ApplySkipView {
                            activation: skip.activation.clone(),
                            file: skip.file.clone(),
                            task: skip.task.clone(),
                            reference: skip.reference.clone(),
                            reason: skip.reason.clone(),
                        })
                        .collect(),
                })
                .collect(),
            claims: ClaimSummaryView {
                groups: inspection
                    .claims
                    .groups
                    .iter()
                    .map(|group| ClaimGroupView {
                        activation: group.activation.clone(),
                        kind: group.kind.clone(),
                        count: group.count,
                        sample_roots: group.sample_roots.clone(),
                    })
                    .collect(),
                omitted_groups: inspection.claims.omitted_groups,
                omitted_samples: inspection.claims.omitted_samples,
            },
            limits: PluginLimitsView {
                effective: inspection.limits.effective.clone(),
                input: InputLimitsView {
                    max_path_bytes: inspection.limits.input.max_path_bytes,
                    max_path_depth: inspection.limits.input.max_path_depth,
                    max_file_bytes: inspection.limits.input.max_file_bytes,
                    max_total_bytes: inspection.limits.input.max_total_bytes,
                    max_tracked_inputs: inspection
                        .limits
                        .input
                        .max_tracked_inputs,
                    max_dir_entries: inspection.limits.input.max_dir_entries,
                    max_total_dir_entries: inspection
                        .limits
                        .input
                        .max_total_dir_entries,
                    max_dir_scan_entries: inspection
                        .limits
                        .input
                        .max_dir_scan_entries,
                    max_operations: inspection.limits.input.max_operations,
                    max_reported_changes: inspection
                        .limits
                        .input
                        .max_reported_changes,
                    max_observations_per_path: inspection
                        .limits
                        .input
                        .max_observations_per_path,
                },
            },
            omitted: PluginInspectionOmittedView {
                activations: inspection.omitted.activations,
                skipped_modules: inspection.omitted.skipped_modules,
                features: inspection.omitted.features,
                artifact_modules: inspection.omitted.artifact_modules,
                dependencies: inspection.omitted.dependencies,
                scopes: inspection.omitted.scopes,
                scope_patterns: inspection.omitted.scope_patterns,
                package_systems: inspection.omitted.package_systems,
                roots: inspection.omitted.roots,
                dispositions: inspection.omitted.dispositions,
                provenance: inspection.omitted.provenance,
                provenance_paths: inspection.omitted.provenance_paths,
                overridden: inspection.omitted.overridden,
                claim_groups: inspection.omitted.claim_groups,
                claim_samples: inspection.omitted.claim_samples,
                apply_skips: inspection.omitted.apply_skips,
                apply_skip_paths: inspection.omitted.apply_skip_paths,
            },
        }
    }
}

impl From<&omni_context::plugin_inspection::ModuleDeclaration>
    for ModuleDeclarationView
{
    fn from(
        declaration: &omni_context::plugin_inspection::ModuleDeclaration,
    ) -> Self {
        Self {
            package_systems: PackageSystemsView {
                publishes: declaration.package_systems.publishes.clone(),
                consumes: declaration.package_systems.consumes.clone(),
            },
            claims: ClaimKindsView {
                publishes: declaration.claims.publishes.clone(),
                consumes: declaration.claims.consumes.clone(),
            },
        }
    }
}

impl PluginInspectionView {
    fn retain_activation(&mut self, activation: &str) -> bool {
        self.activations
            .retain(|item| item.effective_id == activation);
        let matched = !self.activations.is_empty();
        if let Some(negotiation) = self.negotiation.as_mut() {
            negotiation
                .skipped_modules
                .retain(|module| module.activation == activation);
        }
        self.roots.retain_mut(|root| {
            root.dispositions.retain(|row| row.activation == activation);
            root.field_provenance.retain(|record| {
                record.winner == activation
                    || record
                        .overridden
                        .iter()
                        .any(|item| item.contributor == activation)
            });
            root.apply_skips
                .retain(|skip| skip.activation == activation);
            !root.dispositions.is_empty()
                || !root.field_provenance.is_empty()
                || !root.apply_skips.is_empty()
        });
        self.claims
            .groups
            .retain(|group| group.activation == activation);
        matched
    }

    fn redact(&mut self, redactor: &omni_redact::Redactor) {
        for activation in &mut self.activations {
            if let Some(artifact) = activation.artifact.as_mut() {
                artifact.entry = redact_locator(&artifact.entry, redactor);
            }
            if let Some(error) = activation.declared_scopes_error.as_mut() {
                *error = redact_locator(error, redactor);
            }
        }
        for root in &mut self.roots {
            for record in &mut root.field_provenance {
                for item in &mut record.overridden {
                    redact_opt(&mut item.file, redactor);
                }
            }
            for skip in &mut root.apply_skips {
                redact_opt(&mut skip.file, redactor);
                redact_opt(&mut skip.reference, redactor);
            }
        }
    }
}

/// Bounded, typed wire view of the F09 task-cache inspection.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct CacheInspectionView {
    pub tasks: Vec<InspectedTaskView>,
    pub contradictions: Vec<InspectedContradictionView>,
    pub unevaluated_conditions: Vec<String>,
    pub omitted: CacheInspectionOmittedView,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct InspectedTaskView {
    pub task: String,
    #[serde(flatten)]
    #[schemars(flatten)]
    pub status: omni_task_context::cache_status::CacheStatus,
    pub cache_enabled_source: String,
    pub condition_unevaluated: bool,
    pub cache_enabled_provenance: CacheEnabledProvenanceView,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct CacheEnabledProvenanceView {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub declared_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    pub overridden: Vec<OverriddenContributorView>,
    pub overridden_omitted: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct OverriddenContributorView {
    pub contributor: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct InspectedContradictionView {
    pub dependent: String,
    pub dependent_source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dependent_file: Option<String>,
    pub dependency: String,
    pub dependency_source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dependency_file: Option<String>,
    pub message: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct CacheInspectionOmittedView {
    pub tasks: u64,
    pub contradictions: u64,
    pub unevaluated_conditions: u64,
    pub paths: u64,
}

/// The F09 caps: enough context for diagnosis without republishing a whole
/// workspace.
pub const MAX_INSPECTION_TASKS: usize = 256;
pub const MAX_INSPECTION_CONTRADICTIONS: usize = 64;
pub const MAX_INSPECTION_UNEVALUATED: usize = 64;
pub const MAX_INSPECTION_TASK_OVERRIDDEN: usize = 16;

#[cfg(feature = "plugin-host")]
fn bounded_cache_inspection(
    root: &std::path::Path,
    inspection: omni_task_executor::CacheInspection,
) -> CacheInspectionView {
    let mut omitted = CacheInspectionOmittedView::default();
    let mut view_path = |path: &std::path::Path| {
        match omni_path_utils::WorkspacePath::from_os_path(root, path) {
            Ok(path) => Some(path.as_str().to_owned()),
            Err(_) => {
                omitted.paths += 1;
                None
            }
        }
    };
    let mut tasks = inspection.tasks;
    if tasks.len() > MAX_INSPECTION_TASKS {
        omitted.tasks = (tasks.len() - MAX_INSPECTION_TASKS) as u64;
        tasks.truncate(MAX_INSPECTION_TASKS);
    }
    let tasks: Vec<InspectedTaskView> = tasks
        .into_iter()
        .map(|task| {
            let mut overridden = Vec::new();
            let overridden_len = task.cache_enabled_provenance.overridden.len();
            for contributor in task.cache_enabled_provenance.overridden {
                if overridden.len() == MAX_INSPECTION_TASK_OVERRIDDEN {
                    break;
                }
                overridden.push(OverriddenContributorView {
                    contributor: contributor.contributor,
                    file: contributor.file.as_deref().and_then(&mut view_path),
                });
            }
            InspectedTaskView {
                task: task.task,
                status: task.status,
                cache_enabled_source: task.cache_enabled_source,
                condition_unevaluated: task.condition_unevaluated,
                cache_enabled_provenance: CacheEnabledProvenanceView {
                    scope: task.cache_enabled_provenance.scope,
                    declared_by: task.cache_enabled_provenance.declared_by,
                    file: task
                        .cache_enabled_provenance
                        .file
                        .as_deref()
                        .and_then(&mut view_path),
                    overridden,
                    overridden_omitted: overridden_len
                        .saturating_sub(MAX_INSPECTION_TASK_OVERRIDDEN)
                        as u64,
                },
            }
        })
        .collect();
    let mut contradictions = inspection.contradictions;
    if contradictions.len() > MAX_INSPECTION_CONTRADICTIONS {
        omitted.contradictions =
            (contradictions.len() - MAX_INSPECTION_CONTRADICTIONS) as u64;
        contradictions.truncate(MAX_INSPECTION_CONTRADICTIONS);
    }
    let contradictions: Vec<InspectedContradictionView> = contradictions
        .into_iter()
        .map(|c| InspectedContradictionView {
            dependent: c.dependent,
            dependent_source: c.dependent_source,
            dependent_file: c
                .dependent_file
                .as_deref()
                .and_then(&mut view_path),
            dependency: c.dependency,
            dependency_source: c.dependency_source,
            dependency_file: c
                .dependency_file
                .as_deref()
                .and_then(&mut view_path),
            message: c.message,
        })
        .collect();
    let mut unevaluated_conditions = inspection.unevaluated_conditions;
    if unevaluated_conditions.len() > MAX_INSPECTION_UNEVALUATED {
        omitted.unevaluated_conditions =
            (unevaluated_conditions.len() - MAX_INSPECTION_UNEVALUATED) as u64;
        unevaluated_conditions.truncate(MAX_INSPECTION_UNEVALUATED);
    }
    CacheInspectionView {
        tasks,
        contradictions,
        unevaluated_conditions,
        omitted,
    }
}

impl CacheInspectionView {
    fn redact(&mut self, redactor: &omni_redact::Redactor) {
        for task in &mut self.tasks {
            redact_opt(&mut task.cache_enabled_provenance.file, redactor);
            for item in &mut task.cache_enabled_provenance.overridden {
                redact_opt(&mut item.file, redactor);
            }
        }
        for contradiction in &mut self.contradictions {
            contradiction.message =
                redact_locator(&contradiction.message, redactor);
            redact_opt(&mut contradiction.dependent_file, redactor);
            redact_opt(&mut contradiction.dependency_file, redactor);
        }
    }
}

#[cfg(feature = "plugin-host")]
fn redact_notice(
    notice: &mut PluginNoticeView,
    redactor: &omni_redact::Redactor,
) {
    notice.message = redact_locator(&notice.message, redactor);
    if let Some(path) = notice.path.as_mut() {
        *path = redact_locator(path, redactor);
    }
}

fn redact_opt(value: &mut Option<String>, redactor: &omni_redact::Redactor) {
    if let Some(value) = value.as_mut() {
        *value = redact_locator(value, redactor);
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct PluginInspectionResponse {
    pub availability: PluginAvailability,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inspection: Option<PluginInspectionView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_cache: Option<CacheInspectionView>,
    pub metrics: PluginMetricsView,
    pub notices: Vec<PluginNoticeView>,
    pub notices_omitted: u64,
}

impl PluginInspectionResponse {
    /// The response for a build without the plugin host: the surface exists and
    /// reports that no runtime was compiled in.
    pub fn no_runtime() -> Self {
        Self {
            availability: PluginAvailability::NoRuntime,
            inspection: None,
            task_cache: None,
            metrics: PluginMetricsView::default(),
            notices: Vec::new(),
            notices_omitted: 0,
        }
    }
}

#[cfg(not(feature = "plugin-host"))]
pub fn handle_plugin_inspect<TSys: omni_context::ContextSys>(
    _ctx: &LoadedContext<TSys>,
    _req: PluginInspectRequest,
) -> eyre::Result<PluginInspectionResponse> {
    Ok(PluginInspectionResponse::no_runtime())
}

#[cfg(not(feature = "plugin-host"))]
pub fn handle_plugin_list<TSys: omni_context::ContextSys>(
    _ctx: &LoadedContext<TSys>,
    _req: PluginListRequest,
) -> eyre::Result<PluginListResponse> {
    Ok(PluginListResponse {
        availability: PluginAvailability::NoRuntime,
        plugins: Vec::new(),
        omitted: 0,
    })
}

/// Build the inspection report for a loaded context.
#[cfg(feature = "plugin-host")]
pub fn handle_plugin_inspect<TSys>(
    ctx: &LoadedContext<TSys>,
    req: PluginInspectRequest,
) -> eyre::Result<PluginInspectionResponse>
where
    TSys:
        omni_context::ContextSys + omni_task_executor::TaskExecutorSys + Clone,
{
    let availability = availability(ctx);
    let task_cache = if availability == PluginAvailability::Available {
        let config = omni_task_executor::ExecutionConfigBuilder::default()
            .call(omni_execution_plan::Call::all_tasks())
            .build()?;
        let inspection =
            omni_task_executor::inspect_cache_eligibility(ctx, &config)?;
        Some(bounded_cache_inspection(ctx.root_dir(), inspection))
    } else {
        None
    };
    let retained = ctx.retained_discovery();
    let metrics =
        retained.map_or_else(PluginMetricsView::default, |retained| {
            PluginMetricsView {
                graph_builds: retained.metrics.graph_builds,
                negotiations: retained.metrics.negotiations,
                dispatches: retained.metrics.dispatches,
                inference_lookups: retained.metrics.inference_lookups,
                inference_hits: retained.metrics.inference_hits,
                inference_misses: retained.metrics.inference_misses,
            }
        });
    let notices = retained.map_or_else(Vec::new, |retained| {
        retained
            .diagnostics
            .items
            .iter()
            .filter(|notice| {
                req.activation.as_deref().is_none_or(|activation| {
                    notice.activation.as_deref() == Some(activation)
                        || notice.activation.is_none()
                })
            })
            .map(|notice| PluginNoticeView {
                code: notice.code.clone(),
                severity: format!("{:?}", notice.severity).to_lowercase(),
                message: notice.message.clone(),
                activation: notice.activation.clone(),
                hook: notice.hook.clone(),
                root: notice
                    .root
                    .as_ref()
                    .map(|root| root.path().as_str().to_owned()),
                path: notice.path.as_ref().map(|path| path.as_str().to_owned()),
                count: notice.count,
            })
            .collect()
    });
    let mut inspection = match (availability, ctx.plugin_inspection()) {
        (PluginAvailability::Available, Some(inspection)) => {
            Some(PluginInspectionView::from(inspection))
        }
        _ => None,
    };
    if availability == PluginAvailability::Available
        && let Some(activation) = req.activation.as_deref()
        && let Some(view) = inspection.as_mut()
        && !view.retain_activation(activation)
    {
        let omitted = ctx
            .plugin_inspection()
            .map_or(0, |inspection| inspection.omitted.activations);
        if omitted > 0 {
            eyre::bail!(
                "unknown plugin activation `{activation}` ({omitted} activation(s) omitted by the retained cap)"
            );
        }
        eyre::bail!("unknown plugin activation `{activation}`");
    }
    let redactor = report_redactor(ctx)?;
    if let Some(value) = inspection.as_mut() {
        value.redact(&redactor);
    }
    let mut task_cache = task_cache;
    if let Some(value) = task_cache.as_mut() {
        value.redact(&redactor);
    }
    let mut notices = notices;
    for notice in &mut notices {
        redact_notice(notice, &redactor);
    }
    Ok(PluginInspectionResponse {
        availability,
        inspection,
        task_cache,
        metrics,
        notices,
        notices_omitted: retained
            .map_or(0, |retained| retained.diagnostics.omitted),
    })
}

/// Build an inspection response from entries + retained discovery, without
/// a full `LoadedContext` (used by `project print-config --plugins`).
#[cfg(feature = "plugin-host")]
pub fn handle_plugin_inspect_retained<TSys: omni_context::ContextSys>(
    ctx: &omni_context::Context<TSys>,
    retained: Option<&omni_context::plugin_discovery::RetainedDiscovery>,
) -> eyre::Result<PluginInspectionResponse> {
    let availability = if !ctx.has_plugin_discovery() {
        PluginAvailability::NoRuntime
    } else if retained.is_none() {
        PluginAvailability::NotPublished
    } else {
        PluginAvailability::Available
    };
    let redactor = report_redactor_for(ctx.workspace_configuration())?;
    let metrics =
        retained.map_or_else(PluginMetricsView::default, |retained| {
            PluginMetricsView {
                graph_builds: retained.metrics.graph_builds,
                negotiations: retained.metrics.negotiations,
                dispatches: retained.metrics.dispatches,
                inference_lookups: retained.metrics.inference_lookups,
                inference_hits: retained.metrics.inference_hits,
                inference_misses: retained.metrics.inference_misses,
            }
        });
    let notices = retained.map_or_else(Vec::new, |retained| {
        retained
            .diagnostics
            .items
            .iter()
            .map(|notice| PluginNoticeView {
                code: notice.code.clone(),
                severity: format!("{:?}", notice.severity).to_lowercase(),
                message: redact_locator(&notice.message, &redactor),
                activation: notice.activation.clone(),
                hook: notice.hook.clone(),
                root: notice
                    .root
                    .as_ref()
                    .map(|root| root.path().as_str().to_owned()),
                path: notice
                    .path
                    .as_ref()
                    .map(|path| redact_locator(path.as_str(), &redactor)),
                count: notice.count,
            })
            .collect()
    });
    let mut inspection = match (availability, retained) {
        (PluginAvailability::Available, Some(retained)) => {
            Some(PluginInspectionView::from(retained.inspection.as_ref()))
        }
        _ => None,
    };
    if let Some(value) = inspection.as_mut() {
        value.redact(&redactor);
    }
    Ok(PluginInspectionResponse {
        availability,
        inspection,
        task_cache: None,
        metrics,
        notices,
        notices_omitted: retained
            .map_or(0, |retained| retained.diagnostics.omitted),
    })
}

/// Build the activation list.
#[cfg(feature = "plugin-host")]
pub fn handle_plugin_list<TSys: omni_context::ContextSys>(
    ctx: &LoadedContext<TSys>,
    _req: PluginListRequest,
) -> eyre::Result<PluginListResponse> {
    let availability = availability(ctx);
    let Some(inspection) = ctx.plugin_inspection() else {
        return Ok(PluginListResponse {
            availability,
            plugins: Vec::new(),
            omitted: 0,
        });
    };
    let redactor = report_redactor(ctx)?;
    let mut view = PluginInspectionView::from(inspection);
    view.redact(&redactor);
    Ok(PluginListResponse {
        availability,
        plugins: plugin_list_entries(&view),
        omitted: view.omitted.activations,
    })
}

#[cfg(feature = "plugin-host")]
fn plugin_list_entries(view: &PluginInspectionView) -> Vec<PluginListEntry> {
    view.activations
        .iter()
        .map(|activation| PluginListEntry {
            effective_id: activation.effective_id.clone(),
            canonical_name: activation.canonical_name.clone(),
            version: activation.version.clone(),
            runtime: activation.runtime.clone(),
            artifact_entry: activation
                .artifact
                .as_ref()
                .map(|artifact| artifact.entry.clone()),
            artifact_manifest_digest: activation
                .artifact
                .as_ref()
                .map(|artifact| artifact.manifest_digest.clone()),
            negotiated_api: activation.negotiated_api.clone(),
            inference_cache_eligible: activation.inference_cache.eligible,
            inference_cache_reason: activation.inference_cache.reason.clone(),
            root_count: activation.assigned_root_count,
        })
        .collect()
}

#[cfg(feature = "plugin-host")]
fn availability<TSys: omni_context::ContextSys>(
    ctx: &LoadedContext<TSys>,
) -> PluginAvailability {
    if !ctx.has_plugin_discovery() {
        return PluginAvailability::NoRuntime;
    }
    if ctx.retained_discovery().is_none() {
        return PluginAvailability::NotPublished;
    }
    PluginAvailability::Available
}

#[cfg(feature = "plugin-host")]
fn report_redactor<TSys: omni_context::ContextSys>(
    ctx: &LoadedContext<TSys>,
) -> eyre::Result<omni_redact::Redactor> {
    report_redactor_for(ctx.workspace_configuration())
}

#[cfg(feature = "plugin-host")]
fn report_redactor_for(
    workspace: &omni_configurations::WorkspaceConfiguration,
) -> eyre::Result<omni_redact::Redactor> {
    let policy =
        omni_configurations::RedactPolicy::resolve(&[&workspace.redact]);
    let entries: Vec<(String, serde_json::Value)> = workspace
        .plugins
        .iter()
        .filter_map(|entry| entry.base().modules.project_discovery.as_ref())
        .flat_map(|module| {
            module
                .options
                .iter()
                .map(|(name, value)| (name.clone(), value.clone()))
        })
        .collect();
    let refs: Vec<(&str, &serde_json::Value)> = entries
        .iter()
        .map(|(name, value)| (name.as_str(), value))
        .collect();
    Ok(policy.redactor_for_json(RedactCategory::Inputs, refs))
}

fn redact_locator(value: &str, redactor: &omni_redact::Redactor) -> String {
    // Match configured values against the original text first, then mask URL
    // userinfo and any scheme-less credential fragment left when a selected
    // prefix ends inside the userinfo.
    let redacted = redactor.redact(value).into_owned();
    let policy_changed = redacted != value;
    let value = omni_redact::redact_url_userinfo(&redacted).into_owned();
    redact_bare_credentials(&value, policy_changed)
}

/// Mask a token before `@` that still looks like `user:password` after a
/// selected value removed the URL scheme.
fn redact_bare_credentials(text: &str, policy_changed_url: bool) -> String {
    let mut out = String::with_capacity(text.len());
    let mut copied = 0;
    for (at, _) in text.match_indices('@') {
        let start = text[..at]
            .char_indices()
            .rev()
            .find(|(_, c)| {
                c.is_whitespace()
                    || matches!(
                        c,
                        '(' | ')' | '[' | ']' | '{' | '}' | '"' | '\\'
                    )
            })
            .map_or(0, |(index, c)| index + c.len_utf8());
        let start = start.max(copied);
        let token = &text[start..at];
        let masked_url_userinfo =
            token.split_once("://").is_some_and(|(scheme, rest)| {
                !scheme.is_empty()
                    && scheme.chars().all(|c| {
                        c.is_ascii_alphanumeric()
                            || matches!(c, '+' | '-' | '.')
                    })
                    && rest == "<redacted>"
            });
        if !masked_url_userinfo && (policy_changed_url || token.contains(':')) {
            out.push_str(&text[copied..start]);
            out.push_str("<redacted>");
            copied = at;
        }
    }
    out.push_str(&text[copied..]);
    out
}

#[cfg(all(test, feature = "plugin-host"))]
mod pure_tests {
    use super::*;

    #[test]
    fn retain_activation_narrows_every_attributed_list() {
        use omni_context::plugin_inspection::{
            ActivationDisposition, ApplySkipInfo, CacheOutcome, ClaimGroup,
            ClaimSummary, FieldProvenance, OverriddenContributorInfo,
            PluginActivation, PluginInspection, PluginNegotiation, PluginRoot,
            SkippedModuleInfo,
        };
        let mut inspection = PluginInspection::default();
        inspection.negotiation = Some(PluginNegotiation {
            envelope: "0.1.0".into(),
            api: "0.1.0".into(),
            features: vec![],
            skipped_modules: vec![
                SkippedModuleInfo {
                    activation: "a".into(),
                    module: "m".into(),
                    requested: "1".into(),
                    reason: "x".into(),
                },
                SkippedModuleInfo {
                    activation: "b".into(),
                    module: "m".into(),
                    requested: "1".into(),
                    reason: "x".into(),
                },
            ],
        });
        for id in ["a", "b"] {
            inspection.activations.push(PluginActivation {
                effective_id: id.into(),
                ..PluginActivation::default()
            });
        }
        inspection.claims = ClaimSummary {
            groups: vec![
                ClaimGroup {
                    activation: "a".into(),
                    kind: "k".into(),
                    count: 1,
                    sample_roots: vec![],
                },
                ClaimGroup {
                    activation: "b".into(),
                    kind: "k".into(),
                    count: 1,
                    sample_roots: vec![],
                },
            ],
            omitted_groups: 0,
            omitted_samples: 0,
        };
        inspection.roots.push(PluginRoot {
            root: "r".into(),
            ..PluginRoot::default()
        });
        inspection.roots[0].dispositions = vec![
            ActivationDisposition {
                activation: "a".into(),
                filter: "kept".into(),
                inference: "accepted".into(),
                cache: CacheOutcome::default(),
            },
            ActivationDisposition {
                activation: "b".into(),
                filter: "kept".into(),
                inference: "accepted".into(),
                cache: CacheOutcome::default(),
            },
        ];
        inspection.roots[0].field_provenance = vec![
            FieldProvenance {
                field: "f".into(),
                tier: "emitted".into(),
                winner: "a".into(),
                overridden: vec![],
                overridden_omitted: 0,
                masked_by_explicit: false,
            },
            FieldProvenance {
                field: "g".into(),
                tier: "emitted".into(),
                winner: "b".into(),
                overridden: vec![OverriddenContributorInfo {
                    contributor: "a".into(),
                    file: None,
                }],
                overridden_omitted: 0,
                masked_by_explicit: false,
            },
        ];
        inspection.roots[0].apply_skips = vec![
            ApplySkipInfo {
                activation: "a".into(),
                file: None,
                task: "t".into(),
                reference: None,
                reason: "x".into(),
            },
            ApplySkipInfo {
                activation: "b".into(),
                file: None,
                task: "t".into(),
                reference: None,
                reason: "x".into(),
            },
        ];
        let mut view = PluginInspectionView::from(&inspection);
        assert!(view.retain_activation("a"));
        assert_eq!(view.activations.len(), 1);
        assert_eq!(view.claims.groups.len(), 1);
        assert_eq!(view.roots.len(), 1);
        assert_eq!(view.roots[0].dispositions.len(), 1);
        assert_eq!(view.roots[0].apply_skips.len(), 1);
        assert_eq!(view.roots[0].field_provenance.len(), 2);
        assert_eq!(view.negotiation.as_ref().unwrap().skipped_modules.len(), 1);
        assert!(!view.retain_activation("missing"));
    }

    #[test]
    fn list_entries_carry_activation_overflow() {
        use omni_context::plugin_inspection::{
            PluginActivation, PluginInspection,
        };
        let mut inspection = PluginInspection::default();
        inspection.omitted.activations = 3;
        for index in 0..130 {
            inspection.activations.push(PluginActivation {
                effective_id: format!("p{index}"),
                canonical_name: "p".into(),
                version: "1".into(),
                runtime: "native".into(),
                ..PluginActivation::default()
            });
        }
        let view = PluginInspectionView::from(&inspection);
        let response = PluginListResponse {
            availability: PluginAvailability::Available,
            plugins: plugin_list_entries(&view),
            omitted: view.omitted.activations,
        };
        assert_eq!(response.plugins.len(), 130);
        assert_eq!(response.omitted, 3);
    }

    #[test]
    fn every_omitted_counter_reaches_the_wire_view() {
        use omni_context::plugin_inspection::{
            PluginInspection, PluginOmitted,
        };
        let mut inspection = PluginInspection::default();
        inspection.omitted = PluginOmitted {
            activations: 1,
            skipped_modules: 2,
            features: 3,
            artifact_modules: 4,
            dependencies: 5,
            scopes: 6,
            scope_patterns: 7,
            package_systems: 8,
            roots: 9,
            dispositions: 10,
            provenance: 11,
            provenance_paths: 12,
            overridden: 13,
            claim_groups: 14,
            claim_samples: 15,
            apply_skips: 16,
            apply_skip_paths: 17,
        };
        let value =
            serde_json::to_value(PluginInspectionView::from(&inspection))
                .unwrap();
        let omitted = &value["omitted"];
        assert_eq!(omitted["activations"], 1);
        assert_eq!(omitted["skipped_modules"], 2);
        assert_eq!(omitted["features"], 3);
        assert_eq!(omitted["artifact_modules"], 4);
        assert_eq!(omitted["dependencies"], 5);
        assert_eq!(omitted["scopes"], 6);
        assert_eq!(omitted["scope_patterns"], 7);
        assert_eq!(omitted["package_systems"], 8);
        assert_eq!(omitted["roots"], 9);
        assert_eq!(omitted["dispositions"], 10);
        assert_eq!(omitted["provenance"], 11);
        assert_eq!(omitted["provenance_paths"], 12);
        assert_eq!(omitted["overridden"], 13);
        assert_eq!(omitted["claim_groups"], 14);
        assert_eq!(omitted["claim_samples"], 15);
        assert_eq!(omitted["apply_skips"], 16);
        assert_eq!(omitted["apply_skip_paths"], 17);
    }

    #[test]
    fn inspection_view_carries_slots_provenance_and_omitted() {
        use omni_context::plugin_inspection::{
            DependencySlotInfo, FieldProvenance, ModuleDeclaration,
            OverriddenContributorInfo, PluginActivation, PluginInspection,
            PluginOmitted, PluginRoot, ReadGrant,
        };
        let mut inspection = PluginInspection::default();
        inspection.omitted = PluginOmitted {
            activations: 3,
            provenance_paths: 2,
            ..PluginOmitted::default()
        };
        let mut activation = PluginActivation {
            effective_id: "p".into(),
            canonical_name: "p".into(),
            version: "1".into(),
            runtime: "native".into(),
            assigned_root_count: 1,
            ..PluginActivation::default()
        };
        activation.dependencies.push(DependencySlotInfo {
            slot: "package-manager".into(),
            declared_plugin: "p".into(),
            producer: "q".into(),
            declared: ReadGrant {
                claims: true,
                contributions: false,
            },
            effective: ReadGrant {
                claims: true,
                contributions: true,
            },
        });
        activation.declared = ModuleDeclaration::default();
        inspection.activations.push(activation);
        let mut root = PluginRoot {
            root: "packages/app".into(),
            project_name: Some("app".into()),
            ..PluginRoot::default()
        };
        root.field_provenance.push(FieldProvenance {
            field: "tasks.app#build.cache.enabled".into(),
            tier: "emitted".into(),
            winner: "p".into(),
            overridden: vec![OverriddenContributorInfo {
                contributor: "q".into(),
                file: Some("base.omni.yaml".into()),
            }],
            overridden_omitted: 1,
            masked_by_explicit: true,
        });
        inspection.roots.push(root);

        let value =
            serde_json::to_value(PluginInspectionView::from(&inspection))
                .unwrap();
        assert_eq!(
            value["activations"][0]["dependencies"][0]["declared"]["claims"],
            true
        );
        assert_eq!(
            value["activations"][0]["dependencies"][0]["effective"]["contributions"],
            true
        );
        assert_eq!(
            value["roots"][0]["field_provenance"][0]["overridden"][0]["file"],
            "base.omni.yaml"
        );
        assert_eq!(
            value["roots"][0]["field_provenance"][0]["masked_by_explicit"],
            true
        );
        assert_eq!(value["omitted"]["activations"], 3);
        assert_eq!(value["omitted"]["provenance_paths"], 2);
        assert_eq!(
            value["activations"][0]["declared_scopes"],
            serde_json::json!([])
        );
    }

    #[test]
    fn redaction_only_and_all_keep_their_boundaries() {
        let only: omni_configurations::WorkspaceConfiguration =
            serde_json::from_value(serde_json::json!({
                "projects": ["packages/*"],
                "redact": {"inputs": {"only": ["scripts"]}},
                "plugins": [{
                    "source": "builtin",
                    "name": "@omni/javascript",
                    "modules": {
                        "project_discovery": {
                            "options": {"scripts": {"exclude": {"append": ["1"]}, "flag": true, "count": 1}}
                        }
                    }
                }]
            }))
            .unwrap();
        let redactor = report_redactor_for(&only).unwrap();
        assert_eq!(redactor.redact("1"), "<redacted>");
        assert_eq!(redactor.redact("true"), "<redacted>");
        assert_eq!(redactor.redact("abc"), "abc");

        let all: omni_configurations::WorkspaceConfiguration =
            serde_json::from_value(serde_json::json!({
                "projects": ["packages/*"],
                "redact": {"inputs": {"all": true}},
                "plugins": [{
                    "source": "builtin",
                    "name": "@omni/javascript",
                    "modules": {
                        "project_discovery": {
                            "options": {"scripts": {"exclude": {"append": ["abcd", "abc"]}, "flag": true, "count": 1}}
                        }
                    }
                }]
            }))
            .unwrap();
        let redactor = report_redactor_for(&all).unwrap();
        assert_eq!(redactor.redact("abc"), "abc");
        assert_eq!(redactor.redact("1"), "1");
        assert_eq!(redactor.redact("abcd"), "<redacted>");
        assert_eq!(redactor.redact("true"), "<redacted>");
    }

    #[test]
    fn selected_url_prefix_does_not_leave_userinfo() {
        let workspace: omni_configurations::WorkspaceConfiguration =
            serde_json::from_value(serde_json::json!({
                "projects": ["packages/*"],
                "redact": {"inputs": {"only": ["scripts"]}},
                "plugins": [{
                    "source": "builtin",
                    "name": "@omni/javascript",
                    "modules": {
                        "project_discovery": {
                            "options": {"scripts": {"exclude": {"append": ["https://"]}}}
                        }
                    }
                }]
            }))
            .unwrap();
        let redactor = report_redactor_for(&workspace).unwrap();
        let value = redact_locator("https://user:pw@example.test/x", &redactor);
        assert!(!value.contains("user:pw"));
        assert!(!value.contains("pw@"));
    }

    #[test]
    fn selected_url_is_masked_before_userinfo_rewriting() {
        let workspace: omni_configurations::WorkspaceConfiguration =
            serde_json::from_value(serde_json::json!({
                "projects": ["packages/*"],
                "redact": {"inputs": {"only": ["scripts"]}},
                "plugins": [{
                    "source": "builtin",
                    "name": "@omni/javascript",
                    "modules": {
                        "project_discovery": {
                            "options": {"scripts": {"exclude": {"append": [
                                "https://user:pw@example.test/repo?token=private"
                            ]}}}
                        }
                    }
                }]
            }))
            .unwrap();
        let redactor = report_redactor_for(&workspace).unwrap();
        let value = redact_locator(
            "see https://user:pw@example.test/repo?token=private now",
            &redactor,
        );
        assert_eq!(value, "see <redacted> now");
    }

    #[test]
    fn selected_prefix_inside_userinfo_does_not_leave_password() {
        let workspace: omni_configurations::WorkspaceConfiguration =
            serde_json::from_value(serde_json::json!({
                "projects": ["packages/*"],
                "redact": {"inputs": {"only": ["scripts"]}},
                "plugins": [{
                    "source": "builtin",
                    "name": "@omni/javascript",
                    "modules": {
                        "project_discovery": {
                            "options": {"scripts": {"exclude": {"append": ["https://user"]}}}
                        }
                    }
                }]
            }))
            .unwrap();
        let redactor = report_redactor_for(&workspace).unwrap();
        let value = redact_locator("https://user:pw@example.test/x", &redactor);
        assert!(!value.contains("pw@"));
        assert!(!value.contains("user:pw"));
        let partial =
            redact_locator("https://user:pw@example.test/x", &redactor);
        assert!(!partial.contains("pw@"));
    }

    #[test]
    fn selected_prefix_after_userinfo_colon_does_not_leak_password() {
        let workspace: omni_configurations::WorkspaceConfiguration =
            serde_json::from_value(serde_json::json!({
                "projects": ["packages/*"],
                "redact": {"inputs": {"only": ["scripts"]}},
                "plugins": [{
                    "source": "builtin",
                    "name": "@omni/javascript",
                    "modules": {
                        "project_discovery": {
                            "options": {"scripts": {"exclude": {"append": ["https://user:"]}}}
                        }
                    }
                }]
            }))
            .unwrap();
        let redactor = report_redactor_for(&workspace).unwrap();
        assert_eq!(
            redact_bare_credentials("url=<redacted>pw@example.test/x", true),
            "<redacted>@example.test/x"
        );
        for input in [
            "url=https://user:pw@example.test/x",
            "<https://user:pw@example.test/x>",
        ] {
            let policy = redactor.redact(input).into_owned();
            assert_ne!(policy, input, "policy did not match: {policy}");
            let value = redact_locator(input, &redactor);
            assert!(!value.contains("pw@"), "{value}");
        }
    }

    #[test]
    fn overlapping_at_signs_do_not_panic() {
        let workspace: omni_configurations::WorkspaceConfiguration =
            serde_json::from_value(serde_json::json!({
                "projects": ["packages/*"],
                "redact": {"inputs": {"all": true}}
            }))
            .unwrap();
        let redactor = report_redactor_for(&workspace).unwrap();
        for input in ["a:b@@c", "a:b@c:d@e", "https://user:pw@@host"] {
            let value = redact_locator(input, &redactor);
            assert!(!value.contains("pw@"), "{value}");
        }
    }

    #[test]
    fn scheme_less_and_nested_url_credentials_are_masked() {
        let workspace: omni_configurations::WorkspaceConfiguration =
            serde_json::from_value(serde_json::json!({
                "projects": ["packages/*"],
                "redact": {"inputs": {"only": ["scripts"]}},
                "plugins": [{
                    "source": "builtin",
                    "name": "@omni/javascript",
                    "modules": {
                        "project_discovery": {
                            "options": {"scripts": {"exclude": {"append": ["user:"]}}}
                        }
                    }
                }]
            }))
            .unwrap();
        let redactor = report_redactor_for(&workspace).unwrap();
        for input in ["user:pw@example.test/x", "url=user:pw@example.test/x"] {
            let value = redact_locator(input, &redactor);
            assert!(!value.contains("pw@"), "{value}");
        }

        let nested: omni_configurations::WorkspaceConfiguration =
            serde_json::from_value(serde_json::json!({
                "projects": ["packages/*"],
                "redact": {"inputs": {"only": ["scripts"]}},
                "plugins": [{
                    "source": "builtin",
                    "name": "@omni/javascript",
                    "modules": {
                        "project_discovery": {
                            "options": {"scripts": {"exclude": {"append": ["https://user:"]}}}
                        }
                    }
                }]
            }))
            .unwrap();
        let redactor = report_redactor_for(&nested).unwrap();
        let value = redact_locator("http://a/https://user:pw@host", &redactor);
        assert!(!value.contains("pw@"), "{value}");
    }

    #[test]
    fn url_path_credentials_are_not_mistaken_for_masked_userinfo() {
        let workspace: omni_configurations::WorkspaceConfiguration =
            serde_json::from_value(serde_json::json!({
                "projects": ["packages/*"],
                "redact": {"inputs": {"only": ["scripts"]}},
                "plugins": [{
                    "source": "builtin",
                    "name": "@omni/javascript",
                    "modules": {
                        "project_discovery": {
                            "options": {"scripts": {"exclude": {"append": ["SECRET"]}}}
                        }
                    }
                }]
            }))
            .unwrap();
        let redactor = report_redactor_for(&workspace).unwrap();
        let value = redact_locator("http://a/user:pwSECRET@host", &redactor);
        assert!(!value.contains("user:pw"), "{value}");

        let nested: omni_configurations::WorkspaceConfiguration =
            serde_json::from_value(serde_json::json!({
                "projects": ["packages/*"],
                "redact": {"inputs": {"only": ["scripts"]}},
                "plugins": [{
                    "source": "builtin",
                    "name": "@omni/javascript",
                    "modules": {
                        "project_discovery": {
                            "options": {"scripts": {"exclude": {"append": ["https://user:", "SECRET"]}}}
                        }
                    }
                }]
            }))
            .unwrap();
        let redactor = report_redactor_for(&nested).unwrap();
        let value =
            redact_locator("http://a/https://user:pwSECRET@host", &redactor);
        assert!(!value.contains("pw"), "{value}");
    }

    #[test]
    fn credentials_before_a_masked_nested_url_are_masked() {
        let workspace: omni_configurations::WorkspaceConfiguration =
            serde_json::from_value(serde_json::json!({
                "projects": ["packages/*"],
                "redact": {"inputs": {"all": true}}
            }))
            .unwrap();
        let redactor = report_redactor_for(&workspace).unwrap();
        for input in [
            "http://a/user:pw/https://user2:pw2@host",
            "user:pwhttps://user2:pw2@host",
        ] {
            let value = redact_locator(input, &redactor);
            assert!(!value.contains("user:pw"), "{value}");
            assert!(!value.contains("pw2@"), "{value}");
        }
    }

    #[test]
    fn notice_message_and_path_are_redacted() {
        let workspace: omni_configurations::WorkspaceConfiguration =
            serde_json::from_value(serde_json::json!({
                "projects": ["packages/*"],
                "redact": {"inputs": {"only": ["scripts"]}},
                "plugins": [{
                    "source": "builtin",
                    "name": "@omni/javascript",
                    "modules": {
                        "project_discovery": {
                            "options": {"scripts": {"exclude": {"append": ["s3"]}}}
                        }
                    }
                }]
            }))
            .unwrap();
        let redactor = report_redactor_for(&workspace).unwrap();
        let mut notice = PluginNoticeView {
            code: "workspace.plugin_unmatched".into(),
            severity: "warning".into(),
            message: "s3".into(),
            activation: None,
            hook: None,
            root: None,
            path: Some("s3/base.omni.yaml".into()),
            count: 1,
        };
        redact_notice(&mut notice, &redactor);
        assert_eq!(notice.message, "<redacted>");
        assert_eq!(notice.path.as_deref(), Some("<redacted>/base.omni.yaml"));
    }

    #[test]
    fn cache_view_redacts_messages_and_files() {
        use omni_task_executor::{
            CacheEnabledProvenance, CacheInspection, CacheStatus,
            InspectedContradiction, InspectedTask, OverriddenContributor,
        };
        let mut view = bounded_cache_inspection(
            std::path::Path::new("/workspace"),
            CacheInspection {
                tasks: vec![InspectedTask {
                    task: "app#build".into(),
                    status: CacheStatus::Eligible,
                    cache_enabled_source: "task-explicit".into(),
                    condition_unevaluated: false,
                    cache_enabled_provenance: CacheEnabledProvenance {
                        scope: Some("task".into()),
                        declared_by: Some("p".into()),
                        file: Some(std::path::PathBuf::from(
                            "s3/winning.omni.yaml",
                        )),
                        overridden: vec![OverriddenContributor {
                            contributor: "q".into(),
                            file: Some(std::path::PathBuf::from(
                                "s3/base.omni.yaml",
                            )),
                        }],
                    },
                }],
                contradictions: vec![InspectedContradiction {
                    dependent: "app#a".into(),
                    dependent_source: "task-explicit".into(),
                    dependent_file: None,
                    dependency: "app#b".into(),
                    dependency_source: "task-explicit".into(),
                    dependency_file: None,
                    message: "s3".into(),
                }],
                unevaluated_conditions: vec![],
            },
        );
        let workspace: omni_configurations::WorkspaceConfiguration =
            serde_json::from_value(serde_json::json!({
                "projects": ["packages/*"],
                "redact": {"inputs": {"only": ["scripts"]}},
                "plugins": [{
                    "source": "builtin",
                    "name": "@omni/javascript",
                    "modules": {
                        "project_discovery": {
                            "options": {"scripts": {"exclude": {"append": ["s3"]}}}
                        }
                    }
                }]
            }))
            .unwrap();
        let redactor = report_redactor_for(&workspace).unwrap();
        view.redact(&redactor);
        assert_eq!(view.contradictions[0].message, "<redacted>");
        assert_eq!(
            view.tasks[0].cache_enabled_provenance.file.as_deref(),
            Some("<redacted>/winning.omni.yaml")
        );
        assert_eq!(
            view.tasks[0].cache_enabled_provenance.overridden[0]
                .file
                .as_deref(),
            Some("<redacted>/base.omni.yaml")
        );
    }

    #[test]
    fn inspection_view_redacts_locators_and_user_text() {
        let mut view = PluginInspectionView::from(
            &omni_context::plugin_inspection::PluginInspection::default(),
        );
        view.activations.push(PluginActivationView {
            effective_id: "p".into(),
            canonical_name: "p".into(),
            version: "1".into(),
            runtime: "native".into(),
            artifact: Some(ArtifactView {
                manifest_digest: "d".into(),
                modules: vec![],
                entry: "https://user:secret@example.com/plugin".into(),
            }),
            negotiated_api: None,
            required: false,
            declared_scopes: vec![],
            declared_scopes_error: Some("s3".into()),
            declared: ModuleDeclarationView {
                package_systems: PackageSystemsView {
                    publishes: vec![],
                    consumes: vec![],
                },
                claims: ClaimKindsView {
                    publishes: vec![],
                    consumes: vec![],
                },
            },
            effective: ModuleDeclarationView {
                package_systems: PackageSystemsView {
                    publishes: vec![],
                    consumes: vec![],
                },
                claims: ClaimKindsView {
                    publishes: vec![],
                    consumes: vec![],
                },
            },
            dependencies: vec![],
            assigned_root_count: 0,
            inference_cache: InferenceCacheView {
                eligible: true,
                reason: None,
            },
        });
        view.roots.push(PluginRootView {
            root: "packages/app".into(),
            project_name: Some("app".into()),
            dispositions: vec![],
            field_provenance: vec![FieldProvenanceView {
                field: "tasks.app#build.cache.enabled".into(),
                tier: "emitted".into(),
                winner: "p".into(),
                overridden: vec![OverriddenContributorView {
                    contributor: "q".into(),
                    file: Some("s3/base.omni.yaml".into()),
                }],
                overridden_omitted: 0,
                masked_by_explicit: false,
            }],
            apply_skips: vec![ApplySkipView {
                activation: "p".into(),
                file: Some("s3/apply.omni.yaml".into()),
                task: "app#build".into(),
                reference: Some("s3".into()),
                reason: "unmatched".into(),
            }],
        });
        let workspace: omni_configurations::WorkspaceConfiguration =
            serde_json::from_value(serde_json::json!({
                "projects": ["packages/*"],
                "redact": {"inputs": {"only": ["scripts"]}},
                "plugins": [{
                    "source": "builtin",
                    "name": "@omni/javascript",
                    "modules": {
                        "project_discovery": {
                            "options": {"scripts": {"exclude": {"append": ["s3"]}}}
                        }
                    }
                }]
            }))
            .unwrap();
        let redactor = report_redactor_for(&workspace).unwrap();
        view.redact(&redactor);
        assert_eq!(
            view.activations[0].artifact.as_ref().unwrap().entry,
            "https://<redacted>@example.com/plugin"
        );
        assert_eq!(
            view.activations[0].declared_scopes_error.as_deref(),
            Some("<redacted>")
        );
        assert_eq!(
            view.roots[0].field_provenance[0].overridden[0]
                .file
                .as_deref(),
            Some("<redacted>/base.omni.yaml")
        );
        assert_eq!(
            view.roots[0].apply_skips[0].file.as_deref(),
            Some("<redacted>/apply.omni.yaml")
        );
        assert_eq!(
            view.roots[0].apply_skips[0].reference.as_deref(),
            Some("<redacted>")
        );
        assert_eq!(
            plugin_list_entries(&view)[0].artifact_entry.as_deref(),
            Some("https://<redacted>@example.com/plugin")
        );
    }

    #[test]
    fn task_cache_bounds_paths_and_contradictions() {
        use omni_task_executor::{
            CacheEnabledProvenance, CacheInspection, CacheStatus,
            InspectedContradiction, InspectedTask, OverriddenContributor,
        };
        let tasks = (0..300)
            .map(|index| InspectedTask {
                task: format!("app#t{index}"),
                status: CacheStatus::Eligible,
                cache_enabled_source: "task-explicit".into(),
                condition_unevaluated: false,
                cache_enabled_provenance: CacheEnabledProvenance {
                    scope: Some("task".into()),
                    declared_by: Some("p".into()),
                    file: Some(std::path::PathBuf::from(
                        "C:\\outside\\project.omni.yaml",
                    )),
                    overridden: (0..18)
                        .map(|i| OverriddenContributor {
                            contributor: format!("c{i}"),
                            file: Some(std::path::PathBuf::from(
                                "packages/app/project.omni.yaml",
                            )),
                        })
                        .collect(),
                },
            })
            .collect();
        let inspection = CacheInspection {
            tasks,
            contradictions: (0..65)
                .map(|i| InspectedContradiction {
                    dependent: format!("a{i}"),
                    dependent_source: "task-explicit".into(),
                    dependent_file: None,
                    dependency: "b".into(),
                    dependency_source: "task-explicit".into(),
                    dependency_file: None,
                    message: "m".into(),
                })
                .collect(),
            unevaluated_conditions: (0..65).map(|i| format!("t{i}")).collect(),
        };
        let view = bounded_cache_inspection(
            std::path::Path::new("/workspace"),
            inspection,
        );
        assert_eq!(view.tasks.len(), 256);
        assert_eq!(view.contradictions.len(), 64);
        assert_eq!(view.unevaluated_conditions.len(), 64);
        assert_eq!(view.omitted.tasks, 44);
        assert_eq!(view.omitted.contradictions, 1);
        assert_eq!(view.omitted.unevaluated_conditions, 1);
        assert_eq!(view.omitted.paths, 256);
        let provenance = &view.tasks[0].cache_enabled_provenance;
        assert_eq!(provenance.overridden.len(), 16);
        assert_eq!(provenance.overridden_omitted, 2);
        assert!(provenance.file.is_none());
        assert_eq!(
            provenance.overridden[0].file.as_deref(),
            Some("packages/app/project.omni.yaml")
        );
    }

    #[cfg(windows)]
    #[test]
    fn cache_view_normalizes_windows_paths_inside_the_root() {
        use omni_task_executor::{
            CacheEnabledProvenance, CacheInspection, CacheStatus,
            InspectedTask, OverriddenContributor,
        };
        let inspection = CacheInspection {
            tasks: vec![InspectedTask {
                task: "app#build".into(),
                status: CacheStatus::Eligible,
                cache_enabled_source: "task-explicit".into(),
                condition_unevaluated: false,
                cache_enabled_provenance: CacheEnabledProvenance {
                    scope: Some("task".into()),
                    declared_by: Some("p".into()),
                    file: Some(std::path::PathBuf::from(
                        r"C:\ws\packages\app\project.omni.yaml",
                    )),
                    overridden: vec![OverriddenContributor {
                        contributor: "c".into(),
                        file: Some(std::path::PathBuf::from(
                            r"\\srv\share\ws\base.omni.yaml",
                        )),
                    }],
                },
            }],
            contradictions: vec![],
            unevaluated_conditions: vec![],
        };
        let view = bounded_cache_inspection(
            std::path::Path::new(r"C:\ws"),
            inspection,
        );
        let provenance = &view.tasks[0].cache_enabled_provenance;
        assert_eq!(
            provenance.file.as_deref(),
            Some("packages/app/project.omni.yaml")
        );
        assert!(provenance.overridden[0].file.is_none());
        assert_eq!(view.omitted.paths, 1);
    }
}

#[cfg(all(test, feature = "plugin-native-builtins", not(target_os = "macos")))]
mod tests {
    use omni_context::{Context, ContextSys};
    use omni_tracing_subscriber::TracingConfig;

    use super::*;

    fn write(root: &std::path::Path, path: &str, contents: &str) {
        let path = root.join(path);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, contents).unwrap();
    }

    async fn loaded<TSys: ContextSys>(
        sys: TSys,
        root: &std::path::Path,
    ) -> omni_context::LoadedContext<TSys> {
        Context::new(
            sys,
            "dev",
            root,
            false,
            "workspace.omni.yaml",
            None,
            &TracingConfig::disabled(),
        )
        .unwrap()
        .with_builtin_plugin_discovery()
        .unwrap()
        .into_loaded_definitions_only_publishing()
        .await
        .unwrap()
    }

    #[cfg(not(target_os = "macos"))]
    #[tokio::test]
    async fn list_and_inspect_report_the_builtin_activation() {
        let tmp = tempfile::tempdir().unwrap();
        write(
            tmp.path(),
            "workspace.omni.yaml",
            "projects:\n  - packages/*\nplugins:\n  - source: builtin\n    name: \"@omni/javascript\"\n",
        );
        write(
            tmp.path(),
            "package.json",
            r#"{"workspaces":["packages/*"],"packageManager":"pnpm@9.1.0"}"#,
        );
        write(tmp.path(), "packages/app/package.json", r#"{"name":"app"}"#);

        let loaded = loaded(system_traits::impls::RealSys, tmp.path()).await;
        let list =
            handle_plugin_list(&loaded, PluginListRequest::default()).unwrap();
        assert_eq!(list.availability, PluginAvailability::Available);
        let entry = list
            .plugins
            .iter()
            .find(|entry| entry.effective_id == "@omni/javascript")
            .expect("javascript activation");
        assert_eq!(entry.canonical_name, "@omni/javascript");
        assert!(entry.artifact_manifest_digest.is_some());
        assert_eq!(entry.negotiated_api.as_deref(), Some("0.1.0"));

        let response =
            handle_plugin_inspect(&loaded, PluginInspectRequest::default())
                .unwrap();
        assert_eq!(response.availability, PluginAvailability::Available);
        let inspection = response.inspection.expect("inspection");
        assert!(
            inspection
                .activations
                .iter()
                .any(|activation| activation.effective_id == "@omni/javascript")
        );
        let filtered = handle_plugin_inspect(
            &loaded,
            PluginInspectRequest {
                activation: Some("@omni/javascript".into()),
            },
        )
        .unwrap();
        assert_eq!(filtered.inspection.unwrap().activations.len(), 1);
        assert!(
            handle_plugin_inspect(
                &loaded,
                PluginInspectRequest {
                    activation: Some("missing".into()),
                }
            )
            .is_err()
        );
    }

    #[cfg(not(target_os = "macos"))]
    #[tokio::test]
    async fn inspection_load_does_not_replace_the_environment_load() {
        let tmp = tempfile::tempdir().unwrap();
        #[cfg(windows)]
        let (probe, task) = ("cmd /C type nul > envmarker", "cmd /C echo ok");
        #[cfg(not(windows))]
        let (probe, task) = ("touch envmarker", "echo ok");
        write(
            tmp.path(),
            "workspace.omni.yaml",
            &format!(
                "projects:\n  - projects/**\nenv:\n  vars:\n    PROBE: \"$({probe})\"\nplugins:\n  - source: builtin\n    name: \"@omni/javascript\"\n"
            ),
        );
        write(
            tmp.path(),
            "projects/app/project.omni.yaml",
            &format!("name: app\ntasks:\n  build:\n    exec: {task}\n"),
        );
        let ctx = Context::new(
            system_traits::impls::RealSys,
            "dev",
            tmp.path(),
            false,
            "workspace.omni.yaml",
            None,
            &TracingConfig::disabled(),
        )
        .unwrap()
        .with_builtin_plugin_discovery()
        .unwrap();
        let api =
            crate::OmniApi::new_with_sys(ctx, omni_messages::NoopSubscriber);
        api.plugin_inspect(PluginInspectRequest::default())
            .await
            .unwrap();
        assert!(
            !tmp.path().join("envmarker").exists(),
            "inspection must not evaluate environment values"
        );
        api.task_run(crate::TaskRunRequest {
            tasks: vec!["build".into()],
            ..Default::default()
        })
        .await
        .unwrap();
        assert!(
            tmp.path().join("envmarker").exists(),
            "task_run still evaluates the environment after inspection"
        );
    }

    #[tokio::test]
    async fn availability_reports_no_runtime_and_not_published() {
        let tmp = tempfile::tempdir().unwrap();
        write(
            tmp.path(),
            "workspace.omni.yaml",
            "projects:\n  - packages/*\nplugins:\n  - source: builtin\n    name: \"@omni/javascript\"\n",
        );
        write(
            tmp.path(),
            "package.json",
            r#"{"workspaces":["packages/*"],"packageManager":"pnpm@9.1.0"}"#,
        );
        write(tmp.path(), "packages/app/package.json", r#"{"name":"app"}"#);
        let no_runtime = Context::new(
            system_traits::impls::RealSys,
            "dev",
            tmp.path(),
            false,
            "workspace.omni.yaml",
            None,
            &TracingConfig::disabled(),
        )
        .unwrap()
        .into_loaded_definitions_only_publishing()
        .await
        .unwrap();
        let response =
            handle_plugin_inspect(&no_runtime, PluginInspectRequest::default())
                .unwrap();
        assert_eq!(response.availability, PluginAvailability::NoRuntime);
        assert!(response.inspection.is_none());
        assert!(response.task_cache.is_none());
        let filtered = handle_plugin_inspect(
            &no_runtime,
            PluginInspectRequest {
                activation: Some("x".into()),
            },
        )
        .unwrap();
        assert_eq!(filtered.availability, PluginAvailability::NoRuntime);
        assert!(filtered.inspection.is_none());

        let not_published = Context::new(
            system_traits::impls::RealSys,
            "dev",
            tmp.path(),
            false,
            "workspace.omni.yaml",
            None,
            &TracingConfig::disabled(),
        )
        .unwrap()
        .with_builtin_plugin_discovery()
        .unwrap()
        .into_loaded_definitions_only()
        .await
        .unwrap();
        let response = handle_plugin_inspect(
            &not_published,
            PluginInspectRequest::default(),
        )
        .unwrap();
        assert_eq!(response.availability, PluginAvailability::NotPublished);
        assert!(response.inspection.is_none());
        let filtered = handle_plugin_inspect(
            &not_published,
            PluginInspectRequest {
                activation: Some("x".into()),
            },
        )
        .unwrap();
        assert_eq!(filtered.availability, PluginAvailability::NotPublished);
    }

    #[cfg(not(target_os = "macos"))]
    #[tokio::test]
    async fn project_config_includes_plugins_only_when_requested() {
        let tmp = tempfile::tempdir().unwrap();
        write(
            tmp.path(),
            "workspace.omni.yaml",
            "projects:\n  - packages/*\nplugins:\n  - source: builtin\n    name: \"@omni/javascript\"\n",
        );
        write(
            tmp.path(),
            "package.json",
            r#"{"workspaces":["packages/*"],"packageManager":"pnpm@9.1.0"}"#,
        );
        write(tmp.path(), "packages/app/package.json", r#"{"name":"app"}"#);
        let ctx = Context::new(
            system_traits::impls::RealSys,
            "dev",
            tmp.path(),
            false,
            "workspace.omni.yaml",
            None,
            &TracingConfig::disabled(),
        )
        .unwrap()
        .with_builtin_plugin_discovery()
        .unwrap();
        let plain =
            crate::operations::project::handle_project_config_with_plugins(
                &ctx,
                crate::operations::project::ProjectSelector::Name("app".into()),
                false,
            )
            .await
            .unwrap();
        assert!(plain.plugins.is_none());
        let inspected =
            crate::operations::project::handle_project_config_with_plugins(
                &ctx,
                crate::operations::project::ProjectSelector::Name("app".into()),
                true,
            )
            .await
            .unwrap();
        let plugins = inspected.plugins.expect("plugin report");
        assert_eq!(plugins.availability, PluginAvailability::Available);
    }

    #[tokio::test]
    async fn repeated_inspection_loads_use_a_fresh_input_budget() {
        let tmp = tempfile::tempdir().unwrap();
        write(
            tmp.path(),
            "workspace.omni.yaml",
            "projects:\n  - packages/*\nplugins:\n  - source: builtin\n    name: \"@omni/javascript\"\n",
        );
        write(
            tmp.path(),
            "package.json",
            r#"{"workspaces":["packages/*"],"packageManager":"pnpm@9.1.0"}"#,
        );
        write(tmp.path(), "packages/app/package.json", r#"{"name":"app"}"#);
        let registrations = omni_plugin_builtins::registrations().unwrap();
        let ctx = Context::new(
            system_traits::impls::RealSys,
            "dev",
            tmp.path(),
            false,
            "workspace.omni.yaml",
            None,
            &TracingConfig::disabled(),
        )
        .unwrap()
        .with_plugin_discovery(
            registrations,
            omni_plugin_builtins::host_config(),
            omni_context::plugin_discovery::DiscoveryOptions {
                enable_inference_cache: true,
                input_limits: Some(omni_input_view::InputLimits {
                    max_operations: 50,
                    ..Default::default()
                }),
                ..Default::default()
            },
        )
        .unwrap();
        let api =
            crate::OmniApi::new_with_sys(ctx, omni_messages::NoopSubscriber);
        for _ in 0..3 {
            let response = api.plugin_list().await.unwrap();
            assert_eq!(response.availability, PluginAvailability::Available);
        }
    }

    #[tokio::test]
    async fn a_redacted_option_value_is_not_printed() {
        let tmp = tempfile::tempdir().unwrap();
        write(
            tmp.path(),
            "workspace.omni.yaml",
            "projects:\n  - packages/*\nredact:\n  inputs:\n    only: [scripts]\nplugins:\n  - source: builtin\n    name: \"@omni/javascript\"\n    modules:\n      project_discovery:\n        options:\n          scripts:\n            exclude:\n              append: [s3]\n",
        );
        write(
            tmp.path(),
            "package.json",
            r#"{"workspaces":["packages/*"],"packageManager":"pnpm@9.1.0"}"#,
        );
        write(tmp.path(), "packages/app/package.json", r#"{"name":"s3"}"#);

        let loaded = loaded(system_traits::impls::RealSys, tmp.path()).await;
        let redactor = report_redactor(&loaded).unwrap();
        assert_eq!(redactor.redact("s3"), "<redacted>");
        assert_eq!(redactor.redact("available"), "available");
    }
}
