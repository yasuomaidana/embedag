//! # `embedag`
//!
//! Deterministic hybrid Graph-RAG, in-memory directed acyclic graph (DAG) arenas,
//! mixed-modality encoding, relational persistence, and constrained generative retrieval.
//!
//! ## Overview
//!
//! `embedag` provides an end-to-end framework for deterministic graph operations and RAG:
//! - **Core Domain & DAG Arena**: In-memory DAG representation with cycle detection and mixed-modality distance metrics.
//! - **Procedural Macros**: `#[derive(AsGraphContext)]` and `#[derive(GraphTarget)]` for domain structs.
//! - **Constrained LLM Extraction**: Pushdown automata token masking, GBNF grammars, and waterfall resolution.
//! - **Relational Persistence**: PostgreSQL with `pgvector` and SQLite with recursive CTE traversals.
//! - **Two-Stage Hybrid Graph-RAG**: Reciprocal Rank Fusion (RRF), bounded topological subgraph expansion, and grounded citation synthesis.
//! - **Native Graph & Multi-Model Backends**: Native OxiRS TDB2 engine (`embedag-oxirs`), SurrealDB multi-model storage (`embedag-surrealdb`), and Neo4j OpenCypher Bolt adapter (`embedag-neo4j`).
//!
//! ## Quick Start
//!
//! ```rust
//! use embedag::prelude::*;
//!
//! #[derive(Debug, Clone, PartialEq, Eq)]
//! struct Category {
//!     id: String,
//!     name: String,
//! }
//!
//! impl NodePayload for Category {
//!     type Key = String;
//!     fn key(&self) -> &Self::Key { &self.id }
//!     fn name(&self) -> &str { &self.name }
//!     fn entity_level(&self) -> &str { "Category" }
//! }
//!
//! let mut dag = MemoryDag::new();
//! dag.upsert_node(Category { id: "CAT-1".into(), name: "Dairy".into() });
//! assert_eq!(dag.node_count(), 1);
//! ```

#[cfg(feature = "core")]
pub use embedag_core as core;

/// Dependency-graph API: DAG arena, deterministic resolution, strongly connected components, and Merkle deltas.
#[cfg(feature = "core")]
pub mod dag {
    pub use embedag_core::dag::*;
    pub use embedag_core::error::DagError;
    pub use embedag_core::longest_path::{
        CriticalPath, LongestPath, NodeTiming, PathBounds, PathError, Placement, TimingWindow,
        Weights, longest_path, longest_path_with,
    };
    pub use embedag_core::resolve::{critical_path, levels, reverse_deps, toposort};
    pub use embedag_core::scc::{Condensation, condense, strongly_connected_components};
    /// Content-addressed Merkle trees for change detection.
    pub mod merkle {
        pub use embedag_core::merkle::*;
    }
}

/// Structural AST similarity matching and similarity graphs.
#[cfg(feature = "matcher")]
pub use embedag_matcher as matcher;

#[cfg(feature = "derive")]
pub use embedag_derive as derive;

#[cfg(feature = "llm")]
pub use embedag_llm as llm;

#[cfg(feature = "diesel")]
pub use embedag_diesel as persistence;

#[cfg(feature = "rag")]
pub use embedag_rag as rag;

#[cfg(feature = "oxirs-tdb")]
pub use embedag_oxirs as oxirs;

#[cfg(feature = "surrealdb")]
pub use embedag_surrealdb as surrealdb_backend;

#[cfg(feature = "neo4j")]
pub use embedag_neo4j as neo4j_backend;

// Top-level re-exports from core
#[cfg(feature = "core")]
pub use embedag_core::{
    dag::MemoryDag,
    error::DagError,
    model::{EdgePayload, GraphTarget, MultimodalBlob, ProvenanceKind},
    mutation::{Committed, CycleValidated, MutationDirective, MutationPlan, Unverified},
    scc::Condensation,
    traits::{
        AsGraphContext, NodePayload, ReadOnlyGraphRepository, TransactionalGraphRepository,
        VectorSearchRepository,
    },
};

