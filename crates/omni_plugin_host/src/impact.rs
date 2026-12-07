//! P08.5: the cycle-tolerant impact relation used only for affected/dependent
//! selection. It is never used for scheduling or cycle validation.
//!
//! Edges are `dependency -> dependent`. The relation is transitive and
//! cycle-safe. A workspace manifest/lockfile change selects every selected
//! member. Excluded roots are handled conservatively: when their evidence is
//! not complete, any selected project related to an excluded root is included.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use omni_plugin::{
    DependencyResolution, ProjectRootId, SourceDescriptor, WorkspacePath,
};

use crate::snapshot::StoredClaim;

#[derive(Debug, Clone, Default)]
pub struct ImpactRelation {
    dependents: BTreeMap<ProjectRootId, BTreeSet<ProjectRootId>>,
    membership: BTreeMap<WorkspacePath, BTreeSet<ProjectRootId>>,
    known: BTreeSet<ProjectRootId>,
    /// Sources with at least one unresolved dependency claim. When an excluded
    /// root changed, these cannot be related through a concrete target, so the
    /// conservative fallback keeps them in affected selection.
    unresolved_sources: BTreeSet<ProjectRootId>,
}

#[derive(Debug, Clone, Default)]
pub struct ImpactQuery {
    pub changed: BTreeSet<ProjectRootId>,
    /// Workspace roots whose shared manifest/lockfile changed.
    pub changed_shared_roots: BTreeSet<WorkspacePath>,
    pub selected: BTreeSet<ProjectRootId>,
    pub excluded: BTreeSet<ProjectRootId>,
    /// Whether the relation has complete evidence for the excluded roots.
    /// When false, the conservative fallback runs.
    pub excluded_evidence_complete: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ImpactError {
    #[error(
        "changed project `{0}` is not part of the retained workspace evidence"
    )]
    UnknownChangedRoot(String),
    #[error(
        "selected project `{0}` is not part of the retained workspace evidence"
    )]
    UnknownSelectedRoot(String),
}

impl ImpactRelation {
    pub fn new(
        claims: &[StoredClaim],
        project_edges: &BTreeMap<ProjectRootId, BTreeSet<ProjectRootId>>,
        workspace_roots: &BTreeSet<ProjectRootId>,
    ) -> Self {
        let mut relation = Self::default();
        relation.known.extend(workspace_roots.iter().cloned());
        for (dependent, dependencies) in project_edges {
            relation.known.insert(dependent.clone());
            for dependency in dependencies {
                relation.known.insert(dependency.clone());
                relation.add_edge(dependency.clone(), dependent);
            }
        }
        for stored in claims {
            if let omni_plugin::Claim::WorkspaceMembership {
                workspace_root,
                member_root,
                ..
            } = &stored.claim
            {
                let Ok(member) =
                    ProjectRootId::try_from(member_root.as_str().to_owned())
                else {
                    continue;
                };
                relation.known.insert(member.clone());
                relation
                    .membership
                    .entry(workspace_root.clone())
                    .or_default()
                    .insert(member);
            }
            if let omni_plugin::Claim::PackageDependency {
                source_root,
                resolution: DependencyResolution::Workspace { project_root },
                ..
            } = &stored.claim
                && let Ok(source) =
                    ProjectRootId::try_from(source_root.as_str().to_owned())
                && let Ok(target) =
                    ProjectRootId::try_from(project_root.as_str().to_owned())
            {
                // RFC 4.3: workspace claims with a project edge are
                // represented by that edge; do not double-count them.
                if !project_edges
                    .get(&source)
                    .is_some_and(|edges| edges.contains(&target))
                {
                    relation.known.insert(source.clone());
                    relation.known.insert(target.clone());
                    relation.add_edge(target, &source);
                }
            }
            if let omni_plugin::Claim::PackageDependency {
                source_root,
                resolution: DependencyResolution::Unresolved { .. },
                ..
            } = &stored.claim
                && let Ok(source) =
                    ProjectRootId::try_from(source_root.as_str().to_owned())
            {
                relation.unresolved_sources.insert(source);
            }
            if let omni_plugin::Claim::PackageDependency {
                source_root,
                requested,
                resolution: DependencyResolution::Unresolved { .. },
                ..
            } = &stored.claim
                && let Some(SourceDescriptor::Path { base, path }) =
                    &requested.source
                && let Some(target) =
                    join_relative(base.as_str(), path.as_str())
                && let Ok(target) = ProjectRootId::try_from(target)
                && let Ok(source) =
                    ProjectRootId::try_from(source_root.as_str().to_owned())
            {
                // An unresolved path claim still names its intended target;
                // keep it in the conservative relation so a change under an
                // excluded target can select the declaring project.
                relation.known.insert(source.clone());
                relation.known.insert(target.clone());
                relation.add_edge(target, &source);
            }
        }
        relation
    }

