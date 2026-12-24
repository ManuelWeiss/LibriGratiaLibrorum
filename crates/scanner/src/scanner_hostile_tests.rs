//! Hostile-filesystem round (fuzz-scanner-3): control/whitespace
//! names, backslash components, non-UTF8, FIFO/socket, deep nesting,
//! permissions, 0-byte/truncated, format lying, threaded parse
//! limits, and hash-required moves. Invariants: no panic/hang,
//! hostile names are rejected or normalized via the single
//! `clean_text_field` helper (filename fallback), never stored
//! truthy, and added/updated/moved counts stay honest.
use crate::scan::scan_collection;
use crate::scanner_tests::{
    sample_epub, sample_file, sample_kf8, scan, test_opts, test_setup, write,
};
use crate::types::{ScanOptions, ScanOutcome};
use lgl_formats::ParseLimits;
use proptest::prelude::*;

fn assert_no_control(s: &str, ctx: &str) {
    assert!(
        !s.chars().any(|c| c.is_control()),
        "control chars stored ({ctx}): {s:?}"
    );
}

#[tokio::test]
async fn control_filename_is_rejected_never_stored() {
    let (_d, db, root, cache) = test_setup().await;
    write(&root, "valid.epub", &sample_epub("Valid", "Auth", "ok"));
    for name in [
        "bad\x01name.epub",
        "bad\nname.epub",
        "\x01\x02.epub",
        "tab\tname.epub",
    ] {
        write(&root, name, &sample_epub("Evil", "Auth", name));
    }
    let r = scan(&db, &cache).await;
    assert_eq!(r.added, 1, "only the valid file is added: {:?}", r.warnings);
    assert_eq!(r.moved, 0);
    assert_eq!(r.missing, 0);
    // Control-name skips are per-file (like non-UTF8/special files):
    // the walk is certain, so the scan stays `Completed` and missing
    // of other files is not blocked. Only walk/collision/I/O
    // uncertainty downgrades to `CompletedWithWarnings`.
    assert_eq!(r.outcome, ScanOutcome::Completed);
    assert!(
        r.warnings.iter().any(|w| w.contains("control")),
        "{:?}",
        r.warnings
    );
    let rows = db.list_files_by_collection(1).await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].rel_path_raw, "valid.epub");
    assert_no_control(&rows[0].rel_path_raw, "raw");
    let book = db.get_book(rows[0].book_id).await.unwrap();
    assert_no_control(&book.title, "title");
    // Converges to the same warning state without missing churn.
    let r2 = scan(&db, &cache).await;
    assert_eq!((r2.added, r2.updated, r2.moved, r2.missing), (0, 0, 0, 0));
    assert_eq!(r2.outcome, ScanOutcome::Completed);
}

#[tokio::test]
async fn whitespace_stem_fallback_normalizes_to_missing() {
    let (_d, db, root, cache) = test_setup().await;
    // Whitespace-only stem + missing OPF title -> empty title, not truthy.
    write(&root, "   .epub", &sample_epub("", "Auth", "ws"));
    // Padded stem is trimmed via the shared helper.
    write(&root, "  My Book  .epub", &sample_epub("", "Auth", "pad"));
    let r = scan(&db, &cache).await;
    assert_eq!(r.added, 2, "{:?}", r.warnings);
    let rows = db.list_files_by_collection(1).await.unwrap();
    assert_eq!(rows.len(), 2);
    let mut titles: Vec<String> = Vec::new();
    for row in &rows {
        titles.push(db.get_book(row.book_id).await.unwrap().title);
    }
    titles.sort();
    assert_eq!(titles, vec!["".to_string(), "My Book".to_string()]);
    for t in &titles {
        assert_no_control(t, "fallback title");
    }
    let r2 = scan(&db, &cache).await;
    assert_eq!((r2.added, r2.updated, r2.moved, r2.missing), (0, 0, 0, 0));
}

