// Response validation at the trust boundary (plan §10.2).
//
// Every JSON payload is checked with a type guard before the app
// trusts it: an unexpected shape fails closed (ApiShapeError)
// instead of rendering unvalidated data.

import type {
  AdminUserDto,
  AuthorRef,
  BookDetailDto,
  BookDto,
  BookListResponse,
  CollectionDto,
  CurrentUser,
  DuplicateFileDto,
  DuplicateGroupDto,
  DuplicatesResponse,
  JobDto,
  MergeResponse,
  MissingItemDto,
  MissingResponse,
  MoveResponse,
  ProgressDto,
  ProviderCandidateDto,
  ProviderCandidatesResponse,
  ReaderConfigDto,
  ReadingItemDto,
  ReadingResponse,
  ScanEnqueueResponse,
  ScanLockDto,
  ScanLockReleaseResponse,
  ScanResponse,
  SearchFacetsDto,
  SearchHitDto,
  SearchResponse,
  ShelfDetailDto,
  ShelfDto,
  SplitResponse,
  SuggestionBookDto,
  SuggestionDto,
  SuggestionRefreshResponse,
  SuggestionsResponse,
  TextSearchHitDto,
  TextSearchMode,
  TextSearchResponse,
  UploadResponse,
} from "./api_dto.js";
import {
  isBoolean,
  isBookFileDto,
  isFacetCountDto,
  isNullableNumber,
  isNullableString,
  isNumber,
  isRecord,
  isString,
  type UnknownRecord,
} from "./api_primitives.js";

function isCurrentUser(value: unknown): value is CurrentUser {
  return (
    isRecord(value) &&
    isString(value["username"]) &&
    isString(value["role"]) &&
    isNullableString(value["display_name"])
  );
}

function isCollectionDto(value: unknown): value is CollectionDto {
  return (
    isRecord(value) &&
    isString(value["uuid"]) &&
    isString(value["name"]) &&
    isString(value["mode"]) &&
    isString(value["level"]) &&
    isNumber(value["book_count"]) &&
    isBoolean(value["owner"])
  );
}

function isAuthorRef(value: unknown): value is AuthorRef {
  return isRecord(value) && isString(value["name"]) && isString(value["sort"]);
}

function baseBookFields(value: UnknownRecord): boolean {
  return (
    isString(value["uuid"]) &&
    isString(value["title"]) &&
    isString(value["title_sort"]) &&
    isNullableString(value["series"]) &&
    isNullableNumber(value["series_index"]) &&
    isNullableString(value["publisher"]) &&
    isNullableString(value["pubdate"]) &&
    isNullableString(value["language"]) &&
    isNullableNumber(value["source_rating"]) &&
    Array.isArray(value["authors"]) &&
    value["authors"].every(isAuthorRef) &&
    isNullableString(value["file_name"]) &&
    // Per-user progress fields travel with every book-carrying DTO.
    isNullableNumber(value["user_rating"]) &&
    isNullableNumber(value["progress_percent"]) &&
    isNullableString(value["progress_updated_at"])
  );
}

function isBookDto(value: unknown): value is BookDto {
  return isRecord(value) && baseBookFields(value);
}

function isBookDetailDto(value: unknown): value is BookDetailDto {
  return (
    isRecord(value) &&
    baseBookFields(value) &&
    Array.isArray(value["tags"]) &&
    value["tags"].every(isString) &&
    isRecord(value["identifiers"]) &&
    Object.values(value["identifiers"]).every(isString) &&
    Array.isArray(value["files"]) &&
    value["files"].every(isBookFileDto) &&
    isBoolean(value["editable"])
  );
}

function isSearchHitDto(value: unknown): value is SearchHitDto {
  return (
    isRecord(value) &&
    baseBookFields(value) &&
    isNumber(value["rank"]) &&
    isString(value["snippet"])
  );
}

