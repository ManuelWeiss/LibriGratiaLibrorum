// Public client surface (barrel). Implementation split by area to
// honor the repo 250-line cap — no logic lives here.
//
// - `api_dto.ts`: response shapes (mirror `crates/server` DTOs).
// - `api_errors.ts`: client error types.
// - `api_guards.ts`: trust-boundary validators + `isProblemDetails`.
// - `api_client.ts`: transport, the `Api` interface, `createApi`,
//   `describeError`.
//
// Existing `from "../api.js"` / `from "./api.js"` imports keep
// working unchanged through these re-exports.

export type {
  AdminUserDto,
  AuthorRef,
  BookDetailDto,
  BookDto,
  BookFileDto,
  BookListResponse,
  CollectionDto,
  CurrentUser,
  DuplicateFileDto,
  DuplicateGroupDto,
  DuplicatesResponse,
  FacetCountDto,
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
  TextSearchHitDto,
  TextSearchMode,
  TextSearchResponse,
  ShelfDetailDto,
  ShelfDto,
  SplitResponse,
  SuggestionBookDto,
  SuggestionDto,
  SuggestionRefreshResponse,
  SuggestionsResponse,
  UploadResponse,
} from "./api_dto.js";
export {
  ApiProblemError,
  ApiShapeError,
  isProblemDetails,
  UnauthorizedError,
  UploadCancelledError,
} from "./api_errors.js";
export type { ProblemDetails } from "./api_errors.js";
export type { Api, ApiClientHooks, UploadOptions, UploadProgress } from "./api_client.js";
export { createApi, describeError } from "./api_client.js";
