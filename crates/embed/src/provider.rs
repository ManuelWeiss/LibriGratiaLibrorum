//! Embedding provider trait (Phase B full-text search).
//!
//! Local inference ONLY (project rule: no API embedding providers, ever).
//! Implementations: [`crate::MockProvider`] (deterministic, model-free,
//! used by unit tests and the offline default build) and
//! [`crate::FastEmbedProvider`] (nomic-embed-text-v1.5 via fastembed,
//! behind the `fastembed` feature).
//!
//! The trait is async per the Phase B brief; `async-trait` is used so the
//! trait stays object-safe (`Arc<dyn EmbeddingProvider>` in server state).
//! Concrete providers run their CPU-bound work synchronously inside the
//! async method (same pattern as the scanner's text extractor); no
//! executor is assumed.

use crate::error::{EmbedError, EmbedInputType};
use crate::types::PROVIDER_VERSION;

/// Whether this build links the real fastembed model. `false` in the
/// default offline-safe build (in which case `FastEmbedProvider`
/// surfaces `EmbedError::FeatureDisabled` on first use and callers
/// degrade; servers warn at startup so operators notice).
pub const FEATURE_ENABLED: bool = cfg!(feature = "fastembed");

/// Chunk-embedding batch size for document indexing. Indexing every chunk
/// in one call would hold the whole book in memory and move huge inputs
/// through the ONNX cache; 64 is the brief's upper bound.
pub const EMBED_BATCH_SIZE: usize = 64;

/// Local embedding provider contract.
#[async_trait::async_trait]
pub trait EmbeddingProvider: Send + Sync + std::fmt::Debug {
    /// Stable model selector string stored in `chunk_index_state`
    /// (`nomic-embed-text-v1.5` or its `-quantized` variant; the mock
    /// reports its own `mock/...` name).
    fn model_name(&self) -> &str;

    /// Output width of the vectors returned by [`embed_batch`](Self::embed_batch).
    fn dimensions(&self) -> usize;

    /// Embedding identity persisted next to each indexed file: model name
    /// + dims + provider version. Changing any piece must re-embed, so a
    /// stale `chunk_index_state` row never skips a model change.
    fn embedding_identity(&self) -> String {
        format!(
            "{}:{}:{}",
            self.model_name(),
            self.dimensions(),
            PROVIDER_VERSION
        )
    }

    /// Embed a batch (already-sized by the caller at `EMBED_BATCH_SIZE` or
    /// smaller for a single query). Callers embed documents with
    /// [`EmbedInputType::Document`] and queries with
    /// [`EmbedInputType::Query`]. For batched document indexing prefer
    /// [`embed_documents`](Self::embed_documents). Outputs are
    /// L2-normalized so cosine similarity is a dot product.
    async fn embed_batch(
        &self,
        texts: &[String],
        input_type: EmbedInputType,
    ) -> Result<Vec<Vec<f32>>, EmbedError>;

