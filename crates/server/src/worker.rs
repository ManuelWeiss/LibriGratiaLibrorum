//! Server background worker: `scan_collection` + `reindex` +
//! `move_files` + `suggest_merges`.
//!
//! The scan + reindex handler mirrors
//! `crates/cli/src/backend.rs` `CliHandler::handle` (same payload
//! parsing, same `ScanOptions` with `cache_dir = data_dir/cache`,
//! same retry-on-incomplete-scan rule). It is a separate
//! server-side struct because the server must not depend on the CLI
//! crate (wrong dependency direction). Reference transfer
//! (`move_files`) is server-only: the CLI worker takes kinds from
//! args and is untouched by this change.
//!
//! Wake mechanism: `crates/jobs` exposes no external wake/`Notify` for
//! the worker loop (its `Notify` is heartbeat-internal to
//! `Worker::run_once`), so the loop below is a 5s sleep-poll — the
//! task-prescribed fallback. Known limitation: the spawned task has
//! no graceful-shutdown wiring (no cancellation token / `JoinHandle`
//! await on listener shutdown); it lives until the process exits,
//! and a job claimed at shutdown is recovered by the next startup's
//! `recover_crashed`.
use std::path::PathBuf;
use std::time::{Duration, Instant};

use lgl_jobs::{HandlerError, JobHandler, JobOutcome, Worker};
use lgl_scanner::{ScanOutcome, ScanPhase, ScanProgress, scan_progress_step};
use lgl_storage::{Db, JobRow};
use std::sync::Arc;

/// Lease for a claimed job, mirroring the CLI worker default
/// (`WorkerCmd::Run --lease-secs`, 300s).
const LEASE_SECS: i64 = 300;

/// Poll interval when no job is claimable. See module docs: there
/// is no jobs-crate wake mechanism to wait on instead.
const POLL_INTERVAL: std::time::Duration = std::time::Duration::from_secs(5);

/// Minimum interval between outbox prunes. The last-run timestamp is
/// in-memory only: a restart resets it, so the first loop iteration
/// after startup prunes immediately.
const PRUNE_INTERVAL: Duration = Duration::from_secs(60 * 60);

/// Whether an outbox prune is due: always on the first run
/// (`last_run = None`), then at most once per [`PRUNE_INTERVAL`].
pub(crate) fn prune_due(last_run: Option<Instant>, now: Instant) -> bool {
    match last_run {
        None => true,
        Some(t) => now.duration_since(t) >= PRUNE_INTERVAL,
    }
}

/// Factory argument for [`ServerHandler`] (ADR-0004, Slice 4):
/// the `Arc` when the `s3` feature is on, `()` when off, so
/// [`spawn_worker`] keeps one signature across feature states.
#[cfg(feature = "s3")]
pub(crate) type WorkerFactory = std::sync::Arc<crate::object_store::ObjectStoreFactory>;
/// Factory argument for [`ServerHandler`] (feature-off form).
#[cfg(not(feature = "s3"))]
pub(crate) type WorkerFactory = ();

/// Test-only factory for `ServerHandler` fixtures (feature on:
/// default-config factory; feature off: the `()` form).
#[cfg(test)]
#[allow(clippy::unused_unit)]
pub(crate) fn test_factory() -> WorkerFactory {
    #[cfg(feature = "s3")]
    {
        std::sync::Arc::new(crate::object_store::ObjectStoreFactory::new(
            lgl_s3::StoreConfig::default(),
        ))
    }
    #[cfg(not(feature = "s3"))]
    {
        ()
    }
}

/// Server-side job handler. Handles exactly the two kinds the CLI
/// worker handles; anything else is a permanent error (never a
/// retry loop on a kind this worker can never do).
#[derive(Debug)]
pub(crate) struct ServerHandler {
    pub(crate) db: Db,
    pub(crate) data_dir: PathBuf,
    /// Local embedding provider for scan hooks (Phase B); `None` when
    /// embeddings are disabled (Phase A behaviour).
    pub(crate) embedder: Option<std::sync::Arc<dyn lgl_embed::EmbeddingProvider>>,
    /// Object-store factory for s3 scans (feature only).
    /// Feature-off the field is never read (reads are cfg'd).
    #[allow(dead_code)]
    pub(crate) object_store_factory: WorkerFactory,
}

