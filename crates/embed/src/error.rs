//! Error type for embedding providers.
//!
//! The provider trait returns `Result<_, EmbedError>` rather than the bare
//! `Vec<Vec<f32>>` of the design brief: callers (scanner hook, query
//! endpoint) must distinguish "no model cached / inference failed" from
//! "zero chunks" in order to degrade instead of erroring, and a bare
//! vector cannot express that. The error never carries book text.

/// Whether an embedding call targets stored documents or a live query; the
/// nomic prefix convention depends on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EmbedInputType {
    Document,
    Query,
}

impl EmbedInputType {
    /// fastembed/nomic input prefix; the model card documents this
    /// exact convention (`search_document:` / `search_query:`).
    pub fn nomic_prefix(self) -> &'static str {
        match self {
            EmbedInputType::Document => "search_document: ",
            EmbedInputType::Query => "search_query: ",
        }
    }
}

/// Errors from embedding providers. Text never appears in these messages:
/// only model/dimension metadata and underlying provider errors, which
/// themselves contain no book content (fastembed errors are model/request
/// shaped; we further pass only the error's Display through as a string).
#[derive(Debug, thiserror::Error)]
pub enum EmbedError {
    #[error("unknown embedding model: {0}")]
    UnknownModel(String),
    #[error("embedding dimension {0} outside supported range")]
    UnsupportedDims(usize),
    /// fastembed feature not enabled in this build (`--features fastembed`).
    #[error("fastembed feature not enabled; build with --features fastembed for the real model")]
    FeatureDisabled,
    #[error("embedding model not initialized: {0}")]
    Init(String),
    #[error("embedding inference failed: {0}")]
    Inference(String),
    #[error("invalid embedding output length")]
    BadOutputLength,
}
