//! Golden migration tests (RFC 0024 §14.5 & §14.6):
//! - unversioned legacy workspace baseline (`Version(1)`)
//! - preview diffs & read-only planning (zero writes)
//! - adjacent-version composition (v1 -> v2 -> v3)
//! - idempotence on re-apply
//! - stale-plan detection after file edit
//! - backups & interrupted multi-file recovery at every write boundary
//! - `RecoveryBlocked` on corrupted journal / backup evidence
//! - manual-refusal, lossy-refusal without opt-in, and pinned-artifact refusal
//! - no `omni_plugin*` or `wasmtime` dependency

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use omni_config_migration::{
    ApplyStatus, ConfigCatalog, ConfigMigrationError, LEGACY_BASELINE_VERSION,
    ManualStep, PlanStatus, ProductionCatalog, StepTransformOutcome,
    UnsupportedTransform, WORKSPACE_CONFIG_CHAIN, apply_migration,
    plan_migration, resume_migration,
};
use omni_migration::{
    BackendSupport, Catalog, CatalogId, Chain, ChainBinding, Policy, Step,
    StepCapabilities, StepId, Transition, Version,
};
use system_traits::impls::RealSys;
use system_traits::{
    BaseFsCreateDir, BaseFsMetadata, BaseFsOpen, BaseFsRead, BaseFsRemoveFile,
    BaseFsRename, BaseFsWrite, CreateDirOptions, OpenOptions,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum TestStep {
    V1ToV2,
    V2ToV3,
    LossyV1ToV2,
    ManualV1ToV2,
    PinRewriteV1ToV2,
}

impl StepId for TestStep {
    fn stable_id(&self) -> u32 {
        match self {
            Self::V1ToV2 => 101,
            Self::V2ToV3 => 102,
            Self::LossyV1ToV2 => 103,
            Self::ManualV1ToV2 => 104,
            Self::PinRewriteV1ToV2 => 105,
        }
    }
}

struct TestMultiStepCatalog {
    chain: Chain<'static, TestStep>,
    latest: Version,
    caps: BTreeMap<TestStep, StepCapabilities>,
}

impl TestMultiStepCatalog {
    fn v1_to_v3() -> Self {
        static EDGES: &[Transition<TestStep>] = &[
            Transition {
                previous: Version(1),
                version: Version(2),
                upgrade: TestStep::V1ToV2,
                downgrade: None,
            },
            Transition {
                previous: Version(2),
                version: Version(3),
                upgrade: TestStep::V2ToV3,
                downgrade: None,
            },
        ];
        let chain = Chain::new(Version(1), EDGES).unwrap();
        let non_atomic_lossless = StepCapabilities {
            atomic: false,
            lossless: true,
            derivable: false,
        };
        Self {
            chain,
            latest: Version(3),
            caps: BTreeMap::from([
                (TestStep::V1ToV2, non_atomic_lossless),
                (TestStep::V2ToV3, non_atomic_lossless),
            ]),
        }
    }

    fn lossy() -> Self {
        static EDGES: &[Transition<TestStep>] = &[Transition {
            previous: Version(1),
            version: Version(2),
            upgrade: TestStep::LossyV1ToV2,
            downgrade: None,
        }];
        let chain = Chain::new(Version(1), EDGES).unwrap();
        Self {
            chain,
            latest: Version(2),
            caps: BTreeMap::from([(
                TestStep::LossyV1ToV2,
                StepCapabilities {
                    atomic: false,
                    lossless: false,
                    derivable: false,
                },
            )]),
        }
    }

    fn manual() -> Self {
        static EDGES: &[Transition<TestStep>] = &[Transition {
            previous: Version(1),
            version: Version(2),
            upgrade: TestStep::ManualV1ToV2,
            downgrade: None,
        }];
        let chain = Chain::new(Version(1), EDGES).unwrap();
        Self {
            chain,
            latest: Version(2),
            caps: BTreeMap::from([(
                TestStep::ManualV1ToV2,
                StepCapabilities {
                    atomic: false,
                    lossless: true,
                    derivable: false,
                },
            )]),
        }
    }

    fn pin_rewrite() -> Self {
        static EDGES: &[Transition<TestStep>] = &[Transition {
            previous: Version(1),
            version: Version(2),
            upgrade: TestStep::PinRewriteV1ToV2,
            downgrade: None,
        }];
        let chain = Chain::new(Version(1), EDGES).unwrap();
        Self {
            chain,
            latest: Version(2),
            caps: BTreeMap::from([(
                TestStep::PinRewriteV1ToV2,
                StepCapabilities {
                    atomic: false,
                    lossless: true,
                    derivable: false,
                },
            )]),
        }
    }
}

impl Catalog<TestStep> for TestMultiStepCatalog {
    fn id(&self) -> CatalogId {
        CatalogId(99)
    }

    fn binding(&self) -> ChainBinding {
        self.chain.binding(WORKSPACE_CONFIG_CHAIN)
    }

    fn backend(&self) -> BackendSupport {
        BackendSupport::DURABLE_NON_ATOMIC
    }

    fn capabilities(&self, step: Step<TestStep>) -> Option<StepCapabilities> {
        self.caps.get(&step.id).copied()
    }
}

impl ConfigCatalog<TestStep> for TestMultiStepCatalog {
    fn chain(&self) -> &Chain<'_, TestStep> {
        &self.chain
    }

    fn latest_version(&self) -> Version {
        self.latest
    }

    fn transform_step(
        &self,
        step_id: TestStep,
        files: &BTreeMap<String, Vec<u8>>,
    ) -> StepTransformOutcome {
        let mut out = StepTransformOutcome::default();
        match step_id {
            TestStep::V1ToV2 => {
                out.choices.push(
                    "stamp schema_version: 2 and tag apply files v2".into(),
                );
                for (path, bytes) in files {
                    let text = String::from_utf8_lossy(bytes);
                    let updated = if path == "workspace.omni.yaml" {
                        format!("schema_version: 2\n{text}")
                    } else {
                        format!("# migrated-v2\n{text}")
                    };
                    out.files.insert(path.clone(), updated.into_bytes());
                }
            }
            TestStep::V2ToV3 => {
                out.choices.push(
                    "bump schema_version: 2 -> 3 and tag apply files v3".into(),
                );
                for (path, bytes) in files {
                    let text = String::from_utf8_lossy(bytes);
                    let updated = if path == "workspace.omni.yaml" {
                        text.replacen(
                            "schema_version: 2",
                            "schema_version: 3",
                            1,
                        )
                    } else {
                        text.replacen("# migrated-v2", "# migrated-v3", 1)
                    };
                    out.files.insert(path.clone(), updated.into_bytes());
                }
            }
            TestStep::LossyV1ToV2 => {
                for (path, bytes) in files {
                    let text = String::from_utf8_lossy(bytes);
                    let updated = format!("schema_version: 2\n{text}");
                    out.files.insert(path.clone(), updated.into_bytes());
                }
            }
            TestStep::ManualV1ToV2 => {
                out.unsupported.push(UnsupportedTransform {
                    path: "workspace.omni.yaml".into(),
                    boundary: "ambiguous custom script expression".into(),
                    upgrade_path: "rewrite the expression manually before upgrading".into(),
                    guide: "apps/site/content/docs/guides/migrating-workspace-configuration.mdx".into(),
                    partial_automation: Some("use `omni migrate plan` to inspect unaffected files".into()),
                });
                out.manual_steps.push(ManualStep {
                    path: "workspace.omni.yaml".into(),
                    description: "Manual conversion required".into(),
                    guide: "apps/site/content/docs/guides/migrating-workspace-configuration.mdx".into(),
                });
            }
            TestStep::PinRewriteV1ToV2 => {
                for (path, bytes) in files {
                    let text = String::from_utf8_lossy(bytes);
                    let updated = if path == "workspace.omni.yaml" {
                        format!(
                            "schema_version: 2\n{}",
                            text.replace("rev: \"abc123\"", "rev: \"def456\"")
                        )
                    } else {
                        text.into_owned()
                    };
                    out.files.insert(path.clone(), updated.into_bytes());
                }
            }
        }
        out
    }
}

