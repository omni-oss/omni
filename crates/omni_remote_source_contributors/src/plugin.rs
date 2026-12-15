use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Arc,
};

use async_trait::async_trait;
use omni_configurations::{PluginSourceConfiguration, SourceConfig};
use omni_file_data_serde::{Format, ext_to_format, from_slice};
use omni_input_view::{
    AuthDecision, AuthError, Cancellation, InputAuthorizer, InputError,
    InputView, InputViewOptions, List, Read, SymlinkPolicy,
};
use omni_path_utils::WorkspacePath;
use omni_plugin_configurations::{
    ArtifactShapeError, ArtifactSourceIdentity, CapturedArtifact,
    CapturedBytes, PluginManifest, normalize_artifact_relative,
    validate_plugin_entries,
};
use omni_remote_source::{
    InstallOptions, RemoteSource, RemoteSourceContributor, RemoteSourceRef,
    lease::LeaseSet,
    manager::RemoteSourceManager,
    refs::{RefSetData, RefSetDataV1_0_0},
    sys::RemoteSourceSys,
};

use crate::error::{PluginSourceError, PluginSourceErrorInner};

/// One resolved enabled plugin activation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginDescriptor {
    pub activation_index: usize,
    pub effective_id: String,
    pub canonical_name: String,
    pub locator: String,
    pub kind: PluginDescriptorKind,
}

/// What resolved an activation: a compiled builtin or a captured external
/// artifact.
// The external payload is the whole point of the descriptor, so it is kept
// inline rather than boxed.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PluginDescriptorKind {
    Builtin,
    External {
        source: PluginArtifactSource,
        manifest: PluginManifest,
        artifact: CapturedArtifact,
    },
}

/// The resolved source of an external plugin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PluginArtifactSource {
    Local {
        path: PathBuf,
    },
    Git {
        /// The materialized checkout and the pin that fixes its content.
        reference: RemoteSourceRef,
        /// Normalized artifact-relative subdirectory; `None` is the root.
        subdir: Option<String>,
    },
}

impl PluginArtifactSource {
    /// The source component used by the host's artifact identity.
    pub fn identity(&self) -> ArtifactSourceIdentity {
        match self {
            Self::Local { .. } => ArtifactSourceIdentity::Local,
            Self::Git { reference, subdir } => ArtifactSourceIdentity::Git {
                pin: reference.pin.clone(),
                subdir: subdir.clone(),
            },
        }
    }
}

/// The descriptors and complete reference set from one resolution pass.
#[derive(Debug, Clone)]
pub struct PluginSources {
    pub descriptors: Vec<PluginDescriptor>,
    pub refs: Vec<RemoteSourceRef>,
}