    fn add_edge(
        &mut self,
        dependency: ProjectRootId,
        dependent: &ProjectRootId,
    ) {
        self.dependents
            .entry(dependency)
            .or_default()
            .insert(dependent.clone());
    }

    pub fn impacted(
        &self,
        query: &ImpactQuery,
    ) -> Result<BTreeSet<ProjectRootId>, ImpactError> {
        for changed in &query.changed {
            if !self.known.contains(changed)
                && !query.excluded.contains(changed)
            {
                return Err(ImpactError::UnknownChangedRoot(
                    changed.as_str().to_owned(),
                ));
            }
        }
        for selected in &query.selected {
            if !self.known.contains(selected) {
                return Err(ImpactError::UnknownSelectedRoot(
                    selected.as_str().to_owned(),
                ));
            }
        }
        if query.changed.is_empty() && query.changed_shared_roots.is_empty() {
            return Ok(BTreeSet::new());
        }
        let mut visited = BTreeSet::new();
        let mut shared_touched_excluded = false;
        let mut queue: VecDeque<ProjectRootId> =
            query.changed.iter().cloned().collect();
        for shared in &query.changed_shared_roots {
            let mut matched = BTreeSet::new();
            if let Some(members) = self.membership.get(shared) {
                matched.extend(members.iter().cloned());
            }
            for selected in &query.selected {
                let path = selected.as_str();
                let shared = shared.as_str();
                if shared == "."
                    || path == shared
                    || (path.starts_with(shared)
                        && path.as_bytes().get(shared.len()) == Some(&b'/'))
                {
                    matched.insert(selected.clone());
                }
            }
            if matched.is_empty() {
                // No membership evidence for this workspace: over-select
                // rather than miss its members.
                matched.extend(query.selected.iter().cloned());
            }
            if matched.iter().any(|root| query.excluded.contains(root)) {
                shared_touched_excluded = true;
            }
            queue.extend(matched);
        }
        while let Some(root) = queue.pop_front() {
            if !visited.insert(root.clone()) {
                continue;
            }
            if let Some(dependents) = self.dependents.get(&root) {
                for dependent in dependents {
                    if !visited.contains(dependent) {
                        queue.push_back(dependent.clone());
                    }
                }
            }
        }
        let mut out = BTreeSet::new();
        for root in &visited {
            if query.selected.contains(root) {
                out.insert(root.clone());
            }
        }
        if query.excluded_evidence_complete || query.excluded.is_empty() {
            return Ok(out);
        }
        // Conservative fallback: include selected projects related to any
        // excluded root through the retained relation. Never select every
        // project merely because an excluded root exists.
        let mut related_to_excluded = BTreeSet::new();
        for excluded in &query.excluded {
            let mut queue: VecDeque<ProjectRootId> =
                std::iter::once(excluded.clone()).collect();
            let mut seen = BTreeSet::new();
            while let Some(root) = queue.pop_front() {
                if !seen.insert(root.clone()) {
                    continue;
                }
                if let Some(dependents) = self.dependents.get(&root) {
                    queue.extend(dependents.iter().cloned());
                }
                let dependencies: Vec<ProjectRootId> = self
                    .dependents
                    .iter()
                    .filter(|(_, dependents)| dependents.contains(&root))
                    .map(|(dependency, _)| dependency.clone())
                    .collect();
                queue.extend(dependencies);
                related_to_excluded.insert(root);
            }
        }
        for root in related_to_excluded {
            if query.selected.contains(&root) {
                out.insert(root);
            }
        }
        let conservative_unresolved =
            !query.changed.is_disjoint(&query.excluded)
                || shared_touched_excluded;
        if conservative_unresolved {
            let mut queue: VecDeque<ProjectRootId> = self
                .unresolved_sources
                .iter()
                .filter(|source| query.selected.contains(*source))
                .cloned()
                .collect();
            while let Some(root) = queue.pop_front() {
                if !visited.insert(root.clone()) {
                    continue;
                }
                if let Some(dependents) = self.dependents.get(&root) {
                    queue.extend(dependents.iter().cloned());
                }
            }
            for root in &visited {
                if query.selected.contains(root) {
                    out.insert(root.clone());
                }
            }
        }
        Ok(out)
    }
}

