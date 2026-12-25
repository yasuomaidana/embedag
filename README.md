# embedag

Deterministic building blocks for graph-aware retrieval in Rust: an in-memory DAG with cycle guards, feature encoders for mixed modalities, constrained LLM extraction, relational and graph-database persistence, and a two-stage hybrid Graph-RAG engine. Everything that decides something is deterministic and testable; the LLM only fills in what a schema allows.

Version 0.1.0. Milestones 1 to 8 are complete. Milestone 9 (dependency resolution and code-graph APIs) is partly done and Milestone 10 (text embeddings, vector search, classification) is specified only: see [DEV_STATUS.md](DEV_STATUS.md) and [CHANGELOG.md](CHANGELOG.md) for exactly what is and is not there.

## Crates

| Crate | Role |
|---|---|
| `embedag-core` | domain contracts, the `MemoryDag` arena, cycle guards, typestate mutation plans, deterministic scalar, temporal and H3 encoders, DAG algorithms (toposort, levels, reverse dependencies, critical path, longest path with slack, subgraph replacement), BLAKE3 Merkle delta trees |
| `embedag-derive` | derive macros `AsGraphContext`, `GraphTarget`, `HierarchicalModel` |
| `embedag-llm` | JSON-schema and GBNF derivation, constrained extraction, candle / HTTP inference, multi-tier waterfall resolution, delta synthesis |
| `embedag-diesel` | relational persistence: PostgreSQL with pgvector, SQLite and Turso / libSQL, recursive-CTE traversals, graph mutations |
| `embedag-rag` | two-stage hybrid Graph-RAG: reciprocal rank fusion, topological distance decay, community detection |
| `embedag-matcher` | language-agnostic structural AST similarity and similarity graphs |
| `embedag-oxirs`, `embedag-surrealdb`, `embedag-neo4j` | graph and RDF stores behind the same `GraphRepository` contract |
| `embedag` | the facade that re-exports the crates behind features |
| `embedag-example-receipts` | a worked example: receipt categorization with custom migrations and LLM-generated graphs |

## Use

```toml
# a slim dependency: only the DAG algorithms and the AST matcher
embedag = { version = "0.2.0", default-features = false, features = ["core", "matcher"] }
```

Features of the `embedag` facade: `core`, `matcher`, `derive`, `llm`, `diesel`, `turso`, `turso-async`, `rag`, `oxirs-tdb`, `surrealdb`, `neo4j`; `full` (the default) turns all of them on.

```rust
use embedag::dag; // toposort, levels, reverse_deps, critical_path; embedag::dag::merkle for delta trees
```

## Build and check

```bash
cargo build --workspace
cargo test --workspace            # tests that start a Postgres container are ignored by default
cargo test --workspace -- --include-ignored   # with Docker available
cargo fmt --check && cargo clippy --workspace --all-targets -- -D warnings
```

Quality gates (`loom-gate loc`, `clones`, `rstest`) run in CI; tests use the `rstest` crate. Known upstream advisories are listed in `.cargo/audit.toml`.

## Database access

SQL is reached only through Diesel: `diesel`, `diesel-async`, `diesel-libsql` and `diesel-cte-ext` are the
database layer, and raw drivers (`tokio-postgres`, `libsql`) appear only as their backends. CI runs
`scripts/check-db-access.sh` on every pull request (job `db-access (diesel only)`). It fails when a manifest
declares `sqlx`, `rusqlite`, `sea-orm`, `mysql`, `mysql_async` or a bare `postgres`, `tokio-postgres` or `libsql`
crate without `diesel`, when a source uses `rusqlite::`, `sqlx::`, `sea_orm::`, `tokio_postgres::` or `libsql::`,
or when `sql_query` is used outside a module named `raw`. Existing exceptions are listed with a reason and a ticket in
`.github/db-access-allow.txt`; the list only shrinks (EMBEDAG-112). `sh scripts/test-check-db-access.sh` tests the guard.
Graph and document stores (`embedag-neo4j`, `embedag-surrealdb`) are not SQL and are outside this rule.

## Specifications

`doc/00_MASTER_SPECIFICATIONS.md` indexes the specifications in `doc/`; `doc/22_Dependency_Resolution_and_Merkle_Delta_API.md` defines the slim DAG facade other projects consume.

## Release references

A final version refers to its sibling projects by release tag, or by their `main` branch, never by `develop`, a
`rev` or a bare git dependency. `scripts/check-release-refs.sh` (job `release refs`, on every pull request and on
pushes to main) fails when a `Cargo.toml` git dependency has no `tag = "vX.Y.Z"` and is not on `branch = "main"`,
when it names a `rev` or another branch, when a workflow checks out a `develop` ref, or when a Markdown file links
to a `develop` branch. `scripts/tests/check-release-refs.test.sh` tests the guard with passing and failing fixtures.