#[tokio::test]
async fn backslash_filename_is_single_component() {
    let (_d, db, root, cache) = test_setup().await;
    // On Linux `a\b.epub` is one file; `a/b.epub` is a different file
    // in a subdirectory. A blanket `\ -> /` rewrite would collapse
    // them onto one raw path and crash on UNIQUE.
    write(&root, "a\\b.epub", &sample_epub("Backslash", "Auth", "bs"));
    write(&root, "a/b.epub", &sample_epub("Nested", "Auth", "nested"));
    let r = scan(&db, &cache).await;
    assert_eq!(r.added, 2, "{:?}", r.warnings);
    let rows = db.list_files_by_collection(1).await.unwrap();
    let mut raws: Vec<&str> = rows.iter().map(|r| r.rel_path_raw.as_str()).collect();
    raws.sort();
    assert_eq!(raws, vec!["a/b.epub", "a\\b.epub"]);
    let r2 = scan(&db, &cache).await;
    assert_eq!((r2.added, r2.updated, r2.moved, r2.missing), (0, 0, 0, 0));
}

#[tokio::test]
#[cfg(unix)]
async fn non_utf8_filename_is_skipped() {
    use std::os::unix::ffi::OsStringExt;
    let (_d, db, root, cache) = test_setup().await;
    write(&root, "ok.epub", &sample_epub("Ok", "Auth", "ok"));
    let bad = std::ffi::OsString::from_vec(b"\xffbad.epub".to_vec());
    std::fs::write(root.join(&bad), sample_epub("Bad", "Auth", "bad")).unwrap();
    let r = scan(&db, &cache).await;
    assert_eq!(r.added, 1);
    assert!(
        r.warnings.iter().any(|w| w.contains("non-UTF8")),
        "{:?}",
        r.warnings
    );
    assert_eq!(r.outcome, ScanOutcome::Completed);
    let rows = db.list_files_by_collection(1).await.unwrap();
    assert_eq!(rows.len(), 1);
    let r2 = scan(&db, &cache).await;
    assert_eq!((r2.added, r2.missing), (0, 0));
}

#[tokio::test]
#[cfg(unix)]
async fn fifo_and_socket_entries_are_skipped_without_hang() {
    let (_d, db, root, cache) = test_setup().await;
    write(&root, "valid.epub", &sample_epub("V", "Auth", "v"));
    let mk = std::process::Command::new("mkfifo")
        .arg(root.join("pipe.epub"))
        .status();
    assert!(mk.map(|s| s.success()).unwrap_or(false), "mkfifo failed");
    let _sock = std::os::unix::net::UnixListener::bind(root.join("sock.epub")).unwrap();
    let r = scan(&db, &cache).await;
    assert_eq!(r.added, 1, "{:?}", r.warnings);
    assert!(
        r.warnings.iter().any(|w| w.contains("pipe.epub")),
        "{:?}",
        r.warnings
    );
    assert!(
        r.warnings.iter().any(|w| w.contains("sock.epub")),
        "{:?}",
        r.warnings
    );
    assert_eq!(r.outcome, ScanOutcome::Completed);
    let rows = db.list_files_by_collection(1).await.unwrap();
    assert_eq!(rows.len(), 1);
    let r2 = scan(&db, &cache).await;
    assert_eq!((r2.added, r2.missing), (0, 0));
}

#[tokio::test]
async fn deep_nesting_beyond_32_is_skipped() {
    // Owner-ordered tightening: subtrees deeper than 32 levels are
    // skipped with a warning naming the path (was: 40-deep scanned
    // cleanly and added). No count cap.
    let (_d, db, root, cache) = test_setup().await;
    let mut rel = String::new();
    for i in 0..40 {
        if i > 0 {
            rel.push('/');
        }
        rel.push_str(&format!("d{i}"));
    }
    rel.push_str("/book.epub");
    write(&root, &rel, &sample_epub("Deep", "Auth", "deep"));
    let r = scan(&db, &cache).await;
    assert_eq!(r.added, 0, "{:?}", r.warnings);
    assert_eq!(r.outcome, ScanOutcome::Completed);
    assert!(
        r.warnings
            .iter()
            .any(|w| w.contains("deep") && w.contains("d39")),
        "{:?}",
        r.warnings
    );
    let rows = db.list_files_by_collection(1).await.unwrap();
    assert_eq!(rows.len(), 0);
    let r2 = scan(&db, &cache).await;
    assert_eq!((r2.added, r2.missing), (0, 0));
}

