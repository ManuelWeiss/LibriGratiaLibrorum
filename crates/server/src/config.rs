//! Server configuration: TOML + `LGL_` env overrides. Secure defaults: loopback-only bind, no `X-Forwarded-*` trust, Basic-over-HTTP refused unless LAN opt-in.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppConfig {
    /// Bind address (default loopback).
    #[serde(default = "default_bind")]
    pub bind_addr: String,
    /// Data directory: db.sqlite, cache/, plugins/, logs/.
    #[serde(default = "default_data_dir")]
    pub data_dir: PathBuf,
    /// Optional isolated reader origin; same-origin is dev fallback only.
    #[serde(default)]
    pub reader_base_url: Option<String>,
    /// Roots under which non-admins may create private collections.
    #[serde(default)]
    pub allowed_roots: Vec<PathBuf>,
    /// Only these proxies' `X-Forwarded-*` / identity headers are trusted.
    #[serde(default)]
    pub trusted_proxies: Vec<String>,
    /// Base URL for reverse-proxy deployments (OPDS links, redirects).
    #[serde(default)]
    pub base_url: Option<String>,
    #[serde(default = "default_true")]
    pub https_enforced: bool,
    /// Explicit, loud opt-in for Basic-over-HTTP on a trusted LAN. Default off.
    #[serde(default)]
    pub allow_basic_over_http_lan: bool,
    /// Outbox retention days (newest + in-flight rows kept).
    #[serde(default = "default_outbox_retention_days")]
    pub outbox_retention_days: u32,
    /// SSE caps (global + per-user); over-cap → 429 + `Retry-After: 5`.
    #[serde(default = "default_sse_max_connections")]
    pub sse_max_connections: u32,
    #[serde(default = "default_sse_max_connections_per_user")]
    pub sse_max_connections_per_user: u32,
    /// Managed-upload cap (default 500 MiB; rejects → 413); must be > 0 and ≤ 2 GB.
    #[serde(default = "default_max_upload_bytes")]
    pub max_upload_bytes: u64,
    /// Managed collection NAME receiving uploads/watched; `None` → first writable (uploads) / first managed (watched).
    #[serde(default)]
    pub uploads_collection: Option<String>,
    /// Watched import folder (off by default; polls stable files via quarantine flow).
    #[serde(default)]
    pub watched_dir: Option<PathBuf>,
    /// Delete watched source after import/dedupe (default false: copy, never move).
    #[serde(default)]
    pub watched_delete_on_import: bool,
    /// Watched poll interval (default 60 s).
    #[serde(default = "default_watched_poll_secs")]
    pub watched_poll_secs: u64,
    /// Local semantic embeddings (off by default: FTS-only); weights cached under data dir.
    #[serde(default)]
    pub embeddings: EmbeddingsConfig,
    /// S3 endpoint defaults (region/endpoint/style); carries NO credentials (env-only chain).
    #[serde(default)]
    pub s3: S3Config,
}

/// `[embeddings]` table of `config.toml`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EmbeddingsConfig {
    /// Opt-in switch (default false).
    #[serde(default)]
    pub enabled: bool,
    /// Model selector: `nomic-embed-text-v1.5` (fp32) or
    /// `nomic-embed-text-v1.5-quantized` (int8). Anything else is
    /// rejected at startup when embeddings are enabled.
    #[serde(default = "default_embedding_model")]
    pub model: String,
    /// Vector width after Matryoshka truncation (64..=768, default 512).
    #[serde(default = "default_embedding_dims")]
    pub dims: usize,
}

fn default_embedding_model() -> String {
    "nomic-embed-text-v1.5".to_string()
}
fn default_embedding_dims() -> usize {
    512
}

impl Default for EmbeddingsConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            model: default_embedding_model(),
            dims: default_embedding_dims(),
        }
    }
}

/// `[s3]` table; credentials NEVER here (env chain only). R2: `region = "auto"` + `endpoint_url` override.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct S3Config {
    #[serde(default)]
    pub region: Option<String>,
    #[serde(default)]
    pub endpoint_url: Option<String>,
    #[serde(default)]
    pub force_path_style: bool,
    /// Opt-in presigned downloads (302 to short-lived S3 URL); local never redirects; default proxied.
    #[serde(default)]
    pub presigned_downloads: bool,
    /// Presigned-URL lifetime (default 300); captured URL replays until expiry.
    #[serde(default = "default_presigned_ttl_secs")]
    pub presigned_ttl_secs: u64,
}

