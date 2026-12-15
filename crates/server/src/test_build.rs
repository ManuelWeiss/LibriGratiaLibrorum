//! Test builders: patch helpers, the SSE reader, fixture bytes + file seeder.

use axum::Router;
use axum::http::{HeaderMap, StatusCode, header};
use tower::ServiceExt;

use crate::test_support::send;
pub(crate) async fn patch_book(
    app: Router,
    uuid: &str,
    cookie: &str,
    patch: serde_json::Value,
) -> (StatusCode, serde_json::Value) {
    let body = patch.to_string();
    let (s, _, b) = send(
        app,
        "PATCH",
        &format!("/api/v1/books/{uuid}"),
        Some(cookie),
        None,
        Some(&body),
    )
    .await;
    let v: serde_json::Value = serde_json::from_slice(&b).unwrap_or(serde_json::json!({}));
    (s, v)
}

/// POST a JSON value and parse the response body as JSON.
pub(crate) async fn post_json_value(
    app: Router,
    uri: &str,
    cookie: Option<&str>,
    body: &serde_json::Value,
) -> (StatusCode, serde_json::Value) {
    let text = body.to_string();
    let (s, _, b) = send(app, "POST", uri, cookie, None, Some(&text)).await;
    let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
    (s, v)
}

/// GET one downloadable file and assert status/counterpart bytes/MIME.
pub(crate) async fn download_expect(
    app: Router,
    uuid: &str,
    file_id: i64,
    cookie: Option<&str>,
    bytes: &[u8],
    mime: &str,
) -> HeaderMap {
    let (s, h, body) = download_file(app, uuid, file_id, cookie).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(body, bytes);
    assert_eq!(
        h.get("content-type").and_then(|v| v.to_str().ok()),
        Some(mime)
    );
    h
}

/// GET one downloadable file's bytes + headers.
pub(crate) async fn download_file(
    app: Router,
    uuid: &str,
    file_id: i64,
    cookie: Option<&str>,
) -> (StatusCode, HeaderMap, Vec<u8>) {
    use crate::test_support::get_with_cookie;
    get_with_cookie(
        app,
        &format!("/api/v1/books/{uuid}/files/{}/download", file_id),
        cookie,
    )
    .await
}

pub(crate) async fn patch_book_bearer(
    app: Router,
    uuid: &str,
    token: &str,
    patch: serde_json::Value,
) -> (StatusCode, serde_json::Value) {
    let body = patch.to_string();
    let (s, _, b) = send(
        app,
        "PATCH",
        &format!("/api/v1/books/{uuid}"),
        None,
        Some(token),
        Some(&body),
    )
    .await;
    let v: serde_json::Value = serde_json::from_slice(&b).unwrap_or(serde_json::json!({}));
    (s, v)
}

/// Drain an SSE body until `wait` expires, stopping early once
/// `stop_on` (if given) has arrived in the text.
pub(crate) async fn sse_text(
    body: axum::body::Body,
    wait: std::time::Duration,
    stop_on: Option<&str>,
) -> String {
    use http_body_util::BodyExt as _;
    let mut body = body;
    let mut bytes = Vec::new();
    let deadline = std::time::Instant::now() + wait;
    loop {
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        if remaining.is_zero() {
            break;
        }
        match tokio::time::timeout(remaining, body.frame()).await {
            Ok(Some(Ok(frame))) => {
                if let Ok(data) = frame.into_data() {
                    bytes.extend_from_slice(&data);
                    if let Some(needle) = stop_on
                        && String::from_utf8_lossy(&bytes).contains(needle)
                    {
                        break;
                    }
                }
            }
            Ok(Some(Err(_))) | Ok(None) => break,
            Err(_) => break,
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

/// Open the SSE stream (status + headers + body) for the readers below.
pub(crate) async fn events_response(
    app: Router,
    cookie: Option<&str>,
    last_event_id: Option<i64>,
) -> (StatusCode, HeaderMap, axum::body::Body) {
    let mut b = axum::http::Request::builder().uri("/api/v1/events");
    if let Some(c) = cookie {
        b = b.header(header::COOKIE, c);
    }
    if let Some(id) = last_event_id {
        b = b.header("last-event-id", id.to_string());
    }
    let res = app
        .oneshot(b.body(axum::body::Body::empty()).unwrap())
        .await
        .unwrap();
    let status = res.status();
    let headers = res.headers().clone();
    (status, headers, res.into_body())
}

pub(crate) async fn read_sse(
    app: Router,
    cookie: Option<&str>,
    last_event_id: Option<i64>,
    wait: std::time::Duration,
) -> (StatusCode, HeaderMap, String) {
    let (status, headers, body) = events_response(app, cookie, last_event_id).await;
    let text = sse_text(body, wait, None).await;
    (status, headers, text)
}

pub(crate) fn epub_bytes() -> Vec<u8> {
    // ZIP local-file magic is all the EPUB probe needs; the download
    // endpoint serves bytes and sniffs the head, it does not parse.
    let mut v = vec![0x50, 0x4B, 0x03, 0x04];
    v.extend_from_slice(b"epub-bytes-here");
    v.resize(2048, 0xAB);
    v
}

pub(crate) fn mobi_bytes() -> Vec<u8> {
    let mut v = vec![0u8; 512];
    v[60..64].copy_from_slice(b"BOOK");
    v[64..68].copy_from_slice(b"MOBI");
    v[100..112].copy_from_slice(b"mobi-bytes!!");
    v
}

/// A real parseable EPUB (zip with container + OPF), built with
/// the workspace `zip` crate. The upload/watched paths parse
/// fully, so they need real bytes — the fake `epub_bytes()` above
/// is zip-magic only and would (correctly) fail validation.
pub(crate) fn real_epub_bytes(title: &str, creator: &str) -> Vec<u8> {
    use std::io::{Cursor, Write as _};
    const CONTAINER: &str = r#"<?xml version="1.0"?>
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
  </metadata>
  <manifest><item id="t" href="t.xhtml" media-type="application/xhtml+xml"/></manifest>
  <spine><itemref idref="t"/></spine>
</package>"#
    );
    let mut w = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, data) in [
        ("mimetype", "application/epub+zip"),
        ("META-INF/container.xml", CONTAINER),
        ("OEBPS/content.opf", &opf),
        ("OEBPS/t.xhtml", "<html><body>hi</body></html>"),
    ] {
        w.start_file(
            name,
            zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored),
        )
        .unwrap();
        w.write_all(data.as_bytes()).unwrap();
    }
    w.finish().unwrap().into_inner()
}