/// Fault-injecting `ConfigMigrationSys` wrapper around `RealSys` that fails
/// the Nth `fs_rename` call to simulate a mid-apply crash across multiple files.
struct FaultInjectingSys {
    inner: RealSys,
    rename_count: AtomicUsize,
    fail_on_rename: AtomicUsize,
    tamper: std::sync::Mutex<Option<(usize, PathBuf, Vec<u8>)>>,
}

impl FaultInjectingSys {
    fn fail_at_rename(n: usize) -> Self {
        Self {
            inner: RealSys,
            rename_count: AtomicUsize::new(0),
            fail_on_rename: AtomicUsize::new(n),
            tamper: std::sync::Mutex::new(None),
        }
    }

    /// After the `after`-th rename completes, overwrite `path` with `bytes`,
    /// simulating a user editing a scoped file between two migration steps.
    fn tamper_after_rename(&self, after: usize, path: PathBuf, bytes: Vec<u8>) {
        *self.tamper.lock().unwrap() = Some((after, path, bytes));
    }

    fn clear_fault(&self) {
        self.fail_on_rename.store(0, Ordering::SeqCst);
    }
}

impl BaseFsRead for FaultInjectingSys {
    fn base_fs_read(
        &self,
        path: &Path,
    ) -> io::Result<std::borrow::Cow<'static, [u8]>> {
        self.inner.base_fs_read(path)
    }
}

