//! Subgraph replacement: swap a set of nodes for another subgraph in one step.
//!
//! Traceability: `doc/24_Longest_Path_and_Graph_Surgery_Primitives.md` (`SURG-1`).

use std::collections::{HashMap, HashSet};
use std::hash::Hash;

use petgraph::visit::EdgeRef;
use thiserror::Error;

use super::{Direction, EdgeIndex, MemoryDag, NodeIndex};
use crate::longest_path::one_cycle;
use crate::model::EdgePayload;
use crate::resolve::topological_indices;
use crate::traits::NodePayload;

/// Edges as `(parent, child, payload)`.
type Links<K> = Vec<(K, K, EdgePayload)>;

/// Why [`MemoryDag::replace_subgraph`] refused a replacement. The graph is unchanged.
///
/// Nodes are named by the display form of their keys. Every list is sorted and has no repeats, and
/// it names every offender, except that `Cycle` names one cycle.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum SurgeryError {
    /// Nodes to remove are not in the graph.
    #[error("nodes to remove are not in the graph: {}", keys.join(", "))]
    UnknownNodes {
        /// The unknown nodes.
        keys: Vec<String>,
    },

    /// The replacement lists several nodes with the same key.
    #[error("the replacement repeats nodes: {}", keys.join(", "))]
    DuplicateNodes {
        /// The repeated keys.
        keys: Vec<String>,
    },

    /// Replacement nodes have the keys of nodes that stay in the graph.
    #[error("replacement nodes collide with nodes that stay: {}", keys.join(", "))]
    KeyCollision {
        /// The keys in use.
        keys: Vec<String>,
    },

    /// An edge of the replacement, or a boundary map, leads to nodes that the replacement lacks.
    #[error("nodes are not in the replacement: {}", keys.join(", "))]
    NotInReplacement {
        /// The missing nodes.
        keys: Vec<String>,
    },

    /// A boundary map has entries for nodes that are not removed.
    #[error("a boundary map names nodes that are not removed: {}", keys.join(", "))]
    NotRemoved {
        /// The nodes that are not removed.
        keys: Vec<String>,
    },

    /// A boundary map has entries for edges that do not cross the boundary in its direction.
    #[error(
        "a boundary map names edges that do not cross the boundary: {}",
        arrows(edges)
    )]
    NotOnBoundary {
        /// The edges as `(parent, child)`.
        edges: Vec<(String, String)>,
    },

    /// Edges cross the boundary, and no map says where to attach them.
    #[error("boundary edges are not mapped: {}", arrows(edges))]
    UnmappedEdges {
        /// The edges as `(parent, child)`.
        edges: Vec<(String, String)>,
    },

    /// Former successors of the removed nodes would have no predecessor left.
    #[error("nodes would lose their last predecessor: {}", keys.join(", "))]
    OrphanedSuccessors {
        /// The nodes outside the removed set.
        keys: Vec<String>,
    },

    /// The result would have a cycle.
    #[error("the result would have a cycle: {}", keys.join(" -> "))]
    Cycle {
        /// One cycle in edge order, starting at its smallest key; the last node leads to the first.
        keys: Vec<String>,
    },
}

fn arrows(edges: &[(String, String)]) -> String {
    let arrows: Vec<String> = edges.iter().map(|(p, c)| format!("{p} -> {c}")).collect();
    arrows.join(", ")
}

/// The nodes and edges that take the place of the removed ones. Either list may be empty.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct SubgraphSpec<T: NodePayload> {
    /// The new nodes. Their keys are distinct, and none belongs to a node that stays in the graph.
    pub nodes: Vec<T>,
    /// Edges between the new nodes, as `(parent, child, payload)`.
    pub edges: Vec<(T::Key, T::Key, EdgePayload)>,
}

impl<T: NodePayload> SubgraphSpec<T> {
    /// A subgraph from its nodes and the edges between them.
    #[must_use]
    pub fn new(nodes: Vec<T>, edges: Vec<(T::Key, T::Key, EdgePayload)>) -> Self {
        Self { nodes, edges }
    }
}

/// Where the edges that cross the boundary of a removed set are attached in the replacement.
///
/// An entry for an edge takes precedence over the entry for its removed node. An edge is copied, with
/// its payload, once per node listed; an empty list drops the edge. A second entry for the same node
/// or edge replaces the first.
#[derive(Debug, Clone)]
pub struct BoundaryMap<K: Eq + Hash> {
    nodes: HashMap<K, Vec<K>>,
    edges: HashMap<(K, K), Vec<K>>,
}

impl<K: Eq + Hash> Default for BoundaryMap<K> {
    fn default() -> Self {
        Self::new()
    }
}

impl<K: Eq + Hash> BoundaryMap<K> {
    /// A map without entries, for a boundary that no edge crosses.
    #[must_use]
    pub fn new() -> Self {
        Self {
            nodes: HashMap::new(),
            edges: HashMap::new(),
        }
    }

    /// Attaches every boundary edge of the node `removed` to each of `targets`.
    #[must_use]
    pub fn with_node(mut self, removed: K, targets: impl IntoIterator<Item = K>) -> Self {
        self.nodes.insert(removed, targets.into_iter().collect());
        self
    }

    /// Attaches the boundary edges from `parent` to `child` to each of `targets`.
    ///
    /// `parent` and `child` are the ends of the edge before the replacement: one is removed, the
    /// other stays.
    #[must_use]
    pub fn with_edge(mut self, parent: K, child: K, targets: impl IntoIterator<Item = K>) -> Self {
        let targets = targets.into_iter().collect();
        self.edges.insert((parent, child), targets);
        self
    }

