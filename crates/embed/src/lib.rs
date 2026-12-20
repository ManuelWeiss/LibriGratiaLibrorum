//! Local embedding providers for semantic full-text search (Phase B).
//!
//! There are NO API embedding providers, ever (project rule): inference is
//! always local. The real provider is nomic-embed-text-v1.5 via fastembed
//! (`--features fastembed`), weights downloaded on first use; the
//! [`MockProvider`] is deterministic and makes unit tests model-free.
//!
//! Usage convention (from the Nomic model card for nomic-embed-text-v1.5,
//! verified — see `crates/embed/src/provider.rs`): documents are embedded
//! with the `search_document: ` prefix, queries with `search_query: `, and
//! the native 768-dim output is Matryoshka-truncated to the configured
//! dimension (default 512) and then L2-normalized. fastembed provides
//! neither the prefixes nor the truncation; this crate applies both.

#[cfg(test)]
mod embed_tests;
mod error;
mod mock;
mod provider;
mod types;

pub use error::{EmbedError, EmbedInputType};
pub use mock::MockProvider;
pub use provider::{
    EMBED_BATCH_SIZE, EmbeddingProvider, FEATURE_ENABLED, FastEmbedProvider, mrl_truncate_normalize,
};
pub use types::{
    DEFAULT_DIMS, MAX_DIMS, MIN_DIMS, PROVIDER_VERSION, clamp_dims, embed_config_defaults,
};
