//! Deterministic mock embedding provider (tests, offline default build).
//!
//! Bag-of-words hashing: every whitespace-separated, lowercased token
//! contributes its FNV-1a hash to one dimension bucket; the vector is then
//! L2-normalized. Texts sharing words have high cosine, disjoint texts sit
//! near orthogonal — enough for ranking/RRF/authz unit tests without a
//! model, but NOT semantic (bag-of-words cannot paraphrase). The real
//! model lives in [`crate::FastEmbedProvider`] (feature `fastembed`).
//!
//! The query/document prefix convention of the real model is deliberately
//! NOT applied here: the mock treats the input as given (tests that pin
//! prefix behavior test [`crate::EmbedInputType::nomic_prefix`], not the mock).

use crate::error::{EmbedError, EmbedInputType};
use crate::provider::EmbeddingProvider;

/// Deterministic bag-of-words hashing embedder for tests.
#[derive(Debug, Clone)]
pub struct MockProvider {
    dims: usize,
}

impl MockProvider {
    /// `dims` is any positive width (the mock has no Matryoshka floor).
    pub fn new(dims: usize) -> Self {
        Self { dims: dims.max(1) }
    }
}

fn fnv1a(token: &[u8]) -> u64 {
    // FNV-1a 64-bit (stable hash — not SipHash, not std::hash).
    const OFFSET: u64 = 0xcbf29ce484222325;
    const PRIME: u64 = 0x100000001b3;
    let mut h = OFFSET;
    for &b in token {
        h ^= u64::from(b);
        h = h.wrapping_mul(PRIME);
    }
    h
}

#[async_trait::async_trait]
impl EmbeddingProvider for MockProvider {
    fn model_name(&self) -> &str {
        "mock/hashing"
    }

    fn dimensions(&self) -> usize {
        self.dims
    }

    async fn embed_batch(
        &self,
        texts: &[String],
        _input_type: EmbedInputType,
    ) -> Result<Vec<Vec<f32>>, EmbedError> {
        let mut out = Vec::with_capacity(texts.len());
        for text in texts {
            let mut v = vec![0f32; self.dims];
            for token in text.split_whitespace() {
                let bucket = (fnv1a(token.to_lowercase().as_bytes()) % self.dims as u64) as usize;
                v[bucket] += 1.0;
            }
            let norm = v.iter().map(|x| x * x).sum::<f32>().sqrt();
            let entry = if norm > f32::EPSILON {
                for x in &mut v {
                    *x /= norm;
                }
                v
            } else {
                vec![0f32; self.dims]
            };
            out.push(entry);
        }
        Ok(out)
    }
}
