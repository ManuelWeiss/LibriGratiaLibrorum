//! Collection watcher helper.

use lgl_scanner::watch::{WatchOptions, Watcher};
use lgl_storage::Db;
use std::path::Path;

pub(crate) async fn watch_cmd(
    db: &Db,
    data_dir: &Path,
    collection: &str,
    settle_secs: u64,
    rescan_every_hours: Option<u64>,
) -> anyhow::Result<()> {
    if !(1..=300).contains(&settle_secs) {
        anyhow::bail!("--settle-secs must be between 1 and 300, got {settle_secs}");
    }
    let rescan = match rescan_every_hours {
        Some(0) | None => None,
        Some(h) if h <= 168 => Some(h),
        Some(h) => anyhow::bail!("--rescan-every-hours must be between 1 and 168, got {h}"),
    };
    let opts = WatchOptions {
        settle_secs,
        rescan_every_hours: rescan,
        cache_dir: data_dir.join("cache"),
    };
    let (tx, rx) = tokio::sync::watch::channel(false);
    let mut handle = tokio::spawn(Watcher::run(db.clone(), collection.to_string(), opts, rx));
    tokio::select! {
        _ = wait_for_shutdown_signal() => {
            let _ = tx.send(true);
            handle.await??;
            println!("watch stopped");
        }
        res = &mut handle => {
            // The watcher finished before any signal (e.g. an unknown
            // collection): propagate its error instead of waiting for a
            // shutdown that will never arrive.
            res??;
        }
    }
    Ok(())
}

async fn wait_for_shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut term = match signal(SignalKind::terminate()) {
            Ok(s) => s,
            Err(_) => {
                let _ = tokio::signal::ctrl_c().await;
                return;
            }
        };
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = term.recv() => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}
