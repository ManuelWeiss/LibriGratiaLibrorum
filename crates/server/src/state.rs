//!
//! Shared server state: login rate limiter and [`AppState`].
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Write-path factory for s3 call sites (uploads/physical/copy/transfer): factory `Arc` with `s3`, `()` without.
#[cfg(feature = "s3")]
pub(crate) type WriteFactory = Arc<crate::object_store::ObjectStoreFactory>;
/// Write-path factory (feature-off: every s3 arm stays fail-closed).
#[cfg(not(feature = "s3"))]
pub(crate) type WriteFactory = ();

const MAX_LOGIN_ATTEMPTS: u32 = 5;
const LOGIN_WINDOW: Duration = Duration::from_secs(60);
const LOGIN_MAX_KEYS: usize = 1024;

// login rate limiting
#[derive(Debug, Clone, Copy)]
struct AttemptWindow {
    start: Instant,
    count: u32,
}

#[derive(Debug, Default)]
struct LoginState {
    attempts: HashMap<String, AttemptWindow>,
}

/// Fixed-window login limiter by IP + account; bounded map, expired windows pruned, oldest evicted when full.
#[derive(Debug)]
struct LoginGuard {
    state: Mutex<LoginState>,
    max_attempts: u32,
    window: Duration,
    max_keys: usize,
}

impl LoginGuard {
    fn new(max_attempts: u32, window: Duration, max_keys: usize) -> Self {
        Self {
            state: Mutex::new(LoginState::default()),
            max_attempts,
            window,
            max_keys,
        }
    }

    fn default_guard() -> Self {
        Self::new(MAX_LOGIN_ATTEMPTS, LOGIN_WINDOW, LOGIN_MAX_KEYS)
    }

    fn prune_locked(state: &mut LoginState, now: Instant, window: Duration) {
        state.attempts.retain(|_, w| w.start + window > now);
    }

    fn evict_if_full_locked(state: &mut LoginState, max_keys: usize) {
        while state.attempts.len() >= max_keys {
            let oldest = state
                .attempts
                .iter()
                .min_by_key(|(_, w)| w.start)
                .map(|(k, _)| k.clone());
            match oldest {
                Some(key) => {
                    state.attempts.remove(&key);
                }
                None => break,
            }
        }
    }

    fn blocked_retry_after(&self, key: &str, now: Instant) -> Option<u64> {
        let state = self.state.lock().expect("login guard lock");
        state
            .attempts
            .get(key)
            .filter(|w| w.count >= self.max_attempts)
            .map(|w| {
                let elapsed = now.duration_since(w.start).as_secs();
                self.window.as_secs().saturating_sub(elapsed).max(1)
            })
    }

    /// `Some(retry_after_secs)` when login must be refused before the password check.
    fn check(&self, ip: &str, account: &str) -> Option<u64> {
        let now = Instant::now();
        let mut state = self.state.lock().expect("login guard lock");
        Self::prune_locked(&mut state, now, self.window);
        drop(state);
        self.blocked_retry_after(&format!("ip:{ip}"), now)
            .or_else(|| self.blocked_retry_after(&format!("acct:{account}"), now))
    }

    fn record(&self, key: &str, now: Instant) {
        let mut state = self.state.lock().expect("login guard lock");
        Self::prune_locked(&mut state, now, self.window);
        if let Some(w) = state.attempts.get_mut(key) {
            *w = AttemptWindow {
                start: w.start,
                count: w.count + 1,
            };
        } else {
            Self::evict_if_full_locked(&mut state, self.max_keys);
            state.attempts.insert(
                key.to_string(),
                AttemptWindow {
                    start: now,
                    count: 1,
                },
            );
        }
    }

    fn record_failure(&self, ip: &str, account: &str) {
        let now = Instant::now();
        self.record(&format!("ip:{ip}"), now);
        self.record(&format!("acct:{account}"), now);
    }

    fn record_success(&self, account: &str) {
        let mut state = self.state.lock().expect("login guard lock");
        state.attempts.remove(&format!("acct:{account}"));
    }
}

