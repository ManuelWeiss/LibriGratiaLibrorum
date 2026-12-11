//! OPDS 1.2 Atom feeds on the same SQL policy as the REST layer.
//!
//! - `GET /opds`: navigation feed listing the caller's visible
//!   collections (same `visible_collections` query as
//!   `GET /api/v1/collections`). Points at the OpenSearch description
//!   (`GET /opds/opensearch.xml`) via `rel="search"`.
//! - `GET /opds/opensearch.xml`: OpenSearch description document for
//!   the catalog root (same OPDS authentication; static content, no
//!   caller-specific data). Its search URL template is the REST
//!   `GET /api/v1/search` endpoint.
//! - `GET /opds/collections/{uuid}`: acquisition feed with the books
//!   visible *in that collection* (same ≥1 `present`-file-in-readable-
//!   collection rule as the book list; hidden excluded). Invisible and
//!   nonexistent collection uuids are the identical 404 `problem+json`
//!   as book detail. Paginated with `limit`/`offset` exactly like
//!   `GET /api/v1/books` (default 50, max 200, clamped; filter before
//!   paginate). Pages carry `opensearch:totalResults` (the post-filter
//!   total, never a global count) plus `rel="next"`/`rel="previous"`
//!   links.
//!
//! Entry `<link>`s point at the existing handlers —
//! `GET /api/v1/books/{uuid}/files/{file_id}/download` and
//! `GET /api/v1/books/{uuid}/cover` — so the per-file and cover-provenance
//! checks stay the single enforcement point (no new authz logic here).
//! Download links cover only files in the feed's collection that the
//! caller may read; a cover link is emitted only when
//! `visible_book_cover` returns a row for this caller (same provenance
//! rule as the cover handler). File names are basenames only (never a
//! server path) and every interpolated string is XML-escaped. Feed
//! content type is `application/atom+xml; charset=utf-8`; errors stay
//! `application/problem+json` like every other surface.
//!
//! Authentication (same header layers as the REST routes): session
//! cookie, `Authorization: Bearer lgl_...`, or HTTP Basic. A presented
//! `Authorization` header takes precedence over the cookie and fails
//! closed (no silent cookie fallback), mirroring `authenticated_user`.
//! All OPDS 401s carry `WWW-Authenticate: Basic realm="lgl", Bearer`.
//!
//! Transport policy for Basic (the same policy as login/config):
//! Basic is allowed when the server is deployed behind TLS
//! (`https_enforced`, TLS is terminated externally) or when the LAN-dev
//! opt-in `allow_basic_over_http_lan` is set (which itself requires
//! `https_enforced=false`; see `AppConfig::validate`). Over plain HTTP
//! without the opt-in (`https_enforced=false`,
//! `allow_basic_over_http_lan=false`) Basic is refused with 401 before
//! the password is even checked. Passwords are never logged. Basic
//! attempts share the login rate limiter (per-IP + per-account).

use axum::{
    extract::{ConnectInfo, Path, Query, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64_STANDARD};
use std::net::SocketAddr;

use crate::app::{
    AppState, BookListQuery, authenticated_user, book_file_name, db_unavailable, file_basename,
    internal_error, not_found_response, parse_pagination, problem,
};

const OPDS_REALM: &str = "lgl";

fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(c),
        }
    }
    out
}

fn opds_mime_for_format(format: &str) -> &'static str {
    match format {
        "epub" => "application/epub+zip",
        "mobi" => "application/x-mobipocket-ebook",
        // AZW3 files are MOBI containers; the download handler sniffs
        // the actual bytes, this is only the OPDS type hint.
        _ => "application/x-mobipocket-ebook",
    }
}

fn now_rfc3339() -> String {
    time::OffsetDateTime::now_utc()
        .format(&time::format_description::well_known::Rfc3339)
        .expect("fixed-width datetime always formats")
}

fn atom_response(xml: String) -> Response {
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/atom+xml; charset=utf-8"),
    );
    (StatusCode::OK, headers, xml).into_response()
}

