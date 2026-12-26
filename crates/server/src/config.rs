//! Server configuration: TOML file + `LGL_` env overrides.
//!
//! Security-relevant defaults (plan section 3):
//! - `bind_addr` defaults to loopback only; LAN/public exposure is opt-in.
//! - `trusted_proxies` defaults to empty: no `X-Forwarded-*` trust.
//! - HTTP Basic is refused over plain HTTP unless explicitly allowed for LAN dev.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppConfig {
    /// Bind address. Default loopback; publish explicitly (Docker `-p`, reverse proxy).
    #[serde(default = "default_bind")]
    pub bind_addr: String,
    /// Data directory: db.sqlite, cache/, plugins/, logs/.
    #[serde(default = "default_data_dir")]
    pub data_dir: PathBuf,
    /// Optional isolated reader origin (Phase 4). Same-origin sandbox is a
    /// warned dev fallback, never the shipped default.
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
    /// Outbox retention in days: rows older than this are pruned by the
    /// background worker. Webhooks are off, so retention is purely
    /// age-based; the newest row and any claimed (in-flight) row are
    /// always kept (see `Db::prune_outbox`).
    #[serde(default = "default_outbox_retention_days")]
    pub outbox_retention_days: u32,
    /// SSE connection caps: every live `GET /api/v1/events` stream is one
    /// task polling the DB every 250 ms, so unbounded streams are an
    /// unbounded poll load. `sse_max_connections` bounds live streams
    /// server-wide; `sse_max_connections_per_user` bounds one account's
    /// (tab-hoard / reconnect-storm defense). Over-cap requests get a
    /// 429 `rate_limited` problem response with `Retry-After: 5`.
    #[serde(default = "default_sse_max_connections")]
    pub sse_max_connections: u32,
    #[serde(default = "default_sse_max_connections_per_user")]
    pub sse_max_connections_per_user: u32,
    /// Managed-upload size cap in bytes (plan §12 item 5 / §11
    /// quarantine flow). A single file larger than this answers 413
    /// `payload_too_large` before any indexing. Default 500 MiB.
    /// Must be > 0 and ≤ the formats hard cap (2 GB compressed).
    #[serde(default = "default_max_upload_bytes")]
    pub max_upload_bytes: u64,
    /// Managed collection NAME that receives uploads + watched
    /// imports (`collections.name`, not a uuid or path). When `None`
    /// (default) the first writable managed collection for the
    /// caller is used (alphabetical by name — see `upload_import`);
    /// watched imports (no caller) fall back to the first managed
    /// collection by name overall.
    #[serde(default)]
    pub uploads_collection: Option<String>,
    /// Watched import folder (optional, off by default). When set
    /// and readable, the server polls it (`watched_poll_secs`) for
    /// stable new files and imports them into the uploads
    /// destination via the same quarantine flow as uploads.
    #[serde(default)]
    pub watched_dir: Option<PathBuf>,
    /// When true, watched source files are deleted after a
    /// successful import (or a deduplicated skip). Default false:
    /// copy, never move, for safety.
    #[serde(default)]
    pub watched_delete_on_import: bool,
    /// Watched-dir poll interval in seconds (default 60 = the
    /// plan's 1-minute poll; lower it for tests).
    #[serde(default = "default_watched_poll_secs")]
    pub watched_poll_secs: u64,
    /// Local semantic embeddings (Phase B full-text search). OFF by
    /// default: FTS-only behaviour is byte-identical to Phase A. When
    /// enabled, indexing embeddings run locally via the configured
    /// model and `/api/v1/search/text` gains `semantic`/`hybrid` modes.
    /// Model weights download on first use into
    /// `<data_dir>/fastembed_cache` (first run needs network).
    #[serde(default)]
    pub embeddings: EmbeddingsConfig,
    /// S3 endpoint defaults (ADR-0004 D4, Slice 1): region /
    /// endpoint_url / force_path_style for the s3 backend. Carries
    /// NO credentials (env-only AWS chain, never in config), and is
    /// never contacted in this slice (shape validation only).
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

/// `[s3]` table of `config.toml` (ADR-0004 D4/D6, Slice 1; presigned
/// downloads Slice 7).
///
/// Defaults are sensible for AWS: no forced endpoint (virtual-
/// hosted style), no region override (AWS chain default),
/// virtual-hosted addressing (`force_path_style = false`).
/// Cloudflare R2 overrides both: `region = "auto"` and
/// `endpoint_url = "https://<account>.r2.cloudflarestorage.com"`.
/// Credentials are NEVER here: standard AWS env chain plus
/// `LGL_S3_*` for endpoint/region/style only.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct S3Config {
    #[serde(default)]
    pub region: Option<String>,
    #[serde(default)]
    pub endpoint_url: Option<String>,
    #[serde(default)]
    pub force_path_style: bool,
    /// Opt-in presigned downloads (Slice 7, ADR-0004 D1-B): when
    /// `true`, s3-collection downloads answer `302` to a
    /// short-lived presigned S3 URL (S3 serves the bytes, incl.
    /// Range); local collections NEVER redirect. Default `false`:
    /// the Slice 3 proxied path, byte-identical.
    #[serde(default)]
    pub presigned_downloads: bool,
    /// Presigned-URL lifetime in seconds (default 300 = 5 minutes;
    /// SigV4 presigns cap at one week). A captured URL replays
    /// until expiry even after logout/revocation — keep this short.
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
        // [s3] shape validation only here. The D4 credential-chain
        // fail-closed check ("an s3 collection exists but no
        // credential chain resolves") CANNOT live here, without
        // I/O:
        // 1. `--check-config` never opens the database (it returns
        //    before `Db::open` in `main`), and its trigger — "an s3
        //    collection exists" — is only knowable from the database.
        // 2. Resolving the AWS chain is not no-I/O either:
        //    `aws_config::load_defaults` is itself lazy (parses env /
        //    shared files), but verifying that the chain resolves
        //    (`.provide()`) can reach IMDS over the network, and
        //    checking env vars alone would false-positive on credentials
        //    from files or IMDS.
        // Slice 3 therefore runs the check at real startup, after
        // `Db::open` (`crate::object_store::ensure_s3_credentials`,
        // `s3` feature only), where the database is available and the
        // same chain the client uses is resolved. `--check-config`
        // stays I/O-free by design: shape validation only.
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
        // Shape only: the SigV4 presigner rejects TTLs over one
        // week (`PresigningConfig`), and a zero TTL would mint
        // already-dead URLs. The TTL is validated unconditionally
        // (like `watched_poll_secs`): a mis-set zero is wrong even
        // with presigned downloads off.
        if !(1..=604800).contains(&self.s3.presigned_ttl_secs) {
            anyhow::bail!("s3.presigned_ttl_secs must be 1..=604800");
        }
        Ok(())
    }
}
