//! Longest-path pass with slack: the earliest and latest start and finish of every node.
//!
//! The forward pass visits the graph in the order of [`toposort`](crate::resolve::toposort) and gives
//! each node its earliest start and finish. The backward pass visits it in reverse and gives each
//! node the latest start and finish that still respect an upper bound. The difference is the slack.
//! Both take O(V + E) steps after the sort, use checked integers, and do not recurse.
//!
//! [`longest_path`] takes one fixed duration per node. [`longest_path_with`] lets the caller decide
//! each node's [`Placement`] once its earliest start is known. Both accept a duration split into an
//! active and a passive part, [`Weights`], and [`LongestPath::critical_path`] adds up each part along
//! the chain of nodes that decides the latest finish.
//!
//! Traceability: `doc/24_Longest_Path_and_Graph_Surgery_Primitives.md` (`PATH-1`, `PATH-2`).

mod critical;

use std::collections::HashMap;
use std::fmt;
use std::hash::Hash;

use petgraph::Direction;
use petgraph::graph::NodeIndex;
use thiserror::Error;

use crate::dag::MemoryDag;
use crate::resolve::topological_indices;
use crate::traits::NodePayload;

pub use critical::CriticalPath;

/// Errors raised by the longest-path pass. Nodes are named by the display form of their keys.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum PathError {
    /// The graph has a cycle.
    #[error("the graph has a cycle: {}", keys.join(" -> "))]
    Cycle {
        /// One cycle in edge order, starting at its smallest key; the last node leads to the first.
        keys: Vec<String>,
    },

    /// A start, finish or slack does not fit in an `i64`, or a duration in a `u64`.
    #[error("the timing of node `{key}` overflows")]
    Overflow {
        /// The node whose value overflowed.
        key: String,
    },

    /// The caller placed a node before its earliest start.
    #[error("node `{key}` was placed at {start}, before its earliest start {earliest}")]
    StartBeforeEarliest {
        /// The node.
        key: String,
        /// The earliest start the pass computed.
        earliest: i64,
        /// The start the caller asked for.
        start: i64,
    },
}

/// The interval the pass works in.
///
/// `upper` may be below `start`, or too low for the graph: the slack is then negative.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct PathBounds {
    /// No node starts before this value.
    pub start: i64,
    /// Every node should finish at or before this value.
    pub upper: i64,
}

impl PathBounds {
    /// Bounds from a start value and an upper bound.
    #[must_use]
    pub const fn new(start: i64, upper: i64) -> Self {
        Self { start, upper }
    }
}

/// A duration split into an active and a passive part. The duration is their sum.
///
/// The split changes no start, finish or slack; [`LongestPath::critical_path`] reports it. A plain
/// `u64` converts into weights that are all active.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Weights {
    /// The active part.
    pub active: u64,
    /// The passive part.
    pub passive: u64,
}

impl Weights {
    /// Weights from an active and a passive part.
    #[must_use]
    pub const fn new(active: u64, passive: u64) -> Self {
        Self { active, passive }
    }
}

impl From<u64> for Weights {
    fn from(active: u64) -> Self {
        Self::new(active, 0)
    }
}

/// Where the caller puts a node, given its earliest start. See [`longest_path_with`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Placement(Kind);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Earliest { weights: Weights },
    At { start: i64, weights: Weights },
    Finished { finish: i64 },
}

impl Placement {
    /// The node starts at its earliest start and lasts `duration`: a `u64`, or [`Weights`].
    #[must_use]
    pub fn lasting(duration: impl Into<Weights>) -> Self {
        let weights = duration.into();
        Self(Kind::Earliest { weights })
    }

    /// The node starts at `start` and lasts `duration`: a `u64`, or [`Weights`].
    ///
    /// `start` may be later than the earliest start, for example past a blocked window, but not
    /// before it.
    #[must_use]
    pub fn starting_at(start: i64, duration: impl Into<Weights>) -> Self {
        let weights = duration.into();
        Self(Kind::At { start, weights })
    }

    /// The node has a fixed finish, whatever its predecessors, its lower bound and the start value.
    ///
    /// The finish only feeds the node's successors. The backward pass skips the node: it has no
    /// [`TimingWindow`], hence no slack, and it does not limit its predecessors.
    #[must_use]
    pub const fn finished_at(finish: i64) -> Self {
        Self(Kind::Finished { finish })
    }
}

/// The start, latest times and slack of a node that does not have a fixed finish.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct TimingWindow {
    /// The duration the forward pass used; the backward pass reuses it.
    pub duration: u64,
    /// The active and passive parts of `duration`.
    pub weights: Weights,
    /// The earliest start, or the later start the caller chose.
    pub earliest_start: i64,
    /// The latest start that respects the upper bound.
    pub latest_start: i64,
    /// The latest finish that respects the upper bound.
    pub latest_finish: i64,
    /// `latest_start - earliest_start`; negative when the upper bound cannot be met.
    pub slack: i64,
}