fn default_presigned_ttl_secs() -> u64 {
    300
}

impl Default for S3Config {
    fn default() -> Self {
        Self {
            region: None,
            endpoint_url: None,
            force_path_style: false,
            presigned_downloads: false,
            presigned_ttl_secs: default_presigned_ttl_secs(),
        }
    }
}

fn default_bind() -> String {
    "127.0.0.1:8080".to_string()
}
fn default_data_dir() -> PathBuf {
    PathBuf::from("./data")
}
fn default_true() -> bool {
    true
}
fn default_outbox_retention_days() -> u32 {
    30
}
pub(crate) fn default_sse_max_connections() -> u32 {
    64
}
pub(crate) fn default_sse_max_connections_per_user() -> u32 {
    8
}
pub(crate) fn default_max_upload_bytes() -> u64 {
    500 * 1024 * 1024
}
pub(crate) fn default_watched_poll_secs() -> u64 {
    60
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            bind_addr: default_bind(),
            data_dir: default_data_dir(),
            reader_base_url: None,
            allowed_roots: vec![],
            trusted_proxies: vec![],
            base_url: None,
            https_enforced: true,
            allow_basic_over_http_lan: false,
            outbox_retention_days: default_outbox_retention_days(),
            sse_max_connections: default_sse_max_connections(),
            sse_max_connections_per_user: default_sse_max_connections_per_user(),
            max_upload_bytes: default_max_upload_bytes(),
            uploads_collection: None,
            watched_dir: None,
            watched_delete_on_import: false,
            watched_poll_secs: default_watched_poll_secs(),
            embeddings: EmbeddingsConfig::default(),
            s3: S3Config::default(),
        }
    }
}

impl AppConfig {
    pub fn from_file(path: Option<&str>) -> anyhow::Result<Self> {
        let mut cfg = Self::default();
        if let Some(p) = path {
            let text = std::fs::read_to_string(p)?;
            let file: Self = toml::from_str(&text)?;
            cfg = file;
        }
        if let Ok(v) = std::env::var("LGL_BIND_ADDR") {
            cfg.bind_addr = v;
        }
        if let Ok(v) = std::env::var("LGL_DATA_DIR") {
            cfg.data_dir = PathBuf::from(v);
        }
        if let Ok(v) = std::env::var("LGL_BASE_URL") {
            cfg.base_url = Some(v);
        }
        if let Ok(v) = std::env::var("LGL_READER_BASE_URL") {
            cfg.reader_base_url = Some(v);
        }
        if let Ok(v) = std::env::var("LGL_OUTBOX_RETENTION_DAYS") {
            cfg.outbox_retention_days = v
                .trim()
                .parse()
                .map_err(|e| anyhow::anyhow!("LGL_OUTBOX_RETENTION_DAYS: {e}"))?;
        }
        if let Ok(v) = std::env::var("LGL_SSE_MAX_CONNECTIONS") {
            cfg.sse_max_connections = v
                .trim()
                .parse()
                .map_err(|e| anyhow::anyhow!("LGL_SSE_MAX_CONNECTIONS: {e}"))?;
        }
        if let Ok(v) = std::env::var("LGL_SSE_MAX_CONNECTIONS_PER_USER") {
            cfg.sse_max_connections_per_user = v
                .trim()
                .parse()
                .map_err(|e| anyhow::anyhow!("LGL_SSE_MAX_CONNECTIONS_PER_USER: {e}"))?;
        }
        if let Ok(v) = std::env::var("LGL_MAX_UPLOAD_BYTES") {
            cfg.max_upload_bytes = v
                .trim()
                .parse()
                .map_err(|e| anyhow::anyhow!("LGL_MAX_UPLOAD_BYTES: {e}"))?;
        }
        if let Ok(v) = std::env::var("LGL_UPLOADS_COLLECTION") {
            cfg.uploads_collection = Some(v);
        }
        if let Ok(v) = std::env::var("LGL_WATCHED_DIR") {
            cfg.watched_dir = Some(PathBuf::from(v));
        }
        if let Ok(v) = std::env::var("LGL_WATCHED_DELETE_ON_IMPORT") {
            cfg.watched_delete_on_import = matches!(
                v.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "on"
            );
        }
        if let Ok(v) = std::env::var("LGL_WATCHED_POLL_SECS") {
            cfg.watched_poll_secs = v
                .trim()
                .parse()
                .map_err(|e| anyhow::anyhow!("LGL_WATCHED_POLL_SECS: {e}"))?;
        }
        if let Ok(v) = std::env::var("LGL_EMBEDDINGS_ENABLED") {
            cfg.embeddings.enabled = matches!(
                v.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "on"
            );
        }
        if let Ok(v) = std::env::var("LGL_EMBED_MODEL") {
            cfg.embeddings.model = v.trim().to_string();
        }
        if let Ok(v) = std::env::var("LGL_EMBED_DIMS") {
            cfg.embeddings.dims = v
                .trim()
                .parse()
                .map_err(|e| anyhow::anyhow!("LGL_EMBED_DIMS: {e}"))?;
        }
        if let Ok(v) = std::env::var("LGL_S3_REGION") {
            let trimmed = v.trim().to_string();
            cfg.s3.region = if trimmed.is_empty() {
                None
            } else {
                Some(trimmed)
            };
        }
        if let Ok(v) = std::env::var("LGL_S3_ENDPOINT_URL") {
            let trimmed = v.trim().to_string();
            cfg.s3.endpoint_url = if trimmed.is_empty() {
                None
            } else {
                Some(trimmed)
            };
        }
        if let Ok(v) = std::env::var("LGL_S3_FORCE_PATH_STYLE") {
            cfg.s3.force_path_style = matches!(
                v.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "on"
            );
        }
        if let Ok(v) = std::env::var("LGL_S3_PRESIGNED_DOWNLOADS") {
            cfg.s3.presigned_downloads = matches!(
                v.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "on"
            );
        }
        if let Ok(v) = std::env::var("LGL_S3_PRESIGNED_TTL_SECS") {
            cfg.s3.presigned_ttl_secs = v
                .trim()
                .parse()
                .map_err(|e| anyhow::anyhow!("LGL_S3_PRESIGNED_TTL_SECS: {e}"))?;
        }
        Ok(cfg)
    }