/// Resolves enabled plugin activations from already-loaded workspace config.
///
/// It never constructs a host or runs plugin code. The contributor uses it for
/// installation; a future loader or P13 keeps the descriptors.
pub struct PluginSourceResolver {
    entries: Vec<PluginSourceConfiguration>,
    workspace_root: PathBuf,
    #[cfg(test)]
    after_materialize: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl PluginSourceResolver {
    pub fn new(
        entries: Vec<PluginSourceConfiguration>,
        workspace_root: impl Into<PathBuf>,
    ) -> Self {
        Self {
            entries,
            workspace_root: workspace_root.into(),
            #[cfg(test)]
            after_materialize: None,
        }
    }

    #[cfg(test)]
    fn with_after_materialize(
        mut self,
        hook: Arc<dyn Fn() + Send + Sync>,
    ) -> Self {
        self.after_materialize = Some(hook);
        self
    }

    pub async fn resolve<TSys>(
        &self,
        manager: &RemoteSourceManager<TSys>,
        options: &InstallOptions,
        leases: &LeaseSet,
    ) -> Result<PluginSources, PluginSourceError>
    where
        TSys: RemoteSourceSys + Send + Sync,
    {
        self.resolve_with(manager, options, leases, None, None)
            .await
    }

    /// Resolve only sources already installed in the shared store. Never
    /// fetches or writes the lockfile; an absent pin, tree or
    /// `refs/plugin.json` membership returns an error naming
    /// `omni remote-sources install --plugins`.
    pub async fn resolve_installed<TSys>(
        &self,
        manager: &RemoteSourceManager<TSys>,
        refs_path: &Path,
        leases: &LeaseSet,
    ) -> Result<PluginSources, PluginSourceError>
    where
        TSys: RemoteSourceSys + Send + Sync,
    {
        let needs_refs = self.entries.iter().any(|entry| {
            entry.is_enabled()
                && matches!(
                    entry,
                    PluginSourceConfiguration::External(SourceConfig::Git(_))
                )
        });
        let refs = if needs_refs {
            Some(read_installed_refs(refs_path)?)
        } else {
            None
        };
        self.resolve_with(
            manager,
            &InstallOptions::default(),
            leases,
            refs,
            None,
        )
        .await
    }

    /// Like [`Self::resolve_installed`], also observing a cancellation token
    /// for the blocking artifact capture.
    pub async fn resolve_installed_with_cancellation<TSys>(
        &self,
        manager: &RemoteSourceManager<TSys>,
        refs_path: &Path,
        leases: &LeaseSet,
        cancellation: &Cancellation,
    ) -> Result<PluginSources, PluginSourceError>
    where
        TSys: RemoteSourceSys + Send + Sync,
    {
        let needs_refs = self.entries.iter().any(|entry| {
            entry.is_enabled()
                && matches!(
                    entry,
                    PluginSourceConfiguration::External(SourceConfig::Git(_))
                )
        });
        let refs = if needs_refs {
            Some(read_installed_refs(refs_path)?)
        } else {
            None
        };
        self.resolve_with(
            manager,
            &InstallOptions::default(),
            leases,
            refs,
            Some(cancellation),
        )
        .await
    }

    async fn resolve_with<TSys>(
        &self,
        manager: &RemoteSourceManager<TSys>,
        options: &InstallOptions,
        leases: &LeaseSet,
        installed_refs: Option<RefSetDataV1_0_0>,
        cancellation: Option<&Cancellation>,
    ) -> Result<PluginSources, PluginSourceError>
    where
        TSys: RemoteSourceSys + Send + Sync,
    {
        validate_static_entries(&self.entries)?;
        validate_plugin_entries(&self.entries).map_err(|message| {
            PluginSourceError::new(
                PluginSourceErrorInner::InvalidConfiguration { message },
            )
        })?;

        let mut descriptors = Vec::new();
        let mut refs = Vec::new();
        let mut cache: Vec<(crate::StoreKey, crate::MaterializedSource)> =
            Vec::new();

        for (index, entry) in self.entries.iter().enumerate() {
            if !entry.is_enabled() {
                continue;
            }
            let locator = entry.locator();
            match entry {
                PluginSourceConfiguration::Builtin(builtin) => {
                    let effective_id = entry
                        .effective_id()
                        .unwrap_or(builtin.name.as_str())
                        .to_owned();
                    descriptors.push(PluginDescriptor {
                        activation_index: index,
                        effective_id,
                        canonical_name: builtin.name.clone(),
                        locator,
                        kind: PluginDescriptorKind::Builtin,
                    });
                }
                PluginSourceConfiguration::External(source) => {
                    let (source_info, root, prefix) = match source {
                        SourceConfig::Local(local) => {
                            let path = local.path.iter().next().ok_or_else(
                                || {
                                    PluginSourceError::new(
                                        PluginSourceErrorInner::InvalidConfiguration {
                                            message: "a plugin local source needs one path".into(),
                                        },
                                    )
                                },
                            )?;
                            let root = path_clean::clean(
                                self.workspace_root.join(path),
                            );
                            (
                                PluginArtifactSource::Local {
                                    path: root.clone(),
                                },
                                root,
                                None,
                            )
                        }
                        SourceConfig::Git(git) => {
                            let remote = crate::remote_source_for(source)
                                .expect("a git source is remote");
                            let subdir = match &git.extra.subdir {
                                Some(subdir) => Some(
                                    normalize_artifact_relative(subdir, "subdir")
                                        .map_err(|error| {
                                            PluginSourceError::new(
                                                PluginSourceErrorInner::PathEscapes {
                                                    field: "subdir".into(),
                                                    value: error.to_string(),
                                                },
                                            )
                                        })?,
                                ),
                                None => None,
                            };
                            let key = crate::store_key(&remote);
                            let materialized = match cache
                                .iter()
                                .find(|(known, _)| known == &key)
                            {
                                Some((_, materialized)) => materialized.clone(),
                                None => {
                                    let materialized = if installed_refs
                                        .is_some()
                                    {
                                        crate::installed_only_source(
                                            manager, &remote, leases,
                                        )
                                        .await
                                    } else {
                                        crate::materialize_source(
                                            manager,
                                            &remote,
                                            options.update,
                                            leases,
                                        )
                                        .await
                                    }
                                    .map_err(|source| {
                                        materialize_error(
                                            index, &locator, &remote, source,
                                        )
                                    })?;
                                    #[cfg(test)]
                                    if let Some(hook) = &self.after_materialize
                                    {
                                        hook();
                                    }
                                    cache.push((key, materialized.clone()));
                                    refs.push(materialized.reference.clone());
                                    materialized
                                }
                            };
                            if let Some(refs) = &installed_refs {
                                let spec = remote.spec();
                                let member = refs
                                    .sources
                                    .get(remote.kind())
                                    .and_then(|locators| {
                                        locators.get(&spec.locator)
                                    })
                                    .and_then(|selectors| {
                                        selectors.get(&spec.selector)
                                    })
                                    .is_some_and(|pin| {
                                        pin.pin.as_str()
                                            == materialized
                                                .reference
                                                .pin
                                                .as_str()
                                    });
                                if !member {
                                    return Err(not_installed(format!(
                                        "the {} source `{}` is not installed for this workspace; run `omni remote-sources install --plugins`",
                                        remote.kind(),
                                        spec.locator
                                    )));
                                }
                            }
                            (
                                PluginArtifactSource::Git {
                                    reference: materialized.reference,
                                    subdir: subdir.clone(),
                                },
                                materialized.root,
                                subdir,
                            )
                        }
                        SourceConfig::Registry(_) => {
                            unreachable!(
                                "registry sources are never constructed"
                            )
                        }
                    };

                    let (manifest, artifact) = capture_artifact(
                        index,
                        &locator,
                        &root,
                        prefix.as_deref(),
                        leases,
                        cancellation.cloned(),
                    )
                    .await?;
                    let effective_id = entry
                        .effective_id()
                        .unwrap_or(manifest.name.as_str())
                        .to_owned();
                    descriptors.push(PluginDescriptor {
                        activation_index: index,
                        effective_id,
                        canonical_name: manifest.name.clone(),
                        locator,
                        kind: PluginDescriptorKind::External {
                            source: source_info,
                            manifest,
                            artifact,
                        },
                    });
                }
            }
        }

        let mut ids: BTreeMap<&str, (usize, String)> = BTreeMap::new();
        for descriptor in &descriptors {
            if let Some((previous_index, previous_locator)) = ids.insert(
                descriptor.effective_id.as_str(),
                (
                    descriptor.activation_index,
                    descriptor_locator(descriptor, &self.entries),
                ),
            ) {
                return Err(PluginSourceError::new(
                    PluginSourceErrorInner::DuplicateId {
                        id: descriptor.effective_id.clone(),
                        first: format!(
                            "plugins[{previous_index}] ({previous_locator})"
                        ),
                        second: format!(
                            "plugins[{}] ({})",
                            descriptor.activation_index,
                            descriptor_locator(descriptor, &self.entries)
                        ),
                    },
                ));
            }
        }

        Ok(PluginSources { descriptors, refs })
    }

    #[cfg(test)]
    fn unique_git_sources(&self) -> Vec<RemoteSource> {
        let mut sources: Vec<RemoteSource> = Vec::new();
        let mut keys: Vec<crate::StoreKey> = Vec::new();
        for entry in &self.entries {
            if !entry.is_enabled() {
                continue;
            }
            let PluginSourceConfiguration::External(source) = entry else {
                continue;
            };
            let Some(remote) = crate::remote_source_for(source) else {
                continue;
            };
            let key = crate::store_key(&remote);
            if !keys.contains(&key) {
                keys.push(key);
                sources.push(remote);
            }
        }
        sources
    }
}

fn validate_static_entries(
    entries: &[PluginSourceConfiguration],
) -> Result<(), PluginSourceError> {
    let mut ids: BTreeMap<&str, (usize, String)> = BTreeMap::new();
    for (index, entry) in entries.iter().enumerate() {
        if !entry.is_enabled() {
            continue;
        }
        if let Some(id) = entry.effective_id()
            && let Some((previous_index, previous_locator)) =
                ids.insert(id, (index, entry.locator()))
        {
            return Err(PluginSourceError::new(
                PluginSourceErrorInner::DuplicateId {
                    id: id.to_owned(),
                    first: format!(
                        "plugins[{previous_index}] ({previous_locator})"
                    ),
                    second: format!("plugins[{index}] ({})", entry.locator()),
                },
            ));
        }
        if let PluginSourceConfiguration::External(SourceConfig::Git(git)) =
            entry
            && let Some(subdir) = &git.extra.subdir
        {
            normalize_artifact_relative(subdir, "subdir").map_err(|error| {
                PluginSourceError::new(PluginSourceErrorInner::PathEscapes {
                    field: "subdir".into(),
                    value: error.to_string(),
                })
            })?;
        }
    }
    Ok(())
}

fn descriptor_locator(
    descriptor: &PluginDescriptor,
    entries: &[PluginSourceConfiguration],
) -> String {
    entries[descriptor.activation_index].locator()
}

fn not_installed(message: impl Into<String>) -> PluginSourceError {
    PluginSourceError::new(PluginSourceErrorInner::NotInstalled {
        message: message.into(),
    })
}

fn read_installed_refs(
    path: &Path,
) -> Result<RefSetDataV1_0_0, PluginSourceError> {
    let bytes = std::fs::read(path).map_err(|error| {
        not_installed(format!(
            "plugin sources are not installed: cannot read references at {}: {error}; run `omni remote-sources install --plugins`",
            path.display()
        ))
    })?;
    let data: RefSetData =
        from_slice(&bytes, Format::Json).map_err(|error| {
            PluginSourceError::new(
                PluginSourceErrorInner::InvalidConfiguration {
                    message: format!(
                        "cannot parse plugin source references at {}: {error}",
                        path.display()
                    ),
                },
            )
        })?;
    let RefSetData::V1_0_0(data) = data;
    Ok(data)
}

fn materialize_error(
    index: usize,
    locator: &str,
    source: &RemoteSource,
    error: omni_remote_source::error::Error,
) -> PluginSourceError {
    PluginSourceError::new(PluginSourceErrorInner::Materialize {
        activation: format!("plugins[{index}]"),
        locator: format!("{} ({locator})", source.spec().locator),
        source: error,
    })
}

/// Materializes the workspace's enabled `git` plugin sources into the shared
/// store and returns their references.
pub struct PluginRemoteContributor {
    resolver: PluginSourceResolver,
}

impl PluginRemoteContributor {
    /// Build from the already-loaded workspace `plugins` list.
    pub fn new(
        entries: Vec<PluginSourceConfiguration>,
        workspace_root: impl Into<PathBuf>,
    ) -> Self {
        Self {
            resolver: PluginSourceResolver::new(entries, workspace_root),
        }
    }
}

#[async_trait]
impl<TSys> RemoteSourceContributor<TSys> for PluginRemoteContributor
where
    TSys: RemoteSourceSys + Send + Sync,
{
    fn id(&self) -> &'static str {
        "plugin"
    }

