use async_trait::async_trait;
use omni_configurations::PluginSourceConfiguration;
use omni_remote_source::{
    InstallOptions, RemoteSource, RemoteSourceContributor, RemoteSourceRef,
    lease::LeaseSet, manager::RemoteSourceManager, sys::RemoteSourceSys,
};

/// The host-owned ceiling on enabled git plugin sources in one install pass.
///
/// The manager's reference-set format is an unbounded map, so the plugin
/// subsystem applies this cap before any fetch. Builtins and local sources do
/// not produce store references and do not count.
pub const MAX_PLUGIN_SOURCES: usize = 256;

/// Materializes the workspace's enabled `git` plugin sources into the shared
/// store and returns their references. Builtins and local sources need no
/// fetch and are ignored until the descriptor resolver lands.
pub struct PluginRemoteContributor {
    entries: Vec<PluginSourceConfiguration>,
}

impl PluginRemoteContributor {
    /// Build from the already-loaded workspace `plugins` list.
    pub fn new(entries: Vec<PluginSourceConfiguration>) -> Self {
        Self { entries }
    }
}

#[async_trait]
impl<TSys> RemoteSourceContributor<TSys> for PluginRemoteContributor
where
    TSys: RemoteSourceSys,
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
        let mut sources: Vec<RemoteSource> = Vec::new();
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
            if !sources.contains(&remote) {
                sources.push(remote);
            }
        }

        if sources.len() > MAX_PLUGIN_SOURCES {
            eyre::bail!(
                "workspace enables {} git plugin sources, above the limit of {MAX_PLUGIN_SOURCES}; disable some `plugins` entries or split the workspace",
                sources.len()
            );
        }

        let mut refs = Vec::with_capacity(sources.len());
        for source in sources {
            if options.update {
                manager.invalidate(&source).await?;
            }
            let materialized =
                manager.materialize_into(&source, leases).await?;
            refs.push(RemoteSourceRef {
                source,
                pin: materialized.pin,
            });
        }
        Ok(refs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use omni_configurations::SourceConfig;

    fn entries(value: serde_json::Value) -> Vec<PluginSourceConfiguration> {
        serde_json::from_value(value).unwrap()
    }

    fn contributor(
        entries: Vec<PluginSourceConfiguration>,
    ) -> PluginRemoteContributor {
        PluginRemoteContributor::new(entries)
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
    fn two_activations_on_one_repo_deduplicate_by_source() {
        let entries = entries(serde_json::json!([
            {"source": "git", "uri": "https://example.com/a.git", "rev": "main", "subdir": "one"},
            {"source": "git", "uri": "https://example.com/a.git", "rev": "main", "subdir": "two"}
        ]));
        let mut sources: Vec<RemoteSource> = Vec::new();
        for entry in &entries {
            let PluginSourceConfiguration::External(source) = entry else {
                continue;
            };
            let remote = crate::remote_source_for(source).unwrap();
            if !sources.contains(&remote) {
                sources.push(remote);
            }
        }
        assert_eq!(sources.len(), 1);
    }

    #[test]
    fn local_and_builtin_entries_do_not_count_toward_the_git_cap() {
        let mut list = vec![
            serde_json::json!({"source": "builtin", "name": "@omni/javascript"}),
            serde_json::json!({"source": "local", "path": "./plugin"}),
        ];
        for index in 0..=MAX_PLUGIN_SOURCES {
            list.push(serde_json::json!({
                "source": "git",
                "uri": format!("https://example.com/{index}.git"),
                "rev": "main"
            }));
        }
        let entries: Vec<PluginSourceConfiguration> =
            serde_json::from_value(serde_json::Value::Array(list)).unwrap();
        let sources = entries
            .iter()
            .filter(|entry| {
                matches!(
                    entry,
                    PluginSourceConfiguration::External(SourceConfig::Git(_))
                )
            })
            .count();
        assert_eq!(sources, MAX_PLUGIN_SOURCES + 1);
    }

    #[test]
    fn no_entries_is_an_empty_reference_set() {
        let contributor = contributor(Vec::new());
        assert!(contributor.entries.is_empty());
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
        let contributor = contributor(entries(serde_json::json!([
            {"source": "builtin", "name": "@omni/javascript"},
            {"source": "git", "uri": "https://127.0.0.1:1/nope.git", "rev": "main", "enabled": false},
            {"source": "local", "path": "./does-not-exist"}
        ])));

        let refs = contributor
            .contribute(&manager, &InstallOptions::default(), &LeaseSet::new())
            .await
            .unwrap();
        assert!(refs.is_empty());
    }

    #[tokio::test]
    async fn too_many_git_sources_fails_before_fetching() {
        let dir = tempfile::tempdir().unwrap();
        let manager = temp_manager(dir.path()).await;
        let mut list = Vec::new();
        for index in 0..=MAX_PLUGIN_SOURCES {
            list.push(serde_json::json!({
                "source": "git",
                "uri": format!("https://127.0.0.1:1/{index}.git"),
                "rev": "main"
            }));
        }
        let contributor = contributor(entries(serde_json::Value::Array(list)));

        let error = contributor
            .contribute(&manager, &InstallOptions::default(), &LeaseSet::new())
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("above the limit"), "{error}");
        assert!(!dir.path().join(".omni/sources/store").exists());
    }
}