// Derive macros
#[cfg(feature = "derive")]
pub use embedag_derive::{AsGraphContext, GraphTarget};

// LLM re-exports
#[cfg(feature = "llm")]
pub use embedag_llm::{
    EntityExtractor, EntityExtractorConfig, EntityProperties, ExtractionDirective,
    ExtractionEnvelope, LlmError, LlmProvider, ModelMetadata, define_entity_extractor,
    entity_properties, extract_entity_text, extract_entity_text_from_value,
    extract_incoming_entity_text, extract_incoming_entity_text_with_config,
    extract_incoming_entity_text_with_keys,
};

// RAG re-exports
#[cfg(feature = "rag")]
pub use embedag_rag::{
    evidence::GroundedEvidencePackager,
    expansion::{ExpandedNode, ExpandedSubgraph, SeedRelationship, SubgraphExpander},
    index::{DenseVectorIndex, SparseLexicalIndex},
    rrf::{RrfCandidate, RrfRanker},
    verified_engine::{RagError, VerifiedRagEngine},
};

// OxiRS TDB2 storage re-exports
#[cfg(feature = "oxirs-tdb")]
pub use embedag_oxirs::{
    OxiRsStorageError, OxiRsTdbConfig, OxiRsTdbEngine, OxirsQueryResults, QueryResults,
    StorageMode, SyncPolicy,
};

// SurrealDB multi-model storage re-exports
#[cfg(feature = "surrealdb")]
pub use embedag_surrealdb::{
    StorageMode as SurrealDbStorageMode, SurrealDbConfig, SurrealDbEngine, SurrealDbStorageError,
    SurrealEdgeRecord, SurrealNodeRecord,
};

// Neo4j OpenCypher Bolt storage re-exports
#[cfg(feature = "neo4j")]
pub use embedag_neo4j::{
    Neo4jConfig, Neo4jEdgeRecord, Neo4jEngine, Neo4jNodeRecord, Neo4jStorageError,
    StorageMode as Neo4jStorageMode,
};

/// Ergonomic prelude for common imports across embedag applications.
pub mod prelude {
    #[cfg(feature = "core")]
    pub use embedag_core::{
        dag::MemoryDag,
        error::DagError,
        model::{EdgePayload, GraphTarget, MultimodalBlob, ProvenanceKind},
        mutation::{MutationDirective, MutationPlan},
        traits::{AsGraphContext, NodePayload},
    };

    #[cfg(feature = "derive")]
    pub use embedag_derive::{AsGraphContext, GraphTarget};

    #[cfg(feature = "llm")]
    pub use embedag_llm::{
        EntityExtractor, EntityExtractorConfig, EntityProperties, ExtractionDirective,
        ExtractionEnvelope, LlmError, LlmProvider, define_entity_extractor, entity_properties,
        extract_entity_text,
    };

    #[cfg(feature = "rag")]
    pub use embedag_rag::{
        evidence::GroundedEvidencePackager,
        expansion::{ExpandedSubgraph, SubgraphExpander},
        index::{DenseVectorIndex, SparseLexicalIndex},
        rrf::{RrfCandidate, RrfRanker},
        verified_engine::{RagError, VerifiedRagEngine},
    };

    #[cfg(feature = "oxirs-tdb")]
    pub use embedag_oxirs::{OxiRsTdbConfig, OxiRsTdbEngine, StorageMode, SyncPolicy};

    #[cfg(feature = "surrealdb")]
    pub use embedag_surrealdb::{SurrealDbConfig, SurrealDbEngine};

    #[cfg(feature = "neo4j")]
    pub use embedag_neo4j::{Neo4jConfig, Neo4jEngine};
}

/// Compiles the Rust examples of the crate README as doctests, so they cannot drift from the code.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