impl BaseFsWrite for FaultInjectingSys {
    fn base_fs_write(&self, path: &Path, data: &[u8]) -> io::Result<()> {
        self.inner.base_fs_write(path, data)
    }
}

impl BaseFsCreateDir for FaultInjectingSys {
    fn base_fs_create_dir(
        &self,
        path: &Path,
        options: &CreateDirOptions,
    ) -> io::Result<()> {
        self.inner.base_fs_create_dir(path, options)
    }
}

impl BaseFsOpen for FaultInjectingSys {
    type File = <RealSys as BaseFsOpen>::File;

    fn base_fs_open(
        &self,
        path: &Path,
        options: &OpenOptions,
    ) -> io::Result<Self::File> {
        self.inner.base_fs_open(path, options)
    }
}

impl BaseFsRename for FaultInjectingSys {
    fn base_fs_rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        let count = self.rename_count.fetch_add(1, Ordering::SeqCst) + 1;
        let fail_at = self.fail_on_rename.load(Ordering::SeqCst);
        if fail_at > 0 && count == fail_at {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                format!("injected crash at rename #{count}"),
            ));
        }
        self.inner.base_fs_rename(from, to)?;
        if let Some((after, path, bytes)) = self.tamper.lock().unwrap().as_ref()
            && *after == count
        {
            std::fs::write(path, bytes)?;
        }
        Ok(())
    }
}

impl BaseFsRemoveFile for FaultInjectingSys {
    fn base_fs_remove_file(&self, path: &Path) -> io::Result<()> {
        self.inner.base_fs_remove_file(path)
    }
}

impl BaseFsMetadata for FaultInjectingSys {
    type Metadata = <RealSys as BaseFsMetadata>::Metadata;

    fn base_fs_metadata(&self, path: &Path) -> io::Result<Self::Metadata> {
        self.inner.base_fs_metadata(path)
    }

    fn base_fs_symlink_metadata(
        &self,
        path: &Path,
    ) -> io::Result<Self::Metadata> {
        self.inner.base_fs_symlink_metadata(path)
    }
}

