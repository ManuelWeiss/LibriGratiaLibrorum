//! OPDS navigation + OpenSearch description feeds (`/opds`, `/opds/opensearch.xml`).

use axum::extract::{ConnectInfo, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use std::net::SocketAddr;

use crate::errors::{db_unavailable, internal_error};
use crate::opds::{atom_response, now_rfc3339, opds_authenticated_user, xml_escape};
use crate::state::AppState;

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
