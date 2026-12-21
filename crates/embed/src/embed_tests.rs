//! Embedding crate tests: mock determinism, MRL helpers, provider
//! validation. Never touches a real model (fastembed logits are
//! nondeterministic-ish and slow; the real model is exercised only in the
//! scripted live check).

use crate::error::{EmbedError, EmbedInputType};
use crate::{MockProvider, provider::EmbeddingProvider};

fn cosine(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

#[tokio::test]
async fn mock_is_deterministic_and_normalized() {
    let m = MockProvider::new(32);
    let a = m
        .embed_batch(
            &["the quick brown fox".to_string()],
            EmbedInputType::Document,
        )
        .await
        .unwrap();
    let b = m
        .embed_batch(
            &["the quick brown fox".to_string()],
            EmbedInputType::Document,
        )
        .await
        .unwrap();
    assert_eq!(a, b);
    assert_eq!(a.len(), 1);
    assert_eq!(a[0].len(), 32);
    let norm: f32 = a[0].iter().map(|x| x * x).sum::<f32>().sqrt();
    assert!((norm - 1.0).abs() < 1e-5, "norm {norm}");
    assert_eq!(m.dimensions(), 32);
    assert_eq!(m.model_name(), "mock/hashing");
}

#[tokio::test]
async fn mock_shared_words_are_closer_than_disjoint() {
    let m = MockProvider::new(256);
    let vs = m
        .embed_batch(
            &[
                "quick brown fox jumps".to_string(),
                "fox jumps over".to_string(),
                "quantum entanglement physics".to_string(),
            ],
            EmbedInputType::Document,
        )
        .await
        .unwrap();
    let near = cosine(&vs[0], &vs[1]);
    let far = cosine(&vs[0], &vs[2]);
    assert!(near > far, "near {near} must exceed far {far}");
    assert!(cosine(&vs[0], &vs[0]) > 0.999, "self-similarity ~1");
}

#[test]
fn mrl_truncates_and_normalizes() {
    let v: Vec<f32> = (0..768).map(|i| (i as f32 + 1.0) / 100.0).collect();
    let out = crate::provider::mrl_truncate_normalize(&v, 512);
    assert_eq!(out.len(), 512);
    let norm: f32 = out.iter().map(|x| x * x).sum::<f32>().sqrt();
    assert!((norm - 1.0).abs() < 1e-5, "norm {norm}");
    // Zero vector stays zero (no NaN).
    let z = crate::provider::mrl_truncate_normalize(&[0.0f32; 64], 32);
    assert!(z.iter().all(|x| x.is_finite()));
}

#[test]
fn nomic_prefixes_match_model_card() {
    assert_eq!(EmbedInputType::Document.nomic_prefix(), "search_document: ");
    assert_eq!(EmbedInputType::Query.nomic_prefix(), "search_query: ");
}

#[tokio::test]
async fn fastembed_provider_validation_without_model() {
    use crate::FastEmbedProvider;
    // Width outside the model-supported window is rejected.
    assert!(matches!(
        FastEmbedProvider::new("nomic-embed-text-v1.5", 1000, None),
        Err(EmbedError::UnsupportedDims(1000))
    ));
    // Unknown model selector is rejected (never silently swapped).
    assert!(matches!(
        FastEmbedProvider::new("some-other-model", 512, None),
        Err(EmbedError::UnknownModel(_))
    ));
    let p = FastEmbedProvider::new("nomic-embed-text-v1.5", 512, None).unwrap();
    assert_eq!(p.dimensions(), 512);
    assert_eq!(p.model_name(), "nomic-embed-text-v1.5");
    // Construction never initializes (never touches network).
    assert!(!p.is_ready());
    // Empty batch never initializes either.
    let out = p.embed_batch(&[], EmbedInputType::Document).await.unwrap();
    assert!(out.is_empty());
}

#[cfg(not(feature = "fastembed"))]
#[tokio::test]
async fn fastembed_provider_without_feature_errors() {
    use crate::FastEmbedProvider;
    let p = FastEmbedProvider::new("nomic-embed-text-v1.5", 512, None).unwrap();
    let err = p
        .embed_batch(&["hello world".to_string()], EmbedInputType::Query)
        .await
        .unwrap_err();
    assert!(matches!(err, EmbedError::FeatureDisabled));
}

/// With the `fastembed` feature the provider must report unavailable
/// (`EmbedError::Init`), never panic, when the ONNX Runtime `.so`
/// cannot be loaded. Deterministic in CI: test binaries run from
/// `target/{debug,release}/deps/`, where no `lib/libonnxruntime.so`
/// sits next to them. For a deterministic local run of this one test,
/// point `ORT_DYLIB_PATH` at a nonexistent path (the discovery honors
/// it, so the expectation holds even if a `.so` happens to sit next to
/// your test binary).
#[cfg(feature = "fastembed")]
#[tokio::test]
async fn fastembed_provider_without_so_reports_init_error() {
    use crate::FastEmbedProvider;
    let p = FastEmbedProvider::new("nomic-embed-text-v1.5-quantized", 512, None).unwrap();
    let err = p
        .embed_batch(&["hello world".to_string()], EmbedInputType::Query)
        .await
        .unwrap_err();
    assert!(matches!(err, EmbedError::Init(_)), "got {err:?}");
}

#[tokio::test]
async fn mock_documents_batching_matches_single_calls() {
    let m = MockProvider::new(64);
    let texts: Vec<String> = (0..130)
        .map(|i| format!("sample text number {i} with shared words"))
        .collect();
    let batched = m.embed_documents(&texts).await.unwrap();
    assert_eq!(batched.len(), 130);
    // First + last entries equal single calls (batching is lossless).
    let first = m
        .embed_batch(&[texts[0].clone()], EmbedInputType::Document)
        .await
        .unwrap();
    let last = m
        .embed_batch(&[texts[129].clone()], EmbedInputType::Document)
        .await
        .unwrap();
    assert_eq!(batched[0], first[0]);
    assert_eq!(batched[129], last[0]);
}

#[test]
fn identity_format_contains_model_dims_version() {
    let m = MockProvider::new(128);
    let id = m.embedding_identity();
    assert_eq!(id, "mock/hashing:128:lgl-embed/0.1.0");
}