function isSearchFacetsDto(value: unknown): value is SearchFacetsDto {
  if (!isRecord(value)) return false;
  for (const key of ["authors", "series", "languages", "formats"]) {
    const facets = value[key];
    if (!Array.isArray(facets) || !facets.every(isFacetCountDto)) return false;
  }
  return true;
}

function isSearchResponse(value: unknown): value is SearchResponse {
  return (
    isRecord(value) &&
    Array.isArray(value["items"]) &&
    value["items"].every(isSearchHitDto) &&
    isNumber(value["total"]) &&
    isNumber(value["limit"]) &&
    isNumber(value["offset"]) &&
    isSearchFacetsDto(value["facets"])
  );
}

function isBookListResponse(value: unknown): value is BookListResponse {
  return (
    isRecord(value) &&
    Array.isArray(value["items"]) &&
    value["items"].every(isBookDto) &&
    isNumber(value["total"]) &&
    isNumber(value["limit"]) &&
    isNumber(value["offset"])
  );
}

// Continue Reading: the shared book fields plus the `file_id` the
// stored position belongs to (the reader deep-link target).
function isReadingItemDto(value: unknown): value is ReadingItemDto {
  return (
    isRecord(value) && baseBookFields(value) && isNullableNumber(value["file_id"])
  );
}

function isReadingResponse(value: unknown): value is ReadingResponse {
  return (
    isRecord(value) &&
    Array.isArray(value["items"]) &&
    value["items"].every(isReadingItemDto) &&
    isNumber(value["total"]) &&
    isNumber(value["limit"]) &&
    isNumber(value["offset"])
  );
}

function baseShelfFields(value: UnknownRecord): boolean {
  return (
    isString(value["uuid"]) &&
    isString(value["name"]) &&
    isBoolean(value["shared"]) &&
    isNumber(value["book_count"])
  );
}

function isShelfDto(value: unknown): value is ShelfDto {
  return isRecord(value) && baseShelfFields(value);
}

function isShelfDetailDto(value: unknown): value is ShelfDetailDto {
  return (
    isRecord(value) &&
    baseShelfFields(value) &&
    Array.isArray(value["books"]) &&
    value["books"].every(isBookDto)
  );
}

function isMissingItemDto(value: unknown): value is MissingItemDto {
  return (
    isRecord(value) &&
    isString(value["book_uuid"]) &&
    isString(value["title"]) &&
    isNumber(value["file_id"]) &&
    isString(value["filename"]) &&
    isNullableString(value["missing_since"]) &&
    isString(value["collection_uuid"]) &&
    isString(value["collection_name"])
  );
}

function isMissingResponse(value: unknown): value is MissingResponse {
  return (
    isRecord(value) &&
    Array.isArray(value["items"]) &&
    value["items"].every(isMissingItemDto) &&
    isNumber(value["total"]) &&
    isNumber(value["limit"]) &&
    isNumber(value["offset"])
  );
}

function isDuplicateFileDto(value: unknown): value is DuplicateFileDto {
  return (
    isRecord(value) &&
    isString(value["book_uuid"]) &&
    isString(value["title"]) &&
    isNumber(value["file_id"]) &&
    isString(value["filename"]) &&
    isString(value["format"]) &&
    isString(value["collection_uuid"]) &&
    isString(value["collection_name"])
  );
}

function isDuplicateGroupDto(value: unknown): value is DuplicateGroupDto {
  return (
    isRecord(value) &&
    isString(value["content_hash"]) &&
    isNumber(value["book_count"]) &&
    isNumber(value["file_count"]) &&
    Array.isArray(value["files"]) &&
    value["files"].every(isDuplicateFileDto)
  );
}

function isDuplicatesResponse(value: unknown): value is DuplicatesResponse {
  return (
    isRecord(value) &&
    Array.isArray(value["groups"]) &&
    value["groups"].every(isDuplicateGroupDto) &&
    isNumber(value["total"]) &&
    isNumber(value["limit"]) &&
    isNumber(value["offset"])
  );
}