fn setup_multi_file_workspace(dir: &Path) {
    std::fs::create_dir_all(dir.join("configs")).unwrap();
    std::fs::write(
        dir.join("workspace.omni.yaml"),
        r#"projects:
  - packages/*
plugins:
  - source: builtin
    name: "@omni/javascript"
    modules:
      project_discovery:
        apply:
          - configs/a.apply.omni.yaml
          - configs/b.apply.omni.yaml
"#,
    )
    .unwrap();
    std::fs::write(dir.join("configs/a.apply.omni.yaml"), "tasks: {}\n")
        .unwrap();
    std::fs::write(dir.join("configs/b.apply.omni.yaml"), "tasks: {}\n")
        .unwrap();
}

#[test]
fn unversioned_legacy_baseline_is_observed_as_version_1_and_plan_is_read_only()
{
    let tmp = tempfile::tempdir().unwrap();
    setup_multi_file_workspace(tmp.path());
    let catalog = ProductionCatalog::new();

    let plan = plan_migration(&RealSys, tmp.path(), &catalog, None, None)
        .expect("plan");
    assert_eq!(plan.source_version, LEGACY_BASELINE_VERSION.0);
    assert_eq!(plan.target_version, LEGACY_BASELINE_VERSION.0);
    assert_eq!(plan.status, PlanStatus::UpToDate);
    assert_eq!(plan.files.len(), 3);
    assert!(plan.files.iter().all(|f| !f.changed && f.diff.is_empty()));

    // Read-only planning must never create `.omni/` state directories.
    assert!(
        !tmp.path().join(".omni").exists(),
        "plan must be strictly read-only"
    );

    // Deterministic plan digest.
    let plan2 = plan_migration(&RealSys, tmp.path(), &catalog, None, None)
        .expect("plan2");
    assert_eq!(plan.plan_digest, plan2.plan_digest);
}

#[test]
fn adjacent_version_composition_preview_apply_backups_and_idempotence() {
    let tmp = tempfile::tempdir().unwrap();
    setup_multi_file_workspace(tmp.path());
    let catalog = TestMultiStepCatalog::v1_to_v3();

    let plan = plan_migration(&RealSys, tmp.path(), &catalog, None, None)
        .expect("plan v1->v3");
    assert_eq!(plan.source_version, 1);
    assert_eq!(plan.target_version, 3);
    assert_eq!(plan.status, PlanStatus::Ready);
    assert_eq!(plan.choices.len(), 2);
    assert!(plan.files.iter().all(|f| f.changed && !f.diff.is_empty()));

    let applied = apply_migration(
        &RealSys,
        tmp.path(),
        &catalog,
        &plan.plan_digest,
        None,
        None,
    )
    .expect("apply v1->v3");
    assert_eq!(applied.status, ApplyStatus::Applied);
    assert_eq!(applied.source_version, 1);
    assert_eq!(applied.target_version, 3);

    // Verify transformed content on disk.
    let ws = std::fs::read_to_string(tmp.path().join("workspace.omni.yaml"))
        .unwrap();
    assert!(ws.starts_with("schema_version: 3\n"), "{ws}");
    let a =
        std::fs::read_to_string(tmp.path().join("configs/a.apply.omni.yaml"))
            .unwrap();
    assert!(a.starts_with("# migrated-v3\n"), "{a}");

    // Verify backups exist and preserve original pre-migration v1 bytes (not v2).
    let backup_dir = tmp.path().join(applied.backup_dir.as_ref().unwrap());
    assert!(backup_dir.join("workspace.omni.yaml").exists());
    let backed_up_ws =
        std::fs::read_to_string(backup_dir.join("workspace.omni.yaml"))
            .unwrap();
    assert!(
        !backed_up_ws.contains("schema_version:"),
        "multi-step apply must preserve original pre-migration backup, got: {backed_up_ws}"
    );
    assert!(backup_dir.join("configs/a.apply.omni.yaml").exists());
    assert!(backup_dir.join("configs/b.apply.omni.yaml").exists());

    // Idempotence: re-applying the exact same plan digest returns UpToDate.
    let reapplied = apply_migration(
        &RealSys,
        tmp.path(),
        &catalog,
        &plan.plan_digest,
        None,
        None,
    )
    .expect("idempotent re-apply");
    assert_eq!(reapplied.status, ApplyStatus::UpToDate);
}

#[test]
fn stale_plan_is_rejected_with_zero_writes_after_file_edit() {
    let tmp = tempfile::tempdir().unwrap();
    setup_multi_file_workspace(tmp.path());
    let catalog = TestMultiStepCatalog::v1_to_v3();

    let plan = plan_migration(&RealSys, tmp.path(), &catalog, None, None)
        .expect("plan");

    // User edits one scoped file between `plan` and `apply`.
    std::fs::write(
        tmp.path().join("configs/a.apply.omni.yaml"),
        "tasks:\n  lint: {}\n",
    )
    .unwrap();

    let err = apply_migration(
        &RealSys,
        tmp.path(),
        &catalog,
        &plan.plan_digest,
        None,
        None,
    )
    .expect_err("stale plan must fail");
    assert!(
        matches!(err, ConfigMigrationError::StalePlan { .. }),
        "expected StalePlan, got {err:?}"
    );
    // Original workspace file untouched.
    let ws = std::fs::read_to_string(tmp.path().join("workspace.omni.yaml"))
        .unwrap();
    assert!(!ws.contains("schema_version:"));
}

#[test]
fn interrupted_multi_file_apply_leaves_journal_and_resumes_cleanly() {
    let tmp = tempfile::tempdir().unwrap();
    setup_multi_file_workspace(tmp.path());
    let catalog = TestMultiStepCatalog::v1_to_v3();

    // Plan a single-step v1 -> v2 across 3 files so we can inject a crash
    // midway through the file replacements.
    let plan =
        plan_migration(&RealSys, tmp.path(), &catalog, Some(Version(2)), None)
            .expect("plan v1->v2");

    // Rename sequence inside apply:
    // 1..=3: staged files (3)
    // 4: journal write
    // 5: file 1 backup, 6: file 1 target replace, 7: journal update
    // 8: file 2 backup, 9: file 2 target replace -> FAIL HERE!
    let fault_sys = FaultInjectingSys::fail_at_rename(9);
    let err = apply_migration(
        &fault_sys,
        tmp.path(),
        &catalog,
        &plan.plan_digest,
        Some(Version(2)),
        None,
    )
    .expect_err("injected crash must require recovery");
    assert!(
        matches!(err, ConfigMigrationError::RecoveryRequired { .. }),
        "expected RecoveryRequired, got {err:?}"
    );

    // Ordinary `plan` reports RecoveryRequired.
    let plan_after_crash =
        plan_migration(&RealSys, tmp.path(), &catalog, Some(Version(2)), None)
            .expect("plan after crash");
    assert_eq!(plan_after_crash.status, PlanStatus::RecoveryRequired);
    assert_eq!(
        plan_after_crash.pending_recovery_digest.as_deref(),
        Some(plan.plan_digest.as_str())
    );

    // Ordinary `apply` refuses while journal is present.
    let blocked = apply_migration(
        &RealSys,
        tmp.path(),
        &catalog,
        &plan.plan_digest,
        Some(Version(2)),
        None,
    )
    .expect_err("ordinary apply must refuse during recovery");
    assert!(matches!(
        blocked,
        ConfigMigrationError::RecoveryRequired { .. }
    ));

    // Resume completes the remaining files and removes the journal.
    fault_sys.clear_fault();
    let resumed = resume_migration(&fault_sys, tmp.path(), &plan.plan_digest)
        .expect("resume");
    assert_eq!(resumed.status, ApplyStatus::Resumed);
    assert!(
        !tmp.path()
            .join(".omni/scratch/migrations/journal.json")
            .exists(),
        "journal must be removed after clean resume"
    );
    let ws = std::fs::read_to_string(tmp.path().join("workspace.omni.yaml"))
        .unwrap();
    assert!(ws.starts_with("schema_version: 2\n"), "{ws}");
    let b =
        std::fs::read_to_string(tmp.path().join("configs/b.apply.omni.yaml"))
            .unwrap();
    assert!(b.starts_with("# migrated-v2\n"), "{b}");
}

#[test]
fn a_scoped_file_edited_between_steps_is_rejected_before_the_next_transform() {
    let tmp = tempfile::tempdir().unwrap();
    setup_multi_file_workspace(tmp.path());
    let catalog = TestMultiStepCatalog::v1_to_v3();

    let plan = plan_migration(&RealSys, tmp.path(), &catalog, None, None)
        .expect("plan v1->v3");

    // Step 1 (v1 -> v2) completes its 16th rename at the end of its last file's
    // journal update. A user then edits an apply file before step 2 reads it.
    let sys = FaultInjectingSys::fail_at_rename(usize::MAX);
    sys.tamper_after_rename(
        16,
        tmp.path().join("configs/a.apply.omni.yaml"),
        b"tasks:\n  lint: {}\n".to_vec(),
    );
    let err = apply_migration(
        &sys,
        tmp.path(),
        &catalog,
        &plan.plan_digest,
        None,
        None,
    )
    .expect_err("an edited intermediate input must stop the apply");
    assert!(
        matches!(
            err,
            ConfigMigrationError::Runner(omni_migration::Error::StalePlan)
        ),
        "expected StalePlan from the step-2 input check, got {err:?}"
    );

    // Step 1 committed; step 2 wrote nothing.
    let ws = std::fs::read_to_string(tmp.path().join("workspace.omni.yaml"))
        .unwrap();
    assert!(ws.starts_with("schema_version: 2\n"), "{ws}");
}

#[test]
fn a_target_edited_during_apply_is_not_overwritten_and_resume_fails_closed() {
    let tmp = tempfile::tempdir().unwrap();
    setup_multi_file_workspace(tmp.path());
    let catalog = TestMultiStepCatalog::v1_to_v3();
    let plan =
        plan_migration(&RealSys, tmp.path(), &catalog, Some(Version(2)), None)
            .expect("plan v1->v2");

    // Renames: 3 staged, 1 journal, then file a (orig backup, step backup,
    // target) = 7, and the journal update for file a = 8. The user then edits
    // file b, which has not been replaced yet.
    let sys = FaultInjectingSys::fail_at_rename(usize::MAX);
    let edited = b"tasks:\n  lint: {}\n".to_vec();
    sys.tamper_after_rename(
        8,
        tmp.path().join("configs/b.apply.omni.yaml"),
        edited.clone(),
    );
    let err = apply_migration(
        &sys,
        tmp.path(),
        &catalog,
        &plan.plan_digest,
        Some(Version(2)),
        None,
    )
    .expect_err("a changed target must stop the apply");
    assert!(
        matches!(err, ConfigMigrationError::RecoveryRequired { .. }),
        "expected RecoveryRequired, got {err:?}"
    );

    // The external edit survives: the apply never replaced file b.
    let b =
        std::fs::read(tmp.path().join("configs/b.apply.omni.yaml")).unwrap();
    assert_eq!(b, edited);

    // Resume refuses: b matches neither its before nor its after digest.
    let err = resume_migration(&RealSys, tmp.path(), &plan.plan_digest)
        .expect_err("resume must fail closed on the unexpected target bytes");
    assert!(
        matches!(err, ConfigMigrationError::RecoveryBlocked { .. }),
        "expected RecoveryBlocked, got {err:?}"
    );
}

#[test]
fn interrupted_step_2_of_multi_step_migration_resumes_cleanly() {
    let tmp = tempfile::tempdir().unwrap();
    setup_multi_file_workspace(tmp.path());
    let catalog = TestMultiStepCatalog::v1_to_v3();

    let plan = plan_migration(&RealSys, tmp.path(), &catalog, None, None)
        .expect("plan v1->v3");
    assert_eq!(plan.source_version, 1);
    assert_eq!(plan.target_version, 3);

    // Step 1 (3 files) performs: 3 staged + 1 journal + 3*(orig_backup + step_backup + target + journal) = 16 renames.
    // Step 2 (3 files) performs: 3 staged + 1 journal + 3*(step_backup + target + journal) -> fail mid-step 2!
    let fault_sys = FaultInjectingSys::fail_at_rename(22);
    let err = apply_migration(
        &fault_sys,
        tmp.path(),
        &catalog,
        &plan.plan_digest,
        None,
        None,
    )
    .expect_err("step 2 crash must require recovery");
    assert!(
        matches!(err, ConfigMigrationError::RecoveryRequired { .. }),
        "expected RecoveryRequired, got {err:?}"
    );

    // Resume must succeed cleanly (not RecoveryBlocked!) to v3.
    fault_sys.clear_fault();
    let resumed = resume_migration(&fault_sys, tmp.path(), &plan.plan_digest)
        .expect("step-2 resume must succeed");
    assert_eq!(resumed.status, ApplyStatus::Resumed);
    assert_eq!(resumed.target_version, 3);

    let ws = std::fs::read_to_string(tmp.path().join("workspace.omni.yaml"))
        .unwrap();
    assert!(ws.starts_with("schema_version: 3\n"), "{ws}");

    // Original pre-plan v1 backup must still be intact.
    let orig_ws = std::fs::read_to_string(
        tmp.path()
            .join(resumed.backup_dir.as_ref().unwrap())
            .join("workspace.omni.yaml"),
    )
    .unwrap();
    assert!(
        !orig_ws.contains("schema_version:"),
        "original pre-plan v1 backup must stay untouched, got: {orig_ws}"
    );
}

#[test]
fn corrupted_journal_evidence_fails_closed_with_recovery_blocked() {
    let tmp = tempfile::tempdir().unwrap();
    setup_multi_file_workspace(tmp.path());
    let catalog = TestMultiStepCatalog::v1_to_v3();

    let plan =
        plan_migration(&RealSys, tmp.path(), &catalog, Some(Version(2)), None)
            .expect("plan");

    let fault_sys = FaultInjectingSys::fail_at_rename(9);
    let _ = apply_migration(
        &fault_sys,
        tmp.path(),
        &catalog,
        &plan.plan_digest,
        Some(Version(2)),
        None,
    )
    .expect_err("crash");

    // Tamper with a file on disk so it matches neither before_digest nor after_digest.
    std::fs::write(
        tmp.path().join("configs/b.apply.omni.yaml"),
        "tampered: true\n",
    )
    .unwrap();

    let err = resume_migration(&RealSys, tmp.path(), &plan.plan_digest)
        .expect_err("inconsistent evidence must fail closed");
    assert!(
        matches!(err, ConfigMigrationError::RecoveryBlocked { .. }),
        "expected RecoveryBlocked, got {err:?}"
    );
}

#[test]
fn manual_refusal_lossy_refusal_and_pinned_artifact_refusal_perform_zero_writes()
 {
    // 1. Manual refusal
    let tmp1 = tempfile::tempdir().unwrap();
    setup_multi_file_workspace(tmp1.path());
    let manual_cat = TestMultiStepCatalog::manual();
    let plan = plan_migration(&RealSys, tmp1.path(), &manual_cat, None, None)
        .expect("manual plan");
    assert_eq!(plan.status, PlanStatus::ManualRequired);
    assert!(!plan.unsupported.is_empty());
    assert!(!plan.manual_steps.is_empty());
    let err = apply_migration(
        &RealSys,
        tmp1.path(),
        &manual_cat,
        &plan.plan_digest,
        None,
        None,
    )
    .expect_err("manual apply must refuse");
    assert!(matches!(
        err,
        ConfigMigrationError::ManualMigrationRequired { .. }
    ));

    // 2. Lossy refusal under default policy
    let tmp2 = tempfile::tempdir().unwrap();
    setup_multi_file_workspace(tmp2.path());
    let lossy_cat = TestMultiStepCatalog::lossy();
    let err = plan_migration(&RealSys, tmp2.path(), &lossy_cat, None, None)
        .expect_err("lossy step must be rejected without opt-in");
    assert!(
        matches!(
            err,
            ConfigMigrationError::Runner(
                omni_migration::Error::IrreversibleLoss
            )
        ),
        "expected IrreversibleLoss, got {err:?}"
    );
    // Allowed with explicit Policy opt-in.
    let opt_in = Policy {
        allow_non_atomic: true,
        allow_derivable_loss: false,
        allow_irreversible_loss: true,
    };
    let ok_plan =
        plan_migration(&RealSys, tmp2.path(), &lossy_cat, None, Some(opt_in))
            .expect("lossy with opt-in");
    assert_eq!(ok_plan.status, PlanStatus::Ready);

    // 3. Pinned third-party artifact refusal (RFC §14.5)
    let tmp3 = tempfile::tempdir().unwrap();
    std::fs::write(
        tmp3.path().join("workspace.omni.yaml"),
        r#"projects: []
plugins:
  - source: git
    url: "https://example.com/plugin.git"
    rev: "abc123"
"#,
    )
    .unwrap();
    let pin_cat = TestMultiStepCatalog::pin_rewrite();
    let pin_plan = plan_migration(&RealSys, tmp3.path(), &pin_cat, None, None)
        .expect("pin plan");
    assert_eq!(pin_plan.status, PlanStatus::ManualRequired);
    assert!(
        pin_plan
            .unsupported
            .iter()
            .any(|u| u.boundary.contains("pinned third-party")),
        "expected pinned artifact diagnostic, got {:?}",
        pin_plan.unsupported
    );
    let pin_err = apply_migration(
        &RealSys,
        tmp3.path(),
        &pin_cat,
        &pin_plan.plan_digest,
        None,
        None,
    )
    .expect_err("pinned artifact rewrite must be refused");
    assert!(matches!(
        pin_err,
        ConfigMigrationError::ManualMigrationRequired { .. }
    ));
}

#[test]
fn traversal_paths_in_apply_and_journal_are_rejected() {
    // 1. Escaping apply path in workspace.omni.yaml is rejected.
    let tmp1 = tempfile::tempdir().unwrap();
    std::fs::write(
        tmp1.path().join("workspace.omni.yaml"),
        r#"projects: []
plugins:
  - source: builtin
    name: "@omni/javascript"
    modules:
      project_discovery:
        apply:
          - ../outside.yaml
"#,
    )
    .unwrap();
    let catalog = ProductionCatalog::new();
    let err = plan_migration(&RealSys, tmp1.path(), &catalog, None, None)
        .expect_err("escaping apply path must be rejected");
    assert!(
        matches!(err, ConfigMigrationError::EscapingApplyPath { .. }),
        "expected EscapingApplyPath, got {err:?}"
    );

    // 2. Tampered journal containing traversal or absolute paths fails closed
    //    with RecoveryBlocked before any read or write.
    let tmp2 = tempfile::tempdir().unwrap();
    setup_multi_file_workspace(tmp2.path());
    let scratch = tmp2.path().join(".omni/scratch/migrations");
    std::fs::create_dir_all(&scratch).unwrap();
    let evil_journal = serde_json::json!({
        "plan_digest": "deadbeef",
        "from_version": 1,
        "to_version": 2,
        "backup_dir": ".omni/scratch/migrations/deadbeef/backups",
        "files": [
            {
                "path": "../../etc/passwd",
                "before_digest": "0".repeat(64),
                "after_digest": "1".repeat(64),
                "backup_path": ".omni/scratch/migrations/deadbeef/backups/x",
                "staged_path": "/tmp/evil.staged",
                "completed": false
            }
        ]
    });
    std::fs::write(
        scratch.join("journal.json"),
        serde_json::to_vec_pretty(&evil_journal).unwrap(),
    )
    .unwrap();
    let err = resume_migration(&RealSys, tmp2.path(), "deadbeef")
        .expect_err("tampered journal path must fail closed");
    assert!(
        matches!(err, ConfigMigrationError::RecoveryBlocked { .. }),
        "expected RecoveryBlocked, got {err:?}"
    );
}

#[test]
fn migration_crate_has_no_plugin_or_wasm_dependencies() {
    let cargo_toml = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml"),
    )
    .expect("read Cargo.toml");
    for forbidden in ["omni_plugin", "wasmtime", "wit-bindgen"] {
        assert!(
            !cargo_toml.contains(forbidden),
            "omni_config_migration must not depend on `{forbidden}` (RFC §14.5: no plugin-provided migration code)"
        );
    }
}
