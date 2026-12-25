//! Backend wiring: data directory, runtime, database open, jobs handler.

use crate::Cli;
use lgl_jobs::{HandlerError, JobHandler, JobOutcome};
use lgl_scanner::{ScanOutcome, ScanPhase, ScanProgress, scan_progress_step};
use lgl_storage::{Db, JobRow};
use std::path::PathBuf;
use std::sync::Arc;

pub(crate) fn data_dir(cli: &Cli) -> PathBuf {
    if let Some(d) = &cli.data_dir {
        return d.clone();
    }
    if let Ok(v) = std::env::var("LGL_DATA_DIR") {
        return PathBuf::from(v);
    }
    PathBuf::from("./data")
}

pub(crate) fn rt() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio runtime")
}

pub(crate) fn open_db(dir: &PathBuf) -> anyhow::Result<lgl_storage::Db> {
    if let Some(parent) = dir.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::create_dir_all(dir)?;
    Ok(rt().block_on(lgl_storage::Db::open(&dir.join("db.sqlite")))?)
}

#[derive(Debug)]
pub(crate) struct CliHandler {
    pub(crate) db: Db,
    pub(crate) data_dir: PathBuf,
}

impl JobHandler for CliHandler {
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
                    progress: Some(Arc::new(move |p: ScanProgress| {
                        let step = scan_progress_step(p.total);
                        if p.done == 0 || p.phase == ScanPhase::Done || p.done.is_multiple_of(step)
                        {
                            match &p.current {
                                Some(cur) => eprintln!(
                                    "scan {progress_collection}: {}/{} {} {cur}",
                                    p.done, p.total, p.phase
                                ),
                                None => eprintln!(
                                    "scan {progress_collection}: {}/{} {}",
                                    p.done, p.total, p.phase
                                ),
                            }
                        }
                    })),
                    ..Default::default()
                };
                // S3 scan store (feature only): same factory-
                // identical construction + D4 check as
                // `scan_inline` (queued scans behave like inline).
                #[cfg(feature = "s3")]
                if let Some(store) = crate::cmd_helpers::s3_store_for(&self.db, &collection)
                    .await
                    .map_err(|e| HandlerError::permanent(e.to_string()))?
                {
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
            "suggest_merges" => {
                self.db
                    .generate_merge_suggestions()
                    .await
                    .map_err(|e| HandlerError::retry(e.to_string()))?;
                Ok(JobOutcome::Done)
            }
            other => Err(HandlerError::permanent(format!(
                "unsupported kind: {other}"
            ))),
        }
    }
}