/// The timing of one node.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct NodeTiming<K> {
    /// The node's key.
    pub key: K,
    /// The earliest finish, or the fixed finish.
    pub earliest_finish: i64,
    /// Everything else, or `None` for a node with a fixed finish.
    pub window: Option<TimingWindow>,
}

impl<K> NodeTiming<K> {
    /// The node's slack, or `None` for a node with a fixed finish.
    #[must_use]
    pub fn slack(&self) -> Option<i64> {
        self.window.map(|window| window.slack)
    }
}

/// The result of a longest-path pass.
#[derive(Clone, PartialEq, Eq)]
pub struct LongestPath<K: Eq + Hash> {
    nodes: Vec<NodeTiming<K>>,
    positions: HashMap<K, usize>,
    /// For each of `nodes`, the position of the parent that decided its earliest start.
    deciders: Vec<Option<usize>>,
}

impl<K: Eq + Hash + fmt::Debug> fmt::Debug for LongestPath<K> {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        // The position map repeats the keys in an order that changes between runs.
        f.debug_struct("LongestPath")
            .field("nodes", &self.nodes)
            .finish_non_exhaustive()
    }
}

impl<K: Eq + Hash> LongestPath<K> {
    /// Every node, in the order of [`toposort`](crate::resolve::toposort).
    #[must_use]
    pub fn nodes(&self) -> &[NodeTiming<K>] {
        &self.nodes
    }

    /// The timing of the node named `key`.
    #[must_use]
    pub fn get(&self, key: &K) -> Option<&NodeTiming<K>> {
        self.positions.get(key).map(|&at| &self.nodes[at])
    }

    /// The largest earliest finish, fixed finishes included; `None` for an empty graph.
    #[must_use]
    pub fn latest_finish(&self) -> Option<i64> {
        self.nodes.iter().map(|node| node.earliest_finish).max()
    }

    /// The smallest slack; `None` when no node has one.
    #[must_use]
    pub fn min_slack(&self) -> Option<i64> {
        self.nodes.iter().filter_map(NodeTiming::slack).min()
    }
}

/// Computes the timing of every node of `dag` from one fixed duration per node.
///
/// With `lower(u)` ignored where it is `None`:
/// - forward: `es(u) = max(start, lower(u), max ef(parents))` and `ef(u) = es(u) + duration(u)`;
/// - backward: `lf(u) = min(upper, min ls(children))` and `ls(u) = lf(u) - duration(u)`;
/// - `slack(u) = ls(u) - es(u)`.
///
/// `duration` and `lower` are each called once per node. A duration is a `u64`, or [`Weights`] whose
/// sum is `duration(u)`.
///
/// The result does not depend on the order in which nodes and edges were inserted, provided that
/// distinct keys have distinct [`Display`](std::fmt::Display) forms.
///
/// # Errors
/// - [`PathError::Cycle`] names one cycle if the graph has any.
/// - [`PathError::Overflow`] if a time does not fit in an `i64`, or a duration in a `u64`.
pub fn longest_path<T, L, D, W>(
    dag: &MemoryDag<T>,
    bounds: PathBounds,
    lower: L,
    mut duration: D,
) -> Result<LongestPath<T::Key>, PathError>
where
    T: NodePayload,
    L: FnMut(&T) -> Option<i64>,
    D: FnMut(&T) -> W,
    W: Into<Weights>,
{
    longest_path_with(dag, bounds, lower, |node, _| {
        Placement::lasting(duration(node))
    })
}