#[tokio::test]
async fn warnings_are_capped_with_summary() {
    // S5: 60 control-name skips (one warning each) collapse to 50
    // real entries plus `… and 10 more` (51 total).
    let (_d, db, root, cache) = test_setup().await;
    for i in 0..60 {
        write(
            &root,
            &format!("bad\x01{i}.epub"),
            &sample_epub("Evil", "Auth", &format!("w{i}")),
        );
    }
    let r = scan(&db, &cache).await;
    assert_eq!(r.added, 0, "{:?}", r.warnings);
    assert_eq!(r.warnings.len(), 51, "{:?}", r.warnings);
    assert_eq!(r.warnings[50], "… and 10 more", "{:?}", r.warnings);
}

#[tokio::test]
async fn case_collision_pairs_are_pinned() {
    let (_d, db, root, cache) = test_setup().await;
    // Same lowercased stem in one dir: current sibling grouping
    // merges them into one book (distinct hashes, same lower stem).
    // Pinned so a future grouping change is deliberate; see report
    // open item S2 (queued, not fixed here).
    write(&root, "Case.epub", &sample_epub("Case", "Auth", "upper"));
    write(&root, "case.epub", &sample_epub("case", "Auth", "lower"));
    let r = scan(&db, &cache).await;
    assert_eq!(r.added, 2, "{:?}", r.warnings);
    let rows = db.list_files_by_collection(1).await.unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(
        rows[0].book_id, rows[1].book_id,
        "case variants currently group into one book"
    );
}

#[tokio::test]
#[cfg(unix)]
async fn unreadable_permissions_warn_and_block_missing() {
    use std::os::unix::fs::PermissionsExt;
    let (_d, db, root, cache) = test_setup().await;
    write(&root, "a.epub", &sample_epub("A", "Auth", "a"));
    scan(&db, &cache).await;
    write(&root, "secret.epub", &sample_epub("S", "Auth", "s"));
    std::fs::set_permissions(
        root.join("secret.epub"),
        std::fs::Permissions::from_mode(0o000),
    )
    .unwrap();
    // Delete the tracked file while the unreadable file is present:
    // the warning scan must not mark anything missing.
    std::fs::remove_file(root.join("a.epub")).unwrap();
    let r = scan(&db, &cache).await;
    assert_eq!(
        r.outcome,
        ScanOutcome::CompletedWithWarnings,
        "{:?}",
        r.warnings
    );
    assert_eq!(r.missing, 0);
    assert_eq!(r.added, 0);
    // Restore: the secret file indexes, the deleted file goes missing
    // on the next clean scan.
    std::fs::set_permissions(
        root.join("secret.epub"),
        std::fs::Permissions::from_mode(0o644),
    )
    .unwrap();
    let r2 = scan(&db, &cache).await;
    assert_eq!(r2.added, 1);
    assert_eq!(r2.missing, 1);
    assert_eq!(r2.outcome, ScanOutcome::Completed);
}

#[tokio::test]
async fn zero_byte_and_truncated_files_are_honest() {
    let (_d, db, root, cache) = test_setup().await;
    write(&root, "empty.epub", b"");
    write(&root, "empty.mobi", b"");
    write(&root, "empty.azw3", b"");
    let trunc_epub = sample_epub("T", "Auth", "t");
    write(&root, "trunc.epub", &trunc_epub[..trunc_epub.len() / 2]);
    let trunc_mobi = sample_file("x.mobi", "T", "Auth", "tm");
    write(&root, "trunc.mobi", &trunc_mobi[..trunc_mobi.len() / 2]);
    let r = scan(&db, &cache).await;
    assert_eq!(r.added, 0, "{:?}", r.warnings);
    assert_eq!(r.missing, 0);
    assert_eq!(r.outcome, ScanOutcome::Completed);
    assert!(db.list_files_by_collection(1).await.unwrap().is_empty());
    let r2 = scan(&db, &cache).await;
    assert_eq!((r2.added, r2.updated, r2.missing), (0, 0, 0));

    // Existing file truncated after a clean add: not counted as
    // updated, old metadata retained, honest warning.
    let (_d2, db2, root2, cache2) = test_setup().await;
    let full = sample_epub("Full", "Auth", "full");
    write(&root2, "a.epub", &full);
    assert_eq!(scan(&db2, &cache2).await.added, 1);
    write(&root2, "a.epub", &full[..full.len() / 2]);
    // Force re-read by size change.
    let r3 = scan(&db2, &cache2).await;
    assert_eq!(r3.updated, 0, "{:?}", r3.warnings);
    assert_eq!(r3.outcome, ScanOutcome::Completed);
    let rows = db2.list_files_by_collection(1).await.unwrap();
    assert_eq!(rows[0].status, "present");
    let book = db2.get_book(rows[0].book_id).await.unwrap();
    assert_eq!(book.title, "Full");
}