// SSE connection caps (bounded long-lived streams).
#[derive(Debug, Default)]
struct SseCounts {
    global: usize,
    per_user: HashMap<i64, usize>,
}

#[derive(Debug, Default)]
pub(crate) struct SseCounters {
    inner: Mutex<SseCounts>,
}

/// RAII reservation for one live SSE stream (drop releases both counters).
#[derive(Debug)]
pub(crate) struct SseGuard {
    counters: Arc<SseCounters>,
    user_id: i64,
}

impl Drop for SseGuard {
    fn drop(&mut self) {
        let mut counts = self.counters.inner.lock().expect("sse counters lock");
        counts.global = counts.global.saturating_sub(1);
        match counts.per_user.get_mut(&self.user_id) {
            Some(n) if *n <= 1 => {
                counts.per_user.remove(&self.user_id);
            }
            Some(n) => {
                *n -= 1;
            }
            None => {}
        }
        tracing::debug!(
            global = counts.global,
            user_id = self.user_id,
            "sse stream closed"
        );
    }
}

pub(crate) fn account_key(username: &str) -> String {
    // Truncating bounds key size for hostile oversized names; collisions share one bucket (fail closed).
    username
        .chars()
        .take(64)
        .collect::<String>()
        .to_ascii_lowercase()
}

#[derive(Debug, Clone)]
pub struct AppState {
    pub data_dir: PathBuf,
    pub(crate) db: Option<lgl_storage::Db>,
    pub(crate) https_enforced: bool,
    /// Opt-in Basic over plain HTTP on trusted LAN; otherwise Basic over HTTP → 401.
    pub(crate) allow_basic_over_http_lan: bool,
    /// Roots for non-admin private collections; empty → non-admins cannot create (403).
    pub(crate) allowed_roots: Vec<PathBuf>,
    pub(crate) sse_max_connections: u32,
    pub(crate) sse_max_connections_per_user: u32,
    /// Isolated reader origin; `None`/empty → same-origin dev fallback.
    pub(crate) reader_base_url: Option<String>,
    /// App origin for reader `frame-ancestors`; unset/invalid → `'self'`.
    pub(crate) base_url: Option<String>,
    /// Managed-upload size cap (`max_upload_bytes`); handler enforces startup value.
    pub(crate) max_upload_bytes: u64,
    /// Uploads destination collection NAME; `None` → first writable managed for caller.
    pub(crate) uploads_collection: Option<String>,
    /// Local embedding provider; `None` → FTS-only behaviour.
    pub(crate) embedder: Option<Arc<dyn lgl_embed::EmbeddingProvider>>,
    sse_counters: Arc<SseCounters>,
    login_guard: Arc<LoginGuard>,
    /// Test-only provider origin override (`#[cfg(test)]`; production builds have no such field).
    #[cfg(test)]
    pub(crate) test_provider_base: Option<String>,
    /// S3 object-store factory (`s3` feature only); built once from `AppConfig.s3`.
    #[cfg(feature = "s3")]
    pub(crate) object_store_factory: Arc<crate::object_store::ObjectStoreFactory>,
    /// Opt-in presigned downloads: 302 to short-lived S3 URL (local never redirects); default proxied.
    pub(crate) presigned_downloads: bool,
    /// Presigned-URL lifetime (default 300); captured URL replays until expiry.
    pub(crate) presigned_ttl_secs: u64,
}

impl AppState {
    /// Skeleton state without a database (probes / health only).
    #[cfg(test)]
    pub fn new(data_dir: PathBuf) -> Self {
        Self {
            data_dir,
            db: None,
            https_enforced: true,
            allow_basic_over_http_lan: false,
            allowed_roots: vec![],
            sse_max_connections: crate::config::default_sse_max_connections(),
            sse_max_connections_per_user: crate::config::default_sse_max_connections_per_user(),
            reader_base_url: None,
            base_url: None,
            max_upload_bytes: crate::config::default_max_upload_bytes(),
            uploads_collection: None,
            embedder: None,
            sse_counters: Arc::new(SseCounters::default()),
            login_guard: Arc::new(LoginGuard::default_guard()),
            #[cfg(test)]
            test_provider_base: None,
            #[cfg(feature = "s3")]
            object_store_factory: Arc::new(crate::object_store::ObjectStoreFactory::new(
                lgl_s3::StoreConfig::default(),
            )),
            presigned_downloads: false,
            presigned_ttl_secs: 300,
        }
    }

