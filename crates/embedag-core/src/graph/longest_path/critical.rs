//! The critical path of a longest-path pass: the chain of nodes that decides the latest finish.

use std::cmp::Reverse;
use std::fmt::Display;
use std::hash::Hash;

use super::{LongestPath, NodeTiming, Weights};

/// The chain of nodes that decides the latest finish, and the weights along it.
///
/// `active + passive + gap == finish - start` always holds. See [`LongestPath::critical_path`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct CriticalPath<K> {
    /// The keys of the path, from its first node to the one that finishes last.
    pub keys: Vec<K>,
    /// The start of the first node, or its finish if that is fixed.
    pub start: i64,
    /// The finish of the last node: [`LongestPath::latest_finish`].
    pub finish: i64,
    /// The sum of the active weights.
    pub active: u64,
    /// The sum of the passive weights.
    pub passive: u64,
    /// The time between nodes of the path, which exists only where the caller moved a start later.
    pub gap: u64,
}

impl<K> CriticalPath<K> {
    /// The time its nodes take, `finish - start - gap`, which equals `active + passive`.
    #[must_use]
    pub const fn length(&self) -> u64 {
        self.finish.abs_diff(self.start) - self.gap
    }
}

impl<K: Eq + Hash + Clone + Display> LongestPath<K> {
    /// The chain of nodes that decides [`latest_finish`](Self::latest_finish); `None` for an empty
    /// graph.
    ///
    /// The path ends at the node that finishes last. Each node before it is the parent that decided
    /// the earliest start of the next one: the parent that finishes last, unless the start value or
    /// the lower bound of the next node is later still. The path therefore starts at a node released
    /// by one of those two, or at a node with a fixed finish, which nothing decides. A fixed finish
    /// is a single point in time: it adds no weight.
    ///
    /// Without lower bounds and fixed finishes, and with no start moved later, this is a path with
    /// the largest total duration, the same one that
    /// [`resolve::critical_path`](crate::resolve::critical_path) returns.
    ///
    /// Ties go to the smallest key in [`Display`] order between parents, and to the smallest list of
    /// keys between end nodes, where a path comes before those that continue it.
    ///
    /// Each call takes O(V log V) time.
    ///
    /// # Examples
    /// ```
    /// use embedag_core::dag::MemoryDag;
    /// use embedag_core::longest_path::{PathBounds, Weights, longest_path};
    /// use embedag_core::model::{EdgePayload, ProvenanceKind};
    ///
    /// #[derive(Clone)]
    /// struct Step(String, Weights);
    /// embedag_core::impl_node_payload!(Step, key = |n| &n.0, name = |n| &n.0, level = |_| "step");
    ///
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// let mut dag = MemoryDag::new();
    /// dag.upsert_node(Step("a".into(), Weights::new(2, 5)));
    /// dag.upsert_node(Step("b".into(), Weights::new(4, 0)));
    /// dag.upsert_node(Step("c".into(), Weights::new(1, 1)));
    /// for parent in ["a", "b"] {
    ///     let edge = EdgePayload::new("precedes", 1.0, ProvenanceKind::DeterministicRule)?;
    ///     dag.add_edge_by_keys(&parent.into(), &"c".into(), edge)?;
    /// }
    ///
    /// let timing = longest_path(&dag, PathBounds::new(0, 20), |_| None, |n| n.1)?;
    /// let path = timing.critical_path().expect("the graph has nodes");
    /// assert_eq!(path.keys, ["a", "c"]);
    /// assert_eq!((path.active, path.passive, path.length()), (3, 6, 9));
    /// # Ok(())
    /// # }
    /// ```
    #[must_use]
    pub fn critical_path(&self) -> Option<CriticalPath<K>> {
        let finish = self.latest_finish()?;
        let end = self.first_end(finish)?;
        let mut chain: Vec<&NodeTiming<K>> =
            std::iter::successors(Some(end), |&at| self.deciders[at])
                .map(|at| &self.nodes[at])
                .collect();
        chain.reverse();

        let start = chain.first().map_or(finish, |node| starts_at(node));
        // The nodes of the path do not overlap, so no sum exceeds `finish - start`, which fits.
        let weights = || chain.iter().filter_map(|node| Some(node.window?.weights));
        Some(CriticalPath {
            start,
            finish,
            active: weights().map(|Weights { active, .. }| active).sum(),
            passive: weights().map(|Weights { passive, .. }| passive).sum(),
            gap: chain
                .windows(2)
                .map(|pair| starts_at(pair[1]).abs_diff(pair[0].earliest_finish))
                .sum(),
            keys: chain.into_iter().map(|node| node.key.clone()).collect(),
        })
    }

