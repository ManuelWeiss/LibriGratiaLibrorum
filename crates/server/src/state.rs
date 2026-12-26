//!
//! Shared server state: the login rate limiter and [`AppState`].
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The write-path factory argument for the s3 write call sites
/// (uploads, physical/copy, transfer — ADR-0004 Slice 5): the
/// [`crate::object_store::ObjectStoreFactory`] `Arc` when the
/// `s3` feature is on, `()` when off (mirrors
/// [`crate::worker::WorkerFactory`], so every call site compiles
/// in both feature states).
#[cfg(feature = "s3")]
pub(crate) type WriteFactory = Arc<crate::object_store::ObjectStoreFactory>;
/// Factory argument for the write paths (feature-off form: no
/// store exists, every s3 arm stays fail-closed).
#[cfg(not(feature = "s3"))]
pub(crate) type WriteFactory = ();

const MAX_LOGIN_ATTEMPTS: u32 = 5;
const LOGIN_WINDOW: Duration = Duration::from_secs(60);
const LOGIN_MAX_KEYS: usize = 1024;

// ---- login rate limiting (bounded memory) ----

#[derive(Debug, Clone, Copy)]
struct AttemptWindow {
    start: Instant,
    count: u32,
}

#[derive(Debug, Default)]
struct LoginState {
    attempts: HashMap<String, AttemptWindow>,
}

/// Fixed-window login limiter keyed by TCP peer IP and by lower-cased
/// account. The map is bounded (`LOGIN_MAX_KEYS`); expired windows are
/// pruned on every call and the oldest window is evicted when full, so
/// memory cannot grow unboundedly under attack. Only failed verifications
/// are recorded; a success clears the account bucket.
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

    /// `Some(retry_after_secs)` when the login must be refused before the
    /// expensive password check.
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

// ---- SSE connection caps (bounded long-lived streams) ----
// Mutex-guarded counters + a drop guard beat semaphores here: acquisition
// is one lock with no await (over cap is an immediate 429, never a wait),
// the check-then-increment is atomic, and live counts stay observable at
// debug for leak tests. Per-user semaphores would need a dynamic permit
// map with the same zero-entry cleanup and no readable counts.

#[derive(Debug, Default)]
struct SseCounts {
    global: usize,
    per_user: HashMap<i64, usize>,
}

#[derive(Debug, Default)]
pub(crate) struct SseCounters {
    inner: Mutex<SseCounts>,
}

