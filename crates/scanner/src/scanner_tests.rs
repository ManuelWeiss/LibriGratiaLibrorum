use super::*;
use lgl_core::CollectionMode;
use lgl_formats::ParseLimits;
use lgl_storage::Db;
use std::path::{Path, PathBuf};

pub(crate) fn test_opts(cache: &Path) -> ScanOptions {
    ScanOptions {
        deep: false,
        ignore_patterns: Vec::new(),
        cache_dir: cache.to_path_buf(),
        parse_limits: ParseLimits::default(),
        embedder: None,
        progress: None,
    }
}

pub(crate) async fn test_setup() -> (tempfile::TempDir, Db, PathBuf, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("lib");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::create_dir_all(root.join("sub")).unwrap();
    let cache = dir.path().join("cache");
    let db = Db::open(&dir.path().join("lib.sqlite")).await.unwrap();
    db.create_collection(
        "main",
        root.to_str().unwrap(),
        CollectionMode::Readonly,
        false,
        None,
    )
    .await
    .unwrap();
    (dir, db, root, cache)
}

pub(crate) fn sample_epub(title: &str, creator: &str, marker: &str) -> Vec<u8> {
    let container = r#"<?xml version="1.0"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles>
</container>"#;
    let opf = format!(
        r#"<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="id">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:title>{title}</dc:title>
    <dc:creator>{creator}</dc:creator>
    <dc:language>en</dc:language>
    <dc:subject>Adventure</dc:subject>
  </metadata>
  <manifest><item id="t" href="t.xhtml" media-type="application/xhtml+xml"/></manifest>
  <spine><itemref idref="t"/></spine>
</package>"#
    );
    let xhtml = format!("<html><body>{marker}</body></html>");
    let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, data) in [
        ("mimetype", "application/epub+zip".as_bytes()),
        ("META-INF/container.xml", container.as_bytes()),
        ("OEBPS/content.opf", opf.as_bytes()),
        ("OEBPS/t.xhtml", xhtml.as_bytes()),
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

fn sample_mobi(title: &str, marker: &str) -> Vec<u8> {
    // Minimal valid PDB+MOBI. Title carries the seed so contents differ.
    let mut b = vec![0u8; 512];
    let name = format!("{title} {marker}");
    let nb = name.as_bytes();
    let n = nb.len().min(31);
    b[0..n].copy_from_slice(&nb[..n]);
    b[60..64].copy_from_slice(b"BOOK");
    b[64..68].copy_from_slice(b"MOBI");
    b[76..78].copy_from_slice(&1u16.to_be_bytes());
    b[78..82].copy_from_slice(&128u32.to_be_bytes());
    let r = 128;
    b[r..r + 2].copy_from_slice(&1u16.to_be_bytes());
    b[r + 16..r + 20].copy_from_slice(b"MOBI");
    let m = r + 16;
    b[m + 4..m + 8].copy_from_slice(&0xE8u32.to_be_bytes());
    b[m + 8..m + 12].copy_from_slice(&2u32.to_be_bytes());
    b[m + 12..m + 16].copy_from_slice(&65001u32.to_be_bytes());
    let title_b = format!("{title}-{marker}");
    let tb = title_b.as_bytes();
    let tpos = 200;
    b[tpos..tpos + tb.len()].copy_from_slice(tb);
    b[m + 0x54..m + 0x58].copy_from_slice(&72u32.to_be_bytes());
    b[m + 0x58..m + 0x5C].copy_from_slice(&(tb.len() as u32).to_be_bytes());
    b[m + 0x5C..m + 0x60].copy_from_slice(&9u32.to_be_bytes());
    b
}

pub(crate) fn sample_file(name: &str, title: &str, creator: &str, marker: &str) -> Vec<u8> {
    if name.ends_with(".epub") {
        sample_epub(title, creator, marker)
    } else {
        sample_mobi(title, marker)
    }
}

fn put_u16(buf: &mut [u8], off: usize, v: u16) {
    buf[off..off + 2].copy_from_slice(&v.to_be_bytes());
}

fn put_u32(buf: &mut [u8], off: usize, v: u32) {
    buf[off..off + 4].copy_from_slice(&v.to_be_bytes());
}

/// KF8 (AZW3) record-0 layout mirroring the real "Theodore Boone -
/// The Accomplice" file: MOBI version 8, header_len 0x108,
/// record-0-relative title/language/EXTH-flag fields, EXTH right
/// after the MOBI header. `soup` plants PalmDOC-header-style binary
/// bytes as the record title and EXTH 100/503 so the parsed metadata
/// is replacement-char soup (the user's "DH�n" import symptom).
pub(crate) fn sample_kf8(marker: &str, soup: bool) -> Vec<u8> {
    let mut b = vec![0u8; 900];
    let name = format!("KF8 {marker}");
    let nb = name.as_bytes();
    let n = nb.len().min(31);
    b[0..n].copy_from_slice(&nb[..n]);
    b[60..64].copy_from_slice(b"BOOK");
    b[64..68].copy_from_slice(b"MOBI");
    put_u16(&mut b, 76, 1);
    put_u32(&mut b, 78, 100);
    let r = 100;
    put_u16(&mut b, r, 17480); // PalmDOC HUFF/CDIC compression ("DH")
    put_u16(&mut b, r + 12, 0);
    b[r + 16..r + 20].copy_from_slice(b"MOBI");
    let m = r + 16;
    put_u32(&mut b, m + 4, 0x108);
    put_u32(&mut b, m + 8, 2);
    put_u32(&mut b, m + 12, 65001);
    put_u32(&mut b, m + 20, 8); // MOBI version 8 = KF8
    let (title, recs, types): (Vec<u8>, Vec<Vec<u8>>, Vec<u32>) = if soup {
        (
            vec![0x44, 0x48, 0x00, 0x00, 0x00, 0x06, 0x6e, 0x82], // "DH�n" class
            vec![
                vec![0x44, 0x48, 0xFE, 0x41], // author soup
                vec![0x44, 0x48, 0x00, 0x00, 0x00, 0x06, 0x6e, 0x82],
            ],
            vec![100, 503],
        )
    } else {
        (
            b"Theodore Boone - The Accomplice".to_vec(),
            vec![
                b"Grisham, John".to_vec(),
                b"Theodore Boone: The Accomplice: Theodore Boone 7".to_vec(),
                b"en".to_vec(),
            ],
            vec![100, 503, 524],
        )
    };
    let hlen = 12 + recs.iter().map(|d| 8 + d.len()).sum::<usize>();
    let e = m + 0x108;
    let tpos = e + hlen;
    b[tpos..tpos + title.len()].copy_from_slice(&title);
    put_u32(&mut b, r + 0x54, (tpos - r) as u32);
    put_u32(&mut b, r + 0x58, title.len() as u32);
    put_u32(&mut b, r + 0x5C, 9); // English
    put_u32(&mut b, r + 0x80, 0x50); // EXTH present (bit 0x40)
    b[e..e + 4].copy_from_slice(b"EXTH");
    put_u32(&mut b, e + 4, hlen as u32);
    put_u32(&mut b, e + 8, recs.len() as u32);
    let mut cur = e + 12;
    for (t, d) in types.iter().zip(recs.iter()) {
        put_u32(&mut b, cur, *t);
        put_u32(&mut b, cur + 4, (8 + d.len()) as u32);
        b[cur + 8..cur + 8 + d.len()].copy_from_slice(d);
        cur += 8 + d.len();
    }
    b
}

pub(crate) fn write(root: &Path, rel: &str, bytes: &[u8]) {
    let p = root.join(rel);
    if let Some(parent) = p.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(p, bytes).unwrap();
}

pub(crate) async fn scan(db: &Db, cache: &Path) -> ScanReport {
    let mut opts = test_opts(cache);
    opts.cache_dir = cache.to_path_buf();
    scan_collection(db, "main", &opts).await.unwrap()
}

#[tokio::test]
async fn scan_lock_held_message_names_locked_until_and_force() {
    // Pre-existing seam positive control: claim a lock directly (a
    // killed scan never releases), then scan_collection must surface
    // the lease expiry and the --force escape hatch, without stutter.
    let (_d, db, _root, cache) = test_setup().await;
    let coll = db.get_collection_by_name("main").await.unwrap();
    db.claim_scan(coll.id).await.unwrap();
    let opts = test_opts(&cache);
    let err = scan_collection(&db, "main", &opts).await.unwrap_err();
    let msg = err.to_string();
    assert!(msg.contains("locked until"), "must name lease: {msg}");
    assert!(msg.contains("--force"), "must name escape hatch: {msg}");
    assert_eq!(
        msg.matches("scan already in progress").count(),
        1,
        "single-sourced, no stutter: {msg}"
    );
}

#[tokio::test]
async fn only_completed_marks_missing() {
    assert!(ScanOutcome::Completed.may_mark_missing());
    assert!(!ScanOutcome::CompletedWithWarnings.may_mark_missing());
}

#[tokio::test]
async fn scan_emits_outbox_events_atomically() {
    let (_d, db, root, cache) = test_setup().await;
    write(&root, "a.epub", &sample_epub("A", "Auth", "one"));
    let r1 = scan(&db, &cache).await;
    assert_eq!(r1.outcome, ScanOutcome::Completed);
    let events = db.outbox_claim(100, 60, "test").await.unwrap();
    let topics: Vec<&str> = events.iter().map(|e| e.topic.as_str()).collect();
    assert!(topics.contains(&"scan.started"), "{topics:?}");
    assert!(topics.contains(&"scan.finished"), "{topics:?}");
    assert!(topics.contains(&"book.created"), "{topics:?}");
    assert!(topics.contains(&"file.added"), "{topics:?}");
    for e in &events {
        db.outbox_ack(e.id).await.unwrap();
    }
    // Second scan: no changes, but lifecycle events still bracket it.
    let r2 = scan(&db, &cache).await;
    assert_eq!((r2.added, r2.updated, r2.moved, r2.missing), (0, 0, 0, 0));
    let events = db.outbox_claim(100, 60, "test").await.unwrap();
    let topics: Vec<&str> = events.iter().map(|e| e.topic.as_str()).collect();
    assert_eq!(topics, vec!["scan.started", "scan.finished"]);
}

#[tokio::test]
async fn scan_adds_and_converges() {
    let (_d, db, root, cache) = test_setup().await;
    write(&root, "a.epub", &sample_epub("A", "Auth", "one"));
    write(&root, "sub/b.epub", &sample_epub("B", "Auth", "two"));
    let r1 = scan(&db, &cache).await;
    assert_eq!(r1.outcome, ScanOutcome::Completed);
    assert_eq!(r1.added, 2);
    let r2 = scan(&db, &cache).await;
    assert_eq!((r2.added, r2.updated, r2.moved, r2.missing), (0, 0, 0, 0));
}

#[tokio::test]
async fn metadata_less_file_in_subdirectory_stores_bare_stem_title() {
    let (_d, db, root, cache) = test_setup().await;
    write(
        &root,
        "sub/no-metadata.epub",
        &sample_epub("", "Auth", "nomd"),
    );
    let r1 = scan(&db, &cache).await;
    assert_eq!(r1.added, 1);
    let rows = db.list_files_by_collection(1).await.unwrap();
    assert_eq!(rows.len(), 1);
    let book = db.get_book(rows[0].book_id).await.unwrap();
    // Filename fallback renders `-`/`_` separators as spaces.
    assert_eq!(book.title, "no metadata");
}

#[tokio::test]
async fn rename_preserves_book_identity() {
    let (_d, db, root, cache) = test_setup().await;
    write(&root, "a.epub", &sample_epub("A", "Auth", "one"));
    scan(&db, &cache).await;
    let before = db.list_files_by_collection(1).await.unwrap();
    assert_eq!(before.len(), 1);
    let book_id = before[0].book_id;
    std::fs::rename(root.join("a.epub"), root.join("renamed.epub")).unwrap();
    let r = scan(&db, &cache).await;
    assert_eq!(r.moved, 1);
    assert_eq!(r.added, 0);
    let after = db.list_files_by_collection(1).await.unwrap();
    assert_eq!(after.len(), 1);
    assert_eq!(after[0].book_id, book_id);
    assert_eq!(after[0].rel_path_raw, "renamed.epub");
    // The moved row must not be marked missing in the same scan.
    assert_eq!(after[0].status, "present");
}

#[tokio::test]
async fn transferred_bytes_do_not_resurrect_in_source() {
    // Overlapping roots: `dst` is nested inside `src`. Reference
    // transfer (plan §2.2) re-homes the row under `dst` and stamps
    // `transferred_from_json`; the bytes still sit under both roots.
    // A rescan of `src` must not re-add them as a new book.
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("src");
    let dst = src.join("dst");
    std::fs::create_dir_all(&dst).unwrap();
    let cache = dir.path().join("cache");
    let db = Db::open(&dir.path().join("lib.sqlite")).await.unwrap();
    db.create_collection(
        "src",
        src.to_str().unwrap(),
        CollectionMode::Readonly,
        false,
        None,
    )
    .await
    .unwrap();
    db.create_collection(
        "dst",
        dst.to_str().unwrap(),
        CollectionMode::Readonly,
        false,
        None,
    )
    .await
    .unwrap();
    write(
        &src,
        "dst/book.epub",
        &sample_epub("Kept Out", "Auth", "move"),
    );
    let opts = test_opts(&cache);
    let r1 = scan_collection(&db, "src", &opts).await.unwrap();
    assert_eq!(r1.added, 1);
    let src_coll_id = db.get_collection_by_name("src").await.unwrap().id;
    let dst_coll_id = db.get_collection_by_name("dst").await.unwrap().id;
    let row = db.list_files_by_collection(src_coll_id).await.unwrap();
    assert_eq!(row.len(), 1);
    let (file_id, book_id, hash) = (
        row[0].id,
        row[0].book_id,
        row[0].content_hash.clone().unwrap(),
    );
    // Simulate the landed transfer through the storage transaction:
    // re-home the row under `dst`, stamping the marker for `src`.
    let mut tx = db.transaction().await.unwrap();
    tx.transfer_books(
        &[lgl_storage::FileMove {
            file_id,
            from_book_id: book_id,
            from_collection_id: src_coll_id,
            from_raw: "dst/book.epub".to_string(),
            from_norm: "dst/book.epub".to_string(),
            dest_book_id: book_id,
            dest_collection_id: dst_coll_id,
            dest_raw: "book.epub".to_string(),
            dest_norm: "book.epub".to_string(),
            verified_hash: hash.clone(),
            entry_collection_id: src_coll_id,
            entry_raw: "dst/book.epub".to_string(),
            entry_norm: "dst/book.epub".to_string(),
            entry_hash: hash,
        }],
        &[],
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    // Rescan the source: suppressed (no new row), no missing.
    let r2 = scan_collection(&db, "src", &opts).await.unwrap();
    assert_eq!(r2.added, 0, "resurrection candidate: {r2:?}");
    assert_eq!(r2.missing, 0, "nothing to mark: {r2:?}");
    assert!(r2.generation > r1.generation, "generations advance: {r2:?}");
    assert!(
        db.list_files_by_collection(src_coll_id)
            .await
            .unwrap()
            .is_empty(),
        "no resurrected row in the source"
    );
    // The destination scan still sees its own row (touch, no add).
    let r3 = scan_collection(&db, "dst", &opts).await.unwrap();
    assert_eq!(r3.added, 0, "dest sees the row: {r3:?}");
    let rows = db.list_files_by_collection(dst_coll_id).await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].book_id, book_id);
    assert_eq!(rows[0].id, file_id);
    assert_eq!(rows[0].status, "present");
    // Changed bytes at the suppressed path fall through and scan new.
    write(&src, "dst/book.epub", &sample_epub("Changed", "Auth", "v2"));
    let r4 = scan_collection(&db, "src", &opts).await.unwrap();
    assert_eq!(r4.added, 1, "path reuse with new bytes scans: {r4:?}");
    assert_eq!(
        db.list_files_by_collection(src_coll_id)
            .await
            .unwrap()
            .len(),
        1
    );
    let marks = db.list_transferred_marks(src_coll_id).await.unwrap();
    assert_eq!(marks.len(), 1, "the landed marker is visible to scans");
    assert_eq!(marks[0].rel_path_raw, "dst/book.epub");
}