/// A real parseable MOBI (700-byte PDB scaffold from the formats
/// test support: title/creator/publisher/identifier in EXTH).
pub(crate) fn real_mobi_bytes() -> Vec<u8> {
    fn put_u16(buf: &mut [u8], off: usize, v: u16) {
        buf[off..off + 2].copy_from_slice(&v.to_be_bytes());
    }
    fn put_u32(buf: &mut [u8], off: usize, v: u32) {
        buf[off..off + 4].copy_from_slice(&v.to_be_bytes());
    }
    let mut b = vec![0u8; 700];
    b[0..9].copy_from_slice(b"Test Book");
    b[60..64].copy_from_slice(b"BOOK");
    b[64..68].copy_from_slice(b"MOBI");
    put_u16(&mut b, 76, 1);
    put_u32(&mut b, 78, 100);
    let r = 100;
    put_u16(&mut b, r, 1);
    b[r + 16..r + 20].copy_from_slice(b"MOBI");
    let m = r + 16;
    put_u32(&mut b, m + 4, 0xE8);
    put_u32(&mut b, m + 8, 2);
    put_u32(&mut b, m + 12, 65001);
    let title = b"Mob Title";
    let recs: &[&[u8]] = &[b"Jane Doe", b"Pub Co", b"<p>Desc</p>", b"978-0-00-000000-0"];
    let types = [100u32, 101, 103, 104];
    let exth_hlen = 12 + recs.iter().map(|d| 8 + d.len()).sum::<usize>();
    let e = m + 0xE8;
    let tpos = e + exth_hlen;
    b[tpos..tpos + title.len()].copy_from_slice(title);
    put_u32(&mut b, r + 0x54, (tpos - r) as u32);
    put_u32(&mut b, r + 0x58, title.len() as u32);
    put_u32(&mut b, r + 0x5C, 9);
    put_u32(&mut b, r + 0x80, 0x40);
    b[e..e + 4].copy_from_slice(b"EXTH");
    put_u32(&mut b, e + 4, exth_hlen as u32);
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

/// EPUB whose OPF entry trips the decompression-ratio cap
/// (>1000x): 3 MB of highly compressible bytes. Sniffs as EPUB
/// but `read_package` must reject it (400), never expand it.
pub(crate) fn bomb_epub_bytes() -> Vec<u8> {
    use std::io::{Cursor, Write as _};
    const CONTAINER: &str = r#"<?xml version="1.0"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles>
</container>"#;
    let bomb = vec![b'a'; 3_000_000];
    let mut w = zip::ZipWriter::new(Cursor::new(Vec::new()));
    w.start_file(
        "mimetype",
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored),
    )
    .unwrap();
    w.write_all(b"application/epub+zip").unwrap();
    w.start_file(
        "META-INF/container.xml",
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored),
    )
    .unwrap();
    w.write_all(CONTAINER.as_bytes()).unwrap();
    w.start_file(
        "OEBPS/content.opf",
        zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated),
    )
    .unwrap();
    w.write_all(&bomb).unwrap();
    w.finish().unwrap().into_inner()
}

pub(crate) fn png_bytes() -> Vec<u8> {
    let mut v = b"\x89PNG\r\n\x1a\n".to_vec();
    v.extend_from_slice(b"fake-png-cover-data");
    v
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn add_book(
    db: &lgl_storage::Db,
    title: &str,
    coll_id: i64,
    rel: &str,
    format: &str,
    bytes: &[u8],
    root: &std::path::Path,
    write_disk: bool,
) -> (lgl_storage::BookRow, lgl_storage::BookFileRow) {
    let book = db
        .insert_book(title, &title.to_lowercase(), None, None, None, None, None)
        .await
        .unwrap();
    let file = db
        .insert_file(
            book.id,
            coll_id,
            rel,
            rel,
            format,
            bytes.len() as i64,
            1,
            &format!("fp-{title}"),
            None,
        )
        .await
        .unwrap();
    if write_disk {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }
    (book, file)
}
