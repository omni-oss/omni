use std::{
    collections::{BTreeSet, HashMap, HashSet},
    fmt::Debug,
    hash::{DefaultHasher, Hash, Hasher as _},
};

use merge::Merge;
use petgraph::{
    Direction,
    algo::{is_cyclic_directed, kosaraju_scc},
    graph::{DiGraph, EdgeIndex, NodeIndex},
    visit::{Bfs, IntoNodeReferences as _, Reversed},
};
use sets::unordered_set;
use strum::{EnumDiscriminants, IntoDiscriminant as _};

pub trait ExtensionGraphNode: Clone + Merge + Debug {
    type Id: Eq + Hash + Clone + Debug;

    fn id(&self) -> &Self::Id;

    /// A user-facing name for this node. The default keeps the previous
    /// `Debug` rendering for node types that already use display values as
    /// their ids; node types with internal ids override it.
    fn display_id(&self) -> String {
        format!("{:?}", self.id())
    }

    #[inline(always)]
    /// Implement this method if merge for this is skipped
    fn set_id(&mut self, id: &Self::Id) {
        _ = id;
    }
    fn extendee_ids(&self) -> &[Self::Id];
    #[inline(always)]
    /// Implement this method if merge for this is skipped
    fn set_extendee_ids(&mut self, extendee_ids: &[Self::Id]) {
        _ = extendee_ids;
    }
}

#[derive(Debug, Default)]
pub struct ExtensionGraph<T: Merge + ExtensionGraphNode> {
    index_map: HashMap<T::Id, NodeIndex>,
    di_graph: DiGraph<T, ()>,
    path_traversals: HashMap<T::Id, PathTraversalKey>,
    processed_nodes: HashMap<PathTraversalKey, T>,
}

impl<T: ExtensionGraphNode> ExtensionGraph<T> {
    pub fn new() -> Self {
        Self {
            index_map: HashMap::new(),
            di_graph: DiGraph::new(),
            path_traversals: HashMap::new(),
            processed_nodes: HashMap::new(),
        }
    }

    pub fn from_nodes(nodes: Vec<T>) -> ExtensionGraphResult<Self> {
        let mut graph = Self::new();

        for node in nodes {
            graph.add_node(node)?;
        }

        graph.connect_nodes()?;

        Ok(graph)
    }
}

impl<T: Merge + ExtensionGraphNode> ExtensionGraph<T> {
    pub fn get_or_process_all_nodes(&mut self) -> ExtensionGraphResult<Vec<T>> {
        let ids = self.get_all_node_ids();
        let mut nodes = vec![];

        for id in ids {
            let node = if let Some(node) = self.get_processed_node(&id) {
                node
            } else {
                self.process_node_by_id(&id)?
            };
            nodes.push(node.clone());
        }

        Ok(nodes)
    }

    fn get_all_node_ids(&self) -> Vec<T::Id> {
        let mut ids = vec![];

        for ni in self.di_graph.node_indices() {
            let id = self.di_graph[ni].id().clone();
            ids.push(id);
        }

        ids
    }

    fn add_node(&mut self, node: T) -> ExtensionGraphResult<NodeIndex> {
        let id = node.id().clone();

        if self.index_map.contains_key(&id) {
            Err(ExtensionGraphErrorInner::NodeAlreadyExists {
                message: format!("Node already exists: {id:?}"),
            })?;
        }

        let ni = self.di_graph.add_node(node);
        self.index_map.insert(id, ni);

        Ok(ni)
    }

    fn get_node_index(&self, id: &T::Id) -> Option<NodeIndex> {
        self.index_map.get(id).copied()
    }

    fn _get_node(&self, id: &T::Id) -> Option<&T> {
        self.get_node_index(id)
            .and_then(|ni| self.di_graph.node_weight(ni))
    }

