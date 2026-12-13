#![allow(clippy::redundant_field_names)]
#![allow(async_fn_in_trait)]

mod api;
pub mod error;
pub mod operations;
mod setup_guard;

pub use api::{OmniApi, OmniApiBuilder};
pub use error::OmniApiError;

// Re-export commonly used types at the crate root.
pub use operations::{
    cache::{
        CacheAliasHint, CachePruneRequest, CachePruneResponse,
        CacheRemoteSetupRequest, CacheStatsRequest, CacheStatsResponse,
    },
    config_schema::{ConfigSchemaResponse, SchemaKind},
    env::{EnvRequest, EnvResponse},
    exec::{ExecRequest, ExecResponse},
    generator::{
        DataView, ForwardedInputs, GeneratorInfo, GeneratorInputKind,
        GeneratorInputSpec, GeneratorInspectNode, GeneratorInspectResponse,
        GeneratorListResponse, GeneratorRunRequest, GeneratorRunResponse,
        GeneratorTargetSpec, GeneratorValidateInputRequest,
        GeneratorValidateInputResponse, InputCondition, InputDefault,
        InputFieldError, InputOption, InputValidator, InspectViewKind,
        StaticInputDefault, SubGeneratorRef, SubGeneratorValidationResult,
        WidgetView,
    },
    hash::HashResponse,
    ignore::{
        IgnoreCleanRequest, IgnoreCleanResponse, IgnoreFileChange,
        IgnoreSyncRequest, IgnoreSyncResponse, IgnoreSys,
    },
    migrate::{
        MigrateApplyRequest, MigrateApplyResponse, MigrateApplyStatus,
        MigrateFileApplyOutcome, MigrateFilePlanEntry, MigrateManualStep,
        MigratePlanResponse, MigratePlanStatus, MigrateUnsupportedTransform,
    },
    pack::{
        PackInfoRequest, PackListRequest, PackListResponse, PackNodeInfo,
        PackTreeRequest,
    },
    plugin::{
        PluginAvailability, PluginInspectRequest, PluginInspectionResponse,
        PluginListRequest, PluginListResponse,
    },
    project::{
        ProjectConfigResponse, ProjectListEntry, ProjectListRequest,
        ProjectSelector,
    },
    projection::{
        AppliedLinkInfo, BackupHandling, PlannedLinkInfo,
        ProjectionPruneRequest, ProjectionPruneResponse,
        ProjectionStatusRequest, ProjectionStatusResponse,
        ProjectionSyncRequest, ProjectionSyncResponse, ProjectionSys,
        ProjectionUnlinkRequest, ProjectionUnlinkResponse, StatusEntryInfo,
    },
    remote_source::{
        RemoteSourcesInstallRequest, RemoteSourcesInstallResponse,
        RemoteSourcesPruneRequest, RemoteSourcesPruneResponse,
        StoreCheckoutFailure, StoreCheckoutId, StoreCheckoutView,
        SubsystemReportView, SubsystemSelection,
    },
    task::{
        TaskCacheInspectResponse, TaskRunFilters, TaskRunRequest,
        TaskRunResponse,
    },
    tool::{ToolInfo, ToolInspectResponse, ToolListResponse, ToolWorkingDir},
};

pub use operations::config_schema::handle_config_schema;
