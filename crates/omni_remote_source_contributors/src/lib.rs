//! Concrete [`RemoteSourceContributor`] implementations for each omni
//! subsystem. Each contributor is a thin, dependency-injected unit built from
//! its already-loaded configuration; it materializes its remote sources through
//! the shared [`RemoteSourceManager`] and returns the references it resolved.
//! Discovery of the configuration itself stays with the caller.

#![allow(clippy::result_large_err)]

mod generator;
mod locality;
mod materialize;
mod pack;
mod plugin;
mod projection;
mod tool;

pub mod error;

pub use error::{PluginSourceError, PluginSourceErrorKind};
pub use generator::GeneratorRemoteContributor;
pub use locality::Locality;
pub use pack::{
    ExpandedPackNode, ExpandedPacks, PackContributedSource,
    PackRemoteContributor, expand_packs,
};
pub use plugin::{
    MAX_PLUGIN_SOURCES, PluginArtifactSource, PluginDescriptor,
    PluginDescriptorKind, PluginRemoteContributor, PluginSourceLimits,
    PluginSourceResolver, PluginSources,
};
pub use projection::ProjectionRemoteContributor;
pub use tool::ToolRemoteContributor;

pub(crate) use materialize::{
    MaterializedSource, StoreKey, installed_only_source,
    materialize_flat_remote, materialize_source, store_key,
};

use omni_configurations::{GitSource, SourceConfig, SourceConfigProfile};
use omni_remote_source::RemoteSource;

/// The remote source a configured source names, or `None` for a local one.
/// The only place a [`SourceConfig`] becomes a [`RemoteSource`].
pub fn remote_source_for<P: SourceConfigProfile>(
    source: &SourceConfig<P>,
) -> Option<RemoteSource> {
    match source {
        SourceConfig::Local(_) => None,
        SourceConfig::Git(git) => Some(remote_source_for_git(git)),
        SourceConfig::Registry(_) => {
            unreachable!("registry sources are never constructed")
        }
    }
}

/// The remote source of a configured git source.
pub fn remote_source_for_git<P: SourceConfigProfile>(
    git: &GitSource<P>,
) -> RemoteSource {
    RemoteSource::Git {
        uri: git.uri.clone(),
        rev: git.rev.clone(),
    }
}