/// RAII reservation for one live SSE stream: acquisition bumps the global
/// and per-user counters; drop releases both. Holding the guard in the
/// producer task makes every exit path — client disconnect, lifetime
/// expiry, disabled-user break, send failure — release the slot with no
/// per-path bookkeeping.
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
    // Usernames are capped at 64 chars at creation (CLI `user_add`),
    // so truncating the limiter key there is the identity for every
    // real account and bounds the key size for hostile oversized
    // names (a 2MB username must not become a 2MB map key in a
    // 1024-entry limiter). Colliding hostile prefixes share one
    // throttle bucket, which fails closed.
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
    /// Explicit, loud opt-in for HTTP Basic over plain HTTP on a trusted
    /// LAN (`allow_basic_over_http_lan` in config). OPDS Basic is allowed
    /// when `https_enforced` (TLS terminated externally) or when this
    /// LAN flag is set; otherwise Basic is refused with 401 (see
    /// `crate::opds`).
    pub(crate) allow_basic_over_http_lan: bool,
    /// Roots under which non-admins may create private collections
    /// (`allowed_roots` in config, plan §2.1/§14.5). Empty means
    /// non-admins cannot create any collection (403); admins may use
    /// a free-form path.
    pub(crate) allowed_roots: Vec<PathBuf>,
    pub(crate) sse_max_connections: u32,
    pub(crate) sse_max_connections_per_user: u32,
    /// Isolated reader origin (`reader_base_url` in config, plan §12).
    /// `None`/empty means the warned same-origin dev fallback. Carried
    /// here (not read from env per-request) so `GET /reader-config`
    /// reports exactly what the process was started with, and tests can
    /// set it via [`AppState::with_reader_base_url`].
    pub(crate) reader_base_url: Option<String>,
    /// App origin (`base_url` in config) for the reader origin's
    /// `frame-ancestors` (plan §12): when set to an `http(s)` origin,
    /// only that origin may frame the reader; unset/invalid falls back
    /// to `'self'` (documented same-config case — the operator should
    /// set `base_url` when serving app and reader from distinct hosts
    /// behind a proxy, plan §14.7). Wired at startup, set directly in
    /// tests via [`AppState::with_base_url`].
    pub(crate) base_url: Option<String>,
    /// Managed-upload size cap in bytes (`max_upload_bytes` in
    /// config, plan §12 item 5). Carried here (not read from env
    /// per-request) so the handler enforces exactly what the
    /// process was started with; tests override via
    /// [`AppState::with_upload_limits`].
    pub(crate) max_upload_bytes: u64,
    /// Uploads destination collection NAME (`uploads_collection` in
    /// config). `None` means "first writable managed collection
    /// for the caller" (see `crate::upload_import`).
    pub(crate) uploads_collection: Option<String>,
    /// Local embedding provider for `/api/v1/search/text` semantic and
    /// hybrid modes (Phase B). `None` when embeddings are disabled:
    /// FTS-only behaviour, byte-identical to Phase A. Wired at startup
    /// from `AppConfig::embeddings`; tests inject the deterministic
    /// [`lgl_embed::MockProvider`] via `with_embedder`.
    pub(crate) embedder: Option<Arc<dyn lgl_embed::EmbeddingProvider>>,
    sse_counters: Arc<SseCounters>,
    login_guard: Arc<LoginGuard>,
    /// Test-only provider origin override (a local mirror URL the
    /// contract tests serve recorded fixtures from). `#[cfg(test)]`,
    /// so production builds have no such field and cannot redirect
    /// provider traffic; config exposes no knob.
    #[cfg(test)]
    pub(crate) test_provider_base: Option<String>,
    /// S3 object-store factory (ADR-0004 D6, Slice 3; `s3` feature
    /// only): built once at startup from `AppConfig.s3`, resolves
    /// one client per collection location per request. Feature-off
    /// builds have no such field and the s3 read path keeps the
    /// Slice 1 fail-closed 503 (byte-identical behaviour).
    #[cfg(feature = "s3")]
    pub(crate) object_store_factory: Arc<crate::object_store::ObjectStoreFactory>,
    /// Opt-in presigned downloads (Slice 7): when `true`, s3
    /// downloads answer 302 to a short-lived presigned URL
    /// (S3 serves the bytes); local collections never redirect.
    /// Default `false` — the proxied path, byte-identical. Wired
    /// from `AppConfig.s3` at startup
    /// ([`AppState::with_presigned_settings`]); the feature label
    /// does not gate the flag itself (only its s3 use does), so
    /// both feature states carry the same fields.
    pub(crate) presigned_downloads: bool,
    /// Presigned-URL lifetime in seconds (Slice 7, default 300).
    /// A captured URL replays until expiry even after logout; the
    /// TTL is the revocation bound.
    pub(crate) presigned_ttl_secs: u64,
}

impl AppState {
    /// Skeleton state without a database (readiness probes / health only).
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

    /// OPDS HTTP Basic shares the login rate limiter (per-IP and
    /// per-account, bounded map). Only Basic failures/successes go
    /// through these; bearer-token and cookie requests never touch the
    /// limiter.
    pub(crate) fn login_guard_check(&self, ip: &str, account: &str) -> Option<u64> {
        self.login_guard.check(ip, account)
    }

    pub(crate) fn login_guard_record_failure(&self, ip: &str, account: &str) {
        self.login_guard.record_failure(ip, account);
    }

    pub(crate) fn login_guard_record_success(&self, account: &str) {
        self.login_guard.record_success(account);
    }

    /// Override the SSE connection caps. Tests use small caps to trip
    /// the 429; the server wires the `AppConfig` values at startup.
    pub fn with_sse_caps(mut self, max_connections: u32, max_per_user: u32) -> Self {
        self.sse_max_connections = max_connections;
        self.sse_max_connections_per_user = max_per_user;
        self.sse_counters = Arc::new(SseCounters::default());
        self
    }

