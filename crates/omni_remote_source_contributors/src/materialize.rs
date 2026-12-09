//! One place that turns a configured remote source into a store reference and
//! its checkout root.
//!
//! Every contributor materializes through [`materialize_source`], so the
//! invalidate-fetch-lease sequence and the reference it produces exist once
//! instead of once per subsystem.

use std::path::PathBuf;

use omni_configurations::{SourceConfig, SourceConfigProfile};
use omni_remote_source::{
    InstallOptions, RemoteSource, RemoteSourceRef, lease::LeaseSet,
    manager::RemoteSourceManager, sys::RemoteSourceSys,
};

/// The store identity of a remote source: kind, canonical locator and
/// selector. Two configured sources with the same key share one checkout.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct StoreKey {
    kind: String,
    locator: String,
    selector: String,
}

/// The key that decides whether two configured sources name the same store
/// entry, however each one is written in configuration.
pub(crate) fn store_key(source: &RemoteSource) -> StoreKey {
    let spec = source.spec();
    StoreKey {
        kind: source.kind().to_owned(),
        locator: spec.locator,
        selector: spec.selector,
    }
}

/// A remote source fetched into the store: its reference and checkout root.
#[derive(Debug, Clone)]
pub(crate) struct MaterializedSource {
    pub(crate) reference: RemoteSourceRef,
    pub(crate) root: PathBuf,
}

/// Fetches `source` into the store, advancing a mutable ref first when
/// `update` asks for it, and leases the checkout into `leases`.
pub(crate) async fn materialize_source<TSys>(
    manager: &RemoteSourceManager<TSys>,
    source: &RemoteSource,
    update: bool,
    leases: &LeaseSet,
) -> Result<MaterializedSource, omni_remote_source::error::Error>
where
    TSys: RemoteSourceSys,
{
    if update {
        manager.invalidate(source).await?;
    }
    let materialized = manager.materialize_into(source, leases).await?;
    Ok(MaterializedSource {
        reference: RemoteSourceRef {
            source: source.clone(),
            pin: materialized.pin,
        },
        root: materialized.root,
    })
}

/// Resolves `source` from the installed store only, without fetching or
/// writing the lockfile, and leases the checkout into `leases`.
pub(crate) async fn installed_only_source<TSys>(
    manager: &RemoteSourceManager<TSys>,
    source: &RemoteSource,
    leases: &LeaseSet,
) -> Result<MaterializedSource, omni_remote_source::error::Error>
where
    TSys: RemoteSourceSys,
{
    let installed = manager.installed_only_into(source, leases).await?;
    Ok(MaterializedSource {
        reference: RemoteSourceRef {
            source: source.clone(),
            pin: installed.pin,
        },
        root: installed.root,
    })
}

/// Materializes every remote source in a flat source list. Shared by the
/// generator and tool contributors, whose source lists carry no extra fields.
/// Each checkout is leased into `leases`.
pub(crate) async fn materialize_flat_remote<TSys, P>(
    manager: &RemoteSourceManager<TSys>,
    sources: &[SourceConfig<P>],
    options: &InstallOptions,
    leases: &LeaseSet,
) -> eyre::Result<Vec<RemoteSourceRef>>
where
    TSys: RemoteSourceSys,
    P: SourceConfigProfile,
{
    let mut refs = Vec::new();

    for source in sources {
        if let Some(remote) = crate::remote_source_for(source) {
            let materialized =
                materialize_source(manager, &remote, options.update, leases)
                    .await?;
            refs.push(materialized.reference);
        }
    }

    Ok(refs)
}
