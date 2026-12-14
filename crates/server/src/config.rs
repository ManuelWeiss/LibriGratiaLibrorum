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
        Ok(())
    }
}