#[tokio::test]
async fn kf8_soup_title_and_author_fall_back_to_filename() {
    // User symptom: AZW3 whose parsed title/author are binary soup
    // ("DH�n" class). The import must store the filename-derived
    // title and no soup author, never replacement-char soup.
    let (_d, db, root, cache) = test_setup().await;
    write(
        &root,
        "The Accomplice (Theodore Boone, n. 7) by John Grisham.azw3",
        &sample_kf8("soup", true),
    );
    let r = scan(&db, &cache).await;
    assert_eq!(r.added, 1, "{:?}", r.warnings);
    let rows = db.list_files_by_collection(1).await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].format, "azw3");
    let book = db.get_book(rows[0].book_id).await.unwrap();
    assert_eq!(
        book.title,
        "The Accomplice (Theodore Boone, n. 7) by John Grisham"
    );
    assert!(!book.title.contains('\u{FFFD}'), "{:?}", book.title);
    let authors = db.book_author_names(book.id).await.unwrap();
    assert!(authors.is_empty(), "{authors:?}");
    let r2 = scan(&db, &cache).await;
    assert_eq!((r2.added, r2.updated, r2.moved, r2.missing), (0, 0, 0, 0));
    let book2 = db.get_book(rows[0].book_id).await.unwrap();
    assert_eq!(book2.title, book.title);
}

#[tokio::test]
async fn kf8_azw3_classification_single_format_no_flip_flop() {
    // One returned Format per file: AZW3 extension + MOBI magic ->
    // "azw3"; .mobi + same magic -> "mobi". Identical bytes under
    // both names group into one book with two file rows, and a
    // re-scan neither double-counts nor flips formats.
    let (_d, db, root, cache) = test_setup().await;
    write(&root, "k.azw3", &sample_kf8("one", false));
    write(&root, "k.mobi", &sample_kf8("one", false));
    let r = scan(&db, &cache).await;
    assert_eq!(r.added, 2, "{:?}", r.warnings);
    let rows = db.list_files_by_collection(1).await.unwrap();
    assert_eq!(rows.len(), 2);
    let mut fmts: Vec<String> = rows.iter().map(|r| r.format.clone()).collect();
    fmts.sort();
    assert_eq!(fmts, vec!["azw3".to_string(), "mobi".to_string()]);
    assert_eq!(rows[0].book_id, rows[1].book_id);
    let book = db.get_book(rows[0].book_id).await.unwrap();
    assert_eq!(
        book.title,
        "Theodore Boone: The Accomplice: Theodore Boone 7"
    );
    let authors = db.book_author_names(book.id).await.unwrap();
    assert!(authors.iter().any(|a| a.contains("Grisham")), "{authors:?}");
    let r2 = scan(&db, &cache).await;
    assert_eq!((r2.added, r2.updated, r2.moved, r2.missing), (0, 0, 0, 0));
    let rows2 = db.list_files_by_collection(1).await.unwrap();
    assert_eq!(rows2.len(), 2);
    let mut fmts2: Vec<String> = rows2.iter().map(|r| r.format.clone()).collect();
    fmts2.sort();
    assert_eq!(fmts2, vec!["azw3".to_string(), "mobi".to_string()]);
}

#[tokio::test]
async fn extension_lying_and_unknown_magic() {
    let (_d, db, root, cache) = test_setup().await;
    write(
        &root,
        "lying.epub",
        &sample_file("x.mobi", "MobiBytes", "Auth", "m"),
    );
    write(&root, "lying.mobi", &sample_epub("EpubBytes", "Auth", "e"));
    write(&root, "ignored.txt", &sample_epub("Ignored", "Auth", "i"));
    write(
        &root,
        "random.epub",
        b"not a zip nor a mobi at all..............",
    );
    let r = scan(&db, &cache).await;
    assert_eq!(r.added, 2, "{:?}", r.warnings);
    let rows = db.list_files_by_collection(1).await.unwrap();
    assert_eq!(rows.len(), 2);
    let mut fmts: Vec<String> = rows.iter().map(|r| r.format.clone()).collect();
    fmts.sort();
    assert_eq!(fmts, vec!["epub".to_string(), "mobi".to_string()]);
    assert!(
        r.warnings
            .iter()
            .any(|w| w.contains("unrecognized") && w.contains("random.epub")),
        "{:?}",
        r.warnings
    );
}