/// Computes the timing of every node of `dag`, asking the caller to place each one.
///
/// `place` receives a node and its earliest start, `max(start, lower(u), max ef(parents))`. It is
/// called exactly once per node, in the order of [`toposort`](crate::resolve::toposort), and the
/// backward pass reuses its answer. With a constant [`Placement::lasting`] the result equals that of
/// [`longest_path`].
///
/// The backward pass does not ask again, so slack is measured with the duration that was right at
/// the earliest start. When a node is moved later, the time it skips counts as slack of its
/// predecessors; to make it count as occupied time instead, include it in the duration.
///
/// # Errors
/// Those of [`longest_path`], and [`PathError::StartBeforeEarliest`] if `place` answers with a start
/// before the one it received.
///
/// # Examples
/// ```
/// use embedag_core::dag::MemoryDag;
/// use embedag_core::longest_path::{PathBounds, Placement, longest_path_with};
/// use embedag_core::model::{EdgePayload, ProvenanceKind};
///
/// #[derive(Clone)]
/// struct Step(String);
/// embedag_core::impl_node_payload!(Step, key = |n| &n.0, name = |n| &n.0, level = |_| "step");
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let mut dag = MemoryDag::new();
/// dag.upsert_node(Step("a".into()));
/// dag.upsert_node(Step("b".into()));
/// let edge = EdgePayload::new("precedes", 1.0, ProvenanceKind::DeterministicRule)?;
/// dag.add_edge_by_keys(&"a".into(), &"b".into(), edge)?;
///
/// // Every node lasts 4, and none may overlap the blocked window 5..10.
/// let timing = longest_path_with(&dag, PathBounds::new(0, 20), |_| None, |_, earliest| {
///     let blocked = earliest < 10 && earliest + 4 > 5;
///     Placement::starting_at(if blocked { 10 } else { earliest }, 4)
/// })?;
/// let b = timing.get(&"b".into()).and_then(|node| node.window).expect("b has a window");
/// assert_eq!((b.earliest_start, b.latest_start, b.slack), (10, 16, 6));
/// assert_eq!(timing.latest_finish(), Some(14));
/// # Ok(())
/// # }
/// ```
pub fn longest_path_with<T, L, P>(
    dag: &MemoryDag<T>,
    bounds: PathBounds,
    lower: L,
    place: P,
) -> Result<LongestPath<T::Key>, PathError>
where
    T: NodePayload,
    L: FnMut(&T) -> Option<i64>,
    P: FnMut(&T, i64) -> Placement,
{
    let order = topological_indices(dag).map_err(|unsorted| PathError::Cycle {
        keys: one_cycle(dag, &unsorted),
    })?;
    let placed = forward(dag, &order, bounds.start, lower, place)?;
    let nodes = backward(dag, &order, bounds.upper, &placed)?;
    let positions = nodes
        .iter()
        .enumerate()
        .map(|(at, node)| (node.key.clone(), at))
        .collect();
    Ok(LongestPath {
        nodes,
        positions,
        deciders: placed.iter().map(|settled| settled.decider).collect(),
    })
}

/// What the forward pass settles for a node.
struct Placed {
    finish: i64,
    /// `None` for a node with a fixed finish.
    run: Option<Run>,
    /// The position in the order of the parent that decided the earliest start, if one did.
    decider: Option<usize>,
}

/// The start and duration of a node, and the parts of the duration.
#[derive(Clone, Copy)]
struct Run {
    start: i64,
    duration: u64,
    weights: Weights,
}

/// The nodes of `order`, placed, in the same order.
fn forward<T, L, P>(
    dag: &MemoryDag<T>,
    order: &[NodeIndex],
    start: i64,
    mut lower: L,
    mut place: P,
) -> Result<Vec<Placed>, PathError>
where
    T: NodePayload,
    L: FnMut(&T) -> Option<i64>,
    P: FnMut(&T, i64) -> Placement,
{
    let key = |at: usize| dag.inner()[order[at]].key();
    // By arena index: among the parents visited so far, the one that finishes last, and its finish.
    let mut last: Vec<Option<(i64, usize)>> = vec![None; order.len()];
    let mut placed = Vec::with_capacity(order.len());
    for (at, &idx) in order.iter().enumerate() {
        let node = &dag.inner()[idx];
        let released = lower(node).map_or(start, |bound| bound.max(start));
        let decider = last[idx.index()].filter(|&(finish, _)| finish >= released);
        let earliest = decider.map_or(released, |(finish, _)| finish);
        let mut settled = settle(node, earliest, place(node, earliest))?;
        if settled.run.is_some() {
            settled.decider = decider.map(|(_, parent)| parent);
        }
        for child in dag.inner().neighbors_directed(idx, Direction::Outgoing) {
            let slot = &mut last[child.index()];
            if slot.is_none_or(|held| finishes_later((settled.finish, at), held, key)) {
                *slot = Some((settled.finish, at));
            }
        }
        placed.push(settled);
    }
    Ok(placed)
}

/// Whether the parent `new` finishes after `held`, or at the same time and has the smaller key.
///
/// Each is a finish and a position, and `key` gives the key at a position.
fn finishes_later<'a, K: fmt::Display + 'a>(
    new: (i64, usize),
    held: (i64, usize),
    key: impl Fn(usize) -> &'a K,
) -> bool {
    new.0 > held.0 || (new.0 == held.0 && key(new.1).to_string() < key(held.1).to_string())
}

/// Checks the caller's placement of `node` and computes its finish.
fn settle<T: NodePayload>(
    node: &T,
    earliest: i64,
    placement: Placement,
) -> Result<Placed, PathError> {
    let (start, weights) = match placement.0 {
        Kind::Finished { finish } => {
            return Ok(Placed {
                finish,
                run: None,
                decider: None,
            });
        }
        Kind::Earliest { weights } => (earliest, weights),
        Kind::At { start, weights } => (start, weights),
    };
    if start < earliest {
        return Err(PathError::StartBeforeEarliest {
            key: node.key().to_string(),
            earliest,
            start,
        });
    }
    let duration = weights
        .active
        .checked_add(weights.passive)
        .ok_or_else(|| overflow(node))?;
    let finish = start
        .checked_add_unsigned(duration)
        .ok_or_else(|| overflow(node))?;
    Ok(Placed {
        finish,
        run: Some(Run {
            start,
            duration,
            weights,
        }),
        decider: None,
    })
}

