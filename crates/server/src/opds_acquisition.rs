//! OPDS acquisition feed (`/opds/collections/{uuid}`).

use axum::extract::{ConnectInfo, Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use std::net::SocketAddr;

use crate::books::{book_file_name, file_basename};
use crate::dto_books::BookListQuery;
use crate::errors::{
    db_unavailable, internal_error, not_found_response, parse_pagination, problem,
};
use crate::opds::{
    atom_response, now_rfc3339, opds_authenticated_user, opds_mime_for_format, xml_escape,
};
use crate::state::AppState;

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
