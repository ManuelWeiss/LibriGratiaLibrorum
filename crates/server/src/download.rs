//! Per-file download (`GET /api/v1/books/{uuid}/files/{file_id}/download`).
//!
//! This is the OPDS acquisition link target, so it accepts the same
//! credentials as the feeds (session cookie, Bearer, or Basic under
//! the OPDS transport policy — see `crate::opds`): an OPDS reader
//! that browses with Basic auth must be able to follow the links it
//! was given. JSON REST routes keep the cookie/Bearer-only contract.

use axum::body::Body;
use axum::extract::{ConnectInfo, Path, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use lgl_api::ProblemDetails;
use std::net::SocketAddr;
#[cfg(feature = "s3")]
use std::time::Duration;

use crate::books::file_basename;
#[cfg(feature = "s3")]
use crate::errors::range_not_satisfiable;
use crate::errors::{file_unavailable, internal_error, not_found_response};
use crate::opds::opds_authenticated_user;
use crate::session::db_ref;
use crate::state::AppState;

/// MIME sniffed from the file's own bytes via `lgl-formats` handler
/// probes (never the extension, never stored metadata). Unknown content
/// is served as `application/octet-stream` (with `nosniff` + attachment
/// the client cannot be tricked into rendering it as anything else).
/// Shared by download (attachment) and content (inline): the sniff
/// rule is identical, only the disposition/headers differ.
pub(crate) fn sniff_download_mime(head: &[u8]) -> &'static str {
    use lgl_formats::FormatHandler as _;
    let limits = lgl_formats::ParseLimits::default();
    if lgl_formats::epub::EpubHandler::new(limits.clone()).probe(head) {
        "application/epub+zip"
    } else if lgl_formats::mobi::MobiHandler::new(limits).probe(head) {
        "application/x-mobipocket-ebook"
    } else {
        "application/octet-stream"
    }
}

/// MIME derived from the stored `format` at presign issue time
/// (Slice 7 — the presigned path must not fetch server bytes).
///
/// The mapping is the same 1:1 the content sniff produces for
/// every `format` value, because `format` ITSELF is content-derived
/// at scan time (magic wins over the extension:
/// `scanner::classify::detect_format` /
/// `scanner::scan_s3::detect_format_bytes` probe the bytes, and
/// `book_files.format` is CHECK-constrained to
/// `epub`/`mobi`/`azw3` — migration `0001`):
/// - `epub` — the EPUB probe hit, sniffed here as
///   `application/epub+zip` (both probes agree);
/// - `mobi`/`azw3` — the MOBI/AZW3 probe hit (both are MOBI
///   containers; the scanner records `azw3` only when the
///   extension says so), sniffed here as
///   `application/x-mobipocket-ebook` (same as
///   `opds::opds_mime_for_format`);
/// - anything else (a corrupt row the CHECK should never allow)
///   falls back to `application/octet-stream`, exactly the sniff
///   fallback for unknown bytes. No `mime` column / migration is
///   needed (ADR D1-B's "stored at scan time" letter is satisfied
///   by `format`, which is stored at scan time from the bytes).
///
/// Deviation note: a row whose object bytes were replaced
/// out-of-band WITHOUT a rescan keeps its scan-time format, so the
/// presigned MIME can be stale where the proxied sniff would be
/// fresh. Bytes are identical either way; the MIME is a pure
/// client hint served with `nosniff` + `attachment`, and a rescan
/// fixes the row.
#[cfg(feature = "s3")]
pub(crate) fn mime_for_format(format: &str) -> &'static str {
    match format {
        "epub" => "application/epub+zip",
        "mobi" | "azw3" => "application/x-mobipocket-ebook",
        _ => "application/octet-stream",
    }
}

/// Server-derived `Content-Disposition` file name: ASCII-safe rendering
/// of the stored file name (alphanumerics plus `.`, `-`, `_`; anything
/// else becomes `_`), so no raw path, quote, or control byte can reach
/// the header. Falls back to `download` when nothing survives.
fn download_filename(rel_path_raw: &str) -> String {
    let sanitized: String = file_basename(rel_path_raw)
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let name = sanitized.trim_matches(|c| c == '.' || c == '_' || c == '-');
    let name = if name.is_empty() { "download" } else { name };
    name.chars().take(100).collect()
}

