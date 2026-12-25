# Longest-Path & Graph Surgery Primitives

## 1. Purpose

This document specifies graph primitives for callers that need timing analysis over a directed acyclic graph and that modify the graph while it is in use: a longest-path pass with slack, two weights per node, subgraph replacement, range fingerprints for set reconciliation, and an optional capacity-token check. All are pure graph or set algorithms with no domain vocabulary. `PATH-1` (EMBEDAG-125) and `PATH-2` (EMBEDAG-126) are implemented in `embedag_core::longest_path`, and `SURG-1` (EMBEDAG-127) in `embedag_core::dag`; the rest is a requirement with its acceptance criteria.

## 2. Assessment of the Current Implementation

1. `embedag-core` offers `MemoryDag`, cycle detection (`graph/scc.rs`), and dependency resolution (`graph/resolve.rs`). There was no forward/backward longest-path pass and no slack before `PATH-1`.
2. Before `PATH-2`, node weights were single values, and a consumer that distinguished two components of a node's weight had to keep a parallel structure.
3. Before `SURG-1`, there was no operation that replaced a connected set of nodes with another subgraph while preserving the edges entering and leaving the set.
4. `change/merkle.rs` builds a tree from paths and diffs two trees. It rebuilds on every change and cannot fingerprint a range of an ordered set, which range-based reconciliation between two replicas needs. (Incremental updates are already requested in document 23.)
5. No primitive models bounded tokens on ordered pairs of node classes.

### Relation to module 22

Module 22 already specifies a `critical_path` query and a Merkle diff. `PATH-1` and `PATH-2` extend that query with a backward pass, slack, and a second weight; `SYNC-1` extends the diff with fingerprints that are maintained incrementally and compared by range. Nothing in module 22 changes.

## 3. Requirements

| ID | Priority | Crate | Requirement |
|---|---|---|---|
| `PATH-1` | high | `embedag-core` | Longest-path forward and backward pass with integer weights, per-node lower bounds, and an upper bound; returns earliest/latest start and finish and slack per node |
| `PATH-2` | high | `embedag-core` | Two weights per node (active, passive) and both totals along the longest path |
| `SURG-1` | high | `embedag-core` | `replace_subgraph`: swap a node set for a subgraph, preserving boundary edges, validated acyclic, atomic |
| `SYNC-1` | medium | `embedag-core` | Range fingerprints over an ordered set of `(key, digest)` and a two-party reconciliation routine |
| `TOKEN-1` | low | `embedag-core` | Bounded tokens on ordered class pairs with a static circular-wait check |

## 4. Specifications

### PATH-1: Longest-path pass with slack

**Request:** Given a DAG, a non-negative integer duration per node, an optional lower bound per node, a start value, and an upper bound, compute in O(V + E):
- forward: `es(u) = max(start, lower(u), max ef(pred))`, `ef(u) = es(u) + d(u)`;
- backward: `lf(u) = min(upper, min ls(succ))`, `ls(u) = lf(u) - d(u)`;
- `slack(u) = ls(u) - es(u)` as a signed integer.

Iteration order within a topological level must be deterministic (by node key). A cycle returns an error naming one cycle.

**Acceptance criteria:**
- Results match a reference table for a five-node converging graph (documented in the test).
- For random DAGs: `ef` is monotone in any duration; minimum slack is non-negative iff the latest `ef` is at or below the upper bound.
- Two runs on equal inputs produce identical outputs, independent of insertion order.
- No floating point.

**Implementation:** `longest_path(&dag, PathBounds::new(start, upper), lower, duration)` in `embedag_core::longest_path`, also exported from `embedag::dag`.

- Durations are `u64`, or two `u64` parts (see `PATH-2`). Times and slack are `i64`, because a latest start can lie before the start value. All arithmetic is checked: a value that does not fit is `PathError::Overflow`, which names the node.
- The result, `LongestPath`, lists the nodes in the order of `toposort` and finds one by key. `latest_finish()` and `min_slack()` summarise it.
- `PathError::Cycle` lists the keys of one cycle in edge order, starting at its smallest key. The choice does not depend on insertion order.
- Neither pass recurses, and neither does the search for the cycle, so the depth of the graph is not limited by the stack.
- Determinism relies on distinct keys having distinct `Display` forms, as in `toposort`.

#### Durations that depend on the earliest start

`longest_path_with(&dag, bounds, lower, place)` asks the caller to place each node. `place(node, es)` receives the node and `es = max(start, lower(u), max ef(pred))`, and answers with a `Placement`:

| Placement | Start | Finish | Backward pass |
|---|---|---|---|
| `lasting(d)` | `es` | `es + d` | as above, with `d` |
| `starting_at(s, d)` | `s`, not before `es` | `s + d` | as above, with `d`; `slack = ls - s` |
| `finished_at(f)` | none | `f` | skipped: no latest times, no slack, no limit on its predecessors |

- `place` is called exactly once per node, in the forward pass and in topological order. The backward pass reuses `d` and never asks again. Slack is therefore measured with the duration that was right at the earliest start; it does not say what the duration would be at the latest start.
- `starting_at` moves a node later, for example past a blocked window. The time it skips counts as slack of its predecessors. To make it count as occupied time instead, include it in the duration. A start before `es` is `PathError::StartBeforeEarliest`.
- `finished_at` ignores the predecessors, the lower bound and the start value. Its finish may lie before `es` or beyond the upper bound; it feeds the successors and counts in `latest_finish()`, but not in `min_slack()`.
- With constant durations, `lasting(d)` gives the result of `longest_path`. The monotonicity criterion applies to fixed durations only: a duration that shrinks as the start grows can make a finish earlier.
- For any placement, the minimum slack is non-negative if and only if every node without a fixed finish finishes at or before the upper bound.

**Additional acceptance criteria:**
- The caller can compute a duration from the node and its earliest start; it is evaluated once per node, and the backward pass reuses it.
- The caller can move a start later than the earliest start, and can give a node a fixed finish that only feeds its successors and has no slack.
- A constant duration gives the same result as the fixed form.

### PATH-2: Active and passive weights

**Request:** Each node may expose `(active, passive)`; duration is their sum. The pass additionally returns one longest path and the sums of active and passive weights along it.

**Acceptance criteria:** active + passive along the returned path equals the path length; with all passive weights zero, results equal PATH-1.

**Implementation:** wherever the pass takes a duration (`longest_path`, `Placement::lasting`, `Placement::starting_at`) it accepts a `u64` or `Weights { active, passive }`. A `u64` is all active. The duration is the checked sum of the two parts; `TimingWindow` returns both the sum and the parts. The split changes no start, finish or slack.

`LongestPath::critical_path()` returns a `CriticalPath`: `keys` in path order, `start`, `finish`, the totals `active` and `passive`, and `gap`. It is `None` for an empty graph. It is computed when asked for, in O(V log V).

#### Which path is returned

- The path ends at the node with the latest finish (`latest_finish()`).
- The node before `u` is the predecessor that decided `es(u)`: the one with the largest `ef`, provided that it is at least `max(start, lower(u))`.
- The path starts at the first node that no predecessor decided: a node released by the start value or by a lower bound, or a node with a fixed finish.

With no lower bounds, no fixed finishes and no start moved later, this is a path with the largest total duration, and the same one that `resolve::critical_path` returns. Otherwise a path with a larger total duration may exist, but it does not decide the latest finish.

Ties are broken as in `resolve::critical_path`, by the `Display` form of the keys: between predecessors, the smallest key; between end nodes, the smallest list of keys, where a path comes before those that continue it. A predecessor that finishes exactly at the start value or lower bound of its successor counts as deciding it.

#### Path length and gaps

The path length is the time that the nodes of the path take: `length() = finish - start - gap`. Two equations always hold:

- `active + passive = length()`;
- `active + passive + gap = finish - start`.

| Case | Effect on the path |
|---|---|
| Only `lasting(d)`, or `longest_path` | `gap = 0`, so `active + passive = finish - start` |
| A lower bound later than every predecessor's finish | The path starts at that node. The wait before it is not on the path and not in `gap` |
| `starting_at(s, d)` with `s` later than `es` | The path continues through the predecessor that decided `es`, and `s - es` is added to `gap`. For the first node of the path there is no predecessor: `start` is `s`, and nothing is added |
| `finished_at(f)` decides a successor | The path starts at the fixed node, with `start = f`. The node adds no weight, because its own start is unknown |
| `finished_at(f)` is the latest finish | The path is that node alone, with `start = finish = f` and length 0 |

To count skipped time as passive rather than as a gap, include it in the passive weight instead of moving the start.

The totals cannot overflow: the nodes of a path do not overlap in time, so no sum exceeds `finish - start`, which fits in a `u64`. A node whose two parts do not add up within a `u64` is `PathError::Overflow`.

### SURG-1: Subgraph replacement

**Request:** `replace_subgraph(removed: &[NodeKey], replacement: SubgraphSpec, entry_map, exit_map)`. Edges from outside into the removed set are re-attached to the replacement nodes named in `entry_map`; edges from the removed set to outside are re-attached from the nodes named in `exit_map`. The operation validates before mutating: every boundary edge is mapped, the result is acyclic, no outside node is left depending on a removed node. On any failure the graph is unchanged.