fn www_authenticate_value() -> HeaderValue {
    HeaderValue::from_str(&format!("Basic realm=\"{OPDS_REALM}\", Bearer"))
        .expect("realm is static-shape")
}

fn opds_unauthenticated() -> Response {
    let mut resp = problem(
        StatusCode::UNAUTHORIZED,
        "unauthenticated",
        "authentication required",
    );
    resp.headers_mut()
        .insert(header::WWW_AUTHENTICATE, www_authenticate_value());
    resp
}

fn with_opds_challenge(resp: Response) -> Response {
    if resp.status() != StatusCode::UNAUTHORIZED {
        return resp;
    }
    let mut resp = resp;
    resp.headers_mut()
        .insert(header::WWW_AUTHENTICATE, www_authenticate_value());
    resp
}

fn has_basic_scheme(headers: &HeaderMap) -> bool {
    headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split_once(char::is_whitespace))
        .is_some_and(|(scheme, _)| scheme.eq_ignore_ascii_case("basic"))
}

fn basic_allowed(state: &AppState) -> bool {
    state.https_enforced || state.allow_basic_over_http_lan
}

fn parse_basic_credentials(value: &str) -> Option<(String, String)> {
    let (scheme, token) = value.split_once(char::is_whitespace)?;
    if !scheme.eq_ignore_ascii_case("basic") {
        return None;
    }
    let token = token.trim();
    if token.is_empty() || token.chars().any(char::is_whitespace) {
        return None;
    }
    let decoded = BASE64_STANDARD.decode(token).ok()?;
    let text = String::from_utf8(decoded).ok()?;
    let (username, password) = text.split_once(':')?;
    if username.is_empty() {
        return None;
    }
    Some((username.to_string(), password.to_string()))
}

/// Authenticate a protected OPDS route: cookie, Bearer, or Basic.
/// Non-Basic requests delegate to [`authenticated_user`] verbatim so
/// Bearer/token semantics stay identical to the REST layer.
#[allow(clippy::too_many_arguments)]
async fn opds_authenticated_user(
    state: &AppState,
    headers: &HeaderMap,
    ip: &str,
) -> Result<lgl_auth::AuthnContext, Response> {
    if has_basic_scheme(headers) {
        // Transport guard first: refuse Basic over plain HTTP without
        // the LAN opt-in before any password work runs.
        if !basic_allowed(state) {
            return Err(opds_unauthenticated());
        }
        let value = headers
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default();
        let Some((username, password)) = parse_basic_credentials(value) else {
            return Err(opds_unauthenticated());
        };
        let account = crate::app::account_key(&username);
        if state.login_guard_check(ip, &account).is_some() {
            return Err(opds_unauthenticated());
        }
        let db = state.db.as_ref().ok_or_else(db_unavailable)?;
        let authz = lgl_auth::DbAuthz::new(db.clone());
        match authz
            .authenticate(lgl_auth::Presented::Basic {
                username: username.clone(),
                password,
            })
            .await
        {
            Ok(ctx) => {
                state.login_guard_record_success(&account);
                Ok(ctx)
            }
            Err(lgl_auth::AuthError::InvalidCredentials | lgl_auth::AuthError::Disabled) => {
                state.login_guard_record_failure(ip, &account);
                Err(opds_unauthenticated())
            }
            Err(lgl_auth::AuthError::InvalidInput(_)) => Err(opds_unauthenticated()),
            Err(e) => {
                tracing::warn!(error = %e, "opds basic authentication failed");
                Err(internal_error())
            }
        }
    } else {
        authenticated_user(state, headers)
            .await
            .map_err(with_opds_challenge)
    }
}

