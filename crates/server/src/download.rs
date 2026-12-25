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

use crate::books::file_basename;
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

/// One visible `book_files` row opened descriptor-relative to its
/// collection root, with the sniff head read from the same fd and the
/// fd rewound for streaming. The single open is the security
/// invariant for both download and content (plan §11): the path is
/// never re-resolved, and the stream serves the opened snapshot.
/// `log` names the caller in warn logs only (no uuid/path/secret).
pub(crate) struct OpenedVisibleFile {
    pub(crate) opened: lgl_collfs::OpenedFile,
    pub(crate) total: u64,
    pub(crate) head: Vec<u8>,
    /// Stored raw relative path (download's server-derived filename
    /// only; content never exposes it).
    pub(crate) rel_path_raw: String,
}

pub(crate) async fn open_visible_book_file(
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
    // S3 collections have no local root (Slice 3 serves them);
    // an s3 file row is authorized but unavailable, never a
    // filesystem open on a NULL root.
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
        opened,
        total,
        head,
        rel_path_raw: row.rel_path_raw,
    })
}

#[utoipa::path(
    get,
    path = "/api/v1/books/{uuid}/files/{file_id}/download",
    tag = "books",
    description = "Download one exact `book_files` row. The file must belong to the book AND sit in a collection the caller can read, else the identical 404 as book detail (IDOR-safe). MIME is sniffed from content, the file name is server-derived, and bytes stream from the single opened fd. A file that is authorized but missing on disk is 503 `file_unavailable`. Auth is the OPDS link-target set (cookie, Bearer, or Basic under the OPDS transport policy) so OPDS readers can follow acquisition links. Example: `Content-Type: application/epub+zip` with `Content-Disposition: attachment; filename=\"book.epub\"`.",
    params(("uuid" = String, Path, description = "Book uuid"), ("file_id" = i64, Path, description = "book_files row id")),
    responses(
        (status = 200, description = "File bytes (sniffed content type, attachment)", content((Vec<u8> = "application/epub+zip", example = json!([80, 75, 3, 4])), (Vec<u8> = "application/x-mobipocket-ebook"), (Vec<u8> = "application/octet-stream"))),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Book/file not found or not readable (identical either way)", body = ProblemDetails, content_type = "application/problem+json"),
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
        opened,
        total,
        head,
        rel_path_raw,
    } = opened_file;
    let mime = sniff_download_mime(&head);
    let disposition = format!(
        "attachment; filename=\"{}\"",
        download_filename(&rel_path_raw)
    );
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
