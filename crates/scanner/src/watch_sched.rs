use super::{Batch, WatchOptions, Watcher, handle_stable_batch, should_rescan};
use lgl_storage::Db;
use notify::RecursiveMode;
use notify_debouncer_mini::{DebounceEventResult, DebouncedEventBatch};
use std::path::{Path, PathBuf};
use std::time::Duration;

impl Watcher {
    /// Watch `collection` until `shutdown` flips to `true` (or its sender
    /// drops), scanning on filesystem batches and on the optional scheduled
    /// interval. Setup failures (unknown collection, unwatchable root)
    /// return `Err`; transient per-scan failures are logged and survived
    /// (the next batch or tick retries).
    pub async fn run(
        db: Db,
        collection: String,
        opts: WatchOptions,
        mut shutdown: tokio::sync::watch::Receiver<bool>,
    ) -> anyhow::Result<()> {
        let coll = db.get_collection_by_name(&collection).await?;
        let Some(root_path) = coll.root_path.as_deref() else {
            anyhow::bail!("{}", crate::scan::missing_root_warning(&coll, "watched"));
        };
        let root = PathBuf::from(root_path);
        let settle = Duration::from_secs(opts.settle_secs);
        // Events inside the collection are filtered on paths relative to the
        // root. If the cache lives under the root it is compared in that
        // same relative form; otherwise it is a directory no event can be
        // under and the value never matches.
        let cache_for_filter: PathBuf = match opts.cache_dir.strip_prefix(&root) {
            Ok(relative) => relative.to_path_buf(),
            Err(_) => opts.cache_dir.clone(),
        };
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Batch>();
        let mut debouncer = notify_debouncer_mini::new_debouncer(
            settle,
            move |res: DebounceEventResult| match res {
                Ok(DebouncedEventBatch::Events(events)) => {
                    let _ = tx.send(Batch::Paths(events.into_iter().map(|e| e.path).collect()));
                }
                Ok(DebouncedEventBatch::Rescan) => {
                    let _ = tx.send(Batch::Rescan);
                }
                Ok(_) => {}
                Err(e) => eprintln!("watch: debouncer error: {e:?}"),
            },
        )?;
        debouncer.watcher().watch(&root, RecursiveMode::Recursive)?;
        let rescan_desc = match opts.rescan_every_hours {
            Some(h) if h > 0 => format!("every {h}h"),
            _ => "off".to_string(),
        };
        eprintln!(
            "watch: watching collection '{collection}' at {} (settle {}s, scheduled rescan {rescan_desc})",
            root.display(),
            opts.settle_secs,
        );
        let mut interval = opts
            .rescan_every_hours
            .filter(|h| *h > 0)
            .map(|h| tokio::time::interval(Duration::from_secs(h.saturating_mul(3600))));
        if let Some(iv) = interval.as_mut() {
            // Skip the immediate first tick: an hourly rescan must not scan
            // the instant the watcher starts.
            iv.tick().await;
        }
        while !*shutdown.borrow() {
            tokio::select! {
                biased;
                changed = shutdown.changed() => {
                    match changed {
                        Ok(()) => {}
                        Err(_) => break,
                    }
                    if *shutdown.borrow() {
                        break;
                    }
                }
                batch = rx.recv() => {
                    let Some(batch) = batch else {
                        eprintln!("watch: event channel closed; stopping");
                        break;
                    };
                    let trigger = match batch {
                        Batch::Rescan => true,
                        Batch::Paths(paths) => {
                            let relative: Vec<PathBuf> = paths
                                .iter()
                                .map(|p| {
                                    p.strip_prefix(&root)
                                        .map(|r| r.to_path_buf())
                                        .unwrap_or_else(|_| p.clone())
                                })
                                .collect();
                            should_rescan(&relative, &cache_for_filter)
                        }
                    };
                    if trigger {
                        scan_and_log(&db, &collection, &opts.cache_dir, "batch").await;
                    }
                }
                _ = async {
                    match interval.as_mut() {
                        Some(iv) => iv.tick().await,
                        None => std::future::pending::<tokio::time::Instant>().await,
                    }
                } => {
                    scan_and_log(&db, &collection, &opts.cache_dir, "scheduled").await;
                }
            }
        }
        Ok(())
    }
}

/// One scan with its outcome logged; errors are logged, never propagated,
/// so a watcher keeps running through transient scan failures.
async fn scan_and_log(db: &Db, collection: &str, cache_dir: &Path, via: &str) {
    match handle_stable_batch(db, collection, cache_dir).await {
        Ok(rep) => eprintln!(
            "watch: {via} scan '{collection}': {:?} gen={} added={} updated={} moved={} restored={} missing={} warnings={}",
            rep.outcome,
            rep.generation,
            rep.added,
            rep.updated,
            rep.moved,
            rep.restored,
            rep.missing,
            rep.warnings.len(),
        ),
        Err(e) => eprintln!("watch: {via} scan '{collection}' failed: {e}"),
    }
}