function isMergeResponse(value: unknown): value is MergeResponse {
  return (
    isRecord(value) &&
    isString(value["survivor_uuid"]) &&
    Array.isArray(value["merged_from"]) &&
    value["merged_from"].every(isString)
  );
}

function isSuggestionBookDto(value: unknown): value is SuggestionBookDto {
  return (
    isRecord(value) &&
    isString(value["book_uuid"]) &&
    isString(value["title"]) &&
    Array.isArray(value["authors"]) &&
    value["authors"].every(isAuthorRef) &&
    isNullableString(value["file_name"])
  );
}

function isSuggestionDto(value: unknown): value is SuggestionDto {
  return (
    isRecord(value) &&
    isNumber(value["id"]) &&
    isString(value["reason"]) &&
    isNumber(value["score"]) &&
    isString(value["detail"]) &&
    isString(value["created_at"]) &&
    Array.isArray(value["books"]) &&
    value["books"].every(isSuggestionBookDto)
  );
}

function isSuggestionsResponse(value: unknown): value is SuggestionsResponse {
  return (
    isRecord(value) &&
    Array.isArray(value["items"]) &&
    value["items"].every(isSuggestionDto) &&
    isNumber(value["total"]) &&
    isNumber(value["limit"]) &&
    isNumber(value["offset"])
  );
}

function isSuggestionRefreshResponse(value: unknown): value is SuggestionRefreshResponse {
  return isRecord(value) && isNumber(value["id"]) && isString(value["state"]);
}

function isScanResponse(value: unknown): value is ScanResponse {
  return (
    isRecord(value) &&
    isNumber(value["added"]) &&
    isNumber(value["updated"]) &&
    isNumber(value["moved"]) &&
    isNumber(value["restored"]) &&
    isNumber(value["missing"]) &&
    isNumber(value["generation"]) &&
    isString(value["outcome"])
  );
}

function isScanEnqueueResponse(value: unknown): value is ScanEnqueueResponse {
  return isRecord(value) && isNumber(value["id"]) && isString(value["state"]);
}

function isScanLockDto(value: unknown): value is ScanLockDto {
  return (
    isRecord(value) &&
    isString(value["collection"]) &&
    isNumber(value["generation"]) &&
    isNullableString(value["locked_until"]) &&
    isBoolean(value["lock_held"]) &&
    isNullableString(value["last_outcome"]) &&
    isNullableString(value["updated_at"])
  );
}

function isScanLockReleaseResponse(value: unknown): value is ScanLockReleaseResponse {
  return (
    isRecord(value) &&
    isString(value["collection"]) &&
    isBoolean(value["released"])
  );
}

function isMoveResponse(value: unknown): value is MoveResponse {
  return isRecord(value) && isNumber(value["job_id"]) && isString(value["state"]);
}

function isProviderCandidateDto(value: unknown): value is ProviderCandidateDto {
  return (
    isRecord(value) &&
    isString(value["ol_key"]) &&
    isString(value["title"]) &&
    Array.isArray(value["authors"]) &&
    value["authors"].every(isString) &&
    isNullableNumber(value["first_publish_year"]) &&
    isNullableString(value["isbn"]) &&
    isNullableNumber(value["cover_id"])
  );
}

function isProviderCandidatesResponse(value: unknown): value is ProviderCandidatesResponse {
  return (
    isRecord(value) &&
    Array.isArray(value["candidates"]) &&
    value["candidates"].every(isProviderCandidateDto)
  );
}

function isSplitResponse(value: unknown): value is SplitResponse {
  return (
    isRecord(value) &&
    isString(value["source_uuid"]) &&
    isString(value["new_book_uuid"]) &&
    Array.isArray(value["file_ids"]) &&
    value["file_ids"].every(isNumber)
  );
}

function isReaderConfigDto(value: unknown): value is ReaderConfigDto {
  return (
    isRecord(value) &&
    isNullableString(value["reader_base_url"]) &&
    (value["mode"] === "isolated" || value["mode"] === "dev-fallback")
  );
}

