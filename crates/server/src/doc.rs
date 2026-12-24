//!
//! Served OpenAPI document: [`ApiDoc`] (utoipa paths + schemas).
use lgl_api::{Health, ProblemDetails};
use utoipa::OpenApi;

use crate::dto_auth::{CollectionDto, CurrentUser, LoginRequest};
use crate::dto_books::{AuthorRef, BookDetailDto, BookDto, BookFileDto, BookListResponse};
use crate::dto_collections::CreateCollectionRequest;
use crate::dto_edit::{
    BookPatch, BulkEditRequest, BulkEditResponse, MergeRequest, MergeResponse, MoveRequest,
    MoveResponse, SplitRequest, SplitResponse,
};
use crate::dto_jobs::JobDto;
use crate::dto_progress::{ProgressDto, PutProgressRequest};
use crate::dto_providers::{ProviderCandidateDto, ProviderCandidatesResponse};
use crate::dto_reader::{ReaderConfigDto, ReaderMode};
use crate::dto_reading::{ReadingItemDto, ReadingResponse};
use crate::dto_scan::{ScanEnqueueResponse, ScanLockDto, ScanLockReleaseResponse, ScanResponse};
use crate::dto_search::{
    DuplicateFileDto, DuplicateGroupDto, DuplicatesResponse, FacetCountDto, MissingItemDto,
    MissingResponse, SearchFacetsDto, SearchHitDto, SearchResponse, TextSearchHitDto,
    TextSearchResponse,
};
use crate::dto_shelves::{
    CreateShelfRequest, ShelfBookRequest, ShelfBooksBatchRequest, ShelfDetailDto, ShelfDto,
};
use crate::dto_suggestions::{
    AcceptSuggestionRequest, SuggestionBookDto, SuggestionDto, SuggestionRefreshResponse,
    SuggestionsResponse,
};
use crate::dto_tokens::{CreateTokenRequest, TokenCreatedDto, TokenDto};
use crate::dto_uploads::UploadResponse;
use crate::dto_users::{
    AdminSessionDto, AdminUserDto, CreateUserRequest, PatchUserRequest, ResetPasswordRequest,
};

#[derive(Debug, Clone, OpenApi)]
#[openapi(
    info(title = "Libri gratia librorum API", version = env!("CARGO_PKG_VERSION"), description = "Library API (Phase 3: health + auth sessions + authz-filtered reads + book detail, per-file downloads, covers, bearer tokens, FTS search, missing/duplicate listings, per-user shelves, metadata edit (scalars + authors/tags/identifiers) + all-or-nothing bulk edit; OPDS 1.2 feeds (paginated) + OpenSearch description + SSE realtime on the same SQL policy; admin-only user management and initiator-scoped job visibility + cancel)"),
    paths(
        crate::health::healthz,
        crate::health::readyz,
        crate::auth::login,
        crate::auth::logout,
        crate::auth::me,
        crate::tokens::list_tokens,
        crate::tokens::issue_token,
        crate::tokens::revoke_token,
        crate::tokens::regenerate_token,
        crate::collections::list_collections,
        crate::collections::create_collection,
        crate::collections::delete_collection,
        crate::scan::trigger_scan,
        crate::books::list_books,
        crate::book_detail::book_detail,
        crate::download::download_book_file,
        crate::content::book_file_content,
        crate::reader::reader_config,
        crate::cover::book_cover,
        crate::search::search_books,
        crate::search_text::search_text_endpoint,
        crate::reading::list_reading,
        crate::listings::list_missing,
        crate::listings::list_duplicates,
        crate::suggestions::list_suggestions,
        crate::suggestions::refresh_suggestions,
        crate::suggestions::accept_suggestion,
        crate::suggestions::dismiss_suggestion,
        crate::shelves::list_shelves,
        crate::shelves::create_shelf,
        crate::shelves::get_shelf,
        crate::shelves::delete_shelf,
        crate::shelf_books::add_shelf_book,
        crate::shelf_books::add_shelf_books_batch,
        crate::shelf_books::remove_shelf_book,
        crate::edit::patch_book,
        crate::bulk_edit::bulk_edit_book,
        crate::merge::merge_books,
        crate::book_move::move_books,
        crate::split::split_book,
        crate::provider_candidates::provider_candidates,
        crate::progress::get_progress,
        crate::progress::put_progress,
        crate::opds_feeds::opds_navigation,
        crate::opds_acquisition::opds_collection_acquisition,
        crate::opds_feeds::opds_opensearch_description,
        crate::events::events_stream,
        crate::users::list_admin_users,
        crate::users::create_admin_user,
        crate::users::patch_admin_user,
        crate::users::reset_admin_user_password,
        crate::users::list_admin_user_sessions,
        crate::users::revoke_admin_user_session,
        crate::jobs::list_jobs,
        crate::jobs::get_job,
        crate::jobs::cancel_job,
        crate::scan_admin::list_admin_scans,
        crate::scan_admin::release_admin_scan_lock,
        crate::uploads::upload_book
    ),
    components(schemas(
        Health,
        ProblemDetails,
        LoginRequest,
        CurrentUser,
        CreateTokenRequest,
        TokenDto,
        TokenCreatedDto,
        CollectionDto,
        CreateCollectionRequest,
        ScanResponse,
        ScanEnqueueResponse,
        ScanLockDto,
        ScanLockReleaseResponse,
        AuthorRef,
        BookDto,
        BookListResponse,
        BookFileDto,
        BookDetailDto,
        SearchHitDto,
        FacetCountDto,
        SearchFacetsDto,
        SearchResponse,
        TextSearchHitDto,
        TextSearchResponse,
        ShelfDto,
        ShelfDetailDto,
        CreateShelfRequest,
        ShelfBookRequest,
        ShelfBooksBatchRequest,
        MissingItemDto,
        MissingResponse,
        DuplicateFileDto,
        DuplicateGroupDto,
        DuplicatesResponse,
        SuggestionBookDto,
        SuggestionDto,
        SuggestionsResponse,
        AcceptSuggestionRequest,
        SuggestionRefreshResponse,
        BookPatch,
        BulkEditRequest,
        BulkEditResponse,
        MergeRequest,
        MergeResponse,
        MoveRequest,
        MoveResponse,
        SplitRequest,
        SplitResponse,
        ProviderCandidateDto,
        ProviderCandidatesResponse,
        ProgressDto,
        PutProgressRequest,
        ReadingItemDto,
        ReadingResponse,
        ReaderConfigDto,
        ReaderMode,
        AdminUserDto,
        CreateUserRequest,
        PatchUserRequest,
        ResetPasswordRequest,
        AdminSessionDto,
        JobDto,
        UploadResponse
    ))
)]
pub struct ApiDoc;