    fn add_edge(
        &mut self,
        extender: NodeIndex,
        extendee: NodeIndex,
    ) -> ExtensionGraphResult<EdgeIndex> {
        let ei = self.di_graph.add_edge(extendee, extender, ());

        if is_cyclic_directed(&self.di_graph) {
            self.di_graph.remove_edge(ei);

            Err(ExtensionGraphErrorInner::CyclicDependency {
                message: format!("'{extendee:?}' -> '{extender:?}'"),
            })?;
        }

        Ok(ei)
    }

    fn _add_edge_by_id(
        &mut self,
        extender: T::Id,
        extendee: T::Id,
    ) -> ExtensionGraphResult<EdgeIndex> {
        let extender = self.get_node_index(&extender).ok_or_else(|| {
            ExtensionGraphErrorInner::NodeNotFound {
                message: format!("Node not found: {extender:?}"),
            }
        })?;
        let extendee = self.get_node_index(&extendee).ok_or_else(|| {
            ExtensionGraphErrorInner::NodeNotFound {
                message: format!("Node not found: {extendee:?}"),
            }
        })?;

        self.add_edge(extender, extendee)
    }

    fn connect_nodes(&mut self) -> ExtensionGraphResult<()> {
        self.di_graph.clear_edges();

        let nodes = self
            .di_graph
            .node_references()
            .map(|(ni, node)| (ni, node.clone()))
            .collect::<Vec<_>>();

        for (extender_idx, node) in nodes {
            let extendee_ids = node.extendee_ids();

            for extendee_id in extendee_ids {
                let extendee_idx = self
                    .get_node_index(extendee_id)
                    .ok_or_else(|| ExtensionGraphErrorInner::NodeNotFound {
                        message: format!("Node not found: {extendee_id:?}"),
                    })?;
                self.add_edge(extender_idx, extendee_idx)?;
            }
        }

        Ok(())
    }

