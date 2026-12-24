//! Continue Reading listing (`GET /api/v1/reading`, Phase 6): the
//! caller's in-progress books, most-recently-read first.
//!
//! "In progress" is graded in SQL from the caller's own
//! `user_book_state.progress_json` (`json_extract` on the percent —
//! see [`lgl_storage`]'s `list_reading`): a percent is present and the
//! book is not finished. Visibility is the same EXISTS rule as the
//! book list (≥1 `present` file in a readable collection; hidden
//! excluded), so a book whose last readable copy was removed drops
//! out of the rail automatically. Each item carries the `file_id`
//! from the stored position so clients deep-link straight into the
//! reader.

use axum::Json;
use axum::extract::{Query, State};
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use lgl_api::ProblemDetails;

use crate::dto_books::{AuthorRef, BookListQuery};
use crate::dto_reading::{ReadingItemDto, ReadingResponse};
use crate::errors::internal_error;
use crate::session::authenticated_page;
use crate::state::AppState;

#[utoipa::path(
    get,
    path = "/api/v1/reading",
    tag = "reading",
    description = "The caller's in-progress books (a stored reading position with a percent, not finished), most recently read first. Visibility matches the book list (>=1 present file in a readable collection; hidden excluded). Each item carries the file the position belongs to, for deep-linking into the reader. Pagination is limit/offset like `/books`.",
    params(("limit" = Option<i64>, Query, description = "Page size (default 50, max 200)"), ("offset" = Option<i64>, Query, description = "Page offset (default 0)")),
    responses(
        (status = 200, description = "In-progress books with post-filter total", body = ReadingResponse),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json")
    )
)]
pub(crate) async fn list_reading(
    State(state): State<AppState>,
    headers: HeaderMap,
    query: Result<Query<BookListQuery>, axum::extract::rejection::QueryRejection>,
) -> Response {
    let (ctx, db, (limit, offset)) = match authenticated_page(
        &state,
        &headers,
        query,
        "reading pagination rejected",
        "invalid pagination parameters",
    )
    .await
    {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    match db
        .list_reading(ctx.user_id, ctx.is_admin(), limit, offset)
        .await
    {
        Ok((rows, total)) => {
            let items: Vec<ReadingItemDto> = rows
                .into_iter()
                .map(|r| {
                    let parsed = lgl_storage::parse_progress(r.progress_json.as_deref());
                    ReadingItemDto {
                        uuid: r.uuid,
                        title: r.title,
                        title_sort: r.title_sort,
                        series: r.series_name,
                        series_index: r.series_index,
                        publisher: r.publisher_name,
                        pubdate: r.pubdate,
                        language: r.language,
                        source_rating: r.source_rating,
                        authors: r.authors.into_iter().map(AuthorRef::from).collect(),
                        file_name: crate::books::book_file_name(
                            r.first_file_rel_path_raw.as_deref(),
                        ),
                        file_id: parsed.file_id,
                        user_rating: r.rating,
                        progress_percent: parsed.percent,
                        progress_updated_at: Some(r.progress_updated_at.clone()),
                    }
                })
                .collect();
            Json(ReadingResponse {
                items,
                total,
                limit,
                offset,
            })
            .into_response()
        }
        Err(e) => {
            tracing::warn!(error = %e, "list reading failed");
            internal_error()
        }
    }
}
