//! Tests for `lgl-s3`: fake-backed ops + SeaweedFS capability probe.
//!
//! The fake tests cover every [`crate::ObjectStore`] op against
//! [`crate::FakeObjectStore`] (pagination across the 1000-key
//! boundary, prefix isolation, range clamping, error mapping for all
//! error classes, version-id simulation). The SeaweedFS integration
//! probe is gated behind `LGL_TEST_S3=1` (default off — CI/offline
//! stays green) and only records outcomes, never asserts them:
//! capability probes belong to Slices 3/5 (ADR-0004).

use std::future::poll_fn;
use std::pin::Pin;
use std::task::{Context, Poll};

use bytes::Bytes;
use futures_core::Stream;

use crate::{
    ByteRange, FakeObjectStore, InputStream, ObjectStore, ObjectStoreError, ObjectStream,
    probe_conditional_write,
};

/// In-order byte stream over in-memory chunks (test helper).
struct TestInput {
    chunks: std::vec::IntoIter<Result<Bytes, ObjectStoreError>>,
}

impl Stream for TestInput {
    type Item = Result<Bytes, ObjectStoreError>;

    fn poll_next(mut self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        Poll::Ready(self.chunks.next())
    }
}

/// One-shot input stream over in-memory bytes (test helper).
fn input_of(data: Vec<u8>) -> InputStream {
    let chunks = data
        .chunks(65_536)
        .map(|c| Ok(Bytes::copy_from_slice(c)))
        .collect::<Vec<_>>()
        .into_iter();
    Box::pin(TestInput { chunks })
}

/// Drain an output stream into bytes (test helper).
async fn collect(mut stream: ObjectStream) -> Vec<u8> {
    let mut out = Vec::new();
    loop {
        let item = poll_fn(|cx| stream.as_mut().poll_next(cx)).await;
        match item {
            Some(Ok(chunk)) => out.extend_from_slice(&chunk),
            Some(Err(_)) => panic!("unexpected stream error"),
            None => break,
        }
    }
    out
}

fn fake_with_bucket(bucket: &str) -> FakeObjectStore {
    let store = FakeObjectStore::new();
    store.create_bucket(bucket);
    store
}