#[utoipa::path(
    get,
    path = "/opds",
    tag = "opds",
    description = "OPDS 1.2 navigation feed (Atom XML, not JSON): collections visible to the caller on the same SQL policy as `GET /api/v1/collections`. Auth is session cookie, Bearer token, or HTTP Basic (Basic refused over plain HTTP unless `allow_basic_over_http_lan` is set for LAN dev). Errors are `application/problem+json`. Example: `<feed><title>Libri library</title></feed>`.",
    responses(
        (status = 200, description = "Navigation feed", body = String, content_type = "application/atom+xml; charset=utf-8", example = json!("<feed><title>Libri library</title></feed>")),
        (status = 401, description = "Authentication required", body = lgl_api::ProblemDetails, content_type = "application/problem+json")
    )
)]
pub async fn opds_navigation(
    State(state): State<AppState>,
    connect: ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Response {
    let ip = connect.0.ip().to_string();
    let ctx = match opds_authenticated_user(&state, &headers, &ip).await {
        Ok(ctx) => ctx,
        Err(resp) => return resp,
    };
    let db = match state.db.as_ref() {
        Some(db) => db,
        None => return db_unavailable(),
    };
    let rows = match db.visible_collections(ctx.user_id, ctx.is_admin()).await {
        Ok(rows) => rows,
        Err(e) => {
            tracing::warn!(error = %e, "opds navigation failed");
            return internal_error();
        }
    };
    let updated = now_rfc3339();
    let mut xml = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<feed xmlns=\"http://www.w3.org/2005/Atom\" xmlns:opds=\"http://opds-spec.org/2010/catalog\" xmlns:dc=\"http://purl.org/dc/elements/1.1/\" xmlns:dcterms=\"http://purl.org/dc/terms/\">\n",
    );
    xml.push_str("  <id>urn:opds:navigation:lgl</id>\n");
    xml.push_str("  <title>Libri library</title>\n");
    xml.push_str(&format!("  <updated>{}</updated>\n", xml_escape(&updated)));
    xml.push_str("  <link rel=\"self\" href=\"/opds\" type=\"application/atom+xml\"/>\n");
    xml.push_str("  <link rel=\"start\" href=\"/opds\" type=\"application/atom+xml\"/>\n");
    xml.push_str("  <link rel=\"search\" href=\"/opds/opensearch.xml\" type=\"application/opensearchdescription+xml\"/>\n");
    for c in &rows {
        xml.push_str("  <entry>\n");
        xml.push_str(&format!("    <id>urn:uuid:{}</id>\n", xml_escape(&c.uuid)));
        xml.push_str(&format!("    <title>{}</title>\n", xml_escape(&c.name)));
        xml.push_str(&format!(
            "    <updated>{}</updated>\n",
            xml_escape(&updated)
        ));
        xml.push_str(&format!(
            "    <link rel=\"subsection\" href=\"/opds/collections/{}\" type=\"application/atom+xml\"/>\n",
            xml_escape(&c.uuid)
        ));
        xml.push_str(&format!(
            "    <summary>{} book(s)</summary>\n",
            c.book_count
        ));
        xml.push_str("  </entry>\n");
    }
    xml.push_str("</feed>\n");
    atom_response(xml)
}

#[utoipa::path(
    get,
    path = "/opds/opensearch.xml",
    tag = "opds",
    description = "OpenSearch description document for the catalog root (XML, not JSON): the search URL template is the REST `GET /api/v1/search` endpoint (JSON; `q={searchTerms}`). Same OPDS authentication as the feeds (session cookie, Bearer, or Basic); the document itself is static (no caller-specific data). The navigation feed links here via `rel=\"search\"`. Example: `<OpenSearchDescription><ShortName>Libri</ShortName></OpenSearchDescription>`.",
    responses(
        (status = 200, description = "OpenSearch description", body = String, content_type = "application/opensearchdescription+xml", example = json!("<OpenSearchDescription></OpenSearchDescription>")),
        (status = 401, description = "Authentication required", body = lgl_api::ProblemDetails, content_type = "application/problem+json")
    )
)]
pub async fn opds_opensearch_description(
    State(state): State<AppState>,
    connect: ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Response {
    let ip = connect.0.ip().to_string();
    let ctx = match opds_authenticated_user(&state, &headers, &ip).await {
        Ok(ctx) => ctx,
        Err(resp) => return resp,
    };
    let _ = ctx;
    // Static document: authorization is only the gate (no per-caller
    // content, so no query runs). The caller exists here only to prove
    // a valid credential was presented.
    let xml = concat!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n",
        "<OpenSearchDescription xmlns=\"http://a9.com/-/spec/opensearch/1.1/\" xmlns:moz=\"http://www.mozilla.org/2006/browser/search/\">\n",
        "  <ShortName>Libri</ShortName>\n",
        "  <Description>Libri library search</Description>\n",
        "  <InputEncoding>UTF-8</InputEncoding>\n",
        "  <Url type=\"application/json\" template=\"/api/v1/search?q={searchTerms}&amp;limit=50&amp;offset=0\"/>\n",
        "  <moz:SearchForm href=\"/api/v1/search?q={searchTerms}\"/>\n",
        "</OpenSearchDescription>\n",
    );
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/opensearchdescription+xml"),
    );
    (StatusCode::OK, headers, xml.to_string()).into_response()
}