    fn targets(&self) -> impl Iterator<Item = &K> {
        self.nodes.values().chain(self.edges.values()).flatten()
    }
}

/// Fails with `error` if there are any `offenders`, sorted and without repeats.
fn refuse<E: Ord>(
    offenders: impl Iterator<Item = E>,
    error: impl FnOnce(Vec<E>) -> SurgeryError,
) -> Result<(), SurgeryError> {
    let mut offenders: Vec<E> = offenders.collect();
    if offenders.is_empty() {
        return Ok(());
    }
    offenders.sort_unstable();
    offenders.dedup();
    Err(error(offenders))
}

impl<T: NodePayload> MemoryDag<T> {
    /// Replaces the nodes `removed`, and every edge that touches them, with `replacement`.
    ///
    /// Each edge from outside into the removed set is attached to the replacement nodes that
    /// `entry_map` gives for it, and each edge from the removed set to outside is attached from those
    /// that `exit_map` gives. The copies keep the payload of the edge. Everything else stays as it is.
    ///
    /// - `removed` is a set: order and repeats do not matter. It may be empty (the replacement is
    ///   only added), disconnected, or the whole graph.
    /// - An empty replacement removes the nodes. Predecessors are not joined to successors; to join
    ///   them, add those edges before the call.
    /// - The replacement may reuse the key of a removed node. It is a new node: it inherits nothing.
    /// - A map may drop an edge, but every former successor outside must keep a predecessor.
    ///
    /// The call either succeeds, and [`revision`](Self::revision) grows by one, or leaves the graph
    /// as it was. Success invalidates every [`NodeIndex`] and [`EdgeIndex`] obtained before. The nodes
    /// and edges that stay keep their relative order; the new ones follow.
    ///
    /// # Complexity
    /// O(V log V + E), for the sizes before and after, and no recursion. The result is built beside
    /// the graph and swapped in, so nodes and edges that stay are cloned, and both graphs exist for a
    /// moment. All checks but the last two run before that copy.
    ///
    /// # Errors
    /// The first that applies, in the order of the variants of [`SurgeryError`]. A cycle that was in
    /// the graph before counts too, unless the replacement breaks it.
    ///
    /// # Examples
    /// ```
    /// use embedag_core::dag::{BoundaryMap, MemoryDag, SubgraphSpec};
    /// use embedag_core::model::{EdgePayload, ProvenanceKind};
    ///
    /// #[derive(Clone)]
    /// struct Step(String);
    /// embedag_core::impl_node_payload!(Step, key = |n| &n.0, name = |n| &n.0, level = |_| "step");
    ///
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// let edge = || EdgePayload::new("precedes", 1.0, ProvenanceKind::DeterministicRule);
    /// let mut dag = MemoryDag::new();
    /// for key in ["a", "b", "c"] {
    ///     dag.upsert_node(Step(key.into()));
    /// }
    /// dag.add_edge_by_keys(&"a".into(), &"b".into(), edge()?)?;
    /// dag.add_edge_by_keys(&"b".into(), &"c".into(), edge()?)?;
    ///
    /// // a -> b -> c becomes a -> b1 -> b2 -> c.
    /// let split = SubgraphSpec::new(
    ///     vec![Step("b1".into()), Step("b2".into())],
    ///     vec![("b1".into(), "b2".into(), edge()?)],
    /// );
    /// let entry = BoundaryMap::new().with_node("b".into(), ["b1".into()]);
    /// let exit = BoundaryMap::new().with_node("b".into(), ["b2".into()]);
    /// dag.replace_subgraph(&["b".into()], split, &entry, &exit)?;
    ///
    /// assert_eq!(embedag_core::resolve::toposort(&dag)?, ["a", "b1", "b2", "c"]);
    /// # Ok(())
    /// # }
    /// ```
    pub fn replace_subgraph(
        &mut self,
        removed: &[T::Key],
        replacement: SubgraphSpec<T>,
        entry_map: &BoundaryMap<T::Key>,
        exit_map: &BoundaryMap<T::Key>,
    ) -> Result<(), SurgeryError> {
        let unknown = removed.iter().filter(|key| !self.contains_key(key));
        refuse(unknown.map(ToString::to_string), |keys| {
            SurgeryError::UnknownNodes { keys }
        })?;
        let removed: HashSet<NodeIndex> = removed.iter().map(|k| self.key_to_index[k]).collect();
        self.check_replacement(&removed, &replacement, [entry_map, exit_map])?;

        let entries = self.crossing(&removed, Direction::Incoming);
        let exits = self.crossing(&removed, Direction::Outgoing);
        self.check_entries(&removed, [(entry_map, &entries), (exit_map, &exits)])?;

        let SubgraphSpec { nodes, mut edges } = replacement;
        let mut unmapped = Vec::new();
        edges.extend(self.reattached(&entries, Direction::Incoming, entry_map, &mut unmapped));
        edges.extend(self.reattached(&exits, Direction::Outgoing, exit_map, &mut unmapped));
        refuse(unmapped.into_iter(), |edges| SurgeryError::UnmappedEdges {
            edges,
        })?;

        let next = self.spliced(&removed, nodes, edges);
        let successors = exits.iter().map(|&edge| self.ends(edge).1);
        let orphans = successors.filter(|&key| {
            let idx = next.key_to_index[key];
            let mut parents = next.graph.neighbors_directed(idx, Direction::Incoming);
            parents.next().is_none()
        });
        refuse(orphans.map(ToString::to_string), |keys| {
            SurgeryError::OrphanedSuccessors { keys }
        })?;
        topological_indices(&next).map_err(|unsorted| SurgeryError::Cycle {
            keys: one_cycle(&next, &unsorted),
        })?;
        *self = next;
        Ok(())
    }