#[tokio::test]
async fn parse_limits_are_threaded_through_scan() {
    // Each tiny-limit row that applies to the scanner surfaces as a
    // warning with `added == 0` (or truncation for field length /
    // cover), never a panic, never a stored-truthy oversize value.
    for (label, limits) in [
        (
            "compressed",
            ParseLimits {
                max_compressed_bytes: 10,
                ..ParseLimits::default()
            },
        ),
        (
            "single-entry",
            ParseLimits {
                max_single_entry_bytes: 10,
                ..ParseLimits::default()
            },
        ),
        (
            "xml-bytes",
            ParseLimits {
                max_xml_bytes: 50,
                ..ParseLimits::default()
            },
        ),
        (
            "decompressed",
            ParseLimits {
                max_decompressed_bytes: 100,
                ..ParseLimits::default()
            },
        ),
        (
            "entries",
            ParseLimits {
                max_entries: 1,
                ..ParseLimits::default()
            },
        ),
        (
            "xml-depth",
            ParseLimits {
                max_xml_depth: 2,
                ..ParseLimits::default()
            },
        ),
    ] {
        let (_d, db, root, cache) = test_setup().await;
        write(&root, "a.epub", &sample_epub("A", "Auth", "lim"));
        let opts = ScanOptions {
            parse_limits: limits,
            ..test_opts(&cache)
        };
        let r = scan_collection(&db, "main", &opts).await.unwrap();
        assert_eq!(r.added, 0, "{label}: {r:?}");
        assert_eq!(r.outcome, ScanOutcome::Completed, "{label}");
        assert!(!r.warnings.is_empty(), "{label}");
    }
    // Field-length truncation: title is cut to the cap, file still adds.
    let (_d, db, root, cache) = test_setup().await;
    write(&root, "a.epub", &sample_epub("1234567890", "Auth", "f"));
    let opts = ScanOptions {
        parse_limits: ParseLimits {
            max_field_len: 5,
            ..ParseLimits::default()
        },
        ..test_opts(&cache)
    };
    let r = scan_collection(&db, "main", &opts).await.unwrap();
    assert_eq!(r.added, 1, "{:?}", r.warnings);
    let rows = db.list_files_by_collection(1).await.unwrap();
    let book = db.get_book(rows[0].book_id).await.unwrap();
    assert_eq!(book.title, "12345");
}

#[tokio::test]
async fn hashless_row_never_moves() {
    // Legacy rows without a stored hash must not steal identity on
    // a fingerprint-only match (plan 9.2 requires full-hash
    // confirmation). Same bytes, renamed, hash cleared -> honestly
    // `missing` + `added`, never `moved`. Direct `commit_scan`
    // drive with a faked in-memory `ExistingMaps` (no `sqlx` dep
    // in this crate): the DB row keeps its hash, the in-memory
    // vanished row has `None`, same fingerprint + same fresh hash.
    use crate::classify::ParsedFile;
    use crate::scan::{ExistingMaps, FreshSeen};
    use crate::scan_commit::commit_scan;
    use crate::types::ScanReport;
    use lgl_core::FileFormat;
    use lgl_formats::RawMetadata;
    use std::collections::{HashMap, HashSet};

    let (_d, db, root, cache) = test_setup().await;
    let bytes = sample_epub("A", "Auth", "h");
    write(&root, "a.epub", &bytes);
    assert_eq!(scan(&db, &cache).await.added, 1);
    let rows = db.list_files_by_collection(1).await.unwrap();
    assert_eq!(rows.len(), 1);
    let mut vanished = rows[0].clone();
    vanished.content_hash = None;
    let mut by_raw = HashMap::new();
    by_raw.insert("a.epub".to_string(), vanished.clone());
    let mut by_norm = HashMap::new();
    by_norm.insert(vanished.rel_path_norm.clone(), vanished.id);
    let existing = ExistingMaps { by_raw, by_norm };
    let fresh = ParsedFile {
        raw: "b.epub".to_string(),
        norm: "b.epub".to_string(),
        size: vanished.size as u64,
        mtime_ns: vanished.mtime_ns,
        fingerprint: vanished.fingerprint.clone(),
        content_hash: rows[0]
            .content_hash
            .clone()
            .expect("scanned row has a hash"),
        format: FileFormat::Epub,
        metadata: RawMetadata {
            title: Some("A".to_string()),
            creators: Vec::new(),
            language: None,
            publisher: None,
            description: None,
            identifiers: Vec::new(),
            subjects: Vec::new(),
            series: None,
            series_index: None,
        },
        cover: None,
    };
    let coll = db.get_collection(1).await.unwrap();
    let tx = db.transaction().await.unwrap();
    let mut rep = ScanReport {
        collection: "main".to_string(),
        ..ScanReport::default()
    };
    commit_scan(
        tx,
        &coll,
        &existing,
        FreshSeen {
            fresh: vec![fresh],
            seen: HashSet::new(),
            stat_failed: HashSet::new(),
        },
        &test_opts(&cache),
        &mut rep,
        2,
    )
    .await
    .unwrap();
    assert_eq!(rep.moved, 0, "hashless row must never move");
    assert_eq!(rep.added, 1, "same bytes join as duplicate, not move");
    assert_eq!(rep.missing, 1, "vanished hashless row is honestly missing");
}