**Acceptance criteria:**
- After success: no edge references a removed node; every former external successor of the removed set has at least one predecessor in the replacement or outside.
- After failure: the graph equals its prior state (checked by digest).
- Property test: random DAG, random connected removed set, random replacement DAG → result is acyclic or the call fails cleanly.

**Implementation:** `MemoryDag::replace_subgraph(&removed, SubgraphSpec::new(nodes, edges), &entry_map, &exit_map)` in `embedag_core::dag`, also exported from `embedag::dag`. It returns `Result<(), SurgeryError>`.

#### Boundary edges

Both maps are a `BoundaryMap`. An entry names a removed node (`with_node`) or one boundary edge by its two ends (`with_edge`), and lists the replacement nodes to attach to. The entry for the edge wins.

| Entry | Effect on a boundary edge |
|---|---|
| One node | The edge is attached to that node |
| Several nodes | The edge is copied to each of them |
| An empty list | The edge is dropped |
| None | `UnmappedEdges` |

- A copy keeps the whole payload: relationship, confidence, provenance and creation time.
- Parallel edges stay parallel. Edges that end up between the same two nodes are not merged.
- Dropping an exit edge is allowed only if its successor keeps a predecessor, in the replacement or outside. Otherwise the call fails with `OrphanedSuccessors`. A predecessor may lose all its successors.
- An entry that cannot apply is an error, not ignored: a node that is not removed (`NotRemoved`), an edge that does not cross the boundary in the direction of the map (`NotOnBoundary`), or a target outside the replacement (`NotInReplacement`). An entry for a removed node without boundary edges is accepted.

#### Special cases

| Case | Result |
|---|---|
| `removed` is empty | The replacement is added, joined to nothing |
| `removed` repeats a key | The repeat is ignored |
| `removed` has an unknown key | `UnknownNodes` |
| `removed` is not connected | Accepted: no check needs a connected set |
| `removed` is the whole graph | The replacement becomes the graph |
| The replacement is empty | The nodes are removed. Predecessors are not joined to successors: add those edges before the call |
| A replacement node has the key of a node that stays | `KeyCollision` |
| A replacement node has the key of a removed node | Accepted. It is a new node and inherits no payload and no edge, except through the maps |
| The replacement repeats a key | `DuplicateNodes` |
| An edge of the replacement leads outside it | `NotInReplacement`; only the maps join the two sides |
| The graph had a cycle before (`add_edge` does not check) | `Cycle`, unless the replacement breaks it |

Each error lists every offending key or edge, sorted; `Cycle` lists one cycle, starting at its smallest key. If several errors apply, the first in the order of the variants of `SurgeryError` is returned.

#### Atomicity, order and cost

- The result is built beside the graph, checked, and swapped in as the last step. The graph is never changed before the outcome is known, not even if a `Clone` or `Display` of the caller panics.
- `revision()` grows by one on success and does not change on failure.
- Nodes and edges that stay keep their relative order in the arena, and the new ones follow, so the result does not depend on the order of `removed`. The removal renumbers nodes: a `NodeIndex` or `EdgeIndex` from before the call is no longer valid.
- Time is O(V log V + E). The acyclicity check is the sweep of `toposort`, which visits the whole graph and does not recurse, so the depth of the graph is not limited by the stack.
- The copy adds O(V + E) time and memory, including a clone of each payload that stays. Changing the graph in place would save those clones but not the sweep, and would need a second implementation of the change to check it beforehand. If payloads are large, hold them behind an `Arc`.
- All checks except the last two (`OrphanedSuccessors`, `Cycle`) run before the copy.

### SYNC-1: Range fingerprints and reconciliation

**Request:** An ordered container of `(key, digest)` supporting insert in O(log n) and `fingerprint(range)` in O(log n), where the fingerprint is a collision-resistant combination of the digests in the range; and a protocol routine that, given two parties' containers and a message channel abstraction, determines the keys each side lacks by recursive range comparison.

**Acceptance criteria:**
- Two containers with equal contents have equal fingerprints for every range, regardless of insertion order.
- For sets differing by `d` items out of `n`, messages exchanged are O(d · log n).
- The routine is transport-agnostic and has no notion of what an item is.

### TOKEN-1: Bounded tokens on class pairs (optional)

**Request:** Given a mapping from nodes to classes and a token count per ordered class pair, provide acquire/release bookkeeping keyed by a caller-supplied holder (so that several nodes of one holder share one token) and a static check that the class-pair graph admits no circular wait; if it does, report the cycle.

**Acceptance criteria:** tokens in use plus free equals the total at all times; an acyclic class-pair graph passes the check; a two-class back-and-forth configuration is reported.