/// Chunk stream over the single fd opened for a download. A producer
/// thread reads the fd (never the path again), so bytes come from the
/// opened snapshot: a later rename/replace/truncate of the path cannot
/// change what is served (plan section 11). Reading stops at the length
/// the fd reported when it was opened. Shared by download and content.
pub(crate) fn spawn_fd_stream(
    mut file: lgl_collfs::OpenedFile,
    total: u64,
) -> crate::channel_stream::ChannelStream<std::io::Error> {
    let (tx, rx) = tokio::sync::mpsc::channel(8);
    std::thread::spawn(move || {
        use std::io::Read as _;
        let mut remaining = total;
        let mut buf = vec![0u8; 65536];
        while remaining > 0 {
            let want = remaining.min(buf.len() as u64) as usize;
            match file.read(&mut buf[..want]) {
                Ok(0) => break,
                Ok(n) => {
                    remaining -= n as u64;
                    if tx.blocking_send(Ok(buf[..n].to_vec())).is_err() {
                        break;
                    }
                }
                Err(e) => {
                    let _ = tx.blocking_send(Err(e));
                    break;
                }
            }
        }
    });
    crate::channel_stream::ChannelStream { rx }
}

/// Bytes source for one visible file row, dispatched on the
/// collection backend (Slice 3, ADR-0004 D1/D2):
/// - `Local`: the single fd opened descriptor-relative to the
///   collection root, with the sniff head read from the same fd and
///   the fd rewound for streaming. The single open is the security
///   invariant for both download and content (plan §11): the path is
///   never re-resolved, and the stream serves the opened snapshot.
/// - `S3` (feature `s3` only): the store handle plus the addressed
///   object (`bucket`, `key`, and the `version_id` pinned by the
///   `stat` at open when the store reports one). No bytes are fetched
///   at open; the handler makes exactly one ranged `get_range` for
///   the body (see [`s3_body_stream`]) and peeks its head for MIME
///   sniffing. On an unversioned bucket there is nothing to pin and
///   the single GET itself is the point-in-time read.
pub(crate) enum OpenedBody {
    Local {
        opened: lgl_collfs::OpenedFile,
        head: Vec<u8>,
    },
    #[cfg(feature = "s3")]
    S3 {
        store: std::sync::Arc<dyn lgl_s3::ObjectStore>,
        bucket: String,
        key: String,
        version_id: Option<String>,
    },
}

pub(crate) struct OpenedVisibleFile {
    pub(crate) body: OpenedBody,
    pub(crate) total: u64,
    /// Book row id (warn-log identity only; never bucket/key).
    pub(crate) book_id: i64,
    /// Stored raw relative path (download's server-derived filename
    /// only; content never exposes it).
    pub(crate) rel_path_raw: String,
    /// Stored format (`epub`/`mobi`/`azw3`); the presigned MIME is
    /// derived from this at issue time ([`mime_for_format`]).
    pub(crate) format: String,
}

#[cfg(feature = "s3")]
pub(crate) async fn s3_get_range(
    store: &dyn lgl_s3::ObjectStore,
    bucket: &str,
    key: &str,
    range: lgl_s3::ByteRange,
    version_id: Option<&str>,
    book_id: i64,
    log: &'static str,
) -> Result<lgl_s3::ObjectStream, Response> {
    store
        .get_range(bucket, key, range, version_id)
        .await
        .map_err(|e| crate::object_store::map_store_error(e, book_id, log))
}

/// One body stream for an s3 file: the single forwarded `get_range`
/// for `range`, with its head buffered for MIME sniffing (the head
/// is the first bytes of this same stream, never a second fetch).
/// Returns `(sniff head, head-prefixed stream)`.
#[cfg(feature = "s3")]
pub(crate) async fn s3_body_stream(
    store: &dyn lgl_s3::ObjectStore,
    bucket: &str,
    key: &str,
    range: lgl_s3::ByteRange,
    version_id: Option<&str>,
    book_id: i64,
    log: &'static str,
) -> Result<(Vec<u8>, crate::object_store::HeadPrefixedStream), Response> {
    let stream = s3_get_range(store, bucket, key, range, version_id, book_id, log).await?;
    crate::object_store::peek_stream_head(stream, 4096, book_id, log).await
}

