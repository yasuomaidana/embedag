# Changelog

All notable changes are documented here. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project follows [Semantic Versioning](https://semver.org/).

## [Unreleased]

## [0.2.1] - 2026-12-25

### Added
- `embedag-core`: module `longest_path`, a longest-path pass with slack (EMBEDAG-125, EMBEDAG-126).
  - `longest_path` takes a duration per node, an optional lower bound per node, and a start value and an upper bound (`PathBounds`). It returns a `LongestPath` with the earliest and latest start and finish and the slack of each node (`NodeTiming`, `TimingWindow`).
  - `longest_path_with` calls the caller once per node with the earliest start, and the answer is a `Placement`: `lasting` a duration, `starting_at` a later start, or `finished_at` a fixed finish. A node with a fixed finish has no slack and does not limit its predecessors.
  - A duration is a `u64` or `Weights { active, passive }`, whose sum is the duration. `LongestPath::critical_path` returns a `CriticalPath`: the chain of nodes that decides the latest finish, with its active and passive totals and the gap left by starts that were moved later.
  - Arithmetic is on checked integers. A cycle, an overflow, or a start before the earliest start is a `PathError`.
- `embedag-core`: `MemoryDag::replace_subgraph` replaces a set of nodes with another subgraph (`SubgraphSpec`) in one step (EMBEDAG-127). Two `BoundaryMap`s say where to attach each edge that enters or leaves the set. An edge keeps its payload, and can be copied to several nodes or dropped. The result is checked, cycles included, before the graph changes: on a `SurgeryError` the graph is as it was. On success, every `NodeIndex` and `EdgeIndex` from before the call is invalid.
- `embedag`: `embedag::dag` exports all of the above.

### Changed
- CI: a pull request that only changes documentation skips the heavy steps; `scripts/ci-scope.sh` decides (#18).
- Documentation: the Mermaid diagrams in `doc/05` and `doc/20` render (#21).

### Security
- `Cargo.lock`: `serde_json` 1.0.157 (RUSTSEC-2026-0649, RUSTSEC-2026-0650, RUSTSEC-2026-0659), `ecdsa` 0.17.1 (RUSTSEC-2026-0675) and `ammonia` 4.2.7 (RUSTSEC-2026-0716). The version requirements in the manifests are unchanged, so a project that depends on embedag updates its own lockfile (EMBEDAG-124).
- `.cargo/audit.toml` ignores RUSTSEC-2026-0620 in `curve25519-dalek` 4.1.3, because `oxitls` 0.2, a dependency of `oxirs-core`, allows no fixed version (#19).

## [0.2.0] - 2026-11-23

### Removed
- BREAKING: the `oxirag`, `oxillama` and `oxibonsai` dependencies are gone. COOLJAPAN relicensed oxirag 0.2.0+ and oxillama 0.1.5+ to BUSL-1.1 and yanks the Apache-2.0 releases on 2026-11-26. `embedag::OxiRagEngine` is now `embedag::VerifiedRagEngine`, `OxillamaProvider` and `OxibonsaiProvider` no longer exist, and the `oxillama` feature of `embedag-llm` is removed (EMBEDAG-119).

### Security
- `deny.toml` allows permissive licences, and BUSL-1.1 only from projects with a public repository; `scripts/check-busl-public-repos.py` checks the repository is public and fails for a private one. oxirag, oxillama, oxillama-runtime and oxibonsai are also banned by name (EMBEDAG-119).
- The optional `embedag-surrealdb` feature depends on `surrealdb` 4, licensed BUSL-1.1 by SurrealDB Ltd. (any use except offering it as a "Database Service" to third parties; Apache-2.0 from 2030-01-01). Its repository is public, so it passes the check above (EMBEDAG-119).

### Changed
- CI: job `release refs` (`scripts/check-release-refs.sh`, the same guard as the other Dendrite repositories) fails when a git dependency has no `tag = "vX.Y.Z"` and is not on `branch = "main"`, names a `rev`, a workflow checks out a `develop` ref, or a Markdown file links to `develop`. `main` is accepted to be ahead of the `v0.1.1` tag (CI files only) because dependents use the crates.io release (EMBEDAG-115).
- README: the dependency example uses the crates.io release instead of `branch = "develop"` (EMBEDAG-115).
- CI: every workflow runs on every pull request (no `branches` or `paths` filter), and on pushes to `main`; the audit-ignores workflow no longer skips pull requests that do not touch the lockfile (EMBEDAG-111). Job `pr-triggers` (`scripts/check-pr-triggers.sh`) fails when a workflow gains a branch or path filter on `pull_request`, lacks the trigger, or has a job-level `if:`.

### Added
- CI: job `db-access (diesel only)` runs `scripts/check-db-access.sh` on every pull request and push: SQL is reached only through Diesel; the exceptions that exist today are in `.github/db-access-allow.txt` and removed by EMBEDAG-112 (EMBEDAG-110).
- CI: `.github/workflows/complexity.yml` cross-checks function complexity with clippy `cognitive_complexity` and `lizard`; report only while EMBEDAG-86 is open (EMBEDAG-85).

### Changed
- `embedag-example-receipts`: `run_receipt_categories_postgres_migration` takes `&mut diesel_async::AsyncPgConnection` instead of a `tokio_postgres::Client`, and the crate no longer depends on `tokio-postgres` (EMBEDAG-110).

## [0.1.0]

First release. Milestones 1 to 8 of the development plan are complete; Milestone 9 is partly done.

### Added
- `embedag-core`: domain contracts, the `MemoryDag` arena with cycle guards and typestate mutation plans, deterministic scalar, temporal and H3 geospatial encoders with a hybrid distance metric, an `embedag_core::testing` fixture module.
- `embedag::dag`: toposort, levels, reverse dependencies and critical path, and `embedag::dag::merkle` BLAKE3 Merkle delta trees (Milestone 9, ticket 9.1.1).
- `embedag-matcher`: structural AST similarity and similarity graphs.
- `embedag-core`: Iterative Tarjan strongly connected components (`strongly_connected_components`) and acyclic condensation API (`condense`, `Condensation`) for plain index graphs, re-exported under `embedag::dag` (Ticket 9.5.1).
- `embedag-derive`: `AsGraphContext`, `GraphTarget` and `HierarchicalModel` derives.
- `embedag-llm`: schema and GBNF derivation, constrained extraction, candle (GPU first), Ollama-compatible HTTP and oxillama inference, waterfall resolution, delta synthesizer.
- `embedag-diesel`: PostgreSQL (pgvector), SQLite and Turso / libSQL persistence, recursive-CTE traversals, dynamic graph mutations.
- `embedag-rag`: hybrid Graph-RAG with reciprocal rank fusion, topological distance decay and community detection.
- `embedag-oxirs`, `embedag-surrealdb`, `embedag-neo4j`: graph and RDF stores behind `GraphRepository`.
- `embedag-example-receipts`: receipt and invoice categorization example.
- Specifications for the dependency resolution API (`doc/22`) and for text embeddings and classification primitives (`doc/23`).

### Changed
- Repeated code removed across the workspace (clone groups 87 to 0): shared macros (`impl_node_payload!`, `impl_async_engine_repository!`), one SQL builder per dialect, one provider-parametrized receipt suite, tests on `rstest` 0.28.0.
- Files over 500 lines split into modules with the same public API (diesel `cte` and `ops`, receipts `finance`).
- CI runs on `develop` with a quality job (`loom-gate loc`, `clones`, `rstest`); tests that need Docker are ignored by default and run in the persistence jobs.
- Compatible dependency bumps (libsqlite3-sys, syn 3, parking_lot, jsonschema, diesel, tokio-postgres, pgvector, proptest, tempfile).

### Not in this release
- Milestone 9 open tickets: multi-root dependency manifests, work-item prioritisation, Merkle journal verification, Leiden clustering with a god-node index.
- Milestone 10 (text embeddings, vector search, classification primitives) is specified only.
- Rust test coverage is not gated yet.

### Security
- `.cargo/audit.toml` documents 15 advisories pinned by upstream crates (libsql, candle-core, oxirs-core, surrealdb, oxitls, ...); `libsql` stays at 0.9 and `testcontainers` at 0.27 because `diesel-libsql` and `testcontainers-modules` require them. A decision on the remaining ones is open (issue #2).