    pub fn process_node_by_id<'a>(
        &'a mut self,
        id: &T::Id,
    ) -> ExtensionGraphResult<&'a T> {
        // if we've already processed this node, return it
        if let Some(path) = self.path_traversals.get(id) {
            return Ok(self
                .processed_nodes
                .get(path)
                .expect("should be able to get processed node"));
        }

        let node = self.get_node_index(id).ok_or_else(|| {
            ExtensionGraphErrorInner::NodeNotFound {
                message: format!("'{id:?}'"),
            }
        })?;

        let node_indices = self.closure_indices(node)?;

        if self.cache_exists_by_path(&node_indices) {
            if !self.cached_path_exists(id) {
                self.cache_path(id, &node_indices);
            }

            return Ok(self
                .get_processed_node_by_path(&node_indices)
                .expect("Should be able to get processed node"));
        }

        let total_nodes = node_indices.len();
        let mut prev_processed_node: Option<T> = None;
        let mut visited = HashSet::<NodeIndex>::new();

        for i in 0..total_nodes {
            let path = &node_indices[..=i];
            let node_index = node_indices[i];

            // if we've already visited this node, don't process it entirely
            if visited.contains(&node_index) {
                continue;
            }

            let current_node = self.di_graph[node_index].clone();

            let resulting_node = if let Some(node) =
                self.get_processed_node_by_path(path).cloned()
            {
                node
            } else if i == 0 {
                current_node
            } else {
                let mut merged_node = prev_processed_node
                    .clone()
                    .expect("Should have a previous node");
                merged_node.set_id(current_node.id());
                merged_node.set_extendee_ids(current_node.extendee_ids());
                merged_node.merge(current_node);

                merged_node
            };

            visited.insert(node_index);
            if !self.cache_exists_by_path(path) {
                self.cache_by_path(path, resulting_node.clone());
            }
            prev_processed_node = Some(resulting_node);
        }

        // save the path to the cache for future lookups
        self.cache_path(id, &node_indices);

        Ok(self
            .get_processed_node(id)
            .expect("At this point, the resulting node should exist"))
    }

    /// The extension closure of `node` in application order: every
    /// transitive extendee once, ancestors before descendants, ending with
    /// `node` itself. Direct bases keep their listed order; when that
    /// cannot hold alongside ancestors-first, an error names the entries.
    fn closure_indices(
        &self,
        node: NodeIndex,
    ) -> ExtensionGraphResult<Vec<NodeIndex>> {
        let mut order = vec![];
        let mut seen = HashSet::new();
        self.visit_bases(node, &mut seen, &mut order);

        let position = order
            .iter()
            .enumerate()
            .map(|(i, ni)| (*ni, i))
            .collect::<HashMap<_, _>>();

        // Use the previous DFS order to break ties, but let the complete set
        // of precedence constraints determine which nodes are ready.
        let mut precedence = DiGraph::<_, ()>::new();
        for &ni in &order {
            precedence.add_node(ni);
        }
        let mut listed_edges = vec![];
        for (target, &ni) in order.iter().enumerate() {
            let target = NodeIndex::new(target);
            let mut seen_bases = HashSet::new();
            let bases = self.di_graph[ni]
                .extendee_ids()
                .iter()
                .filter_map(|id| self.get_node_index(id))
                .filter(|base| seen_bases.insert(*base))
                .map(|base| NodeIndex::new(position[&base]))
                .collect::<Vec<_>>();

            for &base in &bases {
                precedence.add_edge(base, target, ());
            }
            for pair in bases.windows(2) {
                precedence.add_edge(pair[0], pair[1], ());
                listed_edges.push((ni, pair[0], pair[1]));
            }
        }

        let mut incoming = precedence
            .node_indices()
            .map(|n| {
                precedence
                    .neighbors_directed(n, Direction::Incoming)
                    .count()
            })
            .collect::<Vec<_>>();
        let mut ready = precedence
            .node_indices()
            .filter(|n| incoming[n.index()] == 0)
            .collect::<BTreeSet<_>>();
        let mut sorted = Vec::with_capacity(order.len());
        while let Some(next) = ready.pop_first() {
            sorted.push(precedence[next]);
            for dependent in precedence.neighbors(next) {
                incoming[dependent.index()] -= 1;
                if incoming[dependent.index()] == 0 {
                    ready.insert(dependent);
                }
            }
        }
        if sorted.len() == order.len() {
            return Ok(sorted);
        }

        // Ancestry was checked when the graph was built. A cycle here must
        // include at least one listed-order edge; report one from the cycle.
        let mut component = vec![0; order.len()];
        for (i, nodes) in kosaraju_scc(&precedence).into_iter().enumerate() {
            for n in nodes {
                component[n.index()] = i;
            }
        }
        let (owner, first, second) = listed_edges
            .into_iter()
            .find(|(_, a, b)| component[a.index()] == component[b.index()])
            .expect("a precedence cycle contains a listed-order edge");
        let conflict = ConflictingOrder {
            node: self.di_graph[owner].display_id(),
            first: self.di_graph[precedence[first]].display_id(),
            second: self.di_graph[precedence[second]].display_id(),
        };
        // Keep the public, exhaustive Rust kind enum unchanged. The report
        // still exposes the more specific diagnostic code.
        Err(ExtensionGraphError::from(eyre::Report::new(conflict)))
    }

    fn visit_bases(
        &self,
        node: NodeIndex,
        seen: &mut HashSet<NodeIndex>,
        order: &mut Vec<NodeIndex>,
    ) {
        if !seen.insert(node) {
            return;
        }

        for id in self.di_graph[node].extendee_ids() {
            if let Some(base) = self.get_node_index(id) {
                self.visit_bases(base, seen, order);
            }
        }

        order.push(node);
    }

    /// The raw, unmerged nodes of `id`'s extension closure, in the exact
    /// order they are merged when the node is processed. Each node appears
    /// once, so a shared (diamond) ancestor is not repeated.
    pub fn raw_layers_by_id(
        &self,
        id: &T::Id,
    ) -> ExtensionGraphResult<Vec<&T>> {
        let node = self.get_node_index(id).ok_or_else(|| {
            ExtensionGraphErrorInner::NodeNotFound {
                message: format!("'{id:?}'"),
            }
        })?;

        Ok(self
            .closure_indices(node)?
            .into_iter()
            .map(|ni| &self.di_graph[ni])
            .collect())
    }

    fn cache_exists_by_path(&self, path_traversal: &[NodeIndex]) -> bool {
        let key = PathTraversalKey::new(path_traversal);

        self.processed_nodes.contains_key(&key)
    }

    fn cache_by_path(&mut self, path_traversal: &[NodeIndex], node: T) {
        let key = PathTraversalKey::new(path_traversal);
        self.processed_nodes.insert(key, node);
    }

    fn cached_path_exists(&self, node_id: &T::Id) -> bool {
        self.path_traversals.contains_key(node_id)
    }

    fn cache_path(&mut self, node_id: &T::Id, path_traversal: &[NodeIndex]) {
        let key = PathTraversalKey::new(path_traversal);
        self.path_traversals.insert(node_id.clone(), key);
    }

    fn get_processed_node<'a>(&'a self, id: &T::Id) -> Option<&'a T> {
        let key = self.path_traversals.get(id).copied()?;

        self.processed_nodes.get(&key)
    }

    fn get_processed_node_by_path<'a>(
        &'a self,
        path_traversal: &[NodeIndex],
    ) -> Option<&'a T> {
        let key = PathTraversalKey::new(path_traversal);

        self.processed_nodes.get(&key)
    }

    pub fn get_transitive_extendee_ids(
        &self,
        id: &T::Id,
    ) -> Result<Vec<T::Id>, ExtensionGraphError> {
        let mut ids = unordered_set![];

        let graph = Reversed(&self.di_graph);
        let mut dfs = Bfs::new(
            graph,
            self.get_node_index(id).ok_or_else(|| {
                ExtensionGraphErrorInner::NodeNotFound {
                    message: format!("node not found: {id:?}"),
                }
            })?,
        );

        while let Some(ni) = dfs.next(graph) {
            let id = self.di_graph[ni].id().clone();
            ids.insert(id);
        }

        Ok(ids.into_iter().collect::<Vec<_>>())
    }
}