    /// Checks the keys of the replacement, and that its edges and the maps lead only to its nodes.
    fn check_replacement(
        &self,
        removed: &HashSet<NodeIndex>,
        replacement: &SubgraphSpec<T>,
        maps: [&BoundaryMap<T::Key>; 2],
    ) -> Result<(), SurgeryError> {
        let keys = || replacement.nodes.iter().map(NodePayload::key);
        let mut new = HashSet::with_capacity(replacement.nodes.len());
        let repeated = keys().filter(|&key| !new.insert(key));
        refuse(repeated.map(ToString::to_string), |keys| {
            SurgeryError::DuplicateNodes { keys }
        })?;

        let stays = |key: &&T::Key| {
            self.node_index(key)
                .is_some_and(|idx| !removed.contains(&idx))
        };
        refuse(keys().filter(stays).map(ToString::to_string), |keys| {
            SurgeryError::KeyCollision { keys }
        })?;

        let ends = replacement.edges.iter().flat_map(|(p, c, _)| [p, c]);
        let named = ends.chain(maps.into_iter().flat_map(BoundaryMap::targets));
        let missing = named.filter(|key| !new.contains(key));
        refuse(missing.map(ToString::to_string), |keys| {
            SurgeryError::NotInReplacement { keys }
        })
    }

    /// Checks that each map only has entries for removed nodes and for edges that cross on its side.
    fn check_entries(
        &self,
        removed: &HashSet<NodeIndex>,
        sides: [(&BoundaryMap<T::Key>, &Vec<EdgeIndex>); 2],
    ) -> Result<(), SurgeryError> {
        let named = sides.iter().flat_map(|(map, _)| map.nodes.keys());
        let stray = named.filter(|key| {
            self.node_index(key)
                .is_none_or(|idx| !removed.contains(&idx))
        });
        refuse(stray.map(ToString::to_string), |keys| {
            SurgeryError::NotRemoved { keys }
        })?;

        let stray = sides.iter().flat_map(|(map, crossing)| {
            let crossing: HashSet<_> = crossing.iter().map(|&edge| self.ends(edge)).collect();
            map.edges
                .keys()
                .filter(move |(parent, child)| !crossing.contains(&(parent, child)))
        });
        refuse(
            stray.map(|(parent, child)| (parent.to_string(), child.to_string())),
            |edges| SurgeryError::NotOnBoundary { edges },
        )
    }

    /// The edges between the removed set and the rest that enter it (`Incoming`) or leave it.
    fn crossing(&self, removed: &HashSet<NodeIndex>, dir: Direction) -> Vec<EdgeIndex> {
        let leaves = dir == Direction::Outgoing;
        self.graph
            .edge_references()
            .filter(|edge| {
                removed.contains(&edge.source()) == leaves
                    && removed.contains(&edge.target()) != leaves
            })
            .map(|edge| edge.id())
            .collect()
    }

    /// The keys of the parent and the child of an edge.
    fn ends(&self, edge: EdgeIndex) -> (&T::Key, &T::Key) {
        let (parent, child) = self
            .graph
            .edge_endpoints(edge)
            .expect("the edge was read from this graph");
        (self.graph[parent].key(), self.graph[child].key())
    }

    /// The copies of the `crossing` edges, attached as `map` says. Adds those without an entry to
    /// `unmapped`.
    fn reattached(
        &self,
        crossing: &[EdgeIndex],
        dir: Direction,
        map: &BoundaryMap<T::Key>,
        unmapped: &mut Vec<(String, String)>,
    ) -> Links<T::Key> {
        let mut links = Vec::with_capacity(crossing.len());
        for &edge in crossing {
            let (parent, child) = self.ends(edge);
            let entering = dir == Direction::Incoming;
            let removed = if entering { child } else { parent };
            let by_edge = map.edges.get(&(parent.clone(), child.clone()));
            let Some(targets) = by_edge.or_else(|| map.nodes.get(removed)) else {
                unmapped.push((parent.to_string(), child.to_string()));
                continue;
            };
            links.extend(targets.iter().map(|target| {
                let (parent, child) = if entering {
                    (parent, target)
                } else {
                    (target, child)
                };
                (parent.clone(), child.clone(), self.graph[edge].clone())
            }));
        }
        links
    }

