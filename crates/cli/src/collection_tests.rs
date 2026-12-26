//! `collection-add --backend s3` (Slice 6): the CLI create path
//! mirrors the HTTP s3 rules (Slice 1 validators, no S3 I/O, the
//! storage conflict on duplicate `(bucket, prefix)`), and the
//! listing label still reads `s3://bucket/prefix`.

use crate::cli_test_support::test_db;
use crate::commands::{collection_add_s3, collection_location, local_collection_layout, run};
use crate::{Cli, Cmd};
use clap::Parser as _;
use lgl_core::CollectionMode;

#[test]
fn local_layout_derived_name_and_roots() {
    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("ebooks");
    std::fs::create_dir_all(&lib).unwrap();
    let (mode, name, root) =
        local_collection_layout(lib.to_str().unwrap(), None, "readonly").unwrap();
    assert_eq!(mode, CollectionMode::Readonly);
    assert_eq!(name, "ebooks");
    assert_eq!(root, lib.canonicalize().unwrap().to_str().unwrap());
    let (mode, name, _) =
        local_collection_layout(lib.to_str().unwrap(), Some("named".into()), "managed").unwrap();
    assert_eq!(mode, CollectionMode::Managed);
    assert_eq!(name, "named");
}

#[test]
fn local_layout_rejects_bad_inputs() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("not-a-dir.epub");
    std::fs::write(&file, b"x").unwrap();
    assert!(
        local_collection_layout(dir.path().join("nope").to_str().unwrap(), None, "readonly")
            .is_err()
    );
    assert!(local_collection_layout(file.to_str().unwrap(), None, "readonly").is_err());
    assert!(local_collection_layout(dir.path().to_str().unwrap(), None, "weird").is_err());
}

#[tokio::test]
async fn s3_create_roundtrip() {
    let (_dir, db, _data_dir) = test_db().await;
    let row = collection_add_s3(
        &db,
        "s3main",
        "my-bucket",
        "books/main",
        Some("us-east-1"),
        Some("https://s3.example.com"),
        "readonly",
    )
    .await
    .unwrap();
    assert_eq!(row.backend, "s3");
    assert!(row.root_path.is_none());
    assert_eq!(row.s3_bucket.as_deref(), Some("my-bucket"));
    assert_eq!(row.s3_prefix.as_deref(), Some("books/main"));
    assert_eq!(row.s3_region.as_deref(), Some("us-east-1"));
    assert_eq!(row.s3_endpoint.as_deref(), Some("https://s3.example.com"));
    assert_eq!(collection_location(&row), "s3://my-bucket/books/main");
    let stored = db.get_collection_by_name("s3main").await.unwrap();
    assert_eq!(stored.backend, "s3");
    assert!(stored.root_path.is_none());
}

#[tokio::test]
async fn s3_create_invalid_fields() {
    let (_dir, db, _data_dir) = test_db().await;
    for (bucket, prefix, region, endpoint) in [
        ("a/b", "books/main", None, None),
        ("  ", "books/main", None, None),
        ("ok-bucket", "books//main", None, None),
        ("ok-bucket", "", None, None),
        ("ok-bucket", "books/main", Some("a b"), None),
        ("ok-bucket", "books/main", None, Some("ftp://x")),
    ] {
        assert!(
            collection_add_s3(&db, "x", bucket, prefix, region, endpoint, "readonly")
                .await
                .is_err(),
            "bucket={bucket:?} prefix={prefix:?} region={region:?} endpoint={endpoint:?}",
        );
    }
    assert!(
        collection_add_s3(&db, "", "b", "p", None, None, "readonly")
            .await
            .is_err()
    );
    assert!(
        collection_add_s3(&db, "x", "b", "p", None, None, "bogus")
            .await
            .is_err()
    );
}

#[tokio::test]
async fn s3_create_duplicate_bucket_prefix_conflicts() {
    let (_dir, db, _data_dir) = test_db().await;
    collection_add_s3(&db, "one", "bkt", "p/main", None, None, "readonly")
        .await
        .unwrap();
    let err = collection_add_s3(&db, "two", "bkt", "p/main", None, None, "readonly")
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("conflict"),
        "duplicate must surface as a conflict, got {err}"
    );
    // A different prefix is a different collection.
    collection_add_s3(&db, "two", "bkt", "p/other", None, None, "managed")
        .await
        .unwrap();
}

#[test]
fn cli_s3_create_via_run() {
    let dir = tempfile::tempdir().unwrap();
    run(Cli {
        data_dir: Some(dir.path().to_path_buf()),
        cmd: Cmd::CollectionAdd {
            path: None,
            name: Some("s3cli".to_string()),
            mode: "readonly".to_string(),
            backend: "s3".to_string(),
            bucket: Some("bkt".to_string()),
            prefix: Some("books/main".to_string()),
            region: Some("auto".to_string()),
            endpoint: Some("https://acc.r2.cloudflarestorage.com".to_string()),
        },
    })
    .unwrap();
    let db = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(lgl_storage::Db::open(&dir.path().join("db.sqlite")))
        .unwrap();
    let row = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(db.get_collection_by_name("s3cli"))
        .unwrap();
    assert_eq!(row.backend, "s3");
    assert_eq!(collection_location(&row), "s3://bkt/books/main");
}