#[tokio::test]
async fn fake_roundtrip_put_stat_get_delete() {
    let store = fake_with_bucket("bkt");
    let body = b"hello world".to_vec();
    let out = store
        .put(
            "bkt",
            "books/a.epub",
            input_of(body.clone()),
            body.len() as u64,
        )
        .await
        .unwrap();
    assert!(out.etag.is_some());
    assert_eq!(out.version_id, None);

    let meta = store.stat("bkt", "books/a.epub").await.unwrap();
    assert_eq!(meta.size, 11);
    assert_eq!(meta.key, "books/a.epub");
    assert!(meta.etag.is_some() && meta.last_modified.is_some());
    assert_eq!(meta.version_id, None);

    let bytes = collect(
        store
            .get_range("bkt", "books/a.epub", ByteRange::Whole, None)
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(bytes, body);

    store.delete("bkt", "books/a.epub").await.unwrap();
    assert_eq!(
        store.stat("bkt", "books/a.epub").await,
        Err(ObjectStoreError::NotFound)
    );
    assert!(matches!(
        store
            .get_range("bkt", "books/a.epub", ByteRange::Whole, None)
            .await,
        Err(ObjectStoreError::NotFound)
    ));
    // Delete is idempotent, like S3.
    store.delete("bkt", "books/a.epub").await.unwrap();
}

#[tokio::test]
async fn fake_list_prefix_isolation() {
    let store = fake_with_bucket("bkt");
    for (key, data) in [
        ("books/a/1.epub", b"one".to_vec()),
        ("books/a/2.epub", b"two".to_vec()),
        ("books/b/1.epub", b"three".to_vec()),
        ("other/1.epub", b"four".to_vec()),
    ] {
        let len = data.len() as u64;
        store.put("bkt", key, input_of(data), len).await.unwrap();
    }
    let keys: Vec<String> = store
        .list("bkt", "books/a/")
        .await
        .unwrap()
        .into_iter()
        .map(|m| m.key)
        .collect();
    assert_eq!(
        keys,
        vec!["books/a/1.epub".to_string(), "books/a/2.epub".to_string()]
    );

    // Raw string-prefix semantics (S3): "books/a" also matches
    // "books/a..." keys only — it never leaks into "books/b".
    let all: Vec<String> = store
        .list("bkt", "books/")
        .await
        .unwrap()
        .into_iter()
        .map(|m| m.key)
        .collect();
    assert_eq!(
        all,
        vec![
            "books/a/1.epub".to_string(),
            "books/a/2.epub".to_string(),
            "books/b/1.epub".to_string()
        ]
    );
    // List entries never carry version ids.
    for meta in store.list("bkt", "books/").await.unwrap() {
        assert_eq!(meta.version_id, None);
    }
}

#[tokio::test]
async fn fake_list_pagination_small_pages() {
    let store = FakeObjectStore::new().with_page_size(3);
    store.create_bucket("bkt");
    for i in 0..10 {
        store
            .put("bkt", &format!("k{i:02}"), input_of(vec![b'x']), 1)
            .await
            .unwrap();
    }
    let metas = store.list("bkt", "").await.unwrap();
    assert_eq!(metas.len(), 10);
    assert_eq!(metas[0].key, "k00");
    assert_eq!(metas[9].key, "k09");
    assert!(metas.windows(2).all(|w| w[0].key < w[1].key));
}

#[tokio::test]
async fn fake_list_crosses_1000_key_boundary() {
    // Default page size (1000): 2500 objects must all come back.
    let store = fake_with_bucket("bkt");
    for i in 0..2500 {
        store
            .put("bkt", &format!("k{i:04}"), input_of(vec![b'x']), 1)
            .await
            .unwrap();
    }
    let metas = store.list("bkt", "k").await.unwrap();
    assert_eq!(metas.len(), 2500);
    assert_eq!(metas[0].key, "k0000");
    assert_eq!(metas[2499].key, "k2499");
}

#[tokio::test]
async fn fake_range_clamping() {
    let store = fake_with_bucket("bkt");
    store
        .put("bkt", "k", input_of(b"0123456789".to_vec()), 10)
        .await
        .unwrap();
    let get = |range: ByteRange| {
        let store = store.clone();
        async move { collect(store.get_range("bkt", "k", range, None).await.unwrap()).await }
    };
    // End clamped to the last byte (S3 semantics).
    assert_eq!(
        get(ByteRange::Inclusive { start: 2, end: 999 }).await,
        b"23456789"
    );
    assert_eq!(get(ByteRange::From { start: 8 }).await, b"89");
    assert_eq!(get(ByteRange::Last { suffix: 3 }).await, b"789");
    // Suffix past the start returns the whole object.
    assert_eq!(get(ByteRange::Last { suffix: 50 }).await, b"0123456789");
    assert_eq!(get(ByteRange::Whole).await, b"0123456789");

    // Unsatisfiable ranges are Permanent.
    for range in [
        ByteRange::Inclusive { start: 10, end: 20 },
        ByteRange::From { start: 10 },
        ByteRange::Last { suffix: 0 },
    ] {
        assert!(matches!(
            store.get_range("bkt", "k", range, None).await,
            Err(ObjectStoreError::Permanent(ref m)) if m == "invalid range"
        ));
    }

    // Empty object: Whole reads as empty; non-Whole is unsatisfiable.
    store
        .put("bkt", "empty", input_of(vec![]), 0)
        .await
        .unwrap();
    assert_eq!(
        collect(
            store
                .get_range("bkt", "empty", ByteRange::Whole, None)
                .await
                .unwrap()
        )
        .await,
        Vec::<u8>::new()
    );
    assert!(matches!(
        store
            .get_range("bkt", "empty", ByteRange::From { start: 0 }, None)
            .await,
        Err(ObjectStoreError::Permanent(ref m)) if m == "invalid range"
    ));
}

#[tokio::test]
async fn fake_error_mapping_all_classes() {
    let store = fake_with_bucket("bkt");
    // Every op surfaces the injected class verbatim, exactly once.
    store.inject_failure("list", ObjectStoreError::NotFound);
    assert_eq!(store.list("bkt", "").await, Err(ObjectStoreError::NotFound));

    store.inject_failure("stat", ObjectStoreError::Forbidden);
    assert_eq!(
        store.stat("bkt", "k").await,
        Err(ObjectStoreError::Forbidden)
    );

    store.inject_failure(
        "get_range",
        ObjectStoreError::Transient("op: throttle".to_string()),
    );
    assert!(matches!(
        store.get_range("bkt", "k", ByteRange::Whole, None).await,
        Err(ObjectStoreError::Transient(ref m)) if m == "op: throttle"
    ));

    store.inject_failure(
        "put",
        ObjectStoreError::Permanent("put: invalid".to_string()),
    );
    assert_eq!(
        store.put("bkt", "k", input_of(vec![b'x']), 1).await,
        Err(ObjectStoreError::Permanent("put: invalid".to_string()))
    );

    store.inject_failure(
        "delete",
        ObjectStoreError::Other("delete: sdk failure".to_string()),
    );
    assert_eq!(
        store.delete("bkt", "k").await,
        Err(ObjectStoreError::Other("delete: sdk failure".to_string()))
    );

    // Only Transient is retryable; injections are one-shot.
    assert!(ObjectStoreError::Transient("x".to_string()).is_retryable());
    assert!(!ObjectStoreError::NotFound.is_retryable());
    assert!(!ObjectStoreError::Forbidden.is_retryable());
    assert!(!ObjectStoreError::Permanent("x".to_string()).is_retryable());
    assert!(!ObjectStoreError::Other("x".to_string()).is_retryable());
    assert_eq!(store.list("bkt", "").await, Ok(vec![]));
}

#[tokio::test]
async fn fake_unknown_bucket_is_not_found() {
    let store = FakeObjectStore::new();
    assert_eq!(
        store.list("nope", "").await,
        Err(ObjectStoreError::NotFound)
    );
    assert_eq!(
        store.stat("nope", "k").await,
        Err(ObjectStoreError::NotFound)
    );
    assert!(matches!(
        store.get_range("nope", "k", ByteRange::Whole, None).await,
        Err(ObjectStoreError::NotFound)
    ));
    assert_eq!(
        store.put("nope", "k", input_of(vec![b'x']), 1).await,
        Err(ObjectStoreError::NotFound)
    );
    assert_eq!(
        store.delete("nope", "k").await,
        Err(ObjectStoreError::NotFound)
    );
}

#[tokio::test]
async fn fake_put_content_length_mismatch_fails_closed() {
    let store = fake_with_bucket("bkt");
    let err = store
        .put("bkt", "k", input_of(vec![b'x', b'x', b'x']), 5)
        .await
        .unwrap_err();
    assert!(matches!(err, ObjectStoreError::Permanent(_)));
    // The object was not stored.
    assert_eq!(
        store.stat("bkt", "k").await,
        Err(ObjectStoreError::NotFound)
    );
}

#[tokio::test]
async fn fake_version_ids() {
    let store = fake_with_bucket("bkt");
    store.enable_versioning("bkt");
    let v1 = store
        .put("bkt", "k", input_of(b"one".to_vec()), 3)
        .await
        .unwrap()
        .version_id
        .unwrap();
    let v2 = store
        .put("bkt", "k", input_of(b"two!!".to_vec()), 5)
        .await
        .unwrap()
        .version_id
        .unwrap();
    assert_ne!(v1, v2);
    let meta = store.stat("bkt", "k").await.unwrap();
    assert_eq!(meta.version_id, Some(v2));
    assert_eq!(meta.size, 5);

    // Unversioned buckets never carry version ids.
    store.create_bucket("plain");
    let out = store
        .put("plain", "k", input_of(vec![b'x']), 1)
        .await
        .unwrap();
    assert_eq!(out.version_id, None);
    assert_eq!(store.stat("plain", "k").await.unwrap().version_id, None);
}

#[tokio::test]
async fn fake_pinned_get_serves_old_version() {
    let store = fake_with_bucket("bkt");
    store.enable_versioning("bkt");
    let v1 = store
        .put("bkt", "k", input_of(b"one".to_vec()), 3)
        .await
        .unwrap()
        .version_id
        .unwrap();
    // Overwrite: current version is now v2, v1 stays pinned-readable.
    store
        .put("bkt", "k", input_of(b"two!!".to_vec()), 5)
        .await
        .unwrap();
    assert_eq!(
        collect(
            store
                .get_range("bkt", "k", ByteRange::Whole, Some(&v1))
                .await
                .unwrap()
        )
        .await,
        b"one"
    );
    assert_eq!(
        collect(
            store
                .get_range("bkt", "k", ByteRange::Whole, None)
                .await
                .unwrap()
        )
        .await,
        b"two!!"
    );
    // Pinned ranges slice the pinned bytes.
    assert_eq!(
        collect(
            store
                .get_range(
                    "bkt",
                    "k",
                    ByteRange::Inclusive { start: 1, end: 1 },
                    Some(&v1)
                )
                .await
                .unwrap()
        )
        .await,
        b"n"
    );
    // Unknown version is NotFound; any pin on an unversioned bucket is
    // NotFound too (no history kept).
    assert!(matches!(
        store
            .get_range("bkt", "k", ByteRange::Whole, Some("v-nope"))
            .await,
        Err(ObjectStoreError::NotFound)
    ));
    store.create_bucket("plain");
    store
        .put("plain", "k", input_of(vec![b'x']), 1)
        .await
        .unwrap();
    assert!(matches!(
        store
            .get_range("plain", "k", ByteRange::Whole, Some("v1"))
            .await,
        Err(ObjectStoreError::NotFound)
    ));
}

#[test]
fn range_header_strings() {
    assert_eq!(ByteRange::Whole.range_header(), None);
    assert_eq!(
        ByteRange::Inclusive { start: 2, end: 999 }.range_header(),
        Some("bytes=2-999".to_string())
    );
    assert_eq!(
        ByteRange::From { start: 8 }.range_header(),
        Some("bytes=8-".to_string())
    );
    assert_eq!(
        ByteRange::Last { suffix: 3 }.range_header(),
        Some("bytes=-3".to_string())
    );
}

/// SeaweedFS capability probe, gated behind `LGL_TEST_S3=1`
/// (default off). Records — never asserts — conditional-PUT and
/// version-id outcomes. Run shape + digest: docs/adr/adr-0004-s3-storage.md.
#[cfg(feature = "client")]
#[tokio::test]
async fn seaweedfs_capability_probe() -> anyhow::Result<()> {
    if std::env::var("LGL_TEST_S3").is_err() {
        return Ok(());
    }
    let endpoint = std::env::var("LGL_TEST_S3_ENDPOINT")
        .unwrap_or_else(|_| "http://127.0.0.1:18333".to_string());
    // Credentials come from the runner's env (see crates/s3/README.md):
    // LGL_TEST_S3=1 with AWS_ACCESS_KEY_ID=test AWS_SECRET_ACCESS_KEY=test.

    let sdk_config = aws_config::load_defaults(aws_config::BehaviorVersion::latest()).await;
    let raw = aws_sdk_s3::Client::from_conf(
        aws_sdk_s3::config::Builder::from(&sdk_config)
            .endpoint_url(endpoint.clone())
            .region(aws_config::Region::new("us-east-1"))
            .force_path_style(true)
            .build(),
    );
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let bucket = format!("lgl-slice2-{stamp}");
    raw.create_bucket().bucket(&bucket).send().await?;

    // Trait round-trip (the lgl-s3 client, bounded timeouts).
    let store = crate::S3ObjectStore::from_config(
        &crate::StoreConfig {
            region: Some("us-east-1".to_string()),
            endpoint_url: Some(endpoint.clone()),
            force_path_style: true,
        },
        None,
    )
    .await?;
    let body = b"hello world".to_vec();
    store
        .put(
            &bucket,
            "probe/key.txt",
            input_of(body.clone()),
            body.len() as u64,
        )
        .await?;
    let meta = store.stat(&bucket, "probe/key.txt").await?;
    assert_eq!(meta.size, 11);
    assert_eq!(
        collect(
            store
                .get_range(&bucket, "probe/key.txt", ByteRange::Whole, None)
                .await?
        )
        .await,
        body
    );
    let listed: Vec<String> = store
        .list(&bucket, "probe/")
        .await?
        .into_iter()
        .map(|m| m.key)
        .collect();
    assert_eq!(listed, vec!["probe/key.txt".to_string()]);
    store.delete(&bucket, "probe/key.txt").await?;
    assert_eq!(
        store.stat(&bucket, "probe/key.txt").await,
        Err(ObjectStoreError::NotFound)
    );

    // Capability 1: conditional PUT (If-None-Match: *).
    let conditional_put = match raw
        .put_object()
        .bucket(&bucket)
        .key("probe/conditional.txt")
        .body(aws_sdk_s3::primitives::ByteStream::from(
            Bytes::from_static(b"first"),
        ))
        .if_none_match("*")
        .send()
        .await
    {
        Ok(_) => {
            let second = raw
                .put_object()
                .bucket(&bucket)
                .key("probe/conditional.txt")
                .body(aws_sdk_s3::primitives::ByteStream::from(
                    Bytes::from_static(b"second"),
                ))
                .if_none_match("*")
                .send()
                .await;
            match second {
                Err(_) => "supported (412 on existing key)",
                Ok(_) => "NOT supported (existing key overwritten)",
            }
        }
        Err(_) => "NOT supported (first conditional put rejected)",
    };
    println!("CAPABILITY conditional_put_if_none_match_star: {conditional_put}");

    // Capability 2: version ids on a versioned bucket.
    raw.put_bucket_versioning()
        .bucket(&bucket)
        .versioning_configuration(
            aws_sdk_s3::types::VersioningConfiguration::builder()
                .status(aws_sdk_s3::types::BucketVersioningStatus::Enabled)
                .build(),
        )
        .send()
        .await?;
    let v1 = raw
        .put_object()
        .bucket(&bucket)
        .key("probe/versioned.txt")
        .body(aws_sdk_s3::primitives::ByteStream::from(
            Bytes::from_static(b"v1"),
        ))
        .send()
        .await?
        .version_id
        .clone();
    let v2 = raw
        .put_object()
        .bucket(&bucket)
        .key("probe/versioned.txt")
        .body(aws_sdk_s3::primitives::ByteStream::from(
            Bytes::from_static(b"v2"),
        ))
        .send()
        .await?
        .version_id
        .clone();
    let version_ids = match (v1, v2) {
        (Some(a), Some(b)) if a != b => "supported (distinct version ids per put)",
        (Some(_), Some(_)) => "NOT supported (same version id returned twice)",
        _ => "NOT supported (no version id returned)",
    };
    println!("CAPABILITY version_id: {version_ids}");

    // Best-effort cleanup.
    for key in ["probe/conditional.txt", "probe/versioned.txt"] {
        let _ = raw.delete_object().bucket(&bucket).key(key).send().await;
    }
    let _ = raw.delete_bucket().bucket(&bucket).send().await;
    Ok(())
}

#[tokio::test]
async fn probe_conditional_write_false_when_backend_ignores_header() {
    // Default fake: conditional puts behave like plain
    // overwrites (a header-ignoring backend), so the probe's
    // second put succeeds and the probe reports false. The write
    // path then falls back to head-then-put + hash compare.
    let store = fake_with_bucket("bkt");
    assert!(!store.conditional_put_supported());
    assert!(!probe_conditional_write(&store, "bkt").await);
    // The probe object never outlives the probe.
    let all = store.list("bkt", ".lgl-s3-probe/").await.unwrap();
    assert!(
        all.is_empty(),
        "probe object deleted after probing: {all:?}"
    );
}

#[tokio::test]
async fn probe_conditional_write_true_when_backend_honors_header() {
    let store = fake_with_bucket("bkt");
    store.set_conditional_put_supported(true);
    assert!(probe_conditional_write(&store, "bkt").await);
    let all = store.list("bkt", ".lgl-s3-probe/").await.unwrap();
    assert!(
        all.is_empty(),
        "probe object deleted after probing: {all:?}"
    );
    // A missing bucket fails the probe (false = fallback), never
    // an error (the probe is a capability question, not a query).
    let empty = FakeObjectStore::new();
    assert!(!probe_conditional_write(&empty, "nope").await);
}

#[tokio::test]
async fn fake_put_if_absent_refuses_existing_preserving_bytes_when_supported() {
    let store = fake_with_bucket("bkt");
    store.set_conditional_put_supported(true);
    store
        .put("bkt", "k", input_of(b"first".to_vec()), 5)
        .await
        .unwrap();
    let err = store
        .put_if_absent("bkt", "k", input_of(b"other".to_vec()), 5)
        .await
        .unwrap_err();
    assert!(
        matches!(err, ObjectStoreError::PreconditionFailed),
        "existing key is a protocol outcome, not a transport error: {err:?}"
    );
    assert_eq!(
        collect(
            store
                .get_range("bkt", "k", ByteRange::Whole, None)
                .await
                .unwrap()
        )
        .await,
        b"first".to_vec()
    );
    store
        .put_if_absent("bkt", "fresh", input_of(b"ok!!".to_vec()), 4)
        .await
        .unwrap();
    assert_eq!(store.stat("bkt", "fresh").await.unwrap().size, 4);
}

#[tokio::test]
async fn fake_presign_get_stub_shape_and_ttl() {
    let store = fake_with_bucket("bkt");
    let headers = crate::PresignHeaders {
        content_type: Some("application/epub+zip".to_string()),
        content_disposition: Some("attachment; filename=\"book.epub\"".to_string()),
    };
    let url = store
        .presign_get(
            "bkt",
            "books/a.epub",
            Some("v00000001"),
            &headers,
            std::time::Duration::from_secs(300),
        )
        .await
        .unwrap();
    assert!(
        url.starts_with("https://fake-s3.test/bkt/books/a.epub?"),
        "{url}"
    );
    assert!(url.contains("X-Amz-Expires=300"), "{url}");
    assert!(url.contains("versionId=v00000001"), "{url}");
    assert!(
        url.contains("response-content-type=application%2Fepub%2Bzip"),
        "{url}"
    );
    assert!(url.contains("book.epub"), "{url}");
    // TTL flows through verbatim.
    let url = store
        .presign_get(
            "bkt",
            "books/a.epub",
            None,
            &crate::PresignHeaders::default(),
            std::time::Duration::from_secs(600),
        )
        .await
        .unwrap();
    assert!(url.contains("X-Amz-Expires=600"), "{url}");
    assert!(!url.contains("versionId"), "{url}");
    assert!(!url.contains("response-content-"), "{url}");
    // Signing never checks existence (real signing does not either).
    let url = store
        .presign_get(
            "nope",
            "missing/key",
            None,
            &crate::PresignHeaders::default(),
            std::time::Duration::from_secs(10),
        )
        .await
        .unwrap();
    assert!(url.contains("/nope/missing/key"), "{url}");
    // Injected failure surfaces as-is, exactly once.
    store.inject_failure("presign_get", ObjectStoreError::NotFound);
    assert_eq!(
        store
            .presign_get(
                "bkt",
                "k",
                None,
                &crate::PresignHeaders::default(),
                std::time::Duration::from_secs(10)
            )
            .await,
        Err(ObjectStoreError::NotFound)
    );
}

/// Production `presign_get` through the gated-runner pattern
/// (Slice 2 README: `LGL_TEST_S3=1` with `AWS_*` in the runner's
/// env, default off so CI/offline stays green). Signing is offline
/// — no bucket is touched — but the URL shape is asserted against
/// the real SDK signer: bucket/key, expiry, version pin, and the
/// response-override encodings the fake's stub mirrors.
#[cfg(feature = "client")]
#[tokio::test]
async fn seaweedfs_presign_get_shape() -> anyhow::Result<()> {
    if std::env::var("LGL_TEST_S3").is_err() {
        return Ok(());
    }
    let endpoint = std::env::var("LGL_TEST_S3_ENDPOINT")
        .unwrap_or_else(|_| "http://127.0.0.1:18333".to_string());
    let store = crate::S3ObjectStore::from_config(
        &crate::StoreConfig {
            region: Some("us-east-1".to_string()),
            endpoint_url: Some(endpoint.clone()),
            force_path_style: true,
        },
        None,
    )
    .await?;
    let headers = crate::PresignHeaders {
        content_type: Some("application/epub+zip".to_string()),
        content_disposition: Some("attachment; filename=\"book.epub\"".to_string()),
    };
    let url = store
        .presign_get(
            "bkt",
            "books/a.epub",
            Some("v00000001"),
            &headers,
            std::time::Duration::from_secs(300),
        )
        .await?;
    println!("PRESIGNED_SHAPE {url}");
    assert!(
        url.starts_with(&format!("{endpoint}/bkt/books/a.epub?")),
        "{url}"
    );
    assert!(url.contains("X-Amz-Expires=300"), "{url}");
    assert!(url.contains("X-Amz-Signature="), "{url}");
    assert!(url.contains("versionId=v00000001"), "{url}");
    assert!(
        url.contains("response-content-type=application%2Fepub%2Bzip"),
        "{url}"
    );
    assert!(url.contains("book.epub"), "{url}");
    Ok(())
}

#[tokio::test]
async fn fake_put_if_absent_overwrites_when_unsupported() {
    // Header-ignoring behavior: the conditional put overwrites.
    // This is the exact shape the probe turns into a `false`.
    let store = fake_with_bucket("bkt");
    store
        .put("bkt", "k", input_of(b"first".to_vec()), 5)
        .await
        .unwrap();
    store
        .put_if_absent("bkt", "k", input_of(b"other".to_vec()), 5)
        .await
        .unwrap();
    assert_eq!(
        collect(
            store
                .get_range("bkt", "k", ByteRange::Whole, None)
                .await
                .unwrap()
        )
        .await,
        b"other".to_vec()
    );
}