function isProgressDto(value: unknown): value is ProgressDto {
  return (
    isRecord(value) &&
    isString(value["book_uuid"]) &&
    isNullableNumber(value["file_id"]) &&
    isNullableString(value["file_uuid"]) &&
    isNullableString(value["cfi"]) &&
    isNullableNumber(value["page"]) &&
    isNullableNumber(value["percent"]) &&
    isNullableString(value["position_hex"]) &&
    isNullableNumber(value["rating"]) &&
    isNullableString(value["updated_at"])
  );
}

function isUploadResponse(value: unknown): value is UploadResponse {
  return (
    isRecord(value) &&
    isString(value["book_uuid"]) &&
    isNumber(value["file_id"]) &&
    isBoolean(value["deduplicated"])
  );
}

function isJobDto(value: unknown): value is JobDto {
  return (
    isRecord(value) &&
    isNumber(value["id"]) &&
    isString(value["kind"]) &&
    isString(value["state"]) &&
    isNumber(value["attempts"]) &&
    isNumber(value["max_attempts"]) &&
    isNullableString(value["error"]) &&
    isString(value["run_after"]) &&
    isNullableString(value["lease_until"]) &&
    isNullableString(value["worker_claim"]) &&
    isString(value["created"]) &&
    isNullableString(value["started_at"]) &&
    isNullableString(value["finished_at"]) &&
    isNullableNumber(value["initiator_user_id"]) &&
    isNullableString(value["summary"])
  );
}

function isAdminUserDto(value: unknown): value is AdminUserDto {
  return (
    isRecord(value) &&
    isString(value["uuid"]) &&
    isString(value["username"]) &&
    isNullableString(value["display_name"]) &&
    isString(value["role"]) &&
    isBoolean(value["disabled"]) &&
    isString(value["created"])
  );
}

function isTextSearchMode(value: unknown): value is TextSearchMode {
  return value === "fulltext" || value === "semantic" || value === "hybrid";
}

function isTextSearchHitDto(value: unknown): value is TextSearchHitDto {
  return (
    isRecord(value) &&
    isString(value["book_uuid"]) &&
    isString(value["book_title"]) &&
    isNumber(value["file_id"]) &&
    isString(value["file_uuid"]) &&
    isNullableString(value["chapter_title"]) &&
    isNullableString(value["location"]) &&
    isString(value["snippet"]) &&
    isNumber(value["rank"]) &&
    isNullableNumber(value["fts_rank"]) &&
    isNullableNumber(value["vec_score"])
  );
}

function isTextSearchResponse(value: unknown): value is TextSearchResponse {
  return (
    isRecord(value) &&
    Array.isArray(value["items"]) &&
    value["items"].every(isTextSearchHitDto) &&
    isNumber(value["total"]) &&
    isNumber(value["limit"]) &&
    isNumber(value["offset"]) &&
    // `mode` is the EFFECTIVE mode and a required field on every
    // success path (search_text.rs reports it always); a missing
    // or unexpected value fails closed, never a guessed mode.
    isTextSearchMode(value["mode"])
  );
}

/** Guard registry: path → validator, shared with the client. */
export const guards = {
  isCurrentUser,
  isCollectionDto,
  isBookDto,
  isBookDetailDto,
  isSearchResponse,
  isBookListResponse,
  isReadingResponse,
  isShelfDto,
  isShelfDetailDto,
  isMissingResponse,
  isDuplicatesResponse,
  isMergeResponse,
  isSuggestionsResponse,
  isSuggestionRefreshResponse,
  isMoveResponse,
  isProgressDto,
  isProviderCandidatesResponse,
  isScanResponse,
  isScanEnqueueResponse,
  isScanLockDto,
  isScanLockReleaseResponse,
  isSplitResponse,
  isAdminUserDto,
  isJobDto,
  isReaderConfigDto,
  isUploadResponse,
  isTextSearchResponse,
};