    /// A copy of the graph without the `removed` nodes and with the given nodes and edges, one
    /// revision later.
    fn spliced(&self, removed: &HashSet<NodeIndex>, nodes: Vec<T>, edges: Links<T::Key>) -> Self {
        // `filter_map` numbers the nodes that stay afresh, so the key index is built from the copy.
        let mut graph = self.graph.filter_map(
            |idx, node| (!removed.contains(&idx)).then(|| node.clone()),
            |_, edge| Some(edge.clone()),
        );
        for node in nodes {
            graph.add_node(node);
        }
        let key_to_index: HashMap<T::Key, NodeIndex> = graph
            .node_indices()
            .map(|idx| (graph[idx].key().clone(), idx))
            .collect();
        for (parent, child, edge) in edges {
            graph.add_edge(key_to_index[&parent], key_to_index[&child], edge);
        }
        Self {
            graph,
            key_to_index,
            revision: self.revision + 1,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use proptest::prelude::*;
    use rstest::{fixture, rstest};

    use super::*;
    use crate::merkle::MerkleNode;
    use crate::model::ProvenanceKind;
    use crate::testing::TestNode;

    type Dag = MemoryDag<TestNode>;
    type Map = BoundaryMap<String>;
    type Pairs = Vec<(String, String)>;

    fn node(key: &str, name: &str) -> TestNode {
        TestNode::new(key, name, "L")
    }

    /// An edge payload that no other call returns, unless `label` is the same.
    fn labelled(label: &str) -> EdgePayload {
        let at = chrono::DateTime::UNIX_EPOCH;
        EdgePayload::with_created_at(label, 0.5, ProvenanceKind::HumanVerified, at).unwrap()
    }

    /// A graph from `"a>b b>c d"`: edges and lone nodes. Each edge is labelled with its text.
    fn graph(text: &str) -> Dag {
        let mut dag = Dag::new();
        for item in text.split_whitespace() {
            let ends: Vec<&str> = item.split('>').collect();
            for key in &ends {
                if !dag.contains_key(&key.to_string()) {
                    dag.upsert_node(node(key, "old"));
                }
            }
            if let [parent, child] = ends[..] {
                dag.add_edge_by_keys(&parent.into(), &child.into(), labelled(item))
                    .unwrap();
            }
        }
        dag
    }

    /// The replacement that [`graph`] would build from the same text, with nodes named "new".
    fn spec(text: &str) -> SubgraphSpec<TestNode> {
        let dag = graph(text);
        let nodes = dag.graph.node_weights().map(|n| node(&n.id, "new"));
        let edges = dag.graph.edge_indices().map(|edge| {
            let (parent, child) = dag.ends(edge);
            (parent.clone(), child.clone(), dag.graph[edge].clone())
        });
        SubgraphSpec::new(nodes.collect(), edges.collect())
    }

    fn keys(text: &str) -> Vec<String> {
        text.split_whitespace().map(str::to_owned).collect()
    }

    fn pair(text: &str) -> (String, String) {
        let (parent, child) = text.split_once('>').unwrap();
        (parent.into(), child.into())
    }

    /// A map from `"r=x,y a>r=x s="`: a removed node or an edge, and the nodes to attach to.
    fn map(text: &str) -> Map {
        text.split_whitespace().fold(Map::new(), |map, entry| {
            let (from, to) = entry.split_once('=').unwrap();
            let targets = to.split(',').filter(|t| !t.is_empty()).map(str::to_owned);
            if from.contains('>') {
                let (parent, child) = pair(from);
                map.with_edge(parent, child, targets)
            } else {
                map.with_node(from.into(), targets)
            }
        })
    }

    /// Runs `[removed, replacement, entry map, exit map]`, each in its text form.
    fn replace(dag: &mut Dag, request: [&str; 4]) -> Result<(), SurgeryError> {
        let [removed, replacement, entry, exit] = request;
        dag.replace_subgraph(&keys(removed), spec(replacement), &map(entry), &map(exit))
    }

    /// The edges as `"parent>child:label"`, sorted.
    fn edges(dag: &Dag) -> Vec<String> {
        let mut edges: Vec<String> = dag
            .graph
            .edge_indices()
            .map(|edge| {
                let (parent, child) = dag.ends(edge);
                format!("{parent}>{child}:{}", dag.graph[edge].relationship)
            })
            .collect();
        edges.sort();
        edges
    }

    /// Everything the arena holds, in arena order.
    #[derive(Debug, PartialEq)]
    struct Snapshot {
        nodes: Vec<TestNode>,
        edges: Vec<(usize, usize, EdgePayload)>,
        index: Vec<(String, usize)>,
        revision: u64,
    }

    impl Snapshot {
        fn of(dag: &Dag) -> Self {
            let index = dag.key_to_index.iter();
            let mut index: Vec<_> = index.map(|(k, idx)| (k.clone(), idx.index())).collect();
            index.sort();
            let edges = dag.graph.edge_references();
            Self {
                nodes: dag.graph.node_weights().cloned().collect(),
                edges: edges
                    .map(|e| (e.source().index(), e.target().index(), e.weight().clone()))
                    .collect(),
                index,
                revision: dag.revision,
            }
        }
    }

    /// A digest of the payload of every node and edge, of the key index and of the revision.
    fn digest(dag: &Dag) -> crate::merkle::Hash {
        let Snapshot {
            nodes,
            edges,
            index,
            revision,
        } = Snapshot::of(dag);
        let content = serde_json::to_vec(&(nodes, edges, index, revision)).unwrap();
        MerkleNode::leaf("dag", &content).hash
    }

    /// Every key leads to the node that has it, and every node is reachable by its key.
    fn index_is_right(dag: &Dag) -> bool {
        dag.key_to_index.len() == dag.node_count()
            && dag
                .graph
                .node_indices()
                .all(|idx| dag.node_index(&dag.graph[idx].id) == Some(idx))
    }

    /// `p1, p2 -> r1 -> r2 -> s1, s2`, and `p2 -> s2` past the removed pair.
    #[fixture]
    fn dag() -> Dag {
        graph("p1>r1 p2>r1 r1>r2 r2>s1 r2>s2 p2>s2 lone")
    }

    #[rstest]
    #[case::one_node_for_two(["r1 r2", "n", "r1=n", "r2=n"],
        &["n>s1:r2>s1", "n>s2:r2>s2", "p1>n:p1>r1", "p2>n:p2>r1", "p2>s2:p2>s2"])]
    #[case::copied_to_several_nodes(["r1 r2", "n m", "r1=n,m", "r2=n"],
        &["n>s1:r2>s1", "n>s2:r2>s2", "p1>m:p1>r1", "p1>n:p1>r1", "p2>m:p2>r1", "p2>n:p2>r1",
          "p2>s2:p2>s2"])]
    #[case::one_entry_per_edge(["r1 r2", "n m", "p1>r1=n p2>r1=m", "r2>s1=n r2>s2=m"],
        &["m>s2:r2>s2", "n>s1:r2>s1", "p1>n:p1>r1", "p2>m:p2>r1", "p2>s2:p2>s2"])]
    #[case::an_edge_entry_wins(["r1 r2", "n>m", "r1=n p2>r1=m", "r2=m r2>s1=n"],
        &["m>s2:r2>s2", "n>m:n>m", "n>s1:r2>s1", "p1>n:p1>r1", "p2>m:p2>r1", "p2>s2:p2>s2"])]
    #[case::dropped_edges(["r1 r2", "n", "r1=", "r2=n r2>s2="], &["n>s1:r2>s1", "p2>s2:p2>s2"])]
    #[case::a_removed_key_is_reused(["r1 r2", "r1", "r1=r1", "r2=r1"],
        &["p1>r1:p1>r1", "p2>r1:p2>r1", "p2>s2:p2>s2", "r1>s1:r2>s1", "r1>s2:r2>s2"])]
    fn ac1_boundary_edges_move_to_the_mapped_nodes(
        mut dag: Dag,
        #[case] request: [&str; 4],
        #[case] expected: &[&str],
    ) {
        let revision = dag.revision();
        replace(&mut dag, request).unwrap();

        assert_eq!(edges(&dag), expected);
        assert!(index_is_right(&dag));
        assert_eq!(dag.revision(), revision + 1);
        for new in spec(request[1]).nodes {
            assert_eq!(dag.node(&new.id), Some(&new));
        }
        assert_eq!(dag.node(&"p1".into()), Some(&node("p1", "old")));
        assert!(!dag.contains_key(&"r2".into()));
    }

    #[rstest]
    #[case::nothing_removed(["", "n>m", "", ""], "a>b b>c c>d", "n>m")]
    #[case::nothing_at_all(["", "", "", ""], "a>b b>c c>d", "")]
    #[case::disconnected(["a c", "n m", "c=m", "a=n c=m"], "", "n>b:a>b b>m:b>c m>d:c>d")]
    #[case::the_whole_graph(["d c b a", "n>m", "", ""], "", "n>m")]
    #[case::the_whole_graph_for_nothing(["a b c d", "", "", ""], "", "")]
    #[case::nothing_in_place_of_a_leaf(["d", "", "d=", ""], "a>b b>c", "")]
    #[case::repeated_keys(["d d", "n", "d=n", ""], "a>b b>c", "c>n:c>d")]
    #[case::entries_without_a_boundary_edge(["d", "n", "d=n", "d=n"], "a>b b>c", "c>n:c>d")]
    fn unusual_removed_sets_and_replacements(
        #[case] request: [&str; 4],
        #[case] stay: &str,
        #[case] new: &str,
    ) {
        let mut dag = graph("a>b b>c c>d");
        replace(&mut dag, request).unwrap();

        let labelled = |edge: &str| match edge.contains(':') {
            true => edge.to_owned(),
            false => format!("{edge}:{edge}"),
        };
        let mut expected: Vec<String> = [stay, new]
            .iter()
            .flat_map(|text| text.split_whitespace().map(labelled))
            .collect();
        expected.sort();
        assert_eq!(edges(&dag), expected);
        assert!(index_is_right(&dag));
    }

    /// With the edge in place first, an empty replacement leaves its neighbours joined.
    #[test]
    fn an_empty_replacement_keeps_successors_that_have_another_predecessor() {
        let mut dag = graph("a>b b>c a>c");
        replace(&mut dag, ["b", "", "b=", "b="]).unwrap();
        assert_eq!(edges(&dag), ["a>c:a>c"]);
    }

    #[test]
    fn parallel_edges_all_move() {
        let mut dag = graph("a>b a>b b>c");
        replace(&mut dag, ["b", "n", "a>b=n", "b=n"]).unwrap();
        assert_eq!(edges(&dag), ["a>n:a>b", "a>n:a>b", "n>c:b>c"]);
    }

    /// Removals renumber the nodes that stay. Whichever slots are freed, each key must still lead to
    /// its node, and the graph must still take changes.
    #[rstest]
    #[case::first("a")]
    #[case::middle("c")]
    #[case::last("f")]
    #[case::first_and_last("a f")]
    #[case::last_two("e f")]
    #[case::alternate("a c e")]
    #[case::unordered("d a f b")]
    fn the_key_index_stays_right_after_removals(#[case] removed: &str) {
        let mut dag = graph("a b c d e f");
        dag.replace_subgraph(&keys(removed), spec("n>m"), &Map::new(), &Map::new())
            .unwrap();

        assert!(index_is_right(&dag));
        let gone = keys(removed);
        let stay = keys("a b c d e f")
            .into_iter()
            .filter(|k| !gone.contains(k));
        let order: Vec<String> = stay.chain(keys("n m")).collect();
        let nodes = dag.graph.node_weights();
        assert_eq!(nodes.map(|n| n.id.clone()).collect::<Vec<_>>(), order);

        dag.upsert_node(node("n", "changed"));
        dag.add_edge_by_keys(&order[0], &"n".into(), labelled("later"))
            .unwrap();
        assert_eq!(dag.node(&"n".into()).unwrap().name, "changed");
        let mut expected = vec![format!("{}>n:later", order[0]), "n>m:n>m".into()];
        expected.sort();
        assert_eq!(edges(&dag), expected);
    }

    /// One request for [`dag`] per way to fail, each with every offender in the error.
    #[rstest]
    #[case::unknown(["z r1 y z", "n", "", ""],
        SurgeryError::UnknownNodes { keys: keys("y z") },
        "nodes to remove are not in the graph: y, z")]
    #[case::collision(["r1 r2", "s2 r1 lone", "r1=r1", "r2=r1"],
        SurgeryError::KeyCollision { keys: keys("lone s2") },
        "replacement nodes collide with nodes that stay: lone, s2")]
    #[case::unknown_target(["r1 r2", "n", "r1=n,x", "r2=n r2>s1=r2"],
        SurgeryError::NotInReplacement { keys: keys("r2 x") },
        "nodes are not in the replacement: r2, x")]
    #[case::entry_for_a_node_that_stays(["r1 r2", "n", "r1=n p1=n", "r2=n q=n"],
        SurgeryError::NotRemoved { keys: keys("p1 q") },
        "a boundary map names nodes that are not removed: p1, q")]
    #[case::entry_for_another_edge(["r1 r2", "n", "r1=n r2>s1=n", "r2=n r1>r2=n p2>s2=n"],
        SurgeryError::NotOnBoundary { edges: vec![pair("p2>s2"), pair("r1>r2"), pair("r2>s1")] },
        "a boundary map names edges that do not cross the boundary: p2 -> s2, r1 -> r2, r2 -> s1")]
    #[case::unmapped(["r1 r2", "n", "p1>r1=n", ""],
        SurgeryError::UnmappedEdges { edges: vec![pair("p2>r1"), pair("r2>s1"), pair("r2>s2")] },
        "boundary edges are not mapped: p2 -> r1, r2 -> s1, r2 -> s2")]
    #[case::orphan(["r1 r2", "", "r1=", "r2="],
        SurgeryError::OrphanedSuccessors { keys: keys("s1") },
        "nodes would lose their last predecessor: s1")]
    #[case::cycle_in_the_replacement(["r1 r2", "m>n n>m", "r1=n", "r2=n"],
        SurgeryError::Cycle { keys: keys("m n") },
        "the result would have a cycle: m -> n")]
    #[case::loop_in_the_replacement(["r1 r2", "n>n", "r1=n", "r2=n"],
        SurgeryError::Cycle { keys: keys("n") },
        "the result would have a cycle: n")]
    #[case::cycle_through_nodes_that_stay(["p2 s2", "n", "s2=n", "p2=n"],
        SurgeryError::Cycle { keys: keys("n r1 r2") },
        "the result would have a cycle: n -> r1 -> r2")]
    fn ac2_a_failure_leaves_the_graph_as_it_was(
        mut dag: Dag,
        #[case] request: [&str; 4],
        #[case] expected: SurgeryError,
        #[case] message: &str,
    ) {
        let before = (digest(&dag), Snapshot::of(&dag));
        let error = replace(&mut dag, request).unwrap_err();

        assert_eq!(error, expected);
        assert_eq!(error.to_string(), message);
        assert_eq!((digest(&dag), Snapshot::of(&dag)), before);
    }

    /// Mistakes that the text form of a replacement cannot express.
    #[rstest]
    #[case::repeated_nodes(&["n", "m", "n", "n"], "n>m",
        SurgeryError::DuplicateNodes { keys: keys("n") }, "the replacement repeats nodes: n")]
    #[case::edge_to_a_node_that_stays(&["n"], "n>s1 r1>n",
        SurgeryError::NotInReplacement { keys: keys("r1 s1") },
        "nodes are not in the replacement: r1, s1")]
    fn ac2_a_malformed_replacement_leaves_the_graph_as_it_was(
        mut dag: Dag,
        #[case] nodes: &[&str],
        #[case] links: &str,
        #[case] expected: SurgeryError,
        #[case] message: &str,
    ) {
        let before = (digest(&dag), Snapshot::of(&dag));
        let nodes = nodes.iter().map(|key| node(key, "new")).collect();
        let replacement = SubgraphSpec::new(nodes, spec(links).edges);
        let error = dag
            .replace_subgraph(&keys("r1 r2"), replacement, &map("r1=n"), &map("r2=n"))
            .unwrap_err();

        assert_eq!(error, expected);
        assert_eq!(error.to_string(), message);
        assert_eq!((digest(&dag), Snapshot::of(&dag)), before);
    }

    /// The digest used above sees a change to any part of the arena.
    #[rstest]
    #[case::node_payload(|dag: &mut Dag| dag.node_mut(&"p1".into()).unwrap().name = "x".into())]
    #[case::edge_payload(|dag: &mut Dag| dag.graph[EdgeIndex::new(0)].confidence = 0.25)]
    #[case::revision(|dag: &mut Dag| dag.revision += 1)]
    #[case::key_index(|dag: &mut Dag| {
        dag.key_to_index.insert("p1".into(), NodeIndex::new(1));
    })]
    fn ac2_the_digest_covers_the_whole_arena(mut dag: Dag, #[case] change: fn(&mut Dag)) {
        let before = digest(&dag);
        change(&mut dag);
        assert_ne!(digest(&dag), before);
    }

    /// An unguarded edge can close a cycle; a replacement may break it, but not ignore it.
    #[rstest]
    #[case::broken(["b", "n", "b=", "b=n"], Ok(()))]
    #[case::kept(["lone", "n", "", ""], Err(SurgeryError::Cycle { keys: keys("a b c") }))]
    fn a_cycle_from_before_counts_unless_it_is_broken(
        #[case] request: [&str; 4],
        #[case] expected: Result<(), SurgeryError>,
    ) {
        let mut dag = graph("a>b b>c c>a lone");
        let done = replace(&mut dag, request);
        assert_eq!(done, expected);
    }

    const DEPTH: usize = 200_000;

    /// `k0 -> k1 -> ...`, far deeper than a recursive check could follow.
    #[fixture]
    fn deep() -> Dag {
        let mut dag = Dag::with_capacity(DEPTH, DEPTH);
        let chain: Vec<NodeIndex> = (0..DEPTH)
            .map(|at| dag.upsert_node(node(&format!("k{at}"), "old")))
            .collect();
        for pair in chain.windows(2) {
            dag.add_edge(pair[0], pair[1], labelled("next"));
        }
        dag
    }

    #[rstest]
    fn ac3_a_deep_chain_is_accepted(#[from(deep)] mut dag: Dag) {
        replace(&mut dag, ["k7", "n>m", "k7=n", "k7=m"]).unwrap();
        assert_eq!((dag.node_count(), dag.edge_count()), (DEPTH + 1, DEPTH));
        let order = crate::resolve::toposort(&dag).unwrap();
        assert_eq!(order[6..10], keys("k6 n m k8"));
    }

    /// One node takes the place of both ends, which closes the chain.
    #[rstest]
    fn ac3_a_deep_cycle_is_refused(#[from(deep)] mut dag: Dag) {
        let before = digest(&dag);
        let ends = [format!("k{}", DEPTH - 1), "k0".to_owned()];
        let entry = Map::new().with_node(ends[0].clone(), keys("n"));
        let error = dag.replace_subgraph(&ends, spec("n"), &entry, &map("k0=n"));

        let Err(SurgeryError::Cycle { keys }) = error else {
            panic!("expected a cycle, got {error:?}");
        };
        assert_eq!((keys.len(), keys[0].as_str()), (DEPTH - 1, "k1"));
        assert_eq!(digest(&dag), before);
    }

    /// A random graph, a connected part of it to remove, and what to put there.
    #[derive(Debug, Clone)]
    struct Request {
        graph: String,
        removed: Vec<String>,
        replacement: String,
        entry: Map,
        exit: Map,
    }

    /// The text of a graph whose edges all go from a smaller number to a larger one.
    fn acyclic_text(prefix: char, size: usize, links: &[(usize, usize)]) -> String {
        let nodes = (0..size).map(|at| format!("{prefix}{at}"));
        let edges = links
            .iter()
            .filter(|_| size > 0)
            .map(|(a, b)| (a % size, b % size))
            .filter(|(a, b)| a != b)
            .map(|(a, b)| (a.min(b), a.max(b)))
            .map(|(a, b)| format!("{prefix}{a}>{prefix}{b}"));
        nodes.chain(edges).collect::<Vec<_>>().join(" ")
    }

    /// Up to `steps.len() + 1` nodes of `dag` that hang together.
    fn connected(dag: &Dag, start: usize, steps: &[usize]) -> Vec<String> {
        let mut found = vec![format!("s{}", start % dag.node_count())];
        for step in steps {
            let near: BTreeSet<String> = found
                .iter()
                .flat_map(|key| dag.parents_of(key).into_iter().chain(dag.children_of(key)))
                .map(|n| n.id.clone())
                .filter(|key| !found.contains(key))
                .collect();
            found.extend(near.iter().nth(step % near.len().max(1)).cloned());
        }
        found
    }

    /// Entries for each removed node and, for some, for one edge between it and a node that stays.
    type Entries = Vec<(Vec<usize>, Option<Vec<usize>>)>;

    fn random_map(
        dag: &Dag,
        removed: &[String],
        size: usize,
        dir: Direction,
        entries: &Entries,
    ) -> Map {
        let named = |targets: &[usize]| -> Vec<String> {
            let known = targets.iter().filter(|_| size > 0);
            known.map(|at| format!("n{}", at % size)).collect()
        };
        let set = removed.iter().map(|key| dag.key_to_index[key]).collect();
        let crossing = dag.crossing(&set, dir);
        let mut map = Map::new();
        for (key, (targets, _)) in removed.iter().zip(entries) {
            map = map.with_node(key.clone(), named(targets));
        }
        for (&edge, (_, targets)) in crossing.iter().zip(entries) {
            if let Some(targets) = targets {
                let (parent, child) = dag.ends(edge);
                map = map.with_edge(parent.clone(), child.clone(), named(targets));
            }
        }
        map
    }

    fn any_entries() -> impl Strategy<Value = Entries> {
        let targets = || proptest::collection::vec(0usize..4, 0..4);
        let entry = (targets(), proptest::option::weighted(0.3, targets()));
        proptest::collection::vec(entry, 5)
    }

    fn any_request() -> impl Strategy<Value = Request> {
        let links = |size: usize| proptest::collection::vec((0..size, 0..size), 0..20);
        (
            (1usize..9, links(9)),
            (0usize..9, proptest::collection::vec(0usize..9, 0..4)),
            (0usize..5, links(5)),
            (any_entries(), any_entries()),
        )
            .prop_map(
                |((size, links), (start, steps), (new_size, new_links), maps)| {
                    let text = acyclic_text('s', size, &links);
                    let dag = graph(&text);
                    let removed = connected(&dag, start, &steps);
                    let side = |dir, entries| random_map(&dag, &removed, new_size, dir, entries);
                    Request {
                        entry: side(Direction::Incoming, &maps.0),
                        exit: side(Direction::Outgoing, &maps.1),
                        graph: text,
                        replacement: acyclic_text('n', new_size, &new_links),
                        removed,
                    }
                },
            )
    }

    impl Request {
        /// The edges of the result by definition, as `(parent, child, label)`.
        fn expected_edges(&self) -> Vec<(String, String, String)> {
            let gone = |key: &String| self.removed.contains(key);
            let targets = |map: &Map, ends: &(String, String), node: &String| {
                map.edges.get(ends).unwrap_or(&map.nodes[node]).clone()
            };
            let mut found = Vec::new();
            for label in [&self.graph, &self.replacement]
                .into_iter()
                .flat_map(|text| text.split(' '))
                .filter(|item| item.contains('>'))
            {
                let ends = pair(label);
                let (parent, child) = ends.clone();
                let moved: Pairs = match (gone(&parent), gone(&child)) {
                    (true, true) => Vec::new(),
                    (false, false) => vec![ends],
                    (false, true) => targets(&self.entry, &ends, &child)
                        .into_iter()
                        .map(|to| (parent.clone(), to))
                        .collect(),
                    (true, false) => targets(&self.exit, &ends, &parent)
                        .into_iter()
                        .map(|from| (from, child.clone()))
                        .collect(),
                };
                found.extend(moved.into_iter().map(|(p, c)| (p, c, label.to_owned())));
            }
            found
        }

        /// The nodes that stay and had a removed predecessor.
        fn successors(&self) -> BTreeSet<String> {
            let edges = self.graph.split(' ').filter(|item| item.contains('>'));
            edges
                .map(pair)
                .filter(|(p, c)| self.removed.contains(p) && !self.removed.contains(c))
                .map(|(_, child)| child)
                .collect()
        }

        fn run(&self, dag: &mut Dag, removed: &[String]) -> Result<(), SurgeryError> {
            dag.replace_subgraph(removed, spec(&self.replacement), &self.entry, &self.exit)
        }
    }

    /// Whether the edges have a cycle: some are left after dropping those out of a source, repeatedly.
    fn has_cycle(edges: &[(String, String, String)]) -> bool {
        let mut left = edges.to_vec();
        loop {
            let children: BTreeSet<String> = left.iter().map(|edge| edge.1.clone()).collect();
            let before = left.len();
            left.retain(|edge| children.contains(&edge.0));
            if left.len() == before {
                return before > 0;
            }
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(2_000))]

        /// Covers the three criteria: the outcome is the one the definition gives, and a failure
        /// changes nothing.
        #[test]
        fn ac3_the_result_is_acyclic_or_the_call_fails_cleanly(request in any_request()) {
            let mut dag = graph(&request.graph);
            let before = (digest(&dag), Snapshot::of(&dag));
            let done = request.run(&mut dag, &request.removed);

            let expected = request.expected_edges();
            let mut orphans = request.successors();
            orphans.retain(|key| !expected.iter().any(|(_, child, _)| child == key));
            match done {
                Ok(()) => {
                    prop_assert!(orphans.is_empty() && !has_cycle(&expected));
                    prop_assert!(dag.is_acyclic());
                    let mut expected: Vec<_> =
                        expected.iter().map(|(p, c, label)| format!("{p}>{c}:{label}")).collect();
                    expected.sort();
                    prop_assert_eq!(edges(&dag), expected);
                    prop_assert!(index_is_right(&dag));
                    prop_assert!(request.removed.iter().all(|key| !dag.contains_key(key)));
                }
                Err(error) => {
                    prop_assert_eq!((digest(&dag), Snapshot::of(&dag)), before);
                    if let SurgeryError::Cycle { keys } = error {
                        prop_assert!(orphans.is_empty());
                        for (at, parent) in keys.iter().enumerate() {
                            let child = &keys[(at + 1) % keys.len()];
                            prop_assert!(expected.iter().any(|(p, c, _)| (p, c) == (parent, child)));
                        }
                    } else {
                        let keys: Vec<String> = orphans.into_iter().collect();
                        prop_assert!(!keys.is_empty());
                        prop_assert_eq!(error, SurgeryError::OrphanedSuccessors { keys });
                    }
                }
            }
        }

        #[test]
        fn ac1_every_former_successor_keeps_a_predecessor(request in any_request()) {
            let mut dag = graph(&request.graph);
            if request.run(&mut dag, &request.removed).is_ok() {
                for key in request.successors() {
                    prop_assert!(!dag.parents_of(&key).is_empty());
                }
            }
        }

        #[test]
        fn the_order_of_the_removed_nodes_does_not_matter(request in any_request()) {
            let mut dag = graph(&request.graph);
            let mut other = dag.clone();
            let mut reversed = request.removed.clone();
            reversed.reverse();
            let done = request.run(&mut dag, &request.removed);
            prop_assert_eq!(done, request.run(&mut other, &reversed));
            prop_assert_eq!(Snapshot::of(&dag), Snapshot::of(&other));
        }
    }
}