/// MIME head probe for a non-zero content range: the local path
/// sniffs from the file head (offset 0) before seeking, so an s3
/// range body starting past 0 needs the same head. This is a small
/// head GET only — the body itself stays the one forwarded range.
#[cfg(feature = "s3")]
pub(crate) async fn s3_head_probe(
    store: &dyn lgl_s3::ObjectStore,
    bucket: &str,
    key: &str,
    version_id: Option<&str>,
    total: u64,
    book_id: i64,
    log: &'static str,
) -> Result<Vec<u8>, Response> {
    let end = total.saturating_sub(1).min(4095);
    let stream = s3_get_range(
        store,
        bucket,
        key,
        lgl_s3::ByteRange::Inclusive { start: 0, end },
        version_id,
        book_id,
        log,
    )
    .await?;
    let (head, _prefixed) =
        crate::object_store::peek_stream_head(stream, 4096, book_id, log).await?;
    Ok(head)
}

pub(crate) async fn open_visible_book_file(
    // `_state` only when the s3 feature is off (no store to resolve).
    _state: &AppState,
    db: &lgl_storage::Db,
    user_id: i64,
    is_admin: bool,
    uuid: &str,
    file_id_raw: &str,
    log: &'static str,
) -> Result<OpenedVisibleFile, Response> {
    // A non-numeric file_id is simply a nonexistent file: identical 404.
    let Ok(file_id) = file_id_raw.parse::<i64>() else {
        return Err(not_found_response());
    };
    let row = match db.visible_book_file(user_id, is_admin, uuid, file_id).await {
        Ok(Some(row)) => row,
        Ok(None) => return Err(not_found_response()),
        Err(e) => {
            tracing::warn!(error = %e, "{}", log);
            return Err(internal_error());
        }
    };
    // Dispatch on the collection backend. The authz/404 gate above
    // is shared and runs BEFORE any store call (invisible s3 rows
    // answer the identical 404 with zero store operations).
    if row.backend == "s3" {
        #[cfg(feature = "s3")]
        {
            let (Some(bucket), Some(prefix)) = (row.s3_bucket.as_deref(), row.s3_prefix.as_deref())
            else {
                tracing::warn!(book_id = row.book_id, "{}", log);
                return Err(file_unavailable());
            };
            let store = match _state
                .object_store_for(row.s3_region.as_deref(), row.s3_endpoint.as_deref())
                .await
            {
                Ok(store) => store,
                Err(e) => {
                    tracing::warn!(error = %e, book_id = row.book_id, "{}", log);
                    return Err(file_unavailable());
                }
            };
            let key = crate::object_store::s3_key(prefix, &row.rel_path_norm);
            // Stat at open: total for Content-Length / 416, plus the
            // version pin for the body GET (when the bucket reports
            // one). `NotFound` here is the identical 404 (the DB
            // says present but the store has no such object — the
            // same answer an invisible row gives).
            let meta = match store.stat(bucket, &key).await {
                Ok(meta) => meta,
                Err(e) => {
                    return Err(crate::object_store::map_store_error(e, row.book_id, log));
                }
            };
            return Ok(OpenedVisibleFile {
                body: OpenedBody::S3 {
                    store,
                    bucket: bucket.to_string(),
                    key,
                    version_id: meta.version_id,
                },
                total: meta.size,
                book_id: row.book_id,
                rel_path_raw: row.rel_path_raw,
                format: row.format,
            });
        }
        #[cfg(not(feature = "s3"))]
        {
            // Feature off: the Slice 1 fail-closed placeholder is
            // preserved byte-for-byte (no store exists to call).
            tracing::warn!(book_id = row.book_id, "{}", log);
            return Err(file_unavailable());
        }
    }
    if row.backend != "local" {
        tracing::warn!(book_id = row.book_id, "{}", log);
        return Err(file_unavailable());
    }
    let Some(root_path) = row.root_path.as_deref() else {
        tracing::warn!(book_id = row.book_id, "{}", log);
        return Err(file_unavailable());
    };
    // One open, descriptor-relative to the collection root. Everything
    // below reads this fd; the path is never re-resolved.
    let fs = match lgl_collfs::open_collection(std::path::Path::new(root_path), row.follow_symlinks)
    {
        Ok(fs) => fs,
        Err(e) => {
            tracing::warn!(error = %e, book_id = row.book_id, "{}", log);
            return Err(file_unavailable());
        }
    };
    let mut opened = match fs.open_read(&lgl_collfs::RelativePath {
        raw: row.rel_path_raw.clone(),
        norm: row.rel_path_norm.clone(),
    }) {
        Ok(opened) => opened,
        Err(e) => {
            tracing::warn!(error = %e, book_id = row.book_id, "{}", log);
            return Err(file_unavailable());
        }
    };
    // Sniff the head from the same fd, then rewind it for the stream.
    let total = opened.len();
    let mut head = vec![0u8; total.min(4096) as usize];
    {
        use std::io::Read as _;
        let mut filled = 0;
        while filled < head.len() {
            match opened.read(&mut head[filled..]) {
                Ok(0) => break,
                Ok(n) => filled += n,
                Err(e) => {
                    tracing::warn!(error = %e, "{}", log);
                    return Err(file_unavailable());
                }
            }
        }
        head.truncate(filled);
        use std::io::{Seek as _, SeekFrom};
        if let Err(e) = opened.seek(SeekFrom::Start(0)) {
            tracing::warn!(error = %e, "{}", log);
            return Err(file_unavailable());
        }
    }
    Ok(OpenedVisibleFile {
        body: OpenedBody::Local { opened, head },
        total,
        book_id: row.book_id,
        rel_path_raw: row.rel_path_raw,
        format: row.format,
    })
}