#[derive(Hash, PartialEq, Eq, Clone, Copy, Debug)]
struct PathTraversalKey(u64);

impl PathTraversalKey {
    pub fn new(path: &[NodeIndex]) -> Self {
        let mut hasher = DefaultHasher::new();
        path.hash(&mut hasher);
        let hashed = hasher.finish();

        Self(hashed)
    }
}

#[derive(Debug, thiserror::Error, omni_diagnostic::Diagnostic)]
#[error(transparent)]
#[diagnostic(forward)]
pub struct ExtensionGraphError(pub(crate) ExtensionGraphErrorInner);

impl<T: Into<ExtensionGraphErrorInner>> From<T> for ExtensionGraphError {
    fn from(value: T) -> Self {
        let repr = value.into();
        Self(repr)
    }
}

impl ExtensionGraphError {
    pub fn kind(&self) -> ExtensionGraphErrorKind {
        self.0.discriminant()
    }
}

pub type ExtensionGraphResult<T> = Result<T, ExtensionGraphError>;

#[derive(
    Debug, thiserror::Error, EnumDiscriminants, omni_diagnostic::Diagnostic,
)]
#[strum_discriminants(name(ExtensionGraphErrorKind), vis(pub))]
pub(crate) enum ExtensionGraphErrorInner {
    /// Configurations extend each other in a cycle.
    #[error("cyclic dependency detected: {message}")]
    #[diagnostic(
        code = "project.extends_cycle",
        hint = "remove the circular `extends` chain between the project configurations"
    )]
    CyclicDependency { message: String },

    #[error("node already exists: {message}")]
    #[diagnostic(skip)]
    NodeAlreadyExists { message: String },

    #[error("node not found: {message}")]
    #[diagnostic(skip)]
    NodeNotFound { message: String },

    #[error(transparent)]
    #[diagnostic(delegate)]
    Unknown(#[from] eyre::Error),
}

