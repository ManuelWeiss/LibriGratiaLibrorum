//! CLI full-text index tests (Phase A/B): `index_cmd` backfill preserves
//! Phase A (text-only) and embeds vectors when a provider is passed.

use crate::cli_test_support::test_db;
use crate::cmd_helpers::index_cmd;
use lgl_core::CollectionMode;

fn epub(title: &str, marker: &str) -> Vec<u8> {
    let container = r#"<?xml version="1.0"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles>
</container>"#;
    let opf = format!(
        r#"<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="id">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:title>{title}</dc:title>
    <dc:language>en</dc:language>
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
        w.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        use std::io::Write as _;
        w.write_all(data).unwrap();
    }
    w.finish().unwrap().into_inner()
}

async fn setup() -> (tempfile::TempDir, lgl_storage::Db, i64, std::path::PathBuf) {
    let (dir, db, data_dir) = test_db().await;
    let root = data_dir.join("lib");
    std::fs::create_dir_all(&root).unwrap();
    db.create_collection(
        "main",
        root.to_str().unwrap(),
        CollectionMode::Readonly,
        false,
        None,
    )
    .await
    .unwrap();
    let bytes = epub("Zebra Tales", "The zebra quivers in silence.");
    std::fs::write(root.join("book.epub"), &bytes).unwrap();
    let book = db
        .insert_book("Zebra Tales", "zebra tales", None, None, None, None, None)
        .await
        .unwrap();
    let coll = db.get_collection_by_name("main").await.unwrap();
    let file = db
        .insert_file(
            book.id,
            coll.id,
            "book.epub",
            "book.epub",
            "epub",
            bytes.len() as i64,
            1,
            "fp-book",
            None,
        )
        .await
        .unwrap();
    (dir, db, file.id, data_dir)
}

async fn vec_count(db: &lgl_storage::Db) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM chunk_vectors")
        .fetch_one(db.pool())
        .await
        .unwrap()
}

#[tokio::test]
async fn index_cmd_text_only_preserves_phase_a() {
    let (_dir, db, _file, _data_dir) = setup().await;
    let (indexed, skipped, _failed) = index_cmd(&db, &None, None).await.unwrap();
    assert_eq!(indexed, 1);
    assert_eq!(skipped, 0);
    assert_eq!(vec_count(&db).await, 0);
    // Second run: fingerprint matches -> skipped.
    let (indexed, skipped, _failed) = index_cmd(&db, &None, None).await.unwrap();
    assert_eq!(indexed, 0);
    assert_eq!(skipped, 1);
}

#[tokio::test]
async fn index_cmd_with_mock_embedder_writes_vectors_and_reembeds() {
    let (_dir, db, _file, _data_dir) = setup().await;
    let mock = lgl_embed::MockProvider::new(16);
    let (indexed, _, _) = index_cmd(&db, &None, Some(&mock as &dyn lgl_embed::EmbeddingProvider))
        .await
        .unwrap();
    assert_eq!(indexed, 1);
    assert!(vec_count(&db).await > 0);
    // Same provider again: skip (identity + fingerprint match).
    let (indexed, skipped, _) =
        index_cmd(&db, &None, Some(&mock as &dyn lgl_embed::EmbeddingProvider))
            .await
            .unwrap();
    assert_eq!(indexed, 0);
    assert_eq!(skipped, 1);
    // Width change: identity differs -> re-embed at the new width.
    let mock2 = lgl_embed::MockProvider::new(8);
    let (indexed, _, _) = index_cmd(
        &db,
        &None,
        Some(&mock2 as &dyn lgl_embed::EmbeddingProvider),
    )
    .await
    .unwrap();
    assert_eq!(indexed, 1);
    let lens: Vec<i64> = sqlx::query_scalar("SELECT LENGTH(embedding) FROM chunk_vectors")
        .fetch_all(db.pool())
        .await
        .unwrap();
    assert!(!lens.is_empty());
    assert_eq!(lens[0], 8 * 4);
}
