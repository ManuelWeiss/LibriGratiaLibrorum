//! Embedding capability detection for [`crate::EmbeddingProvider`]
//! implementors: [`crate::embed_tests`] would cover truthiness; this module
//! is intentionally small and only size-caps model output dimensions.

/// Provider version marker baked into the embedding identity persisted in
/// `chunk_index_state`. Bumping the provider implementation (even with the
/// same model and dims) invalidates stored vectors, triggering a re-embed
/// on the next indexing pass.
pub const PROVIDER_VERSION: &str = "lgl-embed/0.1.0";

/// Document default used when no dimension is configured.
pub const DEFAULT_DIMS: usize = 512;

/// Smallest Matryoshka dimension nomic-embed-text-v1.5 is documented
/// to support (the model card demonstrates truncation to 512; 64 is the
/// published floor for Matryoshka-style use of this 768-dim model).
pub const MIN_DIMS: usize = 64;

/// Largest supported (the model's native output width).
pub const MAX_DIMS: usize = 768;

/// Clamp a configured embedding width to the model-supported window
/// (`MIN_DIMS..=MAX_DIMS`). Out-of-range configuration is rejected at the
/// provider-construction boundary rather than silently producing vectors
/// of an unexpected width.
pub fn clamp_dims(dims: usize) -> bool {
    (MIN_DIMS..=MAX_DIMS).contains(&dims)
}

/// Default configuration surface shared by server / CLI / scanner wiring.
pub fn embed_config_defaults() -> (bool, &'static str, usize) {
    // (embeddings enabled, model selector, dims)
    (false, "nomic-embed-text-v1.5", DEFAULT_DIMS)
}