    /// Override the isolated reader origin. The server wires the
    /// `AppConfig::reader_base_url` at startup; tests set it directly
    /// to prove both `reader-config` modes without env manipulation.
    pub fn with_reader_base_url(mut self, reader_base_url: Option<String>) -> Self {
        self.reader_base_url = reader_base_url;
        self
    }

    /// Override the app origin (reader `frame-ancestors`). The server
    /// wires `AppConfig::base_url` at startup; tests set it directly.
    pub fn with_base_url(mut self, base_url: Option<String>) -> Self {
        self.base_url = base_url;
        self
    }

    /// Override the upload size cap + destination collection name.
    /// The server wires the `AppConfig` values at startup; tests set
    /// a small cap to trip the 413 and a named collection to probe
    /// the 404/400 destination matrix.
    pub fn with_upload_limits(
        mut self,
        max_upload_bytes: u64,
        uploads_collection: Option<String>,
    ) -> Self {
        self.max_upload_bytes = max_upload_bytes;
        self.uploads_collection = uploads_collection;
        self
    }

    /// Wire the S3 factory from `AppConfig.s3` (Slice 3): region /
    /// endpoint / path-style defaults for per-collection clients.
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

    /// Wire the presigned-download opt-in (Slice 7) from
    /// `AppConfig.s3` (`presigned_downloads` /
    /// `presigned_ttl_secs`). Unconditional (both feature states):
    /// the flag is inert without the `s3` feature and the store.
    pub fn with_presigned_settings(mut self, enabled: bool, ttl_secs: u64) -> Self {
        self.presigned_downloads = enabled;
        self.presigned_ttl_secs = ttl_secs;
        self
    }

    /// Test-only store override (the counting fake): every
    /// collection lookup returns this store regardless of overrides.
    #[cfg(all(feature = "s3", test))]
    pub fn with_test_object_store(mut self, store: Arc<dyn lgl_s3::ObjectStore>) -> Self {
        let factory = crate::object_store::ObjectStoreFactory::new(lgl_s3::StoreConfig::default())
            .with_test_store(store);
        self.object_store_factory = Arc::new(factory);
        self
    }

    /// The object store for one collection row's location
    /// (`s3_region`/`s3_endpoint` win over `[s3]`).
    #[cfg(feature = "s3")]
    pub(crate) async fn object_store_for(
        &self,
        region: Option<&str>,
        endpoint: Option<&str>,
    ) -> Result<Arc<dyn lgl_s3::ObjectStore>, lgl_s3::ObjectStoreError> {
        self.object_store_factory.store_for(region, endpoint).await
    }

    /// The write-path factory handle (ADR-0004 Slice 5): the
    /// [`crate::state::WriteFactory`] alias — the factory `Arc`
    /// when the `s3` feature is on, `()` when off, so callers can
    /// name one parameter type across feature states.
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

    /// Override the embedding provider (search text semantic/hybrid).
    /// The server wires `AppConfig::embeddings` via
    /// [`crate::main`-equivalent startup code]; tests inject
    /// `MockProvider` so semantic searches never need a real model.
    pub fn with_embedder(
        mut self,
        embedder: Option<Arc<dyn lgl_embed::EmbeddingProvider>>,
    ) -> Self {
        self.embedder = embedder;
        self
    }

    /// Provider origin for this process: the test mirror when tests set
    /// one (a local `http://127.0.0.1:…` fixture server), otherwise the
    /// production Open Library HTTPS origin. Production builds have no
    /// override field, so this is always the production origin there.
    pub(crate) fn provider_base(&self) -> String {
        #[cfg(test)]
        if let Some(base) = &self.test_provider_base {
            return base.clone();
        }
        crate::providers::openlibrary::OPENLIBRARY_BASE.to_string()
    }

    /// Reserve one live SSE stream for `user_id` (`None` when either cap
    /// is reached — the caller answers 429 without touching the DB).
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

    /// Live `(global, per-user)` stream counts for `user_id` (tests
    /// only — production exposes the same numbers via debug logs, never
    /// via HTTP).
    #[cfg(test)]
    pub(crate) fn sse_counts(&self, user_id: i64) -> (usize, usize) {
        let counts = self.sse_counters.inner.lock().expect("sse counters lock");
        (
            counts.global,
            counts.per_user.get(&user_id).copied().unwrap_or(0),
        )
    }
}