    /// Batch-sliced document embedding: calls [`embed_batch`](Self::embed_batch)
    /// in `EMBED_BATCH_SIZE` slices and concatenates the results. Empty
    /// input returns an empty output (never calls the provider).
    async fn embed_documents(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, EmbedError> {
        let mut out = Vec::with_capacity(texts.len());
        for batch in texts.chunks(EMBED_BATCH_SIZE) {
            let part = self.embed_batch(batch, EmbedInputType::Document).await?;
            out.extend(part);
        }
        Ok(out)
    }
}

// ---- fastembed (real model) ----

// FastEmbedProvider (model-name → fastembed enum, lazy init, prefix +
// Matryoshka-truncate + normalize). Gated on the `fastembed` feature:
// without it, FastEmbedProvider::new() still returns Ok, but embed_batch
// and is_ready() surface EmbedError::FeatureDisabled. That keeps every
// downstream call site compiling in both configurations (crucial for the
// repo's offline contract-test workflow) while making the unavailability
// loud instead of silent.

/// Model-name → fastembed enum.
///
/// Accepts exactly the two nomic-embed-text-v1.5 variants; anything else
/// is an explicit error, never a silent fallback to a different model
/// (vectors from one model must never be served by another).
#[cfg(feature = "fastembed")]
pub(crate) fn fastembed_model(model: &str) -> Result<fastembed::EmbeddingModel, EmbedError> {
    match model {
        "nomic-embed-text-v1.5" => Ok(fastembed::EmbeddingModel::NomicEmbedTextV15),
        "nomic-embed-text-v1.5-quantized" => Ok(fastembed::EmbeddingModel::NomicEmbedTextV15Q),
        other => Err(EmbedError::UnknownModel(other.to_string())),
    }
}

/// Apply the nomic input prefix to a batch (documents and queries both go
/// through here; the prefix choice depends on `input_type`).
#[cfg(feature = "fastembed")]
fn apply_prefix(texts: &[String], input_type: EmbedInputType) -> Vec<String> {
    texts
        .iter()
        .map(|t| format!("{}{}", input_type.nomic_prefix(), t))
        .collect()
}

/// Matryoshka truncation + L2-normalize: the model's native output width
/// (768) is cut to the configured width and renormalized, per the model
/// card's documented Matryoshka example. Pure function; unit-tested
/// everywhere (this crate's tests run without the feature too).
///
/// fastembed does not truncate or prefix, so both live here (verified in
/// the Step 0 spike: fastembed 8.0 has neither MRL nor prefix handling).
pub fn mrl_truncate_normalize(v: &[f32], dims: usize) -> Vec<f32> {
    let take = v.len().min(dims);
    let mut out = v[..take].to_vec();
    while out.len() < dims {
        out.push(0.0);
    }
    let norm = out.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm > f32::EPSILON {
        for x in &mut out {
            *x /= norm;
        }
    }
    out
}

/// Real local model via fastembed (nomic-embed-text-v1.5, ONNX on CPU).
///
/// Initialization is lazy (behind a `Mutex`, on first `embed_batch`):
/// construction never downloads weights nor touches the network, so the
/// server/CLI can be started with embeddings configured and still boot
/// offline; the first indexing/query use downloads (from the fastembed
/// model cache: `./.fastembed_cache` by default, `FASTEMBED_CACHE_DIR` /
/// `HF_HOME` take precedence — server/CLI wiring passes an explicit cache
/// dir under `<data_dir>/fastembed_cache`, see `docs/configuration.md`).
/// Tests never construct this type (they use [`MockProvider`]).
///
/// ONNX Runtime itself is loaded dynamically (`ort/load-dynamic`): the
/// `.so` ships in `lib/` next to the binaries and is dlopened on first
/// use via [`onnx_environment`] (or from `$ORT_DYLIB_PATH`). If it cannot
/// be loaded, init fails with [`EmbedError::Init`] and callers degrade to
/// text-only indexing / FTS search — never a panic, never a startup
/// failure. Nothing of ONNX Runtime is linked into the binaries.
pub struct FastEmbedProvider {
    model: String,
    dims: usize,
    cache_dir: Option<std::path::PathBuf>,
    #[cfg(feature = "fastembed")]
    inner: std::sync::Mutex<Option<fastembed::TextEmbedding>>,
}

impl std::fmt::Debug for FastEmbedProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FastEmbedProvider")
            .field("model", &self.model)
            .field("dims", &self.dims)
            .field("cache_dir", &self.cache_dir)
            .field("initialized", &self.is_ready())
            .finish()
    }
}

impl FastEmbedProvider {
    /// Validate configuration only (no I/O): dims inside the
    /// model-supported window, model name known (unknown names are rejected
    /// even without the feature, so config typos fail loudly).
    pub fn new(
        model: &str,
        dims: usize,
        cache_dir: Option<std::path::PathBuf>,
    ) -> Result<Self, EmbedError> {
        if !crate::types::clamp_dims(dims) {
            return Err(EmbedError::UnsupportedDims(dims));
        }
        #[cfg(feature = "fastembed")]
        let _ = fastembed_model(model)?;
        #[cfg(not(feature = "fastembed"))]
        if model != "nomic-embed-text-v1.5" && model != "nomic-embed-text-v1.5-quantized" {
            return Err(EmbedError::UnknownModel(model.to_string()));
        }
        Ok(Self {
            model: model.to_string(),
            dims,
            cache_dir,
            #[cfg(feature = "fastembed")]
            inner: std::sync::Mutex::new(None),
        })
    }

    /// True when the `fastembed` feature is compiled in and the model
    /// session is initialized. Without the feature this is always false
    /// (embed_batch surfaces `EmbedError::FeatureDisabled` instead).
    pub fn is_ready(&self) -> bool {
        #[cfg(feature = "fastembed")]
        {
            self.inner.lock().is_ok_and(|g| g.is_some())
        }
        #[cfg(not(feature = "fastembed"))]
        {
            false
        }
    }

    /// Migrate-compat: default provider name (fp32).
    pub fn model_name(&self) -> &str {
        self.model.as_str()
    }

    /// Provider dimensions (same as trait).
    pub fn provider_dimensions(&self) -> usize {
        self.dims
    }

    #[cfg(feature = "fastembed")]
    fn init_model(&self) -> Result<(), EmbedError> {
        // Guard the lazily-populated session. Double-checked locking: the
        // fast path (already initialized) takes no lock (lock().is_ok_and
        // is cheap), the slow path takes the mutex and re-checks.
        if self.inner.lock().is_ok_and(|g| g.is_some()) {
            return Ok(());
        }
        // Re-check under the guard; concurrent callers wait on the mutex.
        let mut guard = self
            .inner
            .lock()
            .map_err(|e| EmbedError::Init(format!("mutex poisoned: {e}")))?;
        if guard.is_some() {
            return Ok(());
        }
        let fast_model = fastembed_model(&self.model)?;
        let mut opts = fastembed::TextInitOptions::new(fast_model);
        if let Some(dir) = &self.cache_dir {
            opts = opts.with_cache_dir(dir.clone());
        }
        // Load ONNX Runtime dynamically and hand fastembed the shared
        // environment, instead of letting fastembed build its own
        // default environment around a link-time ONNX Runtime. A
        // missing/unloadable `.so` fails here as `EmbedError::Init`
        // (callers warn and degrade to text-only/FTS), never a panic.
        opts = opts.with_environment(onnx_environment()?);
        let embedder =
            fastembed::TextEmbedding::try_new(opts).map_err(|e| EmbedError::Init(e.to_string()))?;
        *guard = Some(embedder);
        Ok(())
    }
}