fn join_relative(base: &str, path: &str) -> Option<String> {
    let mut parts: Vec<&str> = base
        .split('/')
        .filter(|part| !part.is_empty() && *part != ".")
        .collect();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            part => parts.push(part),
        }
    }
    Some(if parts.is_empty() {
        ".".to_owned()
    } else {
        parts.join("/")
    })
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use omni_plugin::{
        Claim, DependencyResolution, PackageSystem, PackageSystemCore,
        ProjectRootId, RequestedDependency, WorkspacePath,
    };

    use super::*;
    use crate::snapshot::StoredClaim;

    fn root(value: &str) -> ProjectRootId {
        ProjectRootId::try_from(value.to_owned()).unwrap()
    }

    fn workspace_claim(source: &str, target: &str) -> StoredClaim {
        StoredClaim {
            activation: "a".into(),
            root: root(source),
            claim: Claim::PackageDependency {
                package_system: PackageSystem::Core(PackageSystemCore::Cargo),
                source_root: WorkspacePath::parse(source).unwrap(),
                dependency_name: target.into(),
                requested: RequestedDependency {
                    package_name: None,
                    version: None,
                    source: None,
                },
                resolution: DependencyResolution::Workspace {
                    project_root: WorkspacePath::parse(target).unwrap(),
                },
            },
        }
    }

    fn roots(values: &[&str]) -> BTreeSet<ProjectRootId> {
        values.iter().map(|value| root(value)).collect()
    }

    fn membership(workspace: &str, member: &str) -> StoredClaim {
        StoredClaim {
            activation: "a".into(),
            root: root(member),
            claim: Claim::WorkspaceMembership {
                package_system: PackageSystem::Core(PackageSystemCore::Cargo),
                workspace_root: WorkspacePath::parse(workspace).unwrap(),
                member_root: WorkspacePath::parse(member).unwrap(),
            },
        }
    }

    #[test]
    fn a_workspace_root_shared_change_selects_all_selected_members() {
        let relation = ImpactRelation::new(
            &[membership(".", "app")],
            &BTreeMap::new(),
            &roots(&["app", "explicit-only"]),
        );
        let mut query = query(&[], &["app", "explicit-only"]);
        query
            .changed_shared_roots
            .insert(WorkspacePath::parse(".").unwrap());
        let out = relation.impacted(&query).unwrap();
        assert!(out.contains(&root("app")));
        assert!(out.contains(&root("explicit-only")));
    }

    #[test]
    fn a_shared_workspace_change_expands_its_dependents() {
        let relation = ImpactRelation::new(
            &[membership("packages", "packages/app")],
            &BTreeMap::from([(
                root("consumer"),
                BTreeSet::from([root("packages/app")]),
            )]),
            &roots(&["packages/app", "consumer"]),
        );
        let mut query = query(&[], &["packages/app", "consumer"]);
        query
            .changed_shared_roots
            .insert(WorkspacePath::parse("packages").unwrap());
        let out = relation.impacted(&query).unwrap();
        assert!(out.contains(&root("packages/app")));
        assert!(
            out.contains(&root("consumer")),
            "a dependent outside the workspace is selected"
        );
    }

    #[test]
    fn a_shared_workspace_change_selects_only_its_members() {
        let relation = ImpactRelation::new(
            &[membership("packages", "packages/app")],
            &BTreeMap::new(),
            &roots(&["packages/app", "packages/lib", "standalone"]),
        );
        let mut query =
            query(&[], &["packages/app", "packages/lib", "standalone"]);
        query
            .changed_shared_roots
            .insert(WorkspacePath::parse("packages").unwrap());
        let out = relation.impacted(&query).unwrap();
        assert!(out.contains(&root("packages/app")));
        assert!(out.contains(&root("packages/lib")));
        assert!(!out.contains(&root("standalone")));
    }

    fn query(changed: &[&str], selected: &[&str]) -> ImpactQuery {
        ImpactQuery {
            changed: changed.iter().map(|value| root(value)).collect(),
            changed_shared_roots: BTreeSet::new(),
            selected: selected.iter().map(|value| root(value)).collect(),
            excluded: BTreeSet::new(),
            excluded_evidence_complete: false,
        }
    }

    #[test]
    fn direct_and_transitive_dependents_are_impacted() {
        let relation = ImpactRelation::new(
            &[
                workspace_claim("app", "lib"),
                workspace_claim("lib", "core"),
            ],
            &BTreeMap::new(),
            &roots(&["app", "lib", "core"]),
        );
        let out = relation
            .impacted(&query(&["core"], &["app", "lib", "core"]))
            .unwrap();
        assert_eq!(
            out,
            ["app", "lib", "core"]
                .into_iter()
                .map(root)
                .collect::<BTreeSet<_>>()
        );
    }

    #[test]
    fn cycles_terminate() {
        let relation = ImpactRelation::new(
            &[workspace_claim("a", "b"), workspace_claim("b", "a")],
            &BTreeMap::new(),
            &roots(&["a", "b"]),
        );
        let out = relation.impacted(&query(&["a"], &["a", "b"])).unwrap();
        assert_eq!(out.len(), 2);
    }

    #[test]
    fn workspace_manifest_changes_select_every_selected_member() {
        let relation = ImpactRelation::new(
            &[workspace_claim("app", "lib")],
            &BTreeMap::new(),
            &roots(&["app", "lib"]),
        );
        let mut query = query(&["app"], &["app", "lib"]);
        query
            .changed_shared_roots
            .insert(WorkspacePath::parse("Cargo.lock").unwrap());
        assert_eq!(relation.impacted(&query).unwrap().len(), 2);
    }

    #[test]
    fn project_edges_and_workspace_claims_combine_without_double_counting() {
        let edges =
            BTreeMap::from([(root("app"), BTreeSet::from([root("lib")]))]);
        let relation = ImpactRelation::new(
            &[
                workspace_claim("app", "lib"),
                workspace_claim("lib", "core"),
            ],
            &edges,
            &roots(&["app", "lib", "core"]),
        );
        let out = relation
            .impacted(&query(&["core"], &["app", "lib", "core"]))
            .unwrap();
        assert_eq!(out.len(), 3);
    }

    #[test]
    fn excluded_roots_use_the_conservative_relation() {
        let relation = ImpactRelation::new(
            &[workspace_claim("app", "excluded-lib")],
            &BTreeMap::new(),
            &roots(&["app", "excluded-lib"]),
        );
        let mut query = query(&["app"], &["app"]);
        query.excluded.insert(root("excluded-lib"));
        let out = relation.impacted(&query).unwrap();
        assert!(out.contains(&root("app")));
    }

    #[test]
    fn independent_leaf_can_select_itself() {
        let relation =
            ImpactRelation::new(&[], &BTreeMap::new(), &roots(&["leaf"]));
        let out = relation.impacted(&query(&["leaf"], &["leaf"])).unwrap();
        assert_eq!(out, roots(&["leaf"]));
    }

    #[test]
    fn full_workspace_with_independent_member_is_accepted() {
        let relation = ImpactRelation::new(
            &[workspace_claim("app", "lib")],
            &BTreeMap::new(),
            &roots(&["app", "lib", "standalone"]),
        );
        let out = relation
            .impacted(&query(&["app"], &["app", "lib", "standalone"]))
            .unwrap();
        assert!(out.contains(&root("app")));
        assert!(!out.contains(&root("standalone")));
    }

    #[test]
    fn changed_under_excluded_root_uses_fallback() {
        let relation = ImpactRelation::new(
            &[
                workspace_claim("app", "lib"),
                workspace_claim("lib", "core"),
            ],
            &BTreeMap::new(),
            &roots(&["app", "lib", "core"]),
        );
        let mut query = query(&["core"], &["app", "lib"]);
        query.excluded.insert(root("core"));
        let out = relation.impacted(&query).unwrap();
        assert!(out.contains(&root("app")));
    }

    #[test]
    fn excluded_chain_between_selected_projects_is_found() {
        let relation = ImpactRelation::new(
            &[
                workspace_claim("app", "lib"),
                workspace_claim("lib", "core"),
            ],
            &BTreeMap::new(),
            &roots(&["app", "lib", "core"]),
        );
        let mut query = query(&["core"], &["app", "core"]);
        query.excluded.insert(root("lib"));
        let out = relation.impacted(&query).unwrap();
        assert!(out.contains(&root("app")));
    }

    #[test]
    fn an_unresolved_path_claim_keeps_an_excluded_dependent() {
        let unresolved = StoredClaim {
            activation: "a".into(),
            root: root("app"),
            claim: Claim::PackageDependency {
                package_system: PackageSystem::Core(PackageSystemCore::Cargo),
                source_root: WorkspacePath::parse("app").unwrap(),
                dependency_name: "lib".into(),
                requested: RequestedDependency {
                    package_name: None,
                    version: None,
                    source: Some(omni_plugin::SourceDescriptor::Path {
                        base: WorkspacePath::parse("app").unwrap(),
                        path: omni_plugin::DeclaredRelativePath::parse(
                            "../lib",
                        )
                        .unwrap(),
                    }),
                },
                resolution: DependencyResolution::Unresolved {
                    reason: Some("no Cargo.toml".into()),
                },
            },
        };
        let relation = ImpactRelation::new(
            &[unresolved],
            &BTreeMap::new(),
            &roots(&["app", "lib"]),
        );
        let mut query = query(&["lib"], &["app"]);
        query.excluded.insert(root("lib"));
        let out = relation.impacted(&query).unwrap();
        assert!(out.contains(&root("app")), "{out:?}");
    }

    #[test]
    fn an_unresolved_workspace_claim_keeps_an_excluded_dependent() {
        let unresolved = StoredClaim {
            activation: "a".into(),
            root: root("app"),
            claim: Claim::PackageDependency {
                package_system: PackageSystem::Core(PackageSystemCore::Npm),
                source_root: WorkspacePath::parse("app").unwrap(),
                dependency_name: "lib".into(),
                requested: RequestedDependency {
                    package_name: None,
                    version: Some("*".into()),
                    source: Some(omni_plugin::SourceDescriptor::Workspace {}),
                },
                resolution: DependencyResolution::Unresolved {
                    reason: Some("workspace protocol without a link".into()),
                },
            },
        };
        let relation = ImpactRelation::new(
            &[unresolved],
            &BTreeMap::new(),
            &roots(&["app", "lib"]),
        );
        let mut query = query(&["lib"], &["app"]);
        query.excluded.insert(root("lib"));
        let out = relation.impacted(&query).unwrap();
        assert!(out.contains(&root("app")), "{out:?}");
    }

    #[test]
    fn shared_root_change_covers_an_unresolved_excluded_dependent() {
        let relation = ImpactRelation::new(
            &[
                membership("packages", "lib"),
                StoredClaim {
                    activation: "a".into(),
                    root: root("app"),
                    claim: Claim::PackageDependency {
                        package_system: PackageSystem::Core(
                            PackageSystemCore::Npm,
                        ),
                        source_root: WorkspacePath::parse("app").unwrap(),
                        dependency_name: "lib".into(),
                        requested: RequestedDependency {
                            package_name: None,
                            version: Some("*".into()),
                            source: Some(
                                omni_plugin::SourceDescriptor::Workspace {},
                            ),
                        },
                        resolution: DependencyResolution::Unresolved {
                            reason: Some("no link".into()),
                        },
                    },
                },
            ],
            &BTreeMap::new(),
            &roots(&["app", "lib"]),
        );
        let mut query = query(&[], &["app"]);
        query
            .changed_shared_roots
            .insert(WorkspacePath::parse("packages").unwrap());
        query.excluded.insert(root("lib"));
        let out = relation.impacted(&query).unwrap();
        assert!(out.contains(&root("app")), "{out:?}");
    }

    #[test]
    fn unresolved_source_dependents_are_selected_conservatively() {
        let relation = ImpactRelation::new(
            &[StoredClaim {
                activation: "a".into(),
                root: root("app"),
                claim: Claim::PackageDependency {
                    package_system: PackageSystem::Core(PackageSystemCore::Npm),
                    source_root: WorkspacePath::parse("app").unwrap(),
                    dependency_name: "lib".into(),
                    requested: RequestedDependency {
                        package_name: None,
                        version: Some("*".into()),
                        source: Some(
                            omni_plugin::SourceDescriptor::Workspace {},
                        ),
                    },
                    resolution: DependencyResolution::Unresolved {
                        reason: Some("no link".into()),
                    },
                },
            }],
            &BTreeMap::from([(root("consumer"), roots(&["app"]))]),
            &roots(&["app", "consumer", "lib"]),
        );
        let mut query = query(&["lib"], &["app", "consumer"]);
        query.excluded.insert(root("lib"));
        let out = relation.impacted(&query).unwrap();
        assert!(out.contains(&root("app")), "{out:?}");
        assert!(out.contains(&root("consumer")), "{out:?}");
    }

    #[test]
    fn unknown_changed_root_is_an_actionable_error() {
        let relation =
            ImpactRelation::new(&[], &BTreeMap::new(), &roots(&["known"]));
        assert!(matches!(
            relation.impacted(&query(&["missing"], &[])),
            Err(ImpactError::UnknownChangedRoot(_))
        ));
    }
}