    async fn contribute(
        &self,
        manager: &RemoteSourceManager<TSys>,
        options: &InstallOptions,
        leases: &LeaseSet,
    ) -> eyre::Result<Vec<RemoteSourceRef>> {
        let sources = self.resolver.resolve(manager, options, leases).await?;
        Ok(sources.refs)
    }
}

struct InstallReadAuthorizer;

impl InputAuthorizer for InstallReadAuthorizer {
    fn authorize_read(
        &self,
        _path: &WorkspacePath,
    ) -> Result<AuthDecision, AuthError> {
        // Source installation is host-owned and is not hook execution. This
        // authorizer grants no plugin authority; containment still applies to
        // every read.
        Ok(AuthDecision::Allow)
    }
}

async fn capture_artifact(
    index: usize,
    locator: &str,
    root: &Path,
    prefix: Option<&str>,
    leases: &LeaseSet,
    cancellation: Option<Cancellation>,
) -> Result<(PluginManifest, CapturedArtifact), PluginSourceError> {
    let root = root.to_path_buf();
    let prefix = prefix.map(ToOwned::to_owned);
    let activation = format!("plugins[{index}]");
    let locator = locator.to_owned();
    let leases = leases.clone();
    tokio::task::spawn_blocking(move || {
        let _leases = leases;
        capture_artifact_blocking(
            &activation,
            &locator,
            &root,
            prefix.as_deref(),
            cancellation,
        )
    })
    .await
    .map_err(|error| {
        PluginSourceError::new(PluginSourceErrorInner::InvalidArtifact {
            message: format!("plugin capture task failed: {error}"),
        })
    })?
}

