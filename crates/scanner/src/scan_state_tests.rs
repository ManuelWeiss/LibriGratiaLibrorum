use super::*;
use crate::classify::{format_of, norm_path};
use crate::scanner_tests::{sample_epub, sample_file, scan, test_opts, test_setup, write};
use std::collections::{HashMap, HashSet};
use std::path::Path;

#[tokio::test]
async fn missing_marked_only_when_completed() {
    let (_d, db, root, cache) = test_setup().await;
    write(&root, "a.epub", &sample_epub("A", "Auth", "one"));
    write(&root, "gone.epub", &sample_epub("G", "Auth", "two"));
    scan(&db, &cache).await;
    // Clean delete -> Completed -> marked missing.
    std::fs::remove_file(root.join("gone.epub")).unwrap();
    let r = scan(&db, &cache).await;
    assert_eq!(r.outcome, ScanOutcome::Completed);
    assert_eq!(r.missing, 1);
    // Now introduce a unicode collision (warning) and delete another file:
    // the scan warns and must NOT mark missing.
    std::fs::remove_file(root.join("a.epub")).unwrap();
    write(&root, "a.epub", &sample_epub("A2", "Auth", "three"));
    write(&root, "sub/b.epub", &sample_epub("B", "Auth", "four"));
    let r = scan(&db, &cache).await;
    // a.epub changed content (update), sub/b.epub is new (add).
    assert_eq!(r.added, 1);
    assert_eq!(r.updated, 1);
    std::fs::write(root.join("caf\u{e9}.epub"), sample_epub("C", "A", "x")).unwrap();
    std::fs::write(root.join("cafe\u{301}.epub"), sample_epub("C", "A", "x")).unwrap();
    std::fs::remove_file(root.join("sub/b.epub")).unwrap();
    let r = scan(&db, &cache).await;
    assert_eq!(r.outcome, ScanOutcome::CompletedWithWarnings);
    assert!(!r.warnings.is_empty());
    let rows = db.list_files_by_collection(1).await.unwrap();
    let b = rows
        .iter()
        .find(|x| x.rel_path_raw == "sub/b.epub")
        .unwrap();
    assert_eq!(b.status, "present", "must not mark missing on warning scan");
}

#[tokio::test]
async fn restored_file_is_reindexed() {
    let (_d, db, root, cache) = test_setup().await;
    write(&root, "a.epub", &sample_epub("A", "Auth", "one"));
    scan(&db, &cache).await;
    std::fs::remove_file(root.join("a.epub")).unwrap();
    assert_eq!(scan(&db, &cache).await.missing, 1);
    write(&root, "a.epub", &sample_epub("A2", "Auth", "changed"));
    let r = scan(&db, &cache).await;
    assert_eq!(r.restored, 1);
    let rows = db.list_files_by_collection(1).await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].status, "present");
}

#[tokio::test]
async fn symlink_is_skipped() {
    let (_d, db, root, cache) = test_setup().await;
    write(&root, "a.epub", &sample_epub("A", "Auth", "one"));
    #[cfg(unix)]
    std::os::unix::fs::symlink("a.epub", root.join("link.epub")).unwrap();
    let r = scan(&db, &cache).await;
    assert_eq!(r.added, 1);
    assert!(r.warnings.iter().any(|w| w.contains("link.epub")));
}

#[cfg(test)]
mod property_tests {
    use super::*;
    use proptest::prelude::*;

    const NAMES: &[&str] = &[
        "a.epub",
        "b.epub",
        "c.mobi",
        "sub/d.epub",
        "sub/e.epub",
        "f.azw3",
        "g.epub",
        "sub/h.mobi",
    ];

    #[derive(Debug, Clone)]
    enum Op {
        Create { name_idx: usize, seed: u64 },
        Delete { name_idx: usize },
        Rename { from_idx: usize, to_idx: usize },
    }

    fn op_strategy() -> impl Strategy<Value = Op> {
        prop_oneof![
            (0..NAMES.len(), any::<u64>()).prop_map(|(n, s)| Op::Create {
                name_idx: n,
                seed: s
            }),
            (0..NAMES.len()).prop_map(|n| Op::Delete { name_idx: n }),
            (0..NAMES.len(), 0..NAMES.len()).prop_map(|(a, b)| Op::Rename {
                from_idx: a,
                to_idx: b
            }),
        ]
    }

    fn apply_op(root: &Path, op: &Op) {
        match op {
            Op::Create { name_idx, seed } => {
                let name = NAMES[name_idx % NAMES.len()];
                let bytes = sample_file(name, &format!("T{seed}"), "Auth", &format!("body-{seed}"));
                write(root, name, &bytes);
            }
            Op::Delete { name_idx } => {
                let _ = std::fs::remove_file(root.join(NAMES[name_idx % NAMES.len()]));
            }
            Op::Rename { from_idx, to_idx } => {
                let _ = std::fs::rename(
                    root.join(NAMES[from_idx % NAMES.len()]),
                    root.join(NAMES[to_idx % NAMES.len()]),
                );
            }
        }
    }

    fn fs_norms(root: &Path) -> HashSet<String> {
        let mut out = HashSet::new();
        let walker = ignore::WalkBuilder::new(root)
            .hidden(false)
            .git_ignore(false)
            .ignore(false)
            .git_exclude(false)
            .parents(false)
            .follow_links(false)
            .build();
        for e in walker.flatten() {
            if e.depth() == 0 || e.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                continue;
            }
            let rel = e.path().strip_prefix(root).unwrap();
            let raw = match rel.to_str() {
                Some(s) => s.replace('\\', "/"),
                None => continue,
            };
            if format_of(&raw).is_some() {
                out.insert(norm_path(&raw));
            }
        }
        out
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(48))]
        #[test]
        fn scan_converges(ops in prop::collection::vec(op_strategy(), 0..10)) {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            rt.block_on(async {
                let (_d, db, root, cache) = test_setup().await;
                for op in &ops {
                    apply_op(&root, op);
                }
                let opts = test_opts(&cache);
                let r1 = scan_collection(&db, "main", &opts).await.unwrap();
                assert_eq!(r1.outcome, ScanOutcome::Completed, "warnings: {:?}", r1.warnings);
                let r2 = scan_collection(&db, "main", &opts).await.unwrap();
                assert_eq!((r2.added, r2.updated, r2.moved, r2.missing), (0, 0, 0, 0));
                // DB present set matches the filesystem.
                let rows = db.list_files_by_collection(1).await.unwrap();
                let db_set: HashSet<String> = rows
                    .iter()
                    .filter(|r| r.status == "present")
                    .map(|r| r.rel_path_norm.clone())
                    .collect();
                assert_eq!(db_set, fs_norms(&root));
                // Same content lives in one book.
                let mut by_hash: HashMap<String, i64> = HashMap::new();
                for r in rows.iter().filter(|r| r.status == "present") {
                    if let Some(h) = &r.content_hash
                        && let Some(prev) = by_hash.insert(h.clone(), r.book_id) {
                            assert_eq!(prev, r.book_id, "hash {h} split across books");
                        }
                }
            });
        }
    }
}