    #[cfg(test)]
    pub fn with_db(data_dir: PathBuf, db: lgl_storage::Db, https_enforced: bool) -> Self {
        Self::with_db_and_basic(data_dir, db, https_enforced, false)
    }

    #[cfg(test)]
    pub fn with_db_and_basic(
        data_dir: PathBuf,
        db: lgl_storage::Db,
        https_enforced: bool,
        allow_basic_over_http_lan: bool,
    ) -> Self {
        Self::with_db_roots_and_basic(
            data_dir,
            db,
            https_enforced,
            allow_basic_over_http_lan,
            vec![],
        )
    }

    pub fn with_db_roots_and_basic(
        data_dir: PathBuf,
        db: lgl_storage::Db,
        https_enforced: bool,
        allow_basic_over_http_lan: bool,
        allowed_roots: Vec<PathBuf>,
    ) -> Self {
        Self {
            data_dir,
            db: Some(db),
            https_enforced,
            allow_basic_over_http_lan,
            allowed_roots,
            sse_max_connections: crate::config::default_sse_max_connections(),
            sse_max_connections_per_user: crate::config::default_sse_max_connections_per_user(),
            reader_base_url: None,
            base_url: None,
            max_upload_bytes: crate::config::default_max_upload_bytes(),
            uploads_collection: None,
            embedder: None,
            sse_counters: Arc::new(SseCounters::default()),
            login_guard: Arc::new(LoginGuard::default_guard()),
            #[cfg(test)]
            test_provider_base: None,
            #[cfg(feature = "s3")]
            object_store_factory: Arc::new(crate::object_store::ObjectStoreFactory::new(
                lgl_s3::StoreConfig::default(),
            )),
            presigned_downloads: false,
            presigned_ttl_secs: 300,
        }
    }

    #[cfg(test)]
    pub fn with_db_roots(
        data_dir: PathBuf,
        db: lgl_storage::Db,
        https_enforced: bool,
        allowed_roots: Vec<PathBuf>,
    ) -> Self {
        Self::with_db_roots_and_basic(data_dir, db, https_enforced, false, allowed_roots)
    }

    /// OPDS Basic shares login limiter; bearer/cookie never touch it.
    pub(crate) fn login_guard_check(&self, ip: &str, account: &str) -> Option<u64> {
        self.login_guard.check(ip, account)
    }

    pub(crate) fn login_guard_record_failure(&self, ip: &str, account: &str) {
        self.login_guard.record_failure(ip, account);
    }

    pub(crate) fn login_guard_record_success(&self, account: &str) {
        self.login_guard.record_success(account);
    }

    /// Override SSE caps (tests use small caps to trip 429).
    pub fn with_sse_caps(mut self, max_connections: u32, max_per_user: u32) -> Self {
        self.sse_max_connections = max_connections;
        self.sse_max_connections_per_user = max_per_user;
        self.sse_counters = Arc::new(SseCounters::default());
        self
    }

    /// Override the isolated reader origin (tests set directly).
    pub fn with_reader_base_url(mut self, reader_base_url: Option<String>) -> Self {
        self.reader_base_url = reader_base_url;
        self
    }

    /// Override the app origin (reader `frame-ancestors`).
    pub fn with_base_url(mut self, base_url: Option<String>) -> Self {
        self.base_url = base_url;
        self
    }