/// The full timing of the nodes of `order`, in the same order.
fn backward<T: NodePayload>(
    dag: &MemoryDag<T>,
    order: &[NodeIndex],
    upper: i64,
    placed: &[Placed],
) -> Result<Vec<NodeTiming<T::Key>>, PathError> {
    // By arena index: the smallest latest start among the children visited so far.
    let mut limit = vec![upper; order.len()];
    let mut nodes = Vec::with_capacity(order.len());
    for (&idx, settled) in order.iter().zip(placed).rev() {
        let node = &dag.inner()[idx];
        let window = settled
            .run
            .map(|run| window(run, limit[idx.index()]).ok_or_else(|| overflow(node)))
            .transpose()?;
        if let Some(window) = window {
            for parent in dag.inner().neighbors_directed(idx, Direction::Incoming) {
                let slot = &mut limit[parent.index()];
                *slot = window.latest_start.min(*slot);
            }
        }
        nodes.push(NodeTiming {
            key: node.key().clone(),
            earliest_finish: settled.finish,
            window,
        });
    }
    nodes.reverse();
    Ok(nodes)
}

/// The window of a node that must finish by `latest_finish`, or `None` on overflow.
fn window(run: Run, latest_finish: i64) -> Option<TimingWindow> {
    let latest_start = latest_finish.checked_sub_unsigned(run.duration)?;
    Some(TimingWindow {
        duration: run.duration,
        weights: run.weights,
        earliest_start: run.start,
        latest_start,
        latest_finish,
        slack: latest_start.checked_sub(run.start)?,
    })
}

fn overflow<T: NodePayload>(node: &T) -> PathError {
    PathError::Overflow {
        key: node.key().to_string(),
    }
}