/// ONNX Runtime dylib file name for this platform
/// (`libonnxruntime.so` on Linux, via the same `DLL_PREFIX`/`DLL_SUFFIX`
/// constants ort and fastembed use for their own fallback).
#[cfg(feature = "fastembed")]
fn onnx_dylib_name() -> String {
    format!(
        "{}onnxruntime{}",
        std::env::consts::DLL_PREFIX,
        std::env::consts::DLL_SUFFIX
    )
}

/// `.so` discovery for the dynamically loaded ONNX Runtime, mirroring
/// ort's own fallback semantics so the two never disagree about which
/// library would be loaded:
///
/// - `$ORT_DYLIB_PATH` when set (operator override: system installs and
///   dev checkouts — the same env var ort documents for `load-dynamic`),
/// - else `<current_exe>/lib/<dylib>` (the release-tarball layout:
///   binaries at the top, the `.so` in `lib/` next to them — no env
///   vars, no cwd dependence),
/// - else the bare dylib name (a last-resort relative path, resolving
///   through the dynamic-linker search like ort's own fallback).
///
/// The path is absolute for the shipped layout, so a stray system
/// ONNX install can never mask a missing `.so` in the tarball tree.
#[cfg(feature = "fastembed")]
fn discover_onnx_runtime() -> std::path::PathBuf {
    if let Ok(s) = std::env::var("ORT_DYLIB_PATH")
        && !s.is_empty()
    {
        return s.into();
    }
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|d| d.join("lib").join(onnx_dylib_name())))
        .unwrap_or_else(|| std::path::PathBuf::from(onnx_dylib_name()))
}

/// Shared ONNX Runtime environment (built once, lazily — the same
/// pattern fastembed uses for its own default environment, including
/// holding the mutex across the build so concurrent first uses cannot
/// race a second `Environment::build`, which ort would reject).
/// Failures are NOT cached: the provider retries on the next use, so
/// an operator can drop the `.so` in place without restarting.
#[cfg(feature = "fastembed")]
static ONNX_ENV: std::sync::Mutex<Option<ort::environment::Environment>> =
    std::sync::Mutex::new(None);

/// Load ONNX Runtime dynamically (once) and return the shared
/// environment for session creation. A missing or incompatible `.so`
/// surfaces as [`EmbedError::Init`] — `ort::init_from` returns errors
/// for every load failure mode (absent file, foreign shared object,
/// runtime too old for the `api-24` API level), so this never panics.
#[cfg(feature = "fastembed")]
fn onnx_environment() -> Result<ort::environment::Environment, EmbedError> {
    let mut guard = ONNX_ENV
        .lock()
        .map_err(|e| EmbedError::Init(format!("onnx runtime env mutex poisoned: {e}")))?;
    if let Some(env) = guard.as_ref() {
        return Ok(env.clone());
    }
    let path = discover_onnx_runtime();
    let builder = ort::init_from(&path).map_err(|e| {
        EmbedError::Init(format!(
            "ONNX Runtime not loadable at {}: {e}; embeddings unavailable (ship libonnxruntime.so in lib/ next to the binaries, or set ORT_DYLIB_PATH)",
            path.display()
        ))
    })?;
    let env = builder
        .build()
        .map_err(|e| EmbedError::Init(format!("ONNX Runtime environment init failed: {e}")))?;
    *guard = Some(env.clone());
    Ok(env)
}

#[async_trait::async_trait]
impl EmbeddingProvider for FastEmbedProvider {
    fn model_name(&self) -> &str {
        &self.model
    }

    fn dimensions(&self) -> usize {
        self.dims
    }

    async fn embed_batch(
        &self,
        texts: &[String],
        input_type: EmbedInputType,
    ) -> Result<Vec<Vec<f32>>, EmbedError> {
        if texts.is_empty() {
            return Ok(Vec::new());
        }
        #[cfg(not(feature = "fastembed"))]
        {
            let _ = input_type;
            Err(EmbedError::FeatureDisabled)
        }
        #[cfg(feature = "fastembed")]
        {
            self.init_model()?;
            let prefixed = apply_prefix(texts, input_type);
            let mut guard = self
                .inner
                .lock()
                .map_err(|e| EmbedError::Init(format!("mutex poisoned: {e}")))?;
            let embedder = guard
                .as_mut()
                .ok_or_else(|| EmbedError::Init("embedding session vanished".to_string()))?;
            let raw = embedder
                .embed(prefixed.as_slice(), None)
                .map_err(|e| EmbedError::Inference(e.to_string()))?;
            if raw.len() != texts.len() {
                return Err(EmbedError::BadOutputLength);
            }
            Ok(raw
                .iter()
                .map(|v| mrl_truncate_normalize(v.as_slice(), self.dims))
                .collect())
        }
    }
}