#[cfg(test)]
mod hostile_property {
    use super::*;
    use crate::scanner_tests::write;
    use std::collections::HashSet;

    fn hostile_name_strategy() -> impl Strategy<Value = String> {
        prop::collection::vec(
            prop_oneof![
                Just('a'),
                Just('B'),
                Just(' '),
                Just('-'),
                Just('_'),
                Just('\u{1}'),
                Just('\n'),
                Just('\u{7f}'),
                Just('é'),
                Just('😀'),
                Just('\u{301}'),
            ],
            1..=12usize,
        )
        .prop_map(|chars| format!("{}.epub", chars.into_iter().collect::<String>()))
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(24))]
        #[test]
        fn hostile_filenames_never_stored_truthy(names in prop::collection::vec(hostile_name_strategy(), 0..=6)) {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            rt.block_on(async {
                let (_d, db, root, cache) = test_setup().await;
                let mut expected: HashSet<String> = HashSet::new();
                let mut seen: HashSet<String> = HashSet::new();
                for (i, name) in names.iter().enumerate() {
                    if !seen.insert(name.clone()) { continue; }
                    if name.contains('/') || name.contains('\0') || name == ".epub" { continue; }
                    // Create the file either way (rejected names are
                    // still seen by the scan, just never stored).
                    // `write` panics only on I/O errors (e.g. duplicate
                    // Unicode-collision paths are distinct files, fine);
                    // catch duplicate-name edge rather than failing.
                    let res = std::panic::catch_unwind(|| {
                        write(&root, name, &sample_epub("X", "A", &format!("m{i}")))
                    });
                    if res.is_err() { continue; }
                    if name.chars().any(|c| c.is_control()) { continue; }
                    expected.insert(name.clone());
                }
                let r1 = scan_collection(&db, "main", &test_opts(&cache)).await.unwrap();
                let rows = db.list_files_by_collection(1).await.unwrap();
                for row in &rows {
                    assert!(!row.rel_path_raw.chars().any(|c| c.is_control()), "control stored: {:?}", row.rel_path_raw);
                    let book = db.get_book(row.book_id).await.unwrap();
                    assert!(!book.title.chars().any(|c| c.is_control()), "control title: {:?}", book.title);
                    assert!(!book.title_sort.chars().any(|c| c.is_control()), "control sort: {:?}", book.title_sort);
                }
                // Deduplicate expectations for NFC collisions (two
                // distinct raws with one norm -> second skipped).
                // `rows.len()` is the ground truth; the scan's added
                // count must match it exactly (honest counts).
                assert_eq!(r1.added, rows.len(), "added {} vs stored {} (names {names:?}, warnings {:?})", r1.added, rows.len(), r1.warnings);
                assert!(rows.len() <= expected.len());
                // Second scan converges.
                let r2 = scan_collection(&db, "main", &test_opts(&cache)).await.unwrap();
                assert_eq!((r2.added, r2.updated, r2.moved, r2.missing), (0, 0, 0, 0));
            });
        }
    }
}