fn capture_artifact_blocking(
    activation: &str,
    locator: &str,
    root: &Path,
    prefix: Option<&str>,
    cancellation: Option<Cancellation>,
) -> Result<(PluginManifest, CapturedArtifact), PluginSourceError> {
    let cancellation = cancellation.unwrap_or_default();
    if cancellation.is_cancelled() {
        return Err(capture_error(
            activation,
            locator,
            root,
            InputError::Cancelled,
        ));
    }
    let manifest_view = InputView::open(root, view_options())
        .map_err(|source| capture_error(activation, locator, root, source))?;
    let prefix_path = match prefix {
        Some(prefix) => WorkspacePath::parse(prefix).map_err(|error| {
            PluginSourceError::new(
                PluginSourceErrorInner::InvalidConfiguration {
                    message: format!("invalid plugin subdir: {error}"),
                },
            )
        })?,
        None => WorkspacePath::root(),
    };
    let listing = manifest_view
        .list(&prefix_path, &cancellation)
        .map_err(|source| capture_error(activation, locator, root, source))?;
    let List::Found(listing) = listing else {
        return Err(PluginSourceError::new(
            PluginSourceErrorInner::ManifestMissing {
                activation: activation.to_owned(),
                locator: locator.to_owned(),
                root: root.display().to_string(),
            },
        ));
    };

    let names: Vec<String> = listing
        .entries
        .into_iter()
        .filter(|(name, _)| is_plugin_manifest(name))
        .map(|(name, _)| name)
        .collect();
    match names.as_slice() {
        [] => Err(PluginSourceError::new(
            PluginSourceErrorInner::ManifestMissing {
                activation: activation.to_owned(),
                locator: locator.to_owned(),
                root: root.display().to_string(),
            },
        )),
        [name] => {
            let manifest_relative =
                WorkspacePath::parse(name).map_err(|error| {
                    PluginSourceError::new(
                        PluginSourceErrorInner::InvalidConfiguration {
                            message: format!("invalid manifest name: {error}"),
                        },
                    )
                })?;
            let manifest_path = join_workspace_path(&prefix_path, name)?;
            let Read::Found(manifest_bytes) =
                manifest_view.read(&manifest_path, &cancellation).map_err(
                    |source| capture_error(activation, locator, root, source),
                )?
            else {
                return Err(PluginSourceError::new(
                    PluginSourceErrorInner::ManifestMissing {
                        activation: activation.to_owned(),
                        locator: locator.to_owned(),
                        root: root.display().to_string(),
                    },
                ));
            };
            let format =
                ext_to_format(Path::new(name).extension().unwrap_or_default())
                    .map_err(|source| {
                        PluginSourceError::new(
                            PluginSourceErrorInner::ManifestParse {
                                path: name.clone(),
                                message: source.to_string(),
                            },
                        )
                    })?;
            let manifest: PluginManifest = if format == Format::Json {
                serde_json::from_slice(&manifest_bytes).map_err(|error| {
                    PluginSourceError::new(
                        PluginSourceErrorInner::ManifestParse {
                            path: name.clone(),
                            message: error.to_string(),
                        },
                    )
                })?
            } else {
                from_slice(&manifest_bytes, format).map_err(|error| {
                    PluginSourceError::new(
                        PluginSourceErrorInner::ManifestParse {
                            path: name.clone(),
                            message: error.to_string(),
                        },
                    )
                })?
            };
            let entry = normalize_artifact_relative(&manifest.entry, "entry")
                .map_err(|error| {
                PluginSourceError::new(PluginSourceErrorInner::PathEscapes {
                    field: "entry".into(),
                    value: error.to_string(),
                })
            })?;
            manifest.validate().map_err(|source| {
                PluginSourceError::new(
                    PluginSourceErrorInner::ManifestInvalid {
                        path: name.clone(),
                        source,
                    },
                )
            })?;
            let entry_path = join_workspace_path(&prefix_path, &entry)?;
            let entry_relative =
                WorkspacePath::parse(&entry).map_err(|error| {
                    PluginSourceError::new(
                        PluginSourceErrorInner::PathEscapes {
                            field: "entry".into(),
                            value: error.to_string(),
                        },
                    )
                })?;
            let module_view =
                InputView::open(root, view_options()).map_err(|source| {
                    capture_error(activation, locator, root, source)
                })?;
            let Read::Found(entry_bytes) =
                module_view.read(&entry_path, &cancellation).map_err(
                    |source| capture_error(activation, locator, root, source),
                )?
            else {
                return Err(PluginSourceError::new(
                    PluginSourceErrorInner::EntryMissing {
                        activation: activation.to_owned(),
                        locator: locator.to_owned(),
                        entry,
                        root: root.display().to_string(),
                    },
                ));
            };
            let modules = BTreeMap::from([(
                entry_relative.clone(),
                CapturedBytes::new(entry_bytes),
            )]);
            let artifact = CapturedArtifact::new(
                manifest_relative,
                CapturedBytes::new(manifest_bytes),
                entry_relative,
                modules,
            )
            .map_err(|error: ArtifactShapeError| {
                PluginSourceError::new(
                    PluginSourceErrorInner::InvalidArtifact {
                        message: error.to_string(),
                    },
                )
            })?;
            Ok((manifest, artifact))
        }
        _ => Err(PluginSourceError::new(
            PluginSourceErrorInner::ManifestAmbiguous {
                activation: activation.to_owned(),
                locator: locator.to_owned(),
                root: root.display().to_string(),
                manifests: names,
            },
        )),
    }
}

fn view_options() -> InputViewOptions {
    InputViewOptions {
        authorizer: Arc::new(InstallReadAuthorizer),
        symlinks: SymlinkPolicy::Reject,
    }
}

fn capture_error(
    activation: &str,
    locator: &str,
    root: &Path,
    source: InputError,
) -> PluginSourceError {
    PluginSourceError::new(PluginSourceErrorInner::Capture {
        activation: activation.to_owned(),
        locator: locator.to_owned(),
        root: root.display().to_string(),
        source,
    })
}

fn join_workspace_path(
    base: &WorkspacePath,
    relative: &str,
) -> Result<WorkspacePath, PluginSourceError> {
    let mut path = base.clone();
    for segment in relative.split('/') {
        path = path.join(segment).map_err(|error| {
            PluginSourceError::new(PluginSourceErrorInner::PathEscapes {
                field: "path".into(),
                value: error.to_string(),
            })
        })?;
    }
    Ok(path)
}