impl JobHandler for ServerHandler {
    async fn handle(&self, job: &JobRow) -> Result<JobOutcome, HandlerError> {
        match job.kind.as_str() {
            "scan_collection" => {
                let v: serde_json::Value = serde_json::from_str(&job.payload_json)
                    .map_err(|e| HandlerError::permanent(format!("bad payload: {e}")))?;
                let collection = v
                    .get("collection")
                    .and_then(|c| c.as_str())
                    .ok_or_else(|| HandlerError::permanent("missing collection"))?
                    .to_string();
                let deep = v.get("deep").and_then(|d| d.as_bool()).unwrap_or(false);
                let progress_collection = collection.clone();
                #[allow(unused_mut)]
                let mut opts = lgl_scanner::ScanOptions {
                    deep,
                    cache_dir: self.data_dir.join("cache"),
                    embedder: self.embedder.clone(),
                    progress: Some(Arc::new(move |p: ScanProgress| {
                        let step = scan_progress_step(p.total);
                        if p.done == 0 || p.phase == ScanPhase::Done || p.done.is_multiple_of(step)
                        {
                            tracing::info!(
                                collection = %progress_collection,
                                done = p.done,
                                total = p.total,
                                phase = %p.phase,
                                current = p.current.as_deref().unwrap_or(""),
                                "scan progress"
                            );
                        }
                    })),
                    ..Default::default()
                };
                // S3 scan store (feature only): queued scans get
                // the same factory-resolved store as inline scans
                // and the CLI worker. Unknown collections keep
                // their scan error path below.
                #[cfg(feature = "s3")]
                if let Ok(coll) = self.db.get_collection_by_name(&collection).await
                    && coll.backend == "s3"
                {
                    let store = self
                        .object_store_factory
                        .store_for(coll.s3_region.as_deref(), coll.s3_endpoint.as_deref())
                        .await
                        .map_err(|e| HandlerError::retry(format!("scan store: {e}")))?;
                    opts.s3_store = Some(store);
                }
                let rep = lgl_scanner::scan_collection(&self.db, &collection, &opts)
                    .await
                    .map_err(|e| HandlerError::retry(e.to_string()))?;
                if matches!(rep.outcome, ScanOutcome::Aborted | ScanOutcome::Failed) {
                    Err(HandlerError::retry(format!(
                        "scan did not complete: {:?}",
                        rep.outcome
                    )))
                } else {
                    Ok(JobOutcome::Done)
                }
            }
            "reindex" => {
                self.db
                    .reindex_fts()
                    .await
                    .map_err(|e| HandlerError::retry(e.to_string()))?;
                Ok(JobOutcome::Done)
            }
            "move_files" => {
                crate::physical::run_move_files_job(
                    &self.db,
                    &job.payload_json,
                    &self.object_store_factory,
                )
                .await
            }
            "suggest_merges" => {
                let count = self
                    .db
                    .generate_merge_suggestions()
                    .await
                    .map_err(|e| HandlerError::retry(e.to_string()))?;
                tracing::info!(groups = count, "suggestion generation");
                Ok(JobOutcome::Done)
            }
            other => Err(HandlerError::permanent(format!(
                "unsupported kind: {other}"
            ))),
        }
    }
}

/// Spawn the background worker loop. Called only from `main`
/// (real server startup), never from `AppState` construction:
/// spawning it in state would make every in-process test fixture
/// run a claim loop against its scratch DB and race assertions
/// that enqueue jobs and expect them to stay `queued`.
pub(crate) fn spawn_worker(
    db: Db,
    data_dir: PathBuf,
    outbox_retention_days: u32,
    embedder: Option<std::sync::Arc<dyn lgl_embed::EmbeddingProvider>>,
    object_store_factory: WorkerFactory,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        // Startup recovery mirrors the CLI worker (`worker_run`):
        // jobs whose previous worker died un-heartbeated go back
        // to `queued` instead of stranding as `running`.
        if let Err(e) = db.recover_crashed().await {
            tracing::warn!(error = %e, "worker recover_crashed failed");
        }
        let handler = ServerHandler {
            db: db.clone(),
            data_dir,
            embedder,
            object_store_factory,
        };
        let prune_db = db.clone();
        let worker = Worker::new(
            db,
            vec![
                "scan_collection".to_string(),
                "reindex".to_string(),
                "move_files".to_string(),
                "suggest_merges".to_string(),
            ],
            LEASE_SECS,
            handler,
        );
        let mut last_prune: Option<Instant> = None;
        loop {
            let now = Instant::now();
            if prune_due(last_prune, now) {
                last_prune = Some(now);
                match prune_db.prune_outbox(outbox_retention_days).await {
                    Ok(pruned) => tracing::info!(pruned, "outbox prune"),
                    Err(e) => tracing::warn!(error = %e, "outbox prune failed"),
                }
            }
            match worker.run_until_idle().await {
                Ok(n) if n > 0 => tracing::info!(processed = n, "worker drained jobs"),
                Ok(_) => {}
                Err(e) => tracing::warn!(error = %e, "worker run_until_idle failed"),
            }
            tokio::time::sleep(POLL_INTERVAL).await;
        }
    })
}