#[tokio::test]
async fn exact_duplicate_links_same_book() {
    let (_d, db, root, cache) = test_setup().await;
    let bytes = sample_epub("A", "Auth", "one");
    write(&root, "a.epub", &bytes);
    write(&root, "sub/copy.epub", &bytes);
    let r = scan(&db, &cache).await;
    assert_eq!(r.added, 2);
    let rows = db.list_files_by_collection(1).await.unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].book_id, rows[1].book_id);
}

#[tokio::test]
async fn progress_none_produces_no_events() {
    // Default is `None`: a scan without a callback behaves exactly as
    // before and completes. There is no event sink to observe, so the
    // observable contract is the default value plus a successful scan.
    let (_d, db, root, cache) = test_setup().await;
    write(&root, "a.epub", &sample_epub("A", "Auth", "one"));
    let opts = test_opts(&cache);
    assert!(opts.progress.is_none(), "default progress must be None");
    let rep = scan_collection(&db, "main", &opts).await.unwrap();
    assert_eq!(rep.added, 1);
    assert_eq!(rep.outcome, ScanOutcome::Completed);
}

#[tokio::test]
async fn progress_callback_reports_phases_and_totals() {
    use std::sync::{Arc, Mutex};
    let (_d, db, root, cache) = test_setup().await;
    write(&root, "a.epub", &sample_epub("A", "Auth", "one"));
    write(&root, "sub/b.epub", &sample_epub("B", "Auth", "two"));
    let events: Arc<Mutex<Vec<ScanProgress>>> = Arc::new(Mutex::new(Vec::new()));
    let events_cb = Arc::clone(&events);
    let mut opts = test_opts(&cache);
    opts.progress = Some(Arc::new(move |p: ScanProgress| {
        events_cb.lock().unwrap().push(p);
    }));
    let rep = scan_collection(&db, "main", &opts).await.unwrap();
    assert_eq!(rep.added, 2);
    let evts = events.lock().unwrap().clone();
    assert!(!evts.is_empty(), "callback must fire");
    // Walk: total known right after discover(), done=0.
    assert_eq!(evts[0].phase, ScanPhase::Walk);
    assert_eq!(evts[0].done, 0);
    assert_eq!(evts[0].total, 2);
    // Scan: one event per candidate, done nondecreasing, total =
    // candidates.len(), current = relative path.
    let scanning: Vec<&ScanProgress> = evts.iter().filter(|e| e.phase == ScanPhase::Scan).collect();
    assert_eq!(scanning.len(), 2, "one scan event per candidate: {evts:?}");
    for (i, e) in scanning.iter().enumerate() {
        assert_eq!(e.done, i);
        assert_eq!(e.total, 2);
        let cur = e.current.as_deref().unwrap();
        assert!(cur.ends_with(".epub"), "current is a rel path: {cur}");
        assert!(
            !cur.contains("one") && !cur.contains("two"),
            "no book text: {cur}"
        );
    }
    assert!(
        scanning.windows(2).all(|w| w[1].done >= w[0].done),
        "scan done must be nondecreasing"
    );
    // Index: one event per present-EPUB row, done nondecreasing.
    let indexing: Vec<&ScanProgress> = evts
        .iter()
        .filter(|e| e.phase == ScanPhase::Index)
        .collect();
    assert_eq!(indexing.len(), 2, "one index event per EPUB: {evts:?}");
    for e in &indexing {
        assert_eq!(e.total, 2);
        assert!(e.current.as_deref().unwrap().ends_with(".epub"));
    }
    assert!(
        indexing.windows(2).all(|w| w[1].done >= w[0].done),
        "index done must be nondecreasing"
    );
    // Done: final event, done == total.
    let last = evts.last().unwrap();
    assert_eq!(last.phase, ScanPhase::Done);
    assert_eq!(last.done, last.total);
    assert_eq!(last.total, 2);
    // Phase order: walk < scan < index < done (contiguous segments).
    let phases: Vec<ScanPhase> = evts.iter().map(|e| e.phase).collect();
    let first_index = phases.iter().position(|p| *p == ScanPhase::Index).unwrap();
    let first_done = phases.iter().position(|p| *p == ScanPhase::Done).unwrap();
    assert!(first_index < first_done);
    assert!(
        phases[..phases.iter().position(|p| *p == ScanPhase::Scan).unwrap()]
            .iter()
            .all(|p| *p == ScanPhase::Walk)
    );
}

#[test]
fn scan_progress_step_throttle_math() {
    assert_eq!(scan_progress_step(0), 1);
    assert_eq!(scan_progress_step(5), 1);
    assert_eq!(scan_progress_step(100), 1);
    assert_eq!(scan_progress_step(101), 1);
    assert_eq!(scan_progress_step(1000), 10);
    assert_eq!(scan_progress_step(10_000), 100);
}

#[test]
fn scan_options_debug_hides_callback() {
    let mut opts = test_opts(std::path::Path::new("/tmp"));
    opts.progress = Some(std::sync::Arc::new(|_: ScanProgress| {}));
    let dbg = format!("{opts:?}");
    assert!(dbg.contains("<fn>"), "debug marks callback: {dbg}");
    assert!(
        !dbg.contains("0x"),
        "debug must not print callback ptr: {dbg}"
    );
}