/// The keys of one cycle in edge order, starting at its smallest key.
///
/// `unsorted` holds the nodes a topological sweep could not reach, so each has a parent in it, and a
/// walk from parent to parent must come back to a node it has seen. Always taking the smallest key
/// makes the choice independent of insertion order.
fn one_cycle<T: NodePayload>(dag: &MemoryDag<T>, unsorted: &[NodeIndex]) -> Vec<String> {
    let labels: HashMap<NodeIndex, String> = unsorted
        .iter()
        .map(|&idx| (idx, dag.inner()[idx].key().to_string()))
        .collect();
    let mut seen_at = HashMap::new();
    let mut walk: Vec<&str> = Vec::new();
    let mut next = unsorted.iter().copied().min_by_key(|idx| &labels[idx]);
    while let Some(idx) = next {
        if let Some(first) = seen_at.insert(idx, walk.len()) {
            walk.drain(..first);
            break;
        }
        walk.push(&labels[&idx]);
        next = dag
            .inner()
            .neighbors_directed(idx, Direction::Incoming)
            .filter(|parent| labels.contains_key(parent))
            .min_by_key(|parent| &labels[parent]);
    }
    // The walk went against the edges.
    walk.reverse();
    let smallest = (0..walk.len()).min_by_key(|&at| walk[at]).unwrap_or(0);
    walk.rotate_left(smallest);
    walk.into_iter().map(str::to_owned).collect()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use proptest::prelude::*;
    use rstest::{fixture, rstest};

    use super::*;
    use crate::model::{EdgePayload, ProvenanceKind};
    use crate::resolve::{critical_path, toposort};

    #[derive(Debug, Clone)]
    pub(super) struct Step {
        pub(super) id: usize,
        pub(super) duration: u64,
        pub(super) lower: Option<i64>,
    }

    impl NodePayload for Step {
        type Key = usize;

        fn key(&self) -> &usize {
            &self.id
        }

        fn name(&self) -> &str {
            "step"
        }

        fn entity_level(&self) -> &str {
            "Step"
        }
    }

    pub(super) type Dag = MemoryDag<Step>;
    pub(super) type Timing = LongestPath<usize>;

    /// `(es, ef, ls, lf, slack)`
    type Row = (i64, i64, i64, i64, i64);

    /// Nodes `0..` as `(duration, lower bound)`, and edges between them.
    #[derive(Debug, Clone)]
    pub(super) struct Shape {
        pub(super) nodes: Vec<(u64, Option<i64>)>,
        pub(super) edges: Vec<(usize, usize)>,
    }

    impl Shape {
        pub(super) fn dag(&self) -> Dag {
            self.dag_in_order(0..self.nodes.len(), &self.edges)
        }

        pub(super) fn dag_in_order(
            &self,
            ids: impl IntoIterator<Item = usize>,
            edges: &[(usize, usize)],
        ) -> Dag {
            let mut dag = MemoryDag::new();
            for id in ids {
                let (duration, lower) = self.nodes[id];
                dag.upsert_node(Step {
                    id,
                    duration,
                    lower,
                });
            }
            for (parent, child) in edges {
                let edge = EdgePayload::new("precedes", 1.0, ProvenanceKind::DeterministicRule);
                dag.add_edge_by_keys(parent, child, edge.unwrap()).unwrap();
            }
            dag
        }

        /// Every path that starts at `from`, found by plain enumeration.
        pub(super) fn paths_from(&self, from: usize) -> Vec<Vec<usize>> {
            let mut found = vec![vec![from]];
            let mut at = 0;
            while at < found.len() {
                let path = found[at].clone();
                for &(_, child) in self.edges.iter().filter(|(p, _)| path.ends_with(&[*p])) {
                    found.push([path.as_slice(), &[child]].concat());
                }
                at += 1;
            }
            found
        }

        pub(super) fn length(&self, path: &[usize]) -> i64 {
            path.iter().map(|&id| self.nodes[id].0 as i64).sum()
        }

        /// The timing table by definition: a maximum or a minimum over all enumerated paths.
        fn brute_force(&self, bounds: PathBounds) -> Vec<Row> {
            let all: Vec<Vec<usize>> = (0..self.nodes.len())
                .flat_map(|id| self.paths_from(id))
                .collect();
            let released = |id: usize| self.nodes[id].1.unwrap_or(i64::MIN).max(bounds.start);
            (0..self.nodes.len())
                .map(|id| {
                    let duration = self.length(&[id]);
                    let ending = all.iter().filter(|path| path.ends_with(&[id]));
                    let ef = ending
                        .map(|p| released(p[0]) + self.length(p))
                        .max()
                        .unwrap();
                    let starting = all.iter().filter(|path| path[0] == id);
                    let ls = starting
                        .map(|p| bounds.upper - self.length(p))
                        .min()
                        .unwrap();
                    let es = ef - duration;
                    (es, ef, ls, ls + duration, ls - es)
                })
                .collect()
        }
    }

    pub(super) fn fixed(dag: &Dag, bounds: PathBounds) -> Result<Timing, PathError> {
        longest_path(dag, bounds, |n| n.lower, |n| n.duration)
    }

    fn row(timing: &Timing, id: usize) -> Row {
        let node = timing.get(&id).unwrap();
        let w = node.window.unwrap();
        (
            w.earliest_start,
            node.earliest_finish,
            w.latest_start,
            w.latest_finish,
            w.slack,
        )
    }

    fn rows(timing: &Timing) -> Vec<Row> {
        (0..timing.nodes().len())
            .map(|id| row(timing, id))
            .collect()
    }

    /// Random DAGs of up to seven nodes: an edge always goes from a smaller to a larger id.
    pub(super) fn shapes() -> impl Strategy<Value = Shape> {
        (1usize..=7).prop_flat_map(|count| {
            let pairs: Vec<(usize, usize)> = (0..count)
                .flat_map(|child| (0..child).map(move |parent| (parent, child)))
                .collect();
            let node = (0u64..12, proptest::option::of(-10i64..40));
            let most = pairs.len();
            (
                proptest::collection::vec(node, count),
                proptest::sample::subsequence(pairs, 0..=most),
            )
                .prop_map(|(nodes, edges)| Shape { nodes, edges })
        })
    }

    pub(super) fn any_bounds() -> impl Strategy<Value = PathBounds> {
        (-10i64..10, -10i64..80).prop_map(|(start, upper)| PathBounds::new(start, upper))
    }

    /// Five nodes that converge on node 4: `0 -> 2 -> 4`, `0 -> 3 -> 4` and `1 -> 3`.
    /// Durations are 3, 2, 5, 4 and 1; node 1 has the lower bound 4.
    #[fixture]
    pub(super) fn converging() -> Shape {
        Shape {
            nodes: vec![(3, None), (2, Some(4)), (5, None), (4, None), (1, None)],
            edges: vec![(0, 2), (0, 3), (1, 3), (2, 4), (3, 4)],
        }
    }

    /// Worked out by hand. Forward, from 0: node 0 finishes at 3; node 1 waits for its lower bound
    /// and finishes at 4 + 2 = 6; node 2 at 3 + 5 = 8; node 3 at max(3, 6) + 4 = 10; node 4 at
    /// max(8, 10) + 1 = 11. Nodes 1, 3 and 4 decide that finish and have the smallest slack.
    ///
    /// Backward, from 12: node 4 starts by 11, node 3 by 7, node 2 by 6, node 1 by 5, and node 0 by
    /// min(6, 7) - 3 = 3. From 9, every latest value and slack is 3 lower.
    #[rstest]
    #[case::bound_is_met(12, [
        (0, 3, 3, 6, 3),
        (4, 6, 5, 7, 1),
        (3, 8, 6, 11, 3),
        (6, 10, 7, 11, 1),
        (10, 11, 11, 12, 1),
    ])]
    #[case::bound_is_missed(9, [
        (0, 3, 0, 3, 0),
        (4, 6, 2, 4, -2),
        (3, 8, 3, 8, 0),
        (6, 10, 4, 8, -2),
        (10, 11, 8, 9, -2),
    ])]
    fn ac1_reference_table(converging: Shape, #[case] upper: i64, #[case] expected: [Row; 5]) {
        let timing = fixed(&converging.dag(), PathBounds::new(0, upper)).unwrap();
        assert_eq!(rows(&timing), expected);
        assert_eq!(timing.latest_finish(), Some(11));
        assert_eq!(timing.min_slack(), Some(upper - 11));
    }

    #[rstest]
    fn ac3_nodes_come_in_topological_order(converging: Shape) {
        let dag = converging.dag();
        let timing = fixed(&dag, PathBounds::new(0, 12)).unwrap();
        let keys: Vec<usize> = timing.nodes().iter().map(|node| node.key).collect();
        assert_eq!(keys, toposort(&dag).unwrap());
        assert!(timing.get(&5).is_none());
    }

    #[rstest]
    fn an_empty_graph_has_no_timing() {
        let timing = fixed(&MemoryDag::new(), PathBounds::new(0, 10)).unwrap();
        assert!(timing.nodes().is_empty());
        assert_eq!((timing.latest_finish(), timing.min_slack()), (None, None));
    }

    proptest! {
        #[test]
        fn ac1_matches_brute_force(shape in shapes(), bounds in any_bounds()) {
            let timing = fixed(&shape.dag(), bounds).unwrap();
            prop_assert_eq!(rows(&timing), shape.brute_force(bounds));
        }

        #[test]
        fn ac2_finish_is_monotone_in_any_duration(
            shape in shapes(),
            bounds in any_bounds(),
            pick in any::<proptest::sample::Index>(),
            extra in 1u64..20,
        ) {
            let before = fixed(&shape.dag(), bounds).unwrap();
            let mut longer = shape;
            let at = pick.index(longer.nodes.len());
            longer.nodes[at].0 += extra;
            let after = fixed(&longer.dag(), bounds).unwrap();
            for id in 0..longer.nodes.len() {
                prop_assert!(row(&after, id).1 >= row(&before, id).1);
            }
            prop_assert!(after.min_slack() <= before.min_slack());
        }

        #[test]
        fn ac2_slack_sign_tells_whether_the_bound_is_met(
            shape in shapes(),
            bounds in any_bounds(),
        ) {
            let timing = fixed(&shape.dag(), bounds).unwrap();
            let met = timing.latest_finish().unwrap() <= bounds.upper;
            prop_assert_eq!(timing.min_slack().unwrap() >= 0, met);
        }

        #[test]
        fn ac3_insertion_order_does_not_matter(
            (shape, ids, edges) in shapes().prop_flat_map(|shape| {
                let ids: Vec<usize> = (0..shape.nodes.len()).collect();
                let edges = shape.edges.clone();
                (Just(shape), Just(ids).prop_shuffle(), Just(edges).prop_shuffle())
            }),
            bounds in any_bounds(),
        ) {
            let expected = fixed(&shape.dag(), bounds).unwrap();
            let timing = fixed(&shape.dag_in_order(ids, &edges), bounds).unwrap();
            prop_assert_eq!(&timing, &expected);
            prop_assert_eq!(format!("{timing:?}"), format!("{expected:?}"));
        }

        #[test]
        fn ac5_critical_path_agrees_with_the_pass(shape in shapes()) {
            let mut unbounded = shape;
            unbounded.nodes.iter_mut().for_each(|node| node.1 = None);
            let dag = unbounded.dag();
            let (total, path) = critical_path(&dag, |n| n.duration).unwrap();
            let timing = fixed(&dag, PathBounds::new(0, total as i64)).unwrap();
            prop_assert_eq!(timing.latest_finish(), Some(total as i64));
            for id in path {
                prop_assert_eq!(row(&timing, id).4, 0);
            }
        }

        #[test]
        fn ac7_slack_sign_and_edges_hold_for_any_placement(
            shape in shapes(),
            bounds in any_bounds(),
            choices in proptest::collection::vec((0i64..6, proptest::option::of(-20i64..90)), 7),
        ) {
            let place = |n: &Step, earliest: i64| match choices[n.id] {
                (_, Some(finish)) => Placement::finished_at(finish),
                (delay, None) => Placement::starting_at(earliest + delay, n.duration),
            };
            let timing = longest_path_with(&shape.dag(), bounds, |n| n.lower, place).unwrap();
            for (parent, child) in &shape.edges {
                let (parent, child) = (timing.get(parent).unwrap(), timing.get(child).unwrap());
                if let Some(window) = child.window {
                    prop_assert!(window.earliest_start >= parent.earliest_finish);
                    let limit = parent.window.map_or(i64::MIN, |w| w.latest_finish);
                    prop_assert!(limit <= window.latest_start);
                }
            }
            let mut open = timing.nodes().iter().filter(|node| node.window.is_some());
            let met = open.all(|node| node.earliest_finish <= bounds.upper);
            prop_assert_eq!(timing.min_slack().is_none_or(|slack| slack >= 0), met);
        }

        #[test]
        fn ac8_a_constant_duration_equals_the_fixed_form(
            shape in shapes(),
            bounds in any_bounds(),
        ) {
            let dag = shape.dag();
            let expected = fixed(&dag, bounds);
            let lasting = |n: &Step, _| Placement::lasting(n.duration);
            prop_assert_eq!(&longest_path_with(&dag, bounds, |n| n.lower, lasting), &expected);
            let started = |n: &Step, earliest| Placement::starting_at(earliest, n.duration);
            prop_assert_eq!(&longest_path_with(&dag, bounds, |n| n.lower, started), &expected);
        }
    }

    /// With unit durations three paths tie at length 3, and the smallest keys win.
    #[rstest]
    fn ac5_critical_path_keeps_its_tie_break(converging: Shape) {
        let (total, path) = critical_path(&converging.dag(), |_| 1).unwrap();
        assert_eq!((total, path), (3, vec![0, 2, 4]));
    }

    /// Some of the graphs hold more than one cycle, or nodes before and after it.
    #[rstest]
    #[case::itself(1, &[(0, 0)], "0")]
    #[case::between_others(5, &[(0, 1), (1, 2), (2, 3), (3, 1), (3, 4)], "1 -> 2 -> 3")]
    #[case::two_that_share_a_node(3, &[(0, 1), (1, 0), (1, 2), (2, 1)], "0 -> 1")]
    #[case::two_apart(4, &[(3, 2), (2, 3), (1, 0), (0, 1)], "0 -> 1")]
    #[case::smallest_key_after_the_cycle(3, &[(2, 1), (1, 2), (2, 0)], "1 -> 2")]
    fn ac4_a_cycle_is_named(
        #[case] count: usize,
        #[case] edges: &[(usize, usize)],
        #[case] cycle: &str,
        #[values(false, true)] reversed: bool,
    ) {
        let mut shape = Shape {
            nodes: vec![(1, None); count],
            edges: edges.to_vec(),
        };
        let mut ids: Vec<usize> = (0..count).collect();
        if reversed {
            shape.edges.reverse();
            ids.reverse();
        }
        let dag = shape.dag_in_order(ids, &shape.edges);
        let error = fixed(&dag, PathBounds::new(0, 10)).unwrap_err();
        assert_eq!(error.to_string(), format!("the graph has a cycle: {cycle}"));
        let keys = cycle.split(" -> ").map(str::to_owned).collect();
        assert_eq!(error, PathError::Cycle { keys });
    }

    /// Two nodes in a chain; the second lasts 1.
    #[rstest]
    #[case::finish(i64::MAX - 1, i64::MAX, 1, "1")]
    #[case::duration_beyond_any_time(0, i64::MAX, u64::MAX, "0")]
    #[case::latest_start(i64::MIN, i64::MIN + 1, 1, "0")]
    #[case::slack(2, i64::MIN + 2, 1, "1")]
    fn ac4_overflow_is_an_error(
        #[case] start: i64,
        #[case] upper: i64,
        #[case] first: u64,
        #[case] key: &str,
    ) {
        let shape = Shape {
            nodes: vec![(first, None), (1, None)],
            edges: vec![(0, 1)],
        };
        let error = fixed(&shape.dag(), PathBounds::new(start, upper)).unwrap_err();
        assert_eq!(error, PathError::Overflow { key: key.into() });
        let message = format!("the timing of node `{key}` overflows");
        assert_eq!(error.to_string(), message);
    }

    #[rstest]
    fn ac4_the_whole_range_is_usable() {
        let shape = Shape {
            nodes: vec![(u64::MAX, None)],
            edges: vec![],
        };
        let timing = fixed(&shape.dag(), PathBounds::new(i64::MIN, i64::MAX)).unwrap();
        assert_eq!(rows(&timing), [(i64::MIN, i64::MAX, i64::MIN, i64::MAX, 0)]);
    }

    /// Test threads have a small stack, which one frame per node would exhaust.
    #[rstest]
    #[case::chain(false)]
    #[case::cycle(true)]
    fn ac4_a_deep_graph_does_not_exhaust_the_stack(#[case] closed: bool) {
        let count = 100_000;
        let mut shape = Shape {
            nodes: vec![(1, None); count],
            edges: (1..count).map(|id| (id - 1, id)).collect(),
        };
        if closed {
            shape.edges.push((count - 1, 0));
        }
        let result = fixed(&shape.dag(), PathBounds::new(0, count as i64));
        let slack = result.as_ref().ok().and_then(LongestPath::min_slack);
        assert_eq!(slack, (!closed).then_some(0));
        let cycle = match result {
            Err(PathError::Cycle { keys }) => keys.len(),
            _ => 0,
        };
        assert_eq!(cycle, if closed { count } else { 0 });
    }

    /// The duration grows with the earliest start, so asking twice would give another answer.
    #[rstest]
    fn ac6_each_node_is_placed_once_from_its_earliest_start(converging: Shape) {
        let mut asked = BTreeMap::new();
        let place = |n: &Step, earliest: i64| {
            assert_eq!(asked.insert(n.id, earliest), None, "asked twice");
            Placement::lasting(n.duration + earliest.unsigned_abs())
        };
        let bounds = PathBounds::new(0, 30);
        let timing = longest_path_with(&converging.dag(), bounds, |n| n.lower, place).unwrap();
        // Forward: 0 + 3; 4 + (2 + 4); 3 + (5 + 3); max(3, 10) + (4 + 10); max(11, 24) + (1 + 24).
        // Backward, from 30: 4 starts by 5, 3 by -9, 2 by -3, 1 by -15 and 0 by -12.
        let expected = [
            (0, 3, -12, -9, -12),
            (4, 10, -15, -9, -19),
            (3, 11, -3, 5, -6),
            (10, 24, -9, 5, -19),
            (24, 49, 5, 30, -19),
        ];
        assert_eq!(rows(&timing), expected);
        let earliest = BTreeMap::from([(0, 0), (1, 4), (2, 3), (3, 10), (4, 24)]);
        assert_eq!(asked, earliest);
    }

    /// The window 5..9 is blocked. It would cut nodes 1 and 2, so both start at 9.
    #[rstest]
    fn ac7_a_start_can_move_past_a_blocked_window(converging: Shape) {
        let place = |n: &Step, earliest: i64| {
            let cut = earliest < 9 && earliest + n.duration as i64 > 5;
            Placement::starting_at(if cut { 9 } else { earliest }, n.duration)
        };
        let bounds = PathBounds::new(0, 20);
        let timing = longest_path_with(&converging.dag(), bounds, |n| n.lower, place).unwrap();
        let expected = [
            (0, 3, 11, 14, 11),
            (9, 11, 13, 15, 4),
            (9, 14, 14, 19, 5),
            (11, 15, 15, 19, 4),
            (15, 16, 19, 20, 4),
        ];
        assert_eq!(rows(&timing), expected);
    }

    #[rstest]
    fn ac7_a_start_cannot_move_before_the_earliest(converging: Shape) {
        let place = |n: &Step, _| Placement::starting_at(2, n.duration);
        let bounds = PathBounds::new(0, 20);
        let result = longest_path_with(&converging.dag(), bounds, |n| n.lower, place);
        let error = result.unwrap_err();
        let expected = PathError::StartBeforeEarliest {
            key: "1".into(),
            earliest: 4,
            start: 2,
        };
        assert_eq!(error, expected);
        let message = "node `1` was placed at 2, before its earliest start 4";
        assert_eq!(error.to_string(), message);
    }

    /// Node 3 is fixed. It feeds node 4 only: it no longer limits nodes 0 and 1, and its finish may
    /// lie before theirs or beyond the upper bound.
    #[rstest]
    #[case::early(1, (8, 9, 11, 12, 3))]
    #[case::late(10, (10, 11, 11, 12, 1))]
    #[case::beyond_the_bound(15, (15, 16, 11, 12, -4))]
    fn ac7_a_fixed_finish_only_feeds_its_successors(
        converging: Shape,
        #[case] finish: i64,
        #[case] last: Row,
    ) {
        let place = |n: &Step, _| match n.id {
            3 => Placement::finished_at(finish),
            _ => Placement::lasting(n.duration),
        };
        let bounds = PathBounds::new(0, 12);
        let timing = longest_path_with(&converging.dag(), bounds, |n| n.lower, place).unwrap();
        let node = timing.get(&3).unwrap();
        assert_eq!((node.earliest_finish, node.slack()), (finish, None));
        assert_eq!(row(&timing, 0), (0, 3, 3, 6, 3));
        assert_eq!(row(&timing, 1), (4, 6, 10, 12, 6));
        assert_eq!(row(&timing, 4), last);
    }

    #[rstest]
    fn ac7_fixed_finishes_alone_leave_no_slack(converging: Shape) {
        let place = |n: &Step, _| Placement::finished_at(n.id as i64);
        let bounds = PathBounds::new(0, 1);
        let timing = longest_path_with(&converging.dag(), bounds, |n| n.lower, place).unwrap();
        assert_eq!(
            (timing.latest_finish(), timing.min_slack()),
            (Some(4), None)
        );
    }
}
