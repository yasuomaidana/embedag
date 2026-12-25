# Changelog

All notable changes to this crate are documented here. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project follows [Semantic Versioning](https://semver.org/).

## [Unreleased]

## [0.2.1] - 2026-12-25

### Added
- `embedag::dag` exports the additions of `embedag-core` 0.2.1:
  - the longest-path pass: `longest_path`, `longest_path_with`, `PathBounds`, `Placement`, `Weights`, `LongestPath`, `NodeTiming`, `TimingWindow`, `CriticalPath` and `PathError` (EMBEDAG-125, EMBEDAG-126);
  - subgraph replacement with `MemoryDag::replace_subgraph`: `SubgraphSpec`, `BoundaryMap` and `SurgeryError` (EMBEDAG-127).

## [0.2.0] - 2026-11-23

### Changed
- No functional changes; the version follows the workspace release 0.2.0.

## [0.1.0]

### Added

- Top-level workspace facade re-exporting `embedag-core`, `embedag-derive`, `embedag-matcher`, `embedag-llm`, `embedag-diesel`, `embedag-rag`, `embedag-oxirs`, `embedag-surrealdb`, and `embedag-neo4j` behind granular Cargo feature flags and a default `full` feature (Ticket 1.1.1, Ticket 8.1.1).
- Unified `embedag::prelude` module exposing core traits, typestate mutation builders, derive macros, structural AST matchers, LLM waterfall extractors, CTE hierarchy builders, hybrid Graph-RAG engines, and storage adapters.
- End-to-end integration test suite (`tests/e2e_pipeline.rs`) verifying mixed-modality feature encoding, constrained LLM extraction, waterfall resolution, typestate cycle validation, and hybrid Graph-RAG retrieval.