    /// Among the nodes that finish at `finish`, the position of the one whose path has the smallest
    /// list of keys.
    ///
    /// The deciding parents form a forest. Visiting it from the roots, smallest key first, meets the
    /// paths in the order of their keys.
    fn first_end(&self, finish: i64) -> Option<usize> {
        let mut stack = Vec::new();
        let mut children = vec![Vec::new(); self.nodes.len()];
        for (at, decider) in self.deciders.iter().enumerate() {
            decider
                .map_or(&mut stack, |parent| &mut children[parent])
                .push(at);
        }
        self.smallest_key_last(&mut stack);
        while let Some(at) = stack.pop() {
            if self.nodes[at].earliest_finish == finish {
                return Some(at);
            }
            let next = &mut children[at];
            self.smallest_key_last(next);
            stack.append(next);
        }
        None
    }

    fn smallest_key_last(&self, positions: &mut [usize]) {
        positions.sort_by_cached_key(|&at| Reverse(self.nodes[at].key.to_string()));
    }
}

/// The start of a node, or its finish if that is fixed.
fn starts_at<K>(node: &NodeTiming<K>) -> i64 {
    node.window
        .map_or(node.earliest_finish, |window| window.earliest_start)
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;
    use rstest::rstest;

    use super::super::tests::{Dag, Shape, Step, Timing, any_bounds, converging, fixed, shapes};
    use super::super::{
        PathBounds, PathError, Placement, Weights, longest_path, longest_path_with,
    };
    use crate::dag::MemoryDag;

    /// The path as `(keys, start, finish, active, passive, gap)`.
    type Row = (Vec<usize>, i64, i64, u64, u64, u64);

    fn row(timing: &Timing) -> Row {
        let path = timing.critical_path().unwrap();
        (
            path.keys,
            path.start,
            path.finish,
            path.active,
            path.passive,
            path.gap,
        )
    }

    /// The pass with each duration split: `passive[id]` of it, or all of it if less, is passive.
    fn split(dag: &Dag, bounds: PathBounds, passive: &[u64]) -> Timing {
        let weights = |n: &Step| {
            let passive = passive[n.id].min(n.duration);
            Weights::new(n.duration - passive, passive)
        };
        longest_path(dag, bounds, |n| n.lower, weights).unwrap()
    }

    /// The critical path by definition, from all enumerated paths.
    ///
    /// A path runs from the release of its first node without a pause. Among the paths with the
    /// latest finish, each end node keeps the one with the smallest keys read from the end, longer
    /// ones first; between end nodes, the smallest keys read from the start win.
    fn brute_force(shape: &Shape, bounds: PathBounds) -> (Vec<usize>, i64, i64) {
        let released = |id: usize| shape.nodes[id].1.unwrap_or(i64::MIN).max(bounds.start);
        let finish = |path: &[usize]| released(path[0]) + shape.length(path);
        let all: Vec<Vec<usize>> = (0..shape.nodes.len())
            .flat_map(|id| shape.paths_from(id))
            .collect();
        let latest = all.iter().map(|path| finish(path)).max().unwrap();
        let from_the_end = |path: &&Vec<usize>| -> Vec<usize> {
            path.iter().rev().copied().chain([usize::MAX]).collect()
        };
        let path = (0..shape.nodes.len())
            .filter_map(|end| {
                all.iter()
                    .filter(|path| path.ends_with(&[end]) && finish(path) == latest)
                    .min_by_key(from_the_end)
            })
            .min()
            .unwrap();
        (path.clone(), released(path[0]), latest)
    }

    fn passive_parts() -> impl Strategy<Value = Vec<u64>> {
        proptest::collection::vec(0u64..12, 7)
    }

    proptest! {
        #[test]
        fn ac1_active_plus_passive_equals_the_path_length(
            shape in shapes(),
            bounds in any_bounds(),
            passive in passive_parts(),
        ) {
            let timing = split(&shape.dag(), bounds, &passive);
            let path = timing.critical_path().unwrap();
            prop_assert_eq!(path.active + path.passive, path.length());
            prop_assert_eq!(path.start + path.length() as i64, path.finish);
            prop_assert_eq!(path.gap, 0);
            let part = |id: &usize| passive[*id].min(shape.nodes[*id].0);
            prop_assert_eq!(path.passive, path.keys.iter().map(part).sum::<u64>());
        }

        #[test]
        fn ac1_matches_brute_force(
            shape in shapes(),
            bounds in any_bounds(),
            passive in passive_parts(),
        ) {
            let timing = split(&shape.dag(), bounds, &passive);
            let path = timing.critical_path().unwrap();
            prop_assert_eq!((path.keys, path.start, path.finish), brute_force(&shape, bounds));
        }

        /// Nodes may start later than they could, and some finishes are fixed.
        #[test]
        fn ac1_holds_with_gaps_for_any_placement(
            shape in shapes(),
            bounds in any_bounds(),
            passive in passive_parts(),
            choices in proptest::collection::vec((0i64..4, proptest::option::of(-20i64..90)), 7),
        ) {
            let mut earliest = [0; 7];
            let place = |n: &Step, at: i64| {
                earliest[n.id] = at;
                match choices[n.id] {
                    (_, Some(finish)) => Placement::finished_at(finish),
                    (delay, None) => {
                        Placement::starting_at(at + delay, Weights::new(n.duration, passive[n.id]))
                    }
                }
            };
            let timing = longest_path_with(&shape.dag(), bounds, |n| n.lower, place).unwrap();
            let path = timing.critical_path().unwrap();

            prop_assert_eq!(Some(path.finish), timing.latest_finish());
            prop_assert_eq!(path.active + path.passive, path.length());
            let span = path.finish.abs_diff(path.start);
            prop_assert_eq!(path.active + path.passive + path.gap, span);
            let delays = path.keys.iter().skip(1).map(|&id| choices[id].0 as u64);
            prop_assert_eq!(path.gap, delays.sum::<u64>());

            let finish = |id: &usize| timing.get(id).unwrap().earliest_finish;
            for pair in path.keys.windows(2) {
                prop_assert!(shape.edges.contains(&(pair[0], pair[1])));
                prop_assert_eq!(finish(&pair[0]), earliest[pair[1]]);
            }
            // Nothing before the first node decides where it starts, unless its finish is fixed.
            let first = path.keys[0];
            if choices[first].1.is_none() {
                let mut parents = shape.edges.iter().filter(|(_, child)| *child == first);
                prop_assert!(parents.all(|(parent, _)| finish(parent) < earliest[first]));
            }
        }

        #[test]
        fn ac2_without_passive_weights_the_timing_is_that_of_the_plain_pass(
            shape in shapes(),
            bounds in any_bounds(),
            passive in passive_parts(),
        ) {
            let dag = shape.dag();
            let plain = fixed(&dag, bounds).unwrap();
            prop_assert_eq!(&split(&dag, bounds, &[0; 7]), &plain);
            let path = plain.critical_path().unwrap();
            prop_assert_eq!((path.active, path.passive), (path.length(), 0));

            // How a duration is split changes neither the times nor the path.
            let divided = split(&dag, bounds, &passive);
            for (one, other) in divided.nodes().iter().zip(plain.nodes()) {
                prop_assert_eq!((one.key, one.earliest_finish), (other.key, other.earliest_finish));
                prop_assert_eq!(one.slack(), other.slack());
            }
            prop_assert_eq!(divided.critical_path().unwrap().keys, path.keys);
        }

        /// Short durations make many paths tie.
        #[test]
        fn ac2_the_path_is_that_of_critical_path(shape in shapes(), longest in 1u64..12) {
            let mut unbounded = shape;
            unbounded.nodes.iter_mut().for_each(|node| *node = (node.0 % longest, None));
            let dag = unbounded.dag();
            let path = fixed(&dag, PathBounds::new(0, 0)).unwrap().critical_path().unwrap();
            let expected = crate::resolve::critical_path(&dag, |n| n.duration).unwrap();
            prop_assert_eq!((path.active, path.keys), expected);
        }

        #[test]
        fn every_node_of_the_path_has_the_smallest_slack(
            shape in shapes(),
            bounds in any_bounds(),
        ) {
            let timing = fixed(&shape.dag(), bounds).unwrap();
            for id in timing.critical_path().unwrap().keys {
                prop_assert_eq!(timing.get(&id).unwrap().slack(), timing.min_slack());
            }
        }

        #[test]
        fn insertion_order_does_not_change_the_path(
            (shape, ids, edges) in shapes().prop_flat_map(|mut shape| {
                shape.nodes.iter_mut().for_each(|node| node.0 %= 2);
                let ids: Vec<usize> = (0..shape.nodes.len()).collect();
                let edges = shape.edges.clone();
                (Just(shape), Just(ids).prop_shuffle(), Just(edges).prop_shuffle())
            }),
            bounds in any_bounds(),
        ) {
            let expected = fixed(&shape.dag(), bounds).unwrap();
            let timing = fixed(&shape.dag_in_order(ids, &edges), bounds).unwrap();
            prop_assert_eq!(timing.critical_path(), expected.critical_path());
        }
    }

    /// The durations 3, 2, 5, 4 and 1 of [`converging`], split.
    const PARTS: [Weights; 5] = [
        Weights::new(1, 2),
        Weights::new(2, 0),
        Weights::new(5, 0),
        Weights::new(1, 3),
        Weights::new(0, 1),
    ];

    /// How each case places a node of [`converging`], given its earliest start.
    type Place = fn(&Step, i64) -> Placement;

    /// Without changes node 1 is released at 4 by its lower bound, and `1 -> 3 -> 4` finishes at 11.
    /// The bound lies after the start value, so that wait is not on the path.
    #[rstest]
    #[case::a_lower_bound_starts_the_path(
        |n: &Step, _| Placement::lasting(PARTS[n.id]),
        (vec![1, 3, 4], 4, 11, 3, 4, 0),
    )]
    #[case::a_later_start_leaves_a_gap(
        |n: &Step, earliest| Placement::starting_at(earliest + n.id as i64, PARTS[n.id]),
        (vec![1, 3, 4], 5, 19, 3, 4, 7),
    )]
    #[case::a_fixed_finish_starts_the_path(
        |n: &Step, _| match n.id {
            2 => Placement::finished_at(30),
            _ => Placement::lasting(PARTS[n.id]),
        },
        (vec![2, 4], 30, 31, 0, 1, 0),
    )]
    #[case::a_gap_can_follow_a_fixed_finish(
        |n: &Step, earliest| match n.id {
            2 => Placement::finished_at(30),
            _ => Placement::starting_at(earliest + 2, PARTS[n.id]),
        },
        (vec![2, 4], 30, 33, 0, 1, 2),
    )]
    #[case::a_fixed_finish_can_be_the_whole_path(
        |n: &Step, _| match n.id {
            0 => Placement::finished_at(50),
            1..=3 => Placement::finished_at(2),
            _ => Placement::finished_at(60),
        },
        (vec![4], 60, 60, 0, 0, 0),
    )]
    fn ac1_path_and_totals_with_and_without_gaps(#[case] place: Place, #[case] expected: Row) {
        let bounds = PathBounds::new(0, 12);
        let dag = converging().dag();
        let timing = longest_path_with(&dag, bounds, |n| n.lower, place).unwrap();
        assert_eq!(row(&timing), expected);
        let path = timing.critical_path().unwrap();
        assert_eq!(path.length(), path.active + path.passive);
    }

    /// `(duration, lower bound)` per node, all starting from 0.
    #[rstest]
    #[case::smallest_first_key(vec![(2, None), (2, None)], vec![], vec![0])]
    #[case::smallest_parent(vec![(2, None), (2, None), (1, None)], vec![(1, 2), (0, 2)], vec![0, 2])]
    #[case::shorter_when_one_begins_the_other(vec![(2, None), (0, None)], vec![(0, 1)], vec![0])]
    #[case::keys_compare_from_the_start(
        vec![(1, None), (1, None), (1, None), (1, None)],
        vec![(1, 2), (0, 3)],
        vec![0, 3],
    )]
    #[case::a_parent_wins_over_an_equal_lower_bound(
        vec![(2, None), (1, Some(2))],
        vec![(0, 1)],
        vec![0, 1],
    )]
    #[case::a_parent_wins_over_the_start_value(vec![(0, None), (1, None)], vec![(0, 1)], vec![0, 1])]
    fn ties_are_broken_by_key(
        #[case] nodes: Vec<(u64, Option<i64>)>,
        #[case] edges: Vec<(usize, usize)>,
        #[case] expected: Vec<usize>,
    ) {
        let timing = fixed(&Shape { nodes, edges }.dag(), PathBounds::new(0, 9)).unwrap();
        assert_eq!(row(&timing).0, expected);
    }

    /// A literal needs no type suffix, in the fixed form or in a placement.
    #[rstest]
    fn ac2_a_plain_integer_is_all_active() {
        let dag = converging().dag();
        let bounds = PathBounds::new(0, 9);
        let timing = longest_path(&dag, bounds, |_| None, |_| 1).unwrap();
        assert_eq!(row(&timing), (vec![0, 2, 4], 0, 3, 3, 0, 0));
        let placed = longest_path_with(&dag, bounds, |_| None, |_, _| Placement::lasting(1));
        assert_eq!(placed, Ok(timing));
    }

    #[rstest]
    fn an_empty_graph_has_no_critical_path() {
        let timing = fixed(&MemoryDag::new(), PathBounds::new(0, 10)).unwrap();
        assert_eq!(timing.critical_path(), None);
    }

    /// A node of the largest range, then one of length 0.
    #[rstest]
    #[case::whole_range(Weights::new(u64::MAX - 5, 5), true)]
    #[case::sum_does_not_fit(Weights::new(u64::MAX, 1), false)]
    fn ac1_totals_use_the_whole_range(#[case] first: Weights, #[case] fits: bool) {
        let shape = Shape {
            nodes: vec![(0, None); 2],
            edges: vec![(0, 1)],
        };
        let weights = |n: &Step| if n.id == 0 { first } else { Weights::default() };
        let bounds = PathBounds::new(i64::MIN, i64::MAX);
        let result = longest_path(&shape.dag(), bounds, |_| None, weights);
        let path = result.map(|timing| timing.critical_path().unwrap());
        if fits {
            let path = path.unwrap();
            assert_eq!((path.active, path.passive), (first.active, first.passive));
            assert_eq!(path.length(), u64::MAX);
        } else {
            assert_eq!(path, Err(PathError::Overflow { key: "0".into() }));
        }
    }

    /// Every node ends a path of length 0, so all of them tie. Test threads have a small stack.
    #[rstest]
    #[case::one_long_path(1, 100_000)]
    #[case::all_tied(0, 1)]
    fn a_deep_graph_does_not_exhaust_the_stack(#[case] duration: u64, #[case] on_path: usize) {
        let count = 100_000;
        let shape = Shape {
            nodes: vec![(duration, None); count],
            edges: (1..count).map(|id| (id - 1, id)).collect(),
        };
        let timing = fixed(&shape.dag(), PathBounds::new(0, 0)).unwrap();
        assert_eq!(timing.critical_path().unwrap().keys.len(), on_path);
    }
}
