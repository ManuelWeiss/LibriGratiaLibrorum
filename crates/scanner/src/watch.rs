//! Notify-based collection watcher plus scheduled rescans.
//!
//! This module only *triggers* [`scan_collection`]; the scanner remains the
//! single owner of every on-disk decision (which extensions to parse, when a
//! file is complete, when to mark files missing). A watcher batch therefore
//! carries no file semantics: any event that is not ignored below causes one
//! full, generation-guarded scan of the collection.
//!
//! Two mechanisms keep a scanned collection fresh:
//! 1. `notify-debouncer-mini` events on the collection root, debounced by
//!    `WatchOptions.settle_secs`. `DebouncedEventBatch::Rescan` (events the
//!    backend missed) scans unconditionally; `Events` batches are filtered
//!    by [`should_rescan`] first. Paths handed to [`should_rescan`] are made
//!    relative to the collection root, so hidden components *above* the root
//!    (for example a `.tmp` parent under `/tmp`) never poison the filter.
//! 2. An optional `tokio::time::interval` tick that scans every
//!    `WatchOptions.rescan_every_hours` hours (a filesystem safety net for
//!    backends where notify cannot see every change).
//!
//! Accepted behaviour: a file caught mid-copy can scan as `Incomplete`,
//! `CompletedWithWarnings` or `Failed`. Nothing is marked missing unless a
//! scan reports `Completed`, so the next event (or the next scheduled tick)
//! heals the file. No size-stability wait is added; the settle debounce is
//! the stabilisation mechanism.
//!
//! Readonly collections are watched exactly like managed ones: watching
//! never writes into the tree, and `scan_collection` only marks files
//! missing on a `Completed` outcome, so no special-casing is needed.
//!
//! Logs go through `eprintln` (no tracing dependency in this crate).
//! Log lines never contain file contents.

use super::{ScanOptions, ScanReport, scan_collection};
use libris_storage::Db;
use notify::RecursiveMode;
use notify_debouncer_mini::{DebounceEventResult, DebouncedEventBatch};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Watcher configuration.
#[derive(Debug, Clone)]
pub struct WatchOptions {
    /// Debounce/settle delay before a batch of filesystem events is acted on.
    pub settle_secs: u64,
    /// Optional periodic full rescan interval, in hours. `None` disables it
    /// (`Some(0)` passed to [`Watcher::run`] is treated the same way).
    pub rescan_every_hours: Option<u64>,
    /// Scanner cover cache directory; events inside it are ignored. Callers
    /// should use the same path form as the watched events (matching
    /// absolute/relative, rooted/relative) for the prefix to compare.
    pub cache_dir: PathBuf,
}

impl Default for WatchOptions {
    fn default() -> Self {
        Self {
            settle_secs: 5,
            rescan_every_hours: None,
            cache_dir: PathBuf::from("./data/cache"),
        }
    }
}

/// Pure event-path filter: does any path in `paths` warrant a rescan?
///
/// Ignored (return `false` for the path, never trigger a scan alone):
/// - paths under `cache_dir` (the path itself included; an empty
///   `cache_dir` ignores nothing),
/// - paths with any component starting with `.` (hidden files/dirs),
/// - temp/partial leaf names: `*.part`, `*.tmp`, `*.libris-tmp-*`
///   (case-insensitive).
///
/// Everything else triggers a rescan, whatever the extension or event kind:
/// the scanner, not the watcher, decides what is a book. An empty batch
/// rescans nothing. Relative and absolute paths are handled by plain
/// component-wise comparison; `Watcher::run` passes root-relative paths.
pub fn should_rescan(paths: &[PathBuf], cache_dir: &Path) -> bool {
    paths.iter().any(|p| path_triggers(p, cache_dir))
}

fn path_triggers(path: &Path, cache_dir: &Path) -> bool {
    if !cache_dir.as_os_str().is_empty() && path.starts_with(cache_dir) {
        return false;
    }
    if path.components().any(|c| match c {
        std::path::Component::Normal(os) => os.to_string_lossy().starts_with('.'),
        _ => false,
    }) {
        return false;
    }
    let name = match path.file_name().map(|n| n.to_string_lossy().to_lowercase()) {
        Some(n) => n,
        None => return true,
    };
    !(name.ends_with(".part") || name.ends_with(".tmp") || name.contains(".libris-tmp-"))
}