    /// Override upload cap + destination name.
    pub fn with_upload_limits(
        mut self,
        max_upload_bytes: u64,
        uploads_collection: Option<String>,
    ) -> Self {
        self.max_upload_bytes = max_upload_bytes;
        self.uploads_collection = uploads_collection;
        self
    }

    /// Wire S3 factory defaults (region/endpoint/path-style) for per-collection clients.
    #[cfg(feature = "s3")]
    pub fn with_s3_config(mut self, s3: &crate::config::S3Config) -> Self {
        self.object_store_factory = Arc::new(crate::object_store::ObjectStoreFactory::new(
            lgl_s3::StoreConfig {
                region: s3.region.clone(),
                endpoint_url: s3.endpoint_url.clone(),
                force_path_style: s3.force_path_style,
            },
        ));
        self
    }

    /// Wire presigned-download opt-in from `AppConfig.s3` (inert without `s3`).
    pub fn with_presigned_settings(mut self, enabled: bool, ttl_secs: u64) -> Self {
        self.presigned_downloads = enabled;
        self.presigned_ttl_secs = ttl_secs;
        self
    }

    /// Test-only store override (counting fake): every lookup returns it.
    #[cfg(all(feature = "s3", test))]
    pub fn with_test_object_store(mut self, store: Arc<dyn lgl_s3::ObjectStore>) -> Self {
        let factory = crate::object_store::ObjectStoreFactory::new(lgl_s3::StoreConfig::default())
            .with_test_store(store);
        self.object_store_factory = Arc::new(factory);
        self
    }

    /// Object store for one row's location (`s3_region`/`s3_endpoint` win over `[s3]`).
    #[cfg(feature = "s3")]
    pub(crate) async fn object_store_for(
        &self,
        region: Option<&str>,
        endpoint: Option<&str>,
    ) -> Result<Arc<dyn lgl_s3::ObjectStore>, lgl_s3::ObjectStoreError> {
        self.object_store_factory.store_for(region, endpoint).await
    }

    /// Write-path factory handle (`WriteFactory` alias: factory `Arc` with `s3`, `()` without).
    #[allow(clippy::unused_unit)]
    pub(crate) fn write_factory(&self) -> crate::state::WriteFactory {
        #[cfg(feature = "s3")]
        {
            self.object_store_factory.clone()
        }
        #[cfg(not(feature = "s3"))]
        {
            ()
        }
    }

    /// Override embedding provider (tests inject `MockProvider`).
    pub fn with_embedder(
        mut self,
        embedder: Option<Arc<dyn lgl_embed::EmbeddingProvider>>,
    ) -> Self {
        self.embedder = embedder;
        self
    }

    /// Provider origin: test mirror when set, otherwise production Open Library.
    pub(crate) fn provider_base(&self) -> String {
        #[cfg(test)]
        if let Some(base) = &self.test_provider_base {
            return base.clone();
        }
        crate::providers::openlibrary::OPENLIBRARY_BASE.to_string()
    }

    /// Reserve one live SSE stream (`None` at cap → 429, no DB touch).
    pub(crate) fn sse_try_acquire(&self, user_id: i64) -> Option<SseGuard> {
        let mut counts = self.sse_counters.inner.lock().expect("sse counters lock");
        if counts.global >= self.sse_max_connections as usize
            || counts.per_user.get(&user_id).copied().unwrap_or(0)
                >= self.sse_max_connections_per_user as usize
        {
            return None;
        }
        counts.global += 1;
        *counts.per_user.entry(user_id).or_insert(0) += 1;
        tracing::debug!(global = counts.global, user_id, "sse stream opened");
        Some(SseGuard {
            counters: Arc::clone(&self.sse_counters),
            user_id,
        })
    }

    /// Live `(global, per-user)` counts (tests only; production exposes via debug logs).
    #[cfg(test)]
    pub(crate) fn sse_counts(&self, user_id: i64) -> (usize, usize) {
        let counts = self.sse_counters.inner.lock().expect("sse counters lock");
        (
            counts.global,
            counts.per_user.get(&user_id).copied().unwrap_or(0),
        )
    }
}