    /// Fail fast on dangerous combinations. Called at startup before binding.
    pub fn validate(&self) -> anyhow::Result<()> {
        if !self.trusted_proxies.is_empty() && self.base_url.is_none() {
            anyhow::bail!("trusted_proxies is set but base_url is missing");
        }
        if self.allow_basic_over_http_lan && self.https_enforced {
            anyhow::bail!("allow_basic_over_http_lan requires https_enforced=false (LAN dev only)");
        }
        if self.max_upload_bytes == 0 {
            anyhow::bail!("max_upload_bytes must be > 0");
        }
        const FORMATS_HARD_CAP_BYTES: u64 = 2_000_000_000;
        if self.max_upload_bytes > FORMATS_HARD_CAP_BYTES {
            anyhow::bail!("max_upload_bytes exceeds the formats hard cap (2 GB compressed)");
        }
        if self.watched_poll_secs == 0 {
            anyhow::bail!("watched_poll_secs must be > 0");
        }
        if self.embeddings.enabled {
            if !lgl_embed::clamp_dims(self.embeddings.dims) {
                anyhow::bail!(
                    "embeddings.dims must be {}..={}",
                    lgl_embed::MIN_DIMS,
                    lgl_embed::MAX_DIMS
                );
            }
            if lgl_embed::FastEmbedProvider::new(&self.embeddings.model, self.embeddings.dims, None)
                .is_err()
            {
                anyhow::bail!("unknown embeddings.model: {}", self.embeddings.model);
            }
        }
        // s3 shape only; credential-chain check needs DB + resolves chain at real startup (see `ensure_s3_credentials`).
        if let Some(region) = self.s3.region.as_deref()
            && lgl_storage::validate_s3_region(Some(region)).is_err()
        {
            anyhow::bail!("s3.region must be a non-empty token");
        }
        if let Some(endpoint) = self.s3.endpoint_url.as_deref()
            && lgl_storage::validate_s3_endpoint(Some(endpoint)).is_err()
        {
            anyhow::bail!("s3.endpoint_url must be an http(s) URL with a host");
        }
        // TTL unconditionally (SigV4 caps at 1 week; zero mints dead URLs).
        if !(1..=604800).contains(&self.s3.presigned_ttl_secs) {
            anyhow::bail!("s3.presigned_ttl_secs must be 1..=604800");
        }
        Ok(())
    }
}