#[utoipa::path(
    get,
    path = "/api/v1/books/{uuid}/files/{file_id}/download",
    tag = "books",
    description = "Download one exact `book_files` row. The file must belong to the book AND sit in a collection the caller can read, else the identical 404 as book detail (IDOR-safe). MIME is sniffed from content, the file name is server-derived, and bytes stream from the single opened fd. A file that is authorized but missing on disk is 503 `file_unavailable`. Auth is the OPDS link-target set (cookie, Bearer, or Basic under the OPDS transport policy) so OPDS readers can follow acquisition links. Example: `Content-Type: application/epub+zip` with `Content-Disposition: attachment; filename=\"book.epub\"`. With the opt-in `[s3] presigned_downloads` on, an s3-collection download instead answers 302 to a short-lived presigned S3 URL (S3 serves the bytes, incl. Range; local collections never redirect). A present `Range` on that opt-in branch is validated against the object total before redirecting (416 when invalid or unsatisfiable); the proxied default ignores `Range` as before.",
    params(("uuid" = String, Path, description = "Book uuid"), ("file_id" = i64, Path, description = "book_files row id")),
    responses(
        (status = 200, description = "File bytes (sniffed content type, attachment)", content((Vec<u8> = "application/epub+zip", example = json!([80, 75, 3, 4])), (Vec<u8> = "application/x-mobipocket-ebook"), (Vec<u8> = "application/octet-stream"))),
        (status = 302, description = "Redirect to a short-lived presigned S3 URL (opt-in `[s3] presigned_downloads`, s3 collections only; `Location` carries the signed URL)"),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Book/file not found or not readable (identical either way)", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 416, description = "Range invalid or unsatisfiable (opt-in presigned branch only; the proxied default ignores Range)", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 503, description = "File authorized but unavailable on disk", body = ProblemDetails, content_type = "application/problem+json")
    )
)]
pub(crate) async fn download_book_file(
    State(state): State<AppState>,
    connect: ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path((uuid, file_id_raw)): Path<(String, String)>,
) -> Response {
    let ip = connect.0.ip().to_string();
    let ctx = match opds_authenticated_user(&state, &headers, &ip).await {
        Ok(ctx) => ctx,
        Err(resp) => return resp,
    };
    let db = match db_ref(&state) {
        Ok(db) => db,
        Err(resp) => return resp,
    };
    let opened_file = match open_visible_book_file(
        &state,
        db,
        ctx.user_id,
        ctx.is_admin(),
        &uuid,
        &file_id_raw,
        "download lookup/open failed",
    )
    .await
    {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let OpenedVisibleFile {
        body,
        total,
        book_id: _book_id,
        rel_path_raw,
        format: _format,
    } = opened_file;
    let disposition = format!(
        "attachment; filename=\"{}\"",
        download_filename(&rel_path_raw)
    );
    match body {
        OpenedBody::Local { opened, head } => {
            let mime = sniff_download_mime(&head);
            let mut headers = HeaderMap::new();
            headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(mime));
            headers.insert(
                header::CONTENT_DISPOSITION,
                HeaderValue::from_str(&disposition).expect("filename is ASCII-sanitized"),
            );
            headers.insert(
                header::CONTENT_LENGTH,
                HeaderValue::from_str(&total.to_string()).expect("content-length is numeric"),
            );
            (
                StatusCode::OK,
                headers,
                Body::from_stream(spawn_fd_stream(opened, total)),
            )
                .into_response()
        }
        #[cfg(feature = "s3")]
        OpenedBody::S3 {
            store,
            bucket,
            key,
            version_id,
        } => {
            // Opt-in presigned redirect (Slice 7): the shared
            // SQL authz gate + `stat` above already ran (authz
            // BEFORE any signing; invisible/nonexistent answered
            // 404 with zero store calls). A present `Range` is
            // validated against the stat total with the same
            // rules as the content proxy (416 before minting);
            // a valid one rides to S3 on the redirected request
            // (S3 serves Range on presigned GETs). The proxied
            // download below ignores `Range` exactly as before.
            // The signed URL is NEVER logged: only its `Location`
            // on this response carries it (see `map_store_error`:
            // failures log sanitized tokens only).
            if state.presigned_downloads {
                if let Some(range_value) = headers.get(header::RANGE)
                    && range_value
                        .to_str()
                        .ok()
                        .is_none_or(|v| crate::content::parse_single_range(v, total).is_err())
                {
                    return range_not_satisfiable(total);
                }
                let url = match store
                    .presign_get(
                        &bucket,
                        &key,
                        version_id.as_deref(),
                        &lgl_s3::PresignHeaders {
                            content_type: Some(mime_for_format(&_format).to_string()),
                            content_disposition: Some(disposition),
                        },
                        Duration::from_secs(state.presigned_ttl_secs),
                    )
                    .await
                {
                    Ok(url) => url,
                    Err(e) => {
                        return crate::object_store::map_store_error(
                            e,
                            _book_id,
                            "download presign failed",
                        );
                    }
                };
                let mut out = HeaderMap::new();
                out.insert(
                    header::LOCATION,
                    HeaderValue::from_str(&url).expect("presigned URL is ASCII"),
                );
                return (StatusCode::FOUND, out).into_response();
            }
            // One whole-object GET (download never honours Range),
            // head peeked from that same stream for sniffing.
            let (head, stream) = match s3_body_stream(
                store.as_ref(),
                &bucket,
                &key,
                lgl_s3::ByteRange::Whole,
                version_id.as_deref(),
                _book_id,
                "download s3 get failed",
            )
            .await
            {
                Ok(v) => v,
                Err(resp) => return resp,
            };
            let mime = sniff_download_mime(&head);
            let mut headers = HeaderMap::new();
            headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(mime));
            headers.insert(
                header::CONTENT_DISPOSITION,
                HeaderValue::from_str(&disposition).expect("filename is ASCII-sanitized"),
            );
            headers.insert(
                header::CONTENT_LENGTH,
                HeaderValue::from_str(&total.to_string()).expect("content-length is numeric"),
            );
            (StatusCode::OK, headers, Body::from_stream(stream)).into_response()
        }
    }
}