/// A node's listed base order conflicts with another extension constraint.
#[derive(Debug, thiserror::Error, omni_diagnostic::Diagnostic)]
#[error(
    "`{node}` lists `{first}` before `{second}`, but `{second}` must be applied before `{first}`"
)]
#[diagnostic(
    code = "project.extends_order_conflict",
    hint = "reorder conflicting `extends` lists to agree with each other and put ancestors before their descendants"
)]
struct ConflictingOrder {
    #[diagnostic(detail)]
    node: String,
    #[diagnostic(detail)]
    first: String,
    #[diagnostic(detail)]
    second: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Merge, Clone, Debug, PartialEq, Eq)]
    struct TestNode {
        #[merge(skip)]
        id: i32,

        #[merge(skip)]
        extends: Vec<i32>,

        #[merge(strategy = merge::vec::append)]
        items: Vec<i32>,
    }

    impl ExtensionGraphNode for TestNode {
        type Id = i32;

        fn id(&self) -> &Self::Id {
            &self.id
        }

        fn set_id(&mut self, id: &Self::Id) {
            self.id = *id;
        }

        fn extendee_ids(&self) -> &[Self::Id] {
            &self.extends
        }

        fn set_extendee_ids(&mut self, extendee_ids: &[Self::Id]) {
            self.extends = extendee_ids.to_vec();
        }
    }

    #[test]
    fn test_get_processed_node_linear_extensions() {
        let mut graph = ExtensionGraph::from_nodes(vec![
            TestNode {
                id: 1,
                extends: vec![],
                items: vec![1, 2, 3],
            },
            TestNode {
                id: 2,
                extends: vec![1],
                items: vec![4, 5],
            },
            TestNode {
                id: 3,
                extends: vec![2],
                items: vec![6, 7],
            },
        ])
        .expect("can't process nodes");

        let processed_node = graph
            .process_node_by_id(&3)
            .expect("Can't get processed node")
            .clone();

        assert_eq!(
            processed_node,
            TestNode {
                id: 3,
                extends: vec![2],
                items: vec![1, 2, 3, 4, 5, 6, 7]
            }
        );
    }

    #[test]
    fn test_get_processed_node_multiple_extensions() {
        let mut graph = ExtensionGraph::from_nodes(vec![
            TestNode {
                id: 1,
                extends: vec![],
                items: vec![1, 2, 3],
            },
            TestNode {
                id: 2,
                extends: vec![1],
                items: vec![4, 5],
            },
            TestNode {
                id: 3,
                extends: vec![2],
                items: vec![6, 7],
            },
            TestNode {
                id: 4,
                extends: vec![1, 2, 3],
                items: vec![8, 9],
            },
        ])
        .expect("can't process nodes");

        let processed_node = graph
            .process_node_by_id(&4)
            .expect("Can't get processed node")
            .clone();

        assert_eq!(
            processed_node,
            TestNode {
                id: 4,
                extends: vec![1, 2, 3],
                items: vec![1, 2, 3, 4, 5, 6, 7, 8, 9]
            }
        );
    }

    #[test]
    fn test_should_linearize_diamond_pattern() {
        let mut graph = ExtensionGraph::from_nodes(vec![
            TestNode {
                id: 1,
                extends: vec![],
                items: vec![1, 2, 3],
            },
            TestNode {
                id: 2,
                extends: vec![1],
                items: vec![4, 5],
            },
            TestNode {
                id: 3,
                extends: vec![2],
                items: vec![6, 7],
            },
            TestNode {
                id: 4,
                extends: vec![2, 3],
                items: vec![8, 9],
            },
        ])
        .expect("should be able to create from diamond pattern");

        let processed_node = graph
            .process_node_by_id(&4)
            .expect("Can't get processed node")
            .clone();

        assert_eq!(
            processed_node,
            TestNode {
                id: 4,
                extends: vec![2, 3],
                items: vec![1, 2, 3, 4, 5, 6, 7, 8, 9]
            }
        );
    }

    #[test]
    fn test_should_handle_common_ancestor() {
        let mut graph = ExtensionGraph::from_nodes(vec![
            TestNode {
                id: 1,
                extends: vec![],
                items: vec![1, 2, 3],
            },
            TestNode {
                id: 2,
                extends: vec![1],
                items: vec![4, 5],
            },
            TestNode {
                id: 3,
                extends: vec![1],
                items: vec![6, 7],
            },
        ])
        .expect("should be able to create from diamond pattern");

        let processed_node_1 = graph
            .process_node_by_id(&2)
            .expect("Can't get processed node")
            .clone();

        let processed_node_2 = graph
            .process_node_by_id(&3)
            .expect("Can't get processed node")
            .clone();

        assert_eq!(
            processed_node_1,
            TestNode {
                id: 2,
                extends: vec![1],
                items: vec![1, 2, 3, 4, 5]
            }
        );
        assert_eq!(
            processed_node_2,
            TestNode {
                id: 3,
                extends: vec![1],
                items: vec![1, 2, 3, 6, 7]
            }
        );
    }

    #[test]
    fn test_should_handle_deep_common_ancestor() {
        let mut graph = ExtensionGraph::from_nodes(vec![
            TestNode {
                id: 1,
                extends: vec![],
                items: vec![1],
            },
            TestNode {
                id: 11,
                extends: vec![1],
                items: vec![11],
            },
            TestNode {
                id: 2,
                extends: vec![1, 11],
                items: vec![2],
            },
            TestNode {
                id: 3,
                extends: vec![1, 11],
                items: vec![3],
            },
        ])
        .expect("should be able to create from diamond pattern");

        let processed_node_1 = graph
            .process_node_by_id(&2)
            .expect("Can't get processed node")
            .clone();

        let processed_node_2 = graph
            .process_node_by_id(&3)
            .expect("Can't get processed node")
            .clone();

        assert_eq!(
            processed_node_1,
            TestNode {
                id: 2,
                extends: vec![1, 11],
                items: vec![1, 11, 2]
            }
        );
        assert_eq!(
            processed_node_2,
            TestNode {
                id: 3,
                extends: vec![1, 11],
                items: vec![1, 11, 3]
            }
        );
    }

    fn node(id: i32, extends: &[i32]) -> TestNode {
        TestNode {
            id,
            extends: extends.to_vec(),
            items: vec![id],
        }
    }

    fn raw_ids(graph: &ExtensionGraph<TestNode>, id: i32) -> Vec<i32> {
        graph
            .raw_layers_by_id(&id)
            .expect("raw layers")
            .into_iter()
            .map(|n| n.id)
            .collect()
    }

    #[test]
    fn raw_layers_of_a_root_are_only_itself() {
        let graph = ExtensionGraph::from_nodes(vec![node(1, &[])]).unwrap();

        assert_eq!(raw_ids(&graph, 1), vec![1]);
    }

    #[test]
    fn raw_layers_are_unmerged_and_keep_their_own_data() {
        let graph = ExtensionGraph::from_nodes(vec![
            node(1, &[]),
            node(2, &[1]),
            node(3, &[2]),
        ])
        .unwrap();

        let layers = graph.raw_layers_by_id(&3).unwrap();

        assert_eq!(
            layers.iter().map(|n| n.items.clone()).collect::<Vec<_>>(),
            vec![vec![1], vec![2], vec![3]]
        );
    }

    #[test]
    fn raw_layers_apply_a_diamond_ancestor_once() {
        let graph = ExtensionGraph::from_nodes(vec![
            node(1, &[]),
            node(11, &[1]),
            node(12, &[1]),
            node(2, &[11, 12]),
        ])
        .unwrap();

        let ids = raw_ids(&graph, 2);

        assert_eq!(ids.iter().filter(|i| **i == 1).count(), 1);
        assert_eq!(ids.first(), Some(&1));
        assert_eq!(ids.last(), Some(&2));
        assert_eq!(ids.len(), 4);
    }

    #[test]
    fn replaying_raw_layers_equals_the_processed_node() {
        let mut graph = ExtensionGraph::from_nodes(vec![
            node(1, &[]),
            node(11, &[1]),
            node(12, &[1]),
            node(2, &[11, 12]),
        ])
        .unwrap();

        let mut layers =
            graph.raw_layers_by_id(&2).unwrap().into_iter().cloned();
        let mut replayed = layers.next().unwrap();
        for layer in layers {
            replayed.set_id(layer.id());
            replayed.set_extendee_ids(layer.extendee_ids());
            replayed.merge(layer);
        }
        let processed = graph.process_node_by_id(&2).unwrap();

        assert_eq!(&replayed, processed);
    }

    #[test]
    fn raw_layers_exclude_unrelated_nodes_and_unknown_ids_error() {
        let graph = ExtensionGraph::from_nodes(vec![
            node(1, &[]),
            node(2, &[1]),
            node(9, &[]),
        ])
        .unwrap();

        assert_eq!(raw_ids(&graph, 2), vec![1, 2]);
        assert_eq!(
            graph.raw_layers_by_id(&404).unwrap_err().kind(),
            ExtensionGraphErrorKind::NodeNotFound
        );
    }

    #[test]
    fn closure_puts_ancestors_first_for_redundant_listing() {
        let graph = ExtensionGraph::from_nodes(vec![
            node(1, &[]),
            node(2, &[1]),
            node(3, &[1, 2]),
            node(4, &[2]),
        ])
        .unwrap();

        assert_eq!(raw_ids(&graph, 3), vec![1, 2, 3]);
        assert_eq!(raw_ids(&graph, 4), vec![1, 2, 4]);
    }

    #[test]
    fn conflicting_listed_order_is_reported() {
        let mut graph = ExtensionGraph::from_nodes(vec![
            node(1, &[]),
            node(2, &[1]),
            node(3, &[2, 1]),
        ])
        .unwrap();

        let err = graph.raw_layers_by_id(&3).unwrap_err();
        assert_eq!(err.kind(), ExtensionGraphErrorKind::Unknown);
        let msg = err.to_string();
        assert!(
            msg.contains("`3`") && msg.contains("`2`") && msg.contains("`1`")
        );
        for error in [err, graph.process_node_by_id(&3).unwrap_err()] {
            let report = eyre::Report::new(error);
            let diagnostic =
                omni_diagnostic::find(&report).expect("conflict diagnostic");
            assert_eq!(diagnostic.code(), "project.extends_order_conflict");
        }
        assert_eq!(raw_ids(&graph, 2), vec![1, 2]);
    }

    #[test]
    fn uneven_shared_ancestors_are_valid() {
        let graph = ExtensionGraph::from_nodes(vec![
            node(1, &[]),
            node(2, &[1]),
            node(3, &[2]),
            node(4, &[1]),
            node(5, &[3, 4]),
        ])
        .unwrap();

        assert_eq!(raw_ids(&graph, 5), vec![1, 2, 3, 4, 5]);
    }

    #[test]
    fn another_branch_can_order_bases_visited_earlier() {
        let mut graph = ExtensionGraph::from_nodes(vec![
            node(1, &[]),
            node(2, &[]),
            node(3, &[1]),
            node(4, &[2, 1]),
            node(5, &[3, 4]),
        ])
        .unwrap();

        assert_eq!(raw_ids(&graph, 5), vec![2, 1, 3, 4, 5]);
        graph.process_node_by_id(&5).unwrap();
    }

    #[test]
    fn listed_order_is_valid_for_both_orders_of_independent_bases() {
        let graph = ExtensionGraph::from_nodes(vec![
            node(1, &[]),
            node(2, &[]),
            node(3, &[2, 1]),
        ])
        .unwrap();

        assert_eq!(raw_ids(&graph, 3), vec![2, 1, 3]);
    }
}