#[utoipa::path(
    get,
    path = "/opds/collections/{uuid}",
    tag = "opds",
    description = "OPDS 1.2 acquisition feed (Atom XML, not JSON) for one visible collection: books with >=1 present file in that collection (hidden excluded), filtered before pagination exactly like `GET /api/v1/books`. Pagination is limit/offset (default limit 50, max 200, clamped); `opensearch:totalResults` is the post-filter total for this collection, never a global count. Entry links resolve through the existing download + cover handlers. Invisible and nonexistent collection uuids are the identical 404 `problem+json`. Example: `<feed><entry><dc:title>Book</dc:title></entry></feed>`.",
    params(("uuid" = String, Path, description = "Collection uuid"), ("limit" = Option<i64>, Query, description = "Page size (default 50, max 200)"), ("offset" = Option<i64>, Query, description = "Page offset (default 0)")),
    responses(
        (status = 200, description = "Acquisition feed", body = String, content_type = "application/atom+xml; charset=utf-8", example = json!("<feed></feed>")),
        (status = 400, description = "Invalid pagination parameters", body = lgl_api::ProblemDetails, content_type = "application/problem+json"),
        (status = 401, description = "Authentication required", body = lgl_api::ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Collection not found or not visible (identical either way)", body = lgl_api::ProblemDetails, content_type = "application/problem+json")
    )
)]
pub async fn opds_collection_acquisition(
    State(state): State<AppState>,
    connect: ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(collection_uuid): Path<String>,
    query: Result<Query<BookListQuery>, axum::extract::rejection::QueryRejection>,
) -> Response {
    let ip = connect.0.ip().to_string();
    let ctx = match opds_authenticated_user(&state, &headers, &ip).await {
        Ok(ctx) => ctx,
        Err(resp) => return resp,
    };
    let params = match query {
        Ok(q) => q.0,
        Err(e) => {
            tracing::warn!(error = %e, "opds pagination rejected");
            return problem(
                StatusCode::BAD_REQUEST,
                "invalid_input",
                "invalid pagination parameters",
            );
        }
    };
    let (limit, offset) = parse_pagination(params.limit, params.offset);
    let db = match state.db.as_ref() {
        Some(db) => db,
        None => return db_unavailable(),
    };
    let collections = match db.visible_collections(ctx.user_id, ctx.is_admin()).await {
        Ok(c) => c,
        Err(e) => {
            tracing::warn!(error = %e, "opds collection visibility check failed");
            return internal_error();
        }
    };
    let Some(collection) = collections.iter().find(|c| c.uuid == collection_uuid) else {
        return not_found_response();
    };
    let collection_id = collection.id;
    let collection_name = collection.name.clone();
    let collection_uuid_owned = collection.uuid.clone();
    let (books, total) = match db
        .list_visible_books_in_collection(ctx.user_id, ctx.is_admin(), collection_id, limit, offset)
        .await
    {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(error = %e, "opds acquisition list failed");
            return internal_error();
        }
    };
    let updated = now_rfc3339();
    let mut xml = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<feed xmlns=\"http://www.w3.org/2005/Atom\" xmlns:opds=\"http://opds-spec.org/2010/catalog\" xmlns:opensearch=\"http://a9.com/-/spec/opensearch/1.1/\" xmlns:dc=\"http://purl.org/dc/elements/1.1/\" xmlns:dcterms=\"http://purl.org/dc/terms/\">\n",
    );
    xml.push_str(&format!(
        "  <id>urn:uuid:{}</id>\n",
        xml_escape(&collection_uuid_owned)
    ));
    xml.push_str(&format!(
        "  <title>{}</title>\n",
        xml_escape(&collection_name)
    ));
    xml.push_str(&format!("  <updated>{}</updated>\n", xml_escape(&updated)));
    xml.push_str(&format!(
        "  <link rel=\"self\" href=\"/opds/collections/{}\" type=\"application/atom+xml\"/>\n",
        xml_escape(&collection_uuid_owned)
    ));
    xml.push_str("  <link rel=\"up\" href=\"/opds\" type=\"application/atom+xml\"/>\n");
    xml.push_str("  <link rel=\"start\" href=\"/opds\" type=\"application/atom+xml\"/>\n");
    xml.push_str(&format!(
        "  <opensearch:totalResults>{}</opensearch:totalResults>\n",
        total
    ));
    xml.push_str(&format!(
        "  <opensearch:startIndex>{}</opensearch:startIndex>\n",
        offset
    ));
    xml.push_str(&format!(
        "  <opensearch:itemsPerPage>{}</opensearch:itemsPerPage>\n",
        limit
    ));
    if offset > 0 {
        let prev = offset.saturating_sub(limit);
        xml.push_str(&format!(
            "  <link rel=\"previous\" href=\"/opds/collections/{}?limit={}&offset={}\" type=\"application/atom+xml\"/>\n",
            xml_escape(&collection_uuid_owned),
            limit,
            prev
        ));
    }
    if offset.saturating_add(limit) < total {
        let next = offset.saturating_add(limit);
        xml.push_str(&format!(
            "  <link rel=\"next\" href=\"/opds/collections/{}?limit={}&offset={}\" type=\"application/atom+xml\"/>\n",
            xml_escape(&collection_uuid_owned),
            limit,
            next
        ));
    }
    for book in &books {
        let files = match db
            .visible_book_files_in_collection(ctx.user_id, ctx.is_admin(), book.id, collection_id)
            .await
        {
            Ok(f) => f,
            Err(e) => {
                tracing::warn!(error = %e, book_id = book.id, "opds entry files failed");
                return internal_error();
            }
        };
        // Same provenance rule as the cover handler: only a row here
        // means the cover's source file is readable by this caller.
        let cover = match db
            .visible_book_cover(ctx.user_id, ctx.is_admin(), &book.uuid)
            .await
        {
            Ok(c) => c,
            Err(e) => {
                tracing::warn!(error = %e, book_id = book.id, "opds entry cover check failed");
                return internal_error();
            }
        };
        xml.push_str("  <entry>\n");
        xml.push_str(&format!(
            "    <id>urn:uuid:{}</id>\n",
            xml_escape(&book.uuid)
        ));
        // Title-less books (empty stored title) show the first
        // readable file's basename, never a path, else "Untitled"
        // (same fallback as `ui.displayTitle` in the SPA).
        let display_title = if book.title.is_empty() {
            book_file_name(book.first_file_rel_path_raw.as_deref())
                .unwrap_or_else(|| "Untitled".to_string())
        } else {
            book.title.clone()
        };
        xml.push_str(&format!(
            "    <dc:title>{}</dc:title>\n",
            xml_escape(&display_title)
        ));
        if let Some(authors) = book.authors.as_deref() {
            for name in authors.split(", ") {
                let name = name.trim();
                if !name.is_empty() {
                    xml.push_str(&format!(
                        "    <dc:creator>{}</dc:creator>\n",
                        xml_escape(name)
                    ));
                }
            }
        }
        if let Some(series) = book.series_name.as_deref() {
            let series = match book.series_index {
                Some(idx) => format!("{} {}", series, idx),
                None => series.to_string(),
            };
            xml.push_str(&format!(
                "    <dc:relation>{}</dc:relation>\n",
                xml_escape(&series)
            ));
        }
        if let Some(lang) = book.language.as_deref() {
            xml.push_str(&format!(
                "    <dc:language>{}</dc:language>\n",
                xml_escape(lang)
            ));
        }
        if let Some(pubname) = book.publisher_name.as_deref() {
            xml.push_str(&format!(
                "    <dc:publisher>{}</dc:publisher>\n",
                xml_escape(pubname)
            ));
        }
        if let Some(date) = book.pubdate.as_deref() {
            xml.push_str(&format!(
                "    <dcterms:issued>{}</dcterms:issued>\n",
                xml_escape(date)
            ));
        }
        xml.push_str(&format!(
            "    <dc:identifier id=\"UUID\">{}</dc:identifier>\n",
            xml_escape(&book.uuid)
        ));
        xml.push_str(&format!(
            "    <updated>{}</updated>\n",
            xml_escape(&updated)
        ));
        xml.push_str(&format!(
            "    <link rel=\"alternate\" href=\"/api/v1/books/{}\" type=\"application/json\"/>\n",
            xml_escape(&book.uuid)
        ));
        for file in &files {
            let basename = file_basename(&file.rel_path_raw).to_string();
            xml.push_str(&format!(
                "    <link rel=\"http://opds-spec.org/2010/01/acquisition\" href=\"/api/v1/books/{}/files/{}/download\" type=\"{}\" length=\"{}\" title=\"{}\"/>\n",
                xml_escape(&book.uuid),
                file.id,
                opds_mime_for_format(&file.format),
                file.size,
                xml_escape(&basename),
            ));
        }
        if cover.is_some() {
            xml.push_str(&format!(
                "    <link rel=\"http://opds-spec.org/2010/01/image\" href=\"/api/v1/books/{}/cover\" type=\"image/png\"/>\n",
                xml_escape(&book.uuid)
            ));
            xml.push_str(&format!(
                "    <link rel=\"http://opds-spec.org/2010/01/thumbnail\" href=\"/api/v1/books/{}/cover\" type=\"image/png\"/>\n",
                xml_escape(&book.uuid)
            ));
        }
        xml.push_str("  </entry>\n");
    }
    xml.push_str("</feed>\n");
    atom_response(xml)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xml_escape_escapes_all_specials() {
        assert_eq!(
            xml_escape("a&b<c>d\"e'f"),
            "a&amp;b&lt;c&gt;d&quot;e&apos;f"
        );
        assert_eq!(xml_escape("plain"), "plain");
        assert_eq!(xml_escape(""), "");
    }

    #[test]
    fn mime_hint_by_format() {
        assert_eq!(opds_mime_for_format("epub"), "application/epub+zip");
        assert_eq!(
            opds_mime_for_format("mobi"),
            "application/x-mobipocket-ebook"
        );
        assert_eq!(
            opds_mime_for_format("azw3"),
            "application/x-mobipocket-ebook"
        );
    }

    #[test]
    fn basic_credential_roundtrip_and_rejects() {
        use base64::Engine as _;
        let encoded = BASE64_STANDARD.encode("alice:s3cret:with:colons");
        let value = format!("Basic {encoded}");
        assert_eq!(
            parse_basic_credentials(&value),
            Some(("alice".to_string(), "s3cret:with:colons".to_string()))
        );
        assert_eq!(parse_basic_credentials("Bearer xyz"), None);
        assert_eq!(parse_basic_credentials("Basic !!!not-base64!!!"), None);
        assert_eq!(parse_basic_credentials("Basic"), None);
        assert_eq!(
            parse_basic_credentials(&format!("Basic {}", BASE64_STANDARD.encode("nocolon"))),
            None
        );
    }
}