/// Run one non-deep [`scan_collection`] for `collection`.
///
/// Both the watcher and the scheduled rescan funnel through this so a batch
/// is never "clever": the scan is generation-guarded and idempotent, and
/// transient failures (e.g. lock contention with a concurrent scan) surface
/// as `Err` for the caller to log and tolerate.
pub async fn handle_stable_batch(
    db: &Db,
    collection: &str,
    cache_dir: &Path,
) -> anyhow::Result<ScanReport> {
    // Fail fast (and with collection-scoped context) on an unknown name;
    // scan_collection re-resolves it internally before scanning.
    let _ = db.get_collection_by_name(collection).await?;
    let opts = ScanOptions {
        deep: false,
        cache_dir: cache_dir.to_path_buf(),
        ..Default::default()
    };
    Ok(scan_collection(db, collection, &opts).await?)
}

/// Stateless collection watcher. See the module docs for the two
/// freshness mechanisms and the accepted mid-copy behaviour.
#[derive(Debug)]
pub struct Watcher;

/// One debounced delivery from `notify-debouncer-mini`.
enum Batch {
    /// Filesystem events whose paths should be filtered before scanning.
    Paths(Vec<PathBuf>),
    /// The backend missed events; scan without path filtering.
    Rescan,
}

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
        let root = PathBuf::from(&coll.root_path);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ScanOutcome;
    use libris_core::CollectionMode;

    #[test]
    fn empty_batch_never_rescans() {
        assert!(!should_rescan(&[], Path::new("/data/cache")));
        assert!(!should_rescan(&[], Path::new("")));
    }

    #[test]
    fn ordinary_paths_trigger_rescan() {
        let cache = Path::new("/data/cache");
        // Any extension (or none): the scanner owns that decision.
        let cases = [
            "/lib/book.epub",
            "/lib/notes.txt",
            "/lib/no-extension",
            "/lib/sub/dir/book.mobi",
            "book.epub",
            "./book.epub",
            "../book.epub",
            "/lib/book.epub.",
            "/lib/book",
        ];
        for case in cases {
            assert!(
                should_rescan(&[PathBuf::from(case)], cache),
                "{case} should trigger a rescan"
            );
        }
    }

    #[test]
    fn cache_dir_events_are_ignored() {
        let cache = Path::new("/data/cache");
        assert!(!should_rescan(
            &[PathBuf::from("/data/cache/cover.png")],
            cache
        ));
        // The cache directory itself counts as under itself.
        assert!(!should_rescan(&[PathBuf::from("/data/cache")], cache));
        // A sibling sharing a name prefix is not under the cache.
        assert!(should_rescan(
            &[PathBuf::from("/data/cache2/book.epub")],
            cache
        ));
        // Relative forms compare fine too (Watcher passes root-relative).
        assert!(!should_rescan(
            &[PathBuf::from("cache/cover.png")],
            Path::new("cache")
        ));
        assert!(should_rescan(
            &[PathBuf::from("other/book.epub")],
            Path::new("cache")
        ));
        // Empty cache_dir ignores nothing.
        assert!(should_rescan(
            &[PathBuf::from("/lib/book.epub")],
            Path::new("")
        ));
        // Anything else in the batch still triggers.
        assert!(should_rescan(
            &[
                PathBuf::from("/data/cache/x.png"),
                PathBuf::from("/lib/book.epub"),
            ],
            cache
        ));
    }

    #[test]
    fn hidden_components_are_ignored() {
        let cache = Path::new("/data/cache");
        let hidden = [
            "/lib/.hidden/book.epub",
            "/lib/sub/.hidden/book.epub",
            "/lib/.hidden",
            "/lib/.book.epub",
            ".git/config",
            "sub/.config/x",
            // Literal rule: any component, including the root itself.
            "/.lib/book.epub",
        ];
        for case in hidden {
            assert!(
                !should_rescan(&[PathBuf::from(case)], cache),
                "{case} should be ignored"
            );
        }
        // Parent-dir components are navigation, not hidden components.
        assert!(should_rescan(
            &[PathBuf::from("/lib/../lib/book.epub")],
            cache
        ));
        // A dot inside (not at the start of) a component is not hidden.
        assert!(should_rescan(
            &[PathBuf::from("/lib/sub.dir/book.epub")],
            cache
        ));
    }

    #[test]
    fn temp_names_are_ignored() {
        let cache = Path::new("/data/cache");
        let temp = [
            "/lib/book.epub.part",
            "/lib/book.tmp",
            "/lib/book.libris-tmp-12345",
            "/lib/book.libris-tmp-abc.epub",
            "/lib/BOOK.PART",
            "/lib/Book.TMP",
            "/lib/Book.Libris-TMP-1",
            "/lib/.libris-tmp-1",
        ];
        for case in temp {
            assert!(
                !should_rescan(&[PathBuf::from(case)], cache),
                "{case} should be ignored"
            );
        }
        // Near-misses are not temp names.
        let normal = [
            "/lib/book.partial",
            "/lib/book.stmp",
            "/lib/part",
            "/lib/tmp",
            "/lib/book.libris-tmp",
            "/lib/book.PARTX",
            // Temp-looking *directory* with a normal file inside.
            "/lib/dir.tmp/book.epub",
        ];
        for case in normal {
            assert!(
                should_rescan(&[PathBuf::from(case)], cache),
                "{case} should trigger a rescan"
            );
        }
    }

    #[test]
    fn batch_triggers_if_any_path_does() {
        let cache = Path::new("/data/cache");
        assert!(should_rescan(
            &[
                PathBuf::from("/lib/.hidden/book.epub"),
                PathBuf::from("/lib/book.epub.part"),
                PathBuf::from("/lib/book.epub"),
            ],
            cache
        ));
        assert!(!should_rescan(
            &[
                PathBuf::from("/lib/.hidden/book.epub"),
                PathBuf::from("/data/cache/cover.png"),
                PathBuf::from("/lib/book.epub.tmp"),
            ],
            cache
        ));
    }

    /// Minimal valid EPUB so `scan_collection` has something to ingest.
    fn sample_epub(title: &str) -> Vec<u8> {
        let container = r#"<?xml version="1.0"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles>
</container>"#;
        let opf = format!(
            r#"<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="id">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:title>{title}</dc:title>
    <dc:creator>Author</dc:creator>
    <dc:language>en</dc:language>
  </metadata>
  <manifest><item id="t" href="t.xhtml" media-type="application/xhtml+xml"/></manifest>
  <spine><itemref idref="t"/></spine>
</package>"#
        );
        let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for (name, data) in [
            ("mimetype", "application/epub+zip".as_bytes()),
            ("META-INF/container.xml", container.as_bytes()),
            ("OEBPS/content.opf", opf.as_bytes()),
            ("OEBPS/t.xhtml", b"<html></html>" as &[u8]),
        ] {
            w.start_file(
                name,
                zip::write::SimpleFileOptions::default()
                    .compression_method(zip::CompressionMethod::Stored),
            )
            .unwrap();
            use std::io::Write as _;
            w.write_all(data).unwrap();
        }
        w.finish().unwrap().into_inner()
    }

    async fn setup() -> (tempfile::TempDir, Db, PathBuf, PathBuf, i64) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("lib");
        std::fs::create_dir_all(&root).unwrap();
        let cache = dir.path().join("cache");
        std::fs::create_dir_all(&cache).unwrap();
        let db = Db::open(&dir.path().join("db.sqlite")).await.unwrap();
        let coll = db
            .create_collection(
                "main",
                root.to_str().unwrap(),
                CollectionMode::Readonly,
                false,
                None,
            )
            .await
            .unwrap();
        (dir, db, root, cache, coll.id)
    }

    #[tokio::test]
    async fn handle_stable_batch_bumps_generation() {
        let (_dir, db, root, cache, _id) = setup().await;
        std::fs::write(root.join("a.epub"), sample_epub("A")).unwrap();
        let first = handle_stable_batch(&db, "main", &cache).await.unwrap();
        assert_eq!(first.outcome, ScanOutcome::Completed);
        assert!(first.generation >= 1);
        assert!(first.added >= 1, "first scan should ingest a.epub");
        std::fs::write(root.join("b.epub"), sample_epub("B")).unwrap();
        let second = handle_stable_batch(&db, "main", &cache).await.unwrap();
        assert_eq!(second.outcome, ScanOutcome::Completed);
        assert!(
            second.generation > first.generation,
            "generation must bump: {} -> {}",
            first.generation,
            second.generation
        );
        assert!(second.added >= 1, "second scan should ingest b.epub");
    }

    #[tokio::test]
    async fn handle_stable_batch_rejects_unknown_collection() {
        let (_dir, db, _root, cache, _id) = setup().await;
        assert!(handle_stable_batch(&db, "ghost", &cache).await.is_err());
    }

    /// Extract `generation` from a `scan.finished` outbox payload. The
    /// payload is produced by our own scanner, so a substring scan is
    /// enough for a test helper (str::parse stops at the comma).
    fn payload_generation(payload: &str) -> Option<i64> {
        let key = "\"generation\":";
        let rest = payload[payload.find(key)? + key.len()..].trim_start();
        rest[..rest.find(',')?].parse().ok()
    }

    /// One live round-trip: run() must pick up a file created after it
    /// started (generation has to increase) and then exit on shutdown.
    /// Polls instead of sleeping fixed amounts. If notify is unavailable
    /// in some sandboxes the poll times out and this test fails loudly;
    /// the coverage must be kept (see report).
    #[tokio::test]
    async fn watcher_scans_created_file_and_shuts_down() {
        let (_dir, db, root, cache, coll_id) = setup().await;
        let base = handle_stable_batch(&db, "main", &cache).await.unwrap();
        assert_eq!(base.outcome, ScanOutcome::Completed);
        let gen0 = base.generation;

        let (tx, rx) = tokio::sync::watch::channel(false);
        let opts = WatchOptions {
            settle_secs: 1,
            rescan_every_hours: None,
            cache_dir: cache.clone(),
        };
        let handle = tokio::spawn(Watcher::run(db.clone(), "main".to_string(), opts, rx));

        let file = root.join("new.epub");
        let bytes = sample_epub("New");
        std::fs::write(&file, &bytes).unwrap();

        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        let mut last_write = tokio::time::Instant::now();
        let mut max_gen = gen0;
        loop {
            let events = db.outbox_claim(100, 60, "watch-test").await.unwrap();
            for e in &events {
                if e.topic == "scan.finished"
                    && let Some(g) = payload_generation(&e.payload_json)
                {
                    max_gen = max_gen.max(g);
                }
                db.outbox_ack(e.id).await.unwrap();
            }
            if max_gen > gen0 {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "watcher did not rescan within 20s (gen0={gen0}, max={max_gen})"
            );
            // The first write may have raced ahead of the watch registration
            // inside run(); rewrite every few seconds to force a fresh
            // event. Detection is by polling, the rewrite is only the
            // retry cadence.
            if tokio::time::Instant::now() >= last_write + Duration::from_secs(2) {
                std::fs::write(&file, &bytes).unwrap();
                last_write = tokio::time::Instant::now();
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        // The triggering scan must have actually ingested the new file.
        let files = db.list_files_by_collection(coll_id).await.unwrap();
        assert!(
            files
                .iter()
                .any(|f| f.rel_path_raw == "new.epub" && f.status == "present"),
            "new.epub should be a present file after the watcher scan"
        );

        tx.send(true).unwrap();
        let outcome = tokio::time::timeout(Duration::from_secs(5), handle)
            .await
            .expect("watcher did not exit after shutdown")
            .expect("watcher task panicked");
        assert!(outcome.is_ok(), "watcher returned an error: {outcome:?}");
    }

    #[tokio::test]
    async fn watcher_exits_immediately_when_already_shutdown() {
        let (_dir, db, _root, _cache, _id) = setup().await;
        let (tx, rx) = tokio::sync::watch::channel(true);
        drop(tx);
        // A flipped shutdown must short-circuit before any wait; a timeout
        // here means run() is not honouring the initial value.
        let done = tokio::time::timeout(
            Duration::from_secs(5),
            Watcher::run(db, "main".to_string(), WatchOptions::default(), rx),
        )
        .await
        .expect("run hung on an already-shutdown watch channel");
        assert!(done.is_ok(), "run returned an error: {done:?}");
    }
}