fn is_plugin_manifest(name: &str) -> bool {
    omni_constants::config_file_names(omni_constants::PLUGIN_OMNI)
        .iter()
        .any(|candidate| candidate == name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn containment_supported() -> bool {
        let dir = tempfile::tempdir().unwrap();
        let available = match InputView::open(dir.path(), view_options()) {
            Ok(_) => true,
            Err(InputError::ContainmentUnsupported) => false,
            Err(error) => panic!("containment probe failed: {error}"),
        };
        omni_test_capabilities::gate(
            "containment",
            available,
            "plugin artifact capture",
        )
    }

    fn entries(value: serde_json::Value) -> Vec<PluginSourceConfiguration> {
        serde_json::from_value(value).unwrap()
    }

    fn contributor(
        entries: Vec<PluginSourceConfiguration>,
    ) -> PluginRemoteContributor {
        PluginRemoteContributor::new(entries, ".")
    }

    #[test]
    fn contributor_id_is_plugin() {
        use omni_remote_source::sys::RemoteSourceSys;
        use system_traits::impls::InMemorySys;

        fn id_of<C: RemoteSourceContributor<InMemorySys>>(c: &C) -> &'static str
        where
            InMemorySys: RemoteSourceSys,
        {
            c.id()
        }

        assert_eq!(id_of(&contributor(Vec::new())), "plugin");
    }

    #[test]
    fn production_module_does_not_import_the_plugin_host() {
        assert!(
            !include_str!("plugin.rs")
                .contains(concat!("omni_plugin", "_host")),
            "the source resolver must stay below the plugin host"
        );
    }

    #[test]
    fn two_activations_on_one_repo_deduplicate_by_source() {
        let entries = entries(serde_json::json!([
            {"source": "git", "uri": "https://example.com/a.git", "rev": "main", "subdir": "one"},
            {"source": "git", "uri": "https://example.com/a.git", "rev": "main", "subdir": "two"}
        ]));
        let resolver = PluginSourceResolver::new(entries, ".");
        assert_eq!(resolver.unique_git_sources().len(), 1);
    }

    #[test]
    fn git_sources_deduplicate_by_store_key_not_raw_url() {
        let entries = entries(serde_json::json!([
            {"source": "git", "uri": "https://example.com/a.git", "rev": "main"},
            {"source": "git", "uri": "https://example.com/a.git/", "rev": "main"}
        ]));
        let resolver = PluginSourceResolver::new(entries, ".");
        assert_eq!(resolver.unique_git_sources().len(), 1);
    }

    fn write_local_plugin(
        root: &std::path::Path,
        manifest_name: &str,
        manifest_extra: &str,
        entry: &str,
    ) -> String {
        std::fs::create_dir_all(root.join("dist")).unwrap();
        std::fs::write(root.join("dist/plugin.wasm"), b"module").unwrap();
        let manifest = format!(
            "name: \"{manifest_name}\"\nversion: \"1.0.0\"\nprotocol: \">=0.1.0\"\nruntime: wasm\nentry: {entry}\nmodules: {{}}\n{manifest_extra}"
        );
        std::fs::write(root.join("plugin.omni.yaml"), manifest).unwrap();
        entry.to_owned()
    }

    fn local_entries(path: &str) -> Vec<PluginSourceConfiguration> {
        entries(serde_json::json!([{"source": "local", "path": path}]))
    }

    async fn resolve_local(
        workspace: &std::path::Path,
        entries: Vec<PluginSourceConfiguration>,
    ) -> Result<PluginSources, PluginSourceError> {
        let manager = temp_manager(workspace).await;
        let resolver = PluginSourceResolver::new(entries, workspace);
        resolver
            .resolve(&manager, &InstallOptions::default(), &LeaseSet::new())
            .await
    }

    #[tokio::test]
    async fn local_manifest_infers_the_effective_id_and_captures_the_entry() {
        if !containment_supported() {
            return;
        }
        let workspace = tempfile::tempdir().unwrap();
        let plugin = workspace.path().join("plugin");
        write_local_plugin(&plugin, "@acme/company", "", "dist/./plugin.wasm");

        let sources =
            resolve_local(workspace.path(), local_entries("./plugin"))
                .await
                .unwrap();
        let descriptor = &sources.descriptors[0];
        let PluginDescriptorKind::External {
            manifest, artifact, ..
        } = &descriptor.kind
        else {
            panic!("expected external descriptor");
        };
        assert_eq!(descriptor.effective_id, "@acme/company");
        assert_eq!(descriptor.canonical_name, "@acme/company");
        assert_eq!(artifact.entry().as_str(), "dist/plugin.wasm");
        assert_eq!(manifest.entry, "dist/./plugin.wasm");
        assert_eq!(
            artifact.manifest().as_slice(),
            std::fs::read(plugin.join("plugin.omni.yaml")).unwrap()
        );
        assert_eq!(
            artifact.modules().get(artifact.entry()).unwrap().as_slice(),
            b"module"
        );
        assert!(sources.refs.is_empty());
    }

    #[tokio::test]
    async fn explicit_id_overrides_the_manifest_name() {
        if !containment_supported() {
            return;
        }
        let workspace = tempfile::tempdir().unwrap();
        let plugin = workspace.path().join("plugin");
        write_local_plugin(&plugin, "@acme/company", "", "dist/plugin.wasm");

        let sources = resolve_local(
            workspace.path(),
            entries(serde_json::json!([{
                "source": "local",
                "path": "./plugin",
                "id": "frontend"
            }])),
        )
        .await
        .unwrap();
        assert_eq!(sources.descriptors[0].effective_id, "frontend");
        assert_eq!(sources.descriptors[0].canonical_name, "@acme/company");
    }

    #[tokio::test]
    async fn duplicate_inferred_ids_fail() {
        if !containment_supported() {
            return;
        }
        let workspace = tempfile::tempdir().unwrap();
        write_local_plugin(
            &workspace.path().join("one"),
            "@acme/company",
            "",
            "dist/plugin.wasm",
        );
        write_local_plugin(
            &workspace.path().join("two"),
            "@acme/company",
            "",
            "dist/plugin.wasm",
        );
        let error = resolve_local(
            workspace.path(),
            entries(serde_json::json!([
                {"source": "local", "path": "./one"},
                {"source": "local", "path": "./two"}
            ])),
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(
            error.contains("duplicate enabled plugin effective id"),
            "{error}"
        );
    }

    #[tokio::test]
    async fn local_manifests_parse_all_supported_formats() {
        if !containment_supported() {
            return;
        }
        for (ext, body) in [
            (
                "yml",
                "name: \"@acme/format\"\nversion: \"1.0.0\"\nprotocol: \">=0.1.0\"\nruntime: wasm\nentry: dist/plugin.wasm\nmodules: {}\n",
            ),
            (
                "yaml",
                "name: \"@acme/format\"\nversion: \"1.0.0\"\nprotocol: \">=0.1.0\"\nruntime: wasm\nentry: dist/plugin.wasm\nmodules: {}\n",
            ),
            (
                "json",
                r#"{"name":"@acme/format","version":"1.0.0","protocol":">=0.1.0","runtime":"wasm","entry":"dist/plugin.wasm","modules":{}}"#,
            ),
            (
                "toml",
                "name = \"@acme/format\"\nversion = \"1.0.0\"\nprotocol = \">=0.1.0\"\nruntime = \"wasm\"\nentry = \"dist/plugin.wasm\"\n[modules]\n",
            ),
        ] {
            let workspace = tempfile::tempdir().unwrap();
            let plugin = workspace.path().join("plugin");
            std::fs::create_dir_all(plugin.join("dist")).unwrap();
            std::fs::write(plugin.join("dist/plugin.wasm"), b"module").unwrap();
            std::fs::write(plugin.join(format!("plugin.omni.{ext}")), body)
                .unwrap();
            let sources =
                resolve_local(workspace.path(), local_entries("./plugin"))
                    .await
                    .unwrap();
            assert_eq!(
                sources.descriptors[0].effective_id, "@acme/format",
                "{ext}"
            );
        }
    }

    #[tokio::test]
    async fn json_manifest_with_trailing_data_fails() {
        if !containment_supported() {
            return;
        }
        let workspace = tempfile::tempdir().unwrap();
        let plugin = workspace.path().join("plugin");
        std::fs::create_dir_all(plugin.join("dist")).unwrap();
        std::fs::write(plugin.join("dist/plugin.wasm"), b"module").unwrap();
        std::fs::write(
            plugin.join("plugin.omni.json"),
            r#"{"name":"@acme/json","version":"1.0.0","protocol":">=0.1.0","runtime":"wasm","entry":"dist/plugin.wasm","modules":{}} junk"#,
        )
        .unwrap();
        let error = resolve_local(workspace.path(), local_entries("./plugin"))
            .await
            .unwrap_err();
        assert_eq!(
            omni_diagnostic::find(&eyre::Report::new(error))
                .unwrap()
                .code(),
            "plugin_source.manifest_parse"
        );
    }

    #[tokio::test]
    async fn malformed_and_unknown_manifest_fields_fail() {
        if !containment_supported() {
            return;
        }
        for body in [
            "name: [unterminated\n",
            "name: \"@acme/bad\"\nversion: \"1.0.0\"\nprotocol: \">=0.1.0\"\nruntime: wasm\nentry: dist/plugin.wasm\nmodules: {}\nunknown: true\n",
        ] {
            let workspace = tempfile::tempdir().unwrap();
            let plugin = workspace.path().join("plugin");
            std::fs::create_dir_all(plugin.join("dist")).unwrap();
            std::fs::write(plugin.join("dist/plugin.wasm"), b"module").unwrap();
            std::fs::write(plugin.join("plugin.omni.yaml"), body).unwrap();
            let error =
                resolve_local(workspace.path(), local_entries("./plugin"))
                    .await
                    .unwrap_err();
            assert_eq!(
                omni_diagnostic::find(&eyre::Report::new(error))
                    .unwrap()
                    .code(),
                "plugin_source.manifest_parse"
            );
        }
    }

    #[tokio::test]
    async fn missing_and_non_regular_entries_fail() {
        if !containment_supported() {
            return;
        }
        let workspace = tempfile::tempdir().unwrap();
        let plugin = workspace.path().join("plugin");
        std::fs::create_dir_all(plugin.join("dist")).unwrap();
        std::fs::write(
            plugin.join("plugin.omni.yaml"),
            "name: \"@acme/company\"\nversion: \"1.0.0\"\nprotocol: \">=0.1.0\"\nruntime: wasm\nentry: dist/plugin.wasm\nmodules: {}\n",
        )
        .unwrap();
        let error = resolve_local(workspace.path(), local_entries("./plugin"))
            .await
            .unwrap_err();
        assert_eq!(
            omni_diagnostic::find(&eyre::Report::new(error))
                .unwrap()
                .code(),
            "plugin_source.entry_missing"
        );

        std::fs::create_dir_all(plugin.join("dist/plugin.wasm")).unwrap();
        let error = resolve_local(workspace.path(), local_entries("./plugin"))
            .await
            .unwrap_err();
        assert_eq!(
            omni_diagnostic::find(&eyre::Report::new(error))
                .unwrap()
                .code(),
            "input_view.not_regular"
        );
    }

    #[tokio::test]
    async fn disabled_broken_local_entries_are_not_read() {
        let workspace = tempfile::tempdir().unwrap();
        let sources = resolve_local(
            workspace.path(),
            entries(serde_json::json!([
                {"source": "local", "path": "./does-not-exist", "enabled": false}
            ])),
        )
        .await
        .unwrap();
        assert!(sources.descriptors.is_empty());
    }

    #[tokio::test]
    async fn explicit_inferred_and_builtin_id_collisions_fail() {
        if !containment_supported() {
            return;
        }
        let workspace = tempfile::tempdir().unwrap();
        let plugin = workspace.path().join("plugin");
        write_local_plugin(&plugin, "@acme/company", "", "dist/plugin.wasm");
        let error = resolve_local(
            workspace.path(),
            entries(serde_json::json!([
                {"source": "local", "path": "./plugin"},
                {"source": "local", "path": "./plugin", "id": "@acme/company"}
            ])),
        )
        .await
        .unwrap_err();
        assert_eq!(
            omni_diagnostic::find(&eyre::Report::new(error))
                .unwrap()
                .code(),
            "plugin_source.duplicate_id"
        );

        let workspace = tempfile::tempdir().unwrap();
        let plugin = workspace.path().join("plugin");
        write_local_plugin(&plugin, "@omni/javascript", "", "dist/plugin.wasm");
        let error = resolve_local(
            workspace.path(),
            entries(serde_json::json!([
                {"source": "builtin", "name": "@omni/javascript"},
                {"source": "local", "path": "./plugin"}
            ])),
        )
        .await
        .unwrap_err();
        assert_eq!(
            omni_diagnostic::find(&eyre::Report::new(error))
                .unwrap()
                .code(),
            "plugin_source.duplicate_id"
        );
    }

    #[tokio::test]
    async fn a_disabled_id_reserves_nothing_and_local_parent_paths_work() {
        if !containment_supported() {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("ws");
        std::fs::create_dir_all(&workspace).unwrap();
        let plugin = root.path().join("outside-plugin");
        write_local_plugin(&plugin, "@omni/javascript", "", "dist/plugin.wasm");
        let sources = resolve_local(
            &workspace,
            entries(serde_json::json!([
                {"source": "builtin", "name": "@omni/javascript", "enabled": false},
                {"source": "local", "path": "../outside-plugin"}
            ])),
        )
        .await
        .unwrap();
        assert_eq!(sources.descriptors.len(), 1);
        assert_eq!(sources.descriptors[0].effective_id, "@omni/javascript");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn symlinked_manifest_and_entry_parent_fail_capture() {
        if !containment_supported() {
            return;
        }
        let workspace = tempfile::tempdir().unwrap();
        let plugin = workspace.path().join("plugin");
        std::fs::create_dir_all(&plugin).unwrap();
        std::fs::write(
            workspace.path().join("outside.yaml"),
            "name: \"@acme/company\"\nversion: \"1.0.0\"\nprotocol: \">=0.1.0\"\nruntime: wasm\nentry: dist/plugin.wasm\nmodules: {}\n",
        )
        .unwrap();
        std::os::unix::fs::symlink(
            workspace.path().join("outside.yaml"),
            plugin.join("plugin.omni.yaml"),
        )
        .unwrap();
        let error = resolve_local(workspace.path(), local_entries("./plugin"))
            .await
            .unwrap_err();
        assert_eq!(
            omni_diagnostic::find(&eyre::Report::new(error))
                .unwrap()
                .code(),
            "input_view.symlink"
        );

        let workspace = tempfile::tempdir().unwrap();
        let plugin = workspace.path().join("plugin");
        std::fs::create_dir_all(&plugin).unwrap();
        std::fs::write(
            plugin.join("plugin.omni.yaml"),
            "name: \"@acme/company\"\nversion: \"1.0.0\"\nprotocol: \">=0.1.0\"\nruntime: wasm\nentry: dist/plugin.wasm\nmodules: {}\n",
        )
        .unwrap();
        std::fs::create_dir_all(workspace.path().join("outside")).unwrap();
        std::fs::write(workspace.path().join("outside/plugin.wasm"), b"x")
            .unwrap();
        std::os::unix::fs::symlink(
            workspace.path().join("outside"),
            plugin.join("dist"),
        )
        .unwrap();
        let error = resolve_local(workspace.path(), local_entries("./plugin"))
            .await
            .unwrap_err();
        assert_eq!(
            omni_diagnostic::find(&eyre::Report::new(error))
                .unwrap()
                .code(),
            "input_view.symlink"
        );
    }

    #[tokio::test]
    async fn path_escapes_and_duplicate_ids_keep_their_diagnostic_codes() {
        use omni_diagnostic::find;

        let workspace = tempfile::tempdir().unwrap();
        let manager = temp_manager(workspace.path()).await;
        for subdir in ["../escape", "/abs", "C:/x", "a\\\\b"] {
            let resolver = PluginSourceResolver::new(
                entries(serde_json::json!([
                    {"source": "git", "uri": "https://example.com/a.git", "rev": "main", "subdir": subdir}
                ])),
                workspace.path(),
            );
            let error = resolver
                .resolve(&manager, &InstallOptions::default(), &LeaseSet::new())
                .await
                .unwrap_err();
            assert_eq!(
                find(&eyre::Report::new(error)).unwrap().code(),
                "plugin_source.path_escapes",
                "{subdir:?}"
            );
        }

        let resolver = PluginSourceResolver::new(
            entries(serde_json::json!([
                {"source": "builtin", "name": "@omni/javascript"},
                {"id": "@omni/javascript", "source": "local", "path": "./plugin"}
            ])),
            workspace.path(),
        );
        let error = resolver
            .resolve(&manager, &InstallOptions::default(), &LeaseSet::new())
            .await
            .unwrap_err();
        assert_eq!(
            find(&eyre::Report::new(error)).unwrap().code(),
            "plugin_source.duplicate_id"
        );
    }

    #[tokio::test]
    async fn manifest_entry_escape_uses_the_path_escape_code() {
        if !containment_supported() {
            return;
        }
        let workspace = tempfile::tempdir().unwrap();
        let plugin = workspace.path().join("plugin");
        std::fs::create_dir_all(&plugin).unwrap();
        std::fs::write(
            plugin.join("plugin.omni.yaml"),
            "name: \"@acme/company\"\nversion: \"1.0.0\"\nprotocol: \">=0.1.0\"\nruntime: wasm\nentry: ../outside.wasm\nmodules: {}\n",
        )
        .unwrap();
        let error = resolve_local(workspace.path(), local_entries("./plugin"))
            .await
            .unwrap_err();
        assert_eq!(
            omni_diagnostic::find(&eyre::Report::new(error))
                .unwrap()
                .code(),
            "plugin_source.path_escapes"
        );
    }

    #[tokio::test]
    async fn captured_artifact_keeps_bytes_after_the_source_changes() {
        if !containment_supported() {
            return;
        }
        let workspace = tempfile::tempdir().unwrap();
        let plugin = workspace.path().join("plugin");
        write_local_plugin(&plugin, "@acme/company", "", "dist/plugin.wasm");
        let manifest_before =
            std::fs::read(plugin.join("plugin.omni.yaml")).unwrap();
        let sources =
            resolve_local(workspace.path(), local_entries("./plugin"))
                .await
                .unwrap();
        let descriptor = &sources.descriptors[0];
        let PluginDescriptorKind::External { artifact, .. } = &descriptor.kind
        else {
            panic!("expected external descriptor");
        };
        std::fs::write(plugin.join("dist/plugin.wasm"), b"changed").unwrap();
        std::fs::write(plugin.join("plugin.omni.yaml"), b"changed").unwrap();
        assert_eq!(artifact.load_entry().as_slice(), b"module");
        assert_eq!(artifact.manifest().as_slice(), manifest_before.as_slice());
        std::fs::remove_dir_all(&plugin).unwrap();
        assert_eq!(artifact.load_entry().as_slice(), b"module");
        let (_, modules, _) = artifact.identity_inputs();
        assert_eq!(modules.collect::<Vec<_>>()[0].1, b"module");
    }

    #[tokio::test]
    async fn missing_and_duplicate_manifests_fail() {
        if !containment_supported() {
            return;
        }
        let workspace = tempfile::tempdir().unwrap();
        let missing = workspace.path().join("missing");
        std::fs::create_dir_all(&missing).unwrap();
        let error = resolve_local(workspace.path(), local_entries("./missing"))
            .await
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("has no supported `plugin.omni.*` manifest"),
            "{error}"
        );

        let duplicate = workspace.path().join("duplicate");
        std::fs::create_dir_all(&duplicate).unwrap();
        std::fs::write(duplicate.join("plugin.omni.yaml"), "name: a\n")
            .unwrap();
        std::fs::write(duplicate.join("plugin.omni.json"), "{}").unwrap();
        let error =
            resolve_local(workspace.path(), local_entries("./duplicate"))
                .await
                .unwrap_err()
                .to_string();
        assert!(
            error.contains("more than one `plugin.omni.*` manifest"),
            "{error}"
        );
    }

    #[tokio::test]
    async fn manifest_validation_and_entry_escape_fail() {
        if !containment_supported() {
            return;
        }
        let workspace = tempfile::tempdir().unwrap();
        let plugin = workspace.path().join("plugin");
        write_local_plugin(&plugin, "@acme/company", "", "../outside.wasm");
        let error = resolve_local(workspace.path(), local_entries("./plugin"))
            .await
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("invalid") || error.contains("escape"),
            "{error}"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn symlinked_entry_fails_capture() {
        if !containment_supported() {
            return;
        }
        let workspace = tempfile::tempdir().unwrap();
        let plugin = workspace.path().join("plugin");
        std::fs::create_dir_all(plugin.join("dist")).unwrap();
        std::fs::write(plugin.join("plugin.omni.yaml"), "name: \"@acme/company\"\nversion: \"1.0.0\"\nprotocol: \">=0.1.0\"\nruntime: wasm\nentry: dist/plugin.wasm\nmodules: {}\n").unwrap();
        std::fs::write(workspace.path().join("outside.wasm"), b"outside")
            .unwrap();
        std::os::unix::fs::symlink(
            workspace.path().join("outside.wasm"),
            plugin.join("dist/plugin.wasm"),
        )
        .unwrap();
        let error = resolve_local(workspace.path(), local_entries("./plugin"))
            .await
            .unwrap_err();
        assert_eq!(
            omni_diagnostic::find(&eyre::Report::new(error))
                .unwrap()
                .code(),
            "input_view.symlink"
        );
    }

    fn git_plugin_repo() -> Option<(tempfile::TempDir, url::Url)> {
        let git = |dir: &std::path::Path, args: &[&str]| {
            std::process::Command::new("git")
                .args(args)
                .current_dir(dir)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_AUTHOR_NAME", "omni test")
                .env("GIT_AUTHOR_EMAIL", "omni@example.com")
                .env("GIT_COMMITTER_NAME", "omni test")
                .env("GIT_COMMITTER_EMAIL", "omni@example.com")
                .output()
                .ok()
                .filter(|out| out.status.success())
        };
        let repo = tempfile::tempdir().unwrap();
        git(repo.path(), &["init", "-q", "-b", "main"])?;
        std::fs::create_dir_all(repo.path().join("dist")).unwrap();
        std::fs::write(
            repo.path().join("plugin.omni.yaml"),
            "name: \"@acme/lease\"\nversion: \"1.0.0\"\nprotocol: \">=0.1.0\"\nruntime: wasm\nentry: dist/plugin.wasm\nmodules: {}\n",
        )
        .unwrap();
        std::fs::write(repo.path().join("dist/plugin.wasm"), b"module")
            .unwrap();
        git(repo.path(), &["add", "."])?;
        git(repo.path(), &["commit", "-q", "-m", "init"])?;
        let url = url::Url::from_directory_path(repo.path()).ok()?;
        Some((repo, url))
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn prune_during_capture_skips_the_leased_checkout() {
        if !containment_supported() {
            return;
        }
        use std::sync::{Mutex, mpsc};

        let Some((_repo, url)) = git_plugin_repo() else {
            return;
        };
        let workspace = tempfile::tempdir().unwrap();
        let sources_root = workspace.path().join(".omni/sources");
        std::fs::create_dir_all(&sources_root).unwrap();
        let (reached_tx, reached_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let release_rx = Mutex::new(release_rx);
        let resolver = PluginSourceResolver::new(
            entries(serde_json::json!([{
                "source": "git",
                "uri": url,
                "rev": "main"
            }])),
            workspace.path(),
        )
        .with_after_materialize(Arc::new(move || {
            reached_tx.send(()).unwrap();
            release_rx.lock().unwrap().recv().unwrap();
        }));
        let manager = temp_manager(workspace.path()).await;
        let handle = tokio::spawn(async move {
            resolver
                .resolve(&manager, &InstallOptions::default(), &LeaseSet::new())
                .await
        });
        reached_rx.recv().unwrap();

        let pruner = temp_manager(workspace.path()).await;
        let report = pruner
            .prune_store_report(
                &omni_remote_source::manager::StorePruneFilter {
                    all: true,
                    ..Default::default()
                },
                false,
            )
            .await
            .unwrap();
        assert_eq!(report.skipped_in_use.len(), 1);
        assert!(report.removed.is_empty());

        release_tx.send(()).unwrap();
        let sources = handle.await.unwrap().unwrap();
        assert_eq!(sources.refs.len(), 1);

        let after = pruner
            .prune_store_report(
                &omni_remote_source::manager::StorePruneFilter {
                    all: true,
                    ..Default::default()
                },
                false,
            )
            .await
            .unwrap();
        assert_eq!(after.removed.len(), 1);
        assert!(after.skipped_in_use.is_empty());
    }

    async fn temp_manager(
        dir: &std::path::Path,
    ) -> RemoteSourceManager<system_traits::impls::RealSys> {
        let sources_root = dir.join(".omni/sources");
        std::fs::create_dir_all(&sources_root).unwrap();
        RemoteSourceManager::new(
            omni_remote_source::manager::config::RemoteSourceConfig::builder()
                .lockfile_path(sources_root.join("lock.json"))
                .store_root_path(sources_root.join("store"))
                .build(),
            system_traits::impls::RealSys,
        )
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn disabled_and_builtin_entries_fetch_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let manager = temp_manager(dir.path()).await;
        let plugin = contributor(entries(serde_json::json!([
            {"source": "builtin", "name": "@omni/javascript"},
            {"source": "git", "uri": "https://127.0.0.1:1/nope.git", "rev": "main", "enabled": false}
        ])));

        let refs = plugin
            .contribute(&manager, &InstallOptions::default(), &LeaseSet::new())
            .await
            .unwrap();
        assert!(refs.is_empty());
        assert_eq!(plugin.resolver.entries.len(), 2);
        assert!(
            plugin
                .resolver
                .entries
                .iter()
                .any(|entry| !entry.is_enabled())
        );

        let sources = plugin
            .resolver
            .resolve(&manager, &InstallOptions::default(), &LeaseSet::new())
            .await
            .unwrap();
        assert_eq!(sources.descriptors.len(), 1);
        assert_eq!(sources.descriptors[0].effective_id, "@omni/javascript");
    }

    #[tokio::test]
    async fn installed_only_resolution_does_not_fetch_an_uninstalled_source() {
        let dir = tempfile::tempdir().unwrap();
        let manager = temp_manager(dir.path()).await;
        let resolver = PluginSourceResolver::new(
            entries(serde_json::json!([{
                "source": "git",
                "uri": "https://127.0.0.1:1/nope.git",
                "rev": "main"
            }])),
            dir.path(),
        );

        let refs_path = dir.path().join(".omni/sources/refs/plugin.json");
        let error = resolver
            .resolve_installed(&manager, &refs_path, &LeaseSet::new())
            .await
            .unwrap_err();
        let message = error.to_string();
        assert!(message.contains("not installed"), "{message}");
        assert!(
            message.contains("remote-sources install --plugins"),
            "{message}"
        );
    }

    #[tokio::test]
    async fn installed_only_local_sources_do_not_require_refs() {
        if !containment_supported() {
            return;
        }
        let workspace = tempfile::tempdir().unwrap();
        let plugin = workspace.path().join("plugin");
        write_local_plugin(&plugin, "@acme/company", "", "dist/plugin.wasm");
        let manager = temp_manager(workspace.path()).await;
        let resolver = PluginSourceResolver::new(
            local_entries("./plugin"),
            workspace.path(),
        );

        let refs_path = workspace.path().join(".omni/sources/refs/plugin.json");
        let sources = resolver
            .resolve_installed(&manager, &refs_path, &LeaseSet::new())
            .await
            .unwrap();
        assert_eq!(sources.descriptors.len(), 1);
    }

    #[test]
    fn cancelled_capture_returns_before_reading() {
        let tmp = tempfile::tempdir().unwrap();
        let cancellation = Cancellation::new();
        cancellation.cancel();
        let error = capture_artifact_blocking(
            "plugins[0]",
            "local",
            tmp.path(),
            None,
            Some(cancellation),
        )
        .unwrap_err();
        assert!(
            format!("{error}").to_lowercase().contains("cancel"),
            "{error}"
        );
    }
}