#[test]
fn cli_local_create_via_run() {
    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("ebooks");
    std::fs::create_dir_all(&lib).unwrap();
    run(Cli {
        data_dir: Some(dir.path().to_path_buf()),
        cmd: Cmd::CollectionAdd {
            path: Some(lib.to_str().unwrap().to_string()),
            name: None,
            mode: "readonly".to_string(),
            backend: "local".to_string(),
            bucket: None,
            prefix: None,
            region: None,
            endpoint: None,
        },
    })
    .unwrap();
    let db = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(lgl_storage::Db::open(&dir.path().join("db.sqlite")))
        .unwrap();
    let cols = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(db.list_collections())
        .unwrap();
    assert_eq!(cols.len(), 1);
    assert_eq!(
        collection_location(&cols[0]),
        lib.canonicalize().unwrap().to_str().unwrap()
    );
}

#[test]
fn cli_create_guards() {
    let dir = tempfile::tempdir().unwrap();
    let data_dir = Some(dir.path().to_path_buf());
    let missing_prefix = Cli {
        data_dir: data_dir.clone(),
        cmd: Cmd::CollectionAdd {
            path: None,
            name: Some("n".to_string()),
            mode: "readonly".to_string(),
            backend: "s3".to_string(),
            bucket: Some("b".to_string()),
            prefix: None,
            region: None,
            endpoint: None,
        },
    };
    let err = run(missing_prefix).unwrap_err();
    assert!(err.to_string().contains("--prefix is required"));
    let local_with_bucket = Cli {
        data_dir: data_dir.clone(),
        cmd: Cmd::CollectionAdd {
            path: Some("/tmp".to_string()),
            name: None,
            mode: "readonly".to_string(),
            backend: "local".to_string(),
            bucket: Some("b".to_string()),
            prefix: None,
            region: None,
            endpoint: None,
        },
    };
    let err = run(local_with_bucket).unwrap_err();
    assert!(err.to_string().contains("require --backend s3"));
    let s3_with_path = Cli {
        data_dir: data_dir.clone(),
        cmd: Cmd::CollectionAdd {
            path: Some("/tmp".to_string()),
            name: Some("n".to_string()),
            mode: "readonly".to_string(),
            backend: "s3".to_string(),
            bucket: Some("b".to_string()),
            prefix: Some("p".to_string()),
            region: None,
            endpoint: None,
        },
    };
    let err = run(s3_with_path).unwrap_err();
    assert!(err.to_string().contains("path must be empty"));
    let bogus_backend = Cli {
        data_dir: data_dir.clone(),
        cmd: Cmd::CollectionAdd {
            path: Some("/tmp".to_string()),
            name: None,
            mode: "readonly".to_string(),
            backend: "zip".to_string(),
            bucket: None,
            prefix: None,
            region: None,
            endpoint: None,
        },
    };
    let err = run(bogus_backend).unwrap_err();
    assert!(err.to_string().contains("use local|s3"));
}

#[test]
fn clap_parses_s3_create_flags() {
    let cli = Cli::try_parse_from([
        "lgl",
        "collection-add",
        "--backend",
        "s3",
        "--bucket",
        "bkt",
        "--prefix",
        "books/main",
        "--name",
        "s3main",
        "--mode",
        "managed",
        "--region",
        "auto",
        "--endpoint",
        "https://acc.r2.cloudflarestorage.com",
    ])
    .unwrap();
    match cli.cmd {
        Cmd::CollectionAdd {
            path,
            name,
            mode,
            backend,
            bucket,
            prefix,
            region,
            endpoint,
        } => {
            assert!(path.is_none());
            assert_eq!(name.as_deref(), Some("s3main"));
            assert_eq!(mode, "managed");
            assert_eq!(backend, "s3");
            assert_eq!(bucket.as_deref(), Some("bkt"));
            assert_eq!(prefix.as_deref(), Some("books/main"));
            assert_eq!(region.as_deref(), Some("auto"));
            assert_eq!(
                endpoint.as_deref(),
                Some("https://acc.r2.cloudflarestorage.com")
            );
        }
        other => panic!("expected collection-add, got {other:?}"),
    }
    let aliased = Cli::try_parse_from([
        "lgl",
        "collection-create",
        "--backend",
        "s3",
        "--bucket",
        "bkt",
        "--prefix",
        "p",
        "--name",
        "n",
    ])
    .unwrap();
    assert!(matches!(aliased.cmd, Cmd::CollectionAdd { .. }));
}
