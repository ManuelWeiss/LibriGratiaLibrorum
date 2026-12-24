// DTOs (mirror crates/server/src/app.rs). Pure types, no runtime code.

export interface CurrentUser {
  username: string;
  role: string;
  display_name: string | null;
}

export interface AdminUserDto {
  uuid: string;
  username: string;
  display_name: string | null;
  role: string;
  disabled: boolean;
  created: string;
}

export interface CollectionDto {
  uuid: string;
  name: string;
  mode: string;
  level: string;
  book_count: number;
  owner: boolean;
}

/** One author of a book (mirrors crates/server/src/dto_books.rs). */
export interface AuthorRef {
  name: string;
  sort: string;
}

export interface BookDto {
  uuid: string;
  title: string;
  title_sort: string;
  series: string | null;
  series_index: number | null;
  publisher: string | null;
  pubdate: string | null;
  language: string | null;
  source_rating: number | null;
  authors: AuthorRef[];
  file_name: string | null;
  // Per-user progress/rating (mirrors crates/server/src/dto_books.rs):
  // `user_rating` is this user's 0..=10 rating (never `source_rating`),
  // `progress_percent` the 0..=100 reading percent (null = not
  // started), `progress_updated_at` the server write time.
  user_rating: number | null;
  progress_percent: number | null;
  progress_updated_at: string | null;
}

export interface BookListResponse {
  items: BookDto[];
  total: number;
  limit: number;
  offset: number;
}

export interface BookFileDto {
  id: number;
  filename: string;
  format: string;
  size: number;
}

export interface BookDetailDto {
  uuid: string;
  title: string;
  title_sort: string;
  series: string | null;
  series_index: number | null;
  publisher: string | null;
  pubdate: string | null;
  language: string | null;
  source_rating: number | null;
  authors: AuthorRef[];
  file_name: string | null;
  tags: string[];
  identifiers: Record<string, string>;
  files: BookFileDto[];
  // Write on ≥1 collection of the book (the PATCH gate); gates the
  // edit form only, the server re-checks on PATCH regardless.
  editable: boolean;
  // Per-user progress/rating (same shape as `BookDto`).
  user_rating: number | null;
  progress_percent: number | null;
  progress_updated_at: string | null;
}

export interface SearchHitDto {
  uuid: string;
  title: string;
  title_sort: string;
  series: string | null;
  series_index: number | null;
  publisher: string | null;
  pubdate: string | null;
  language: string | null;
  source_rating: number | null;
  authors: AuthorRef[];
  file_name: string | null;
  rank: number;
  snippet: string;
  // Per-user progress/rating (same shape as `BookDto`).
  user_rating: number | null;
  progress_percent: number | null;
  progress_updated_at: string | null;
}

export interface FacetCountDto {
  name: string;
  count: number;
}

export interface SearchFacetsDto {
  authors: FacetCountDto[];
  series: FacetCountDto[];
  languages: FacetCountDto[];
  formats: FacetCountDto[];
}

export interface SearchResponse {
  items: SearchHitDto[];
  total: number;
  limit: number;
  offset: number;
  facets: SearchFacetsDto;
}

// Continue Reading (`/api/v1/reading`, mirrors
// crates/server/src/dto_reading.rs): the caller's in-progress books,
// most recently read first. `file_id` is the `book_files.id` the
// stored position belongs to, for deep-linking into the reader.
export interface ReadingItemDto {
  uuid: string;
  title: string;
  title_sort: string;
  series: string | null;
  series_index: number | null;
  publisher: string | null;
  pubdate: string | null;
  language: string | null;
  source_rating: number | null;
  authors: AuthorRef[];
  file_name: string | null;
  file_id: number | null;
  user_rating: number | null;
  progress_percent: number | null;
  progress_updated_at: string | null;
}

export interface ReadingResponse {
  items: ReadingItemDto[];
  total: number;
  limit: number;
  offset: number;
}

export interface ShelfDto {
  uuid: string;
  name: string;
  shared: boolean;
  book_count: number;
}

export interface ShelfDetailDto {
  uuid: string;
  name: string;
  shared: boolean;
  book_count: number;
  books: BookDto[];
}

export interface MissingItemDto {
  book_uuid: string;
  title: string;
  file_id: number;
  filename: string;
  missing_since: string | null;
  collection_uuid: string;
  collection_name: string;
}

export interface MissingResponse {
  items: MissingItemDto[];
  total: number;
  limit: number;
  offset: number;
}

export interface DuplicateFileDto {
  book_uuid: string;
  title: string;
  file_id: number;
  filename: string;
  format: string;
  collection_uuid: string;
  collection_name: string;
}

export interface DuplicateGroupDto {
  content_hash: string;
  book_count: number;
  file_count: number;
  files: DuplicateFileDto[];
}

export interface DuplicatesResponse {
  groups: DuplicateGroupDto[];
  total: number;
  limit: number;
  offset: number;
}

export interface MergeResponse {
  survivor_uuid: string;
  merged_from: string[];
}

/**
 * One visible member book of a suggestion. Mirrors the server
 * `SuggestionBookDto` (`dto_suggestions.rs`): `file_name` follows
 * the library-wide basename rule (`null` when no file is readable).
 */
export interface SuggestionBookDto {
  book_uuid: string;
  title: string;
  authors: AuthorRef[];
  file_name: string | null;
}

/**
 * One suggestion group. Mirrors the server `SuggestionDto`:
 * `reason` is `"identifier"` (score 1.0) or `"title_author"`
 * (score 0.9); `detail` names the matched key. `books` holds only
 * books the caller may see (a group with any invisible member is
 * never returned).
 */
export interface SuggestionDto {
  id: number;
  reason: string;
  score: number;
  detail: string;
  created_at: string;
  books: SuggestionBookDto[];
}

export interface SuggestionsResponse {
  items: SuggestionDto[];
  total: number;
  limit: number;
  offset: number;
}

export interface SuggestionRefreshResponse {
  id: number;
  state: string;
}

export interface ScanResponse {
  added: number;
  updated: number;
  moved: number;
  restored: number;
  missing: number;
  generation: number;
  outcome: string;
}

export interface ScanEnqueueResponse {
  id: number;
  state: string;
}

/**
 * One collection's scan-lock state. Mirrors the server
 * `ScanLockDto` (`dto_scan.rs`): `locked_until` is the raw stored
 * string (or null); `lock_held` applies the storage held rule, so an
 * expired lease reads as idle. Collections with no scanner_state
 * row read generation 0 + nulls.
 */
export interface ScanLockDto {
  collection: string;
  generation: number;
  locked_until: string | null;
  lock_held: boolean;
  last_outcome: string | null;
  updated_at: string | null;
}

/** Force-release result (`ScanLockReleaseResponse`, `dto_scan.rs`). */
export interface ScanLockReleaseResponse {
  collection: string;
  released: boolean;
}

export interface SplitResponse {
  source_uuid: string;
  new_book_uuid: string;
  file_ids: number[];
}

export interface MoveResponse {
  job_id: number;
  state: string;
}

/**
 * One metadata-provider suggestion. Mirrors the server
 * `ProviderCandidateDto` (`dto_providers.rs`): `cover_id` is the
 * provider's cover identifier only (no bytes in this slice — the
 * client never renders one). `isbn` is reference-only: the edit form
 * has no identifier inputs, so the match panel never applies it.
 */
export interface ProviderCandidateDto {
  ol_key: string;
  title: string;
  authors: string[];
  first_publish_year: number | null;
  isbn: string | null;
  cover_id: number | null;
}

export interface ProviderCandidatesResponse {
  candidates: ProviderCandidateDto[];
}

/**
 * Reader delivery configuration. Mirrors the server
 * `ReaderConfigDto` (`dto_reader.rs`): `reader_base_url` is the
 * operator-configured isolated reader origin (no secrets), or
 * `null` when unset; `mode` is `"isolated"` when set and
 * `"dev-fallback"` (warned same-origin degraded mode) when not.
 */
export interface ReaderConfigDto {
  reader_base_url: string | null;
  mode: "isolated" | "dev-fallback";
}

/**
 * Per-user reading position + rating. Mirrors the server
 * `ProgressDto` (`dto_progress.rs`) with the KOReader/Kobo mapping
 * documented there: `percent` 0..=100 (KOReader `percent` / Kobo
 * `percentRead`), `cfi` the EPUB CFI (Kobo locator),
 * `page` the KOReader page, `position_hex` the opaque hex
 * locator, `rating` 0..=10 mirroring `source_rating`.
 * A never-read book has every optional field `null`.
 */
export interface ProgressDto {
  book_uuid: string;
  file_id: number | null;
  file_uuid: string | null;
  cfi: string | null;
  page: number | null;
  percent: number | null;
  position_hex: string | null;
  rating: number | null;
  updated_at: string | null;
}

/**
 * Managed-upload result. Mirrors the server `UploadResponse`
 * (`dto_uploads.rs`): `book_uuid` / `file_id` identify the
 * imported (or already-present) book, `deduplicated` is true when
 * the content hash was already in the destination collection
 * (201 with the existing ids, no overwrite, no duplicate bytes).
 */
export interface UploadResponse {
  book_uuid: string;
  file_id: number;
  deduplicated: boolean;
}

export interface JobDto {
  id: number;
  kind: string;
  state: string;
  attempts: number;
  max_attempts: number;
  error: string | null;
  run_after: string;
  lease_until: string | null;
  worker_claim: string | null;
  created: string;
  started_at: string | null;
  finished_at: string | null;
  initiator_user_id: number | null;
  summary: string | null;
}

/**
 * Full-text body search (`/api/v1/search/text`, mirrors
 * `crates/server/src/dto_search.rs` `TextSearchQuery`): `fulltext`
 * (FTS5 only), `semantic` (vectors only), `hybrid` (Reciprocal
 * Rank Fusion). The response `mode` is the EFFECTIVE mode (the
 * server degrades hybrid/semantic to fulltext when embeddings are
 * off; never an error for that).
 */
export type TextSearchMode = "fulltext" | "semantic" | "hybrid";

/**
 * One full-text hit. The `snippet` contract lives on the server
 * (`dto_search.rs`): the ONLY markup in `snippet` is the FTS5
 * `<b>` highlight; everything else is stored book text (data,
 * never markup). The frontend renders every other byte as
 * literal text (see `views/search.ts`).
 */
export interface TextSearchHitDto {
  book_uuid: string;
  book_title: string;
  file_id: number;
  file_uuid: string;
  chapter_title: string | null;
  location: string | null;
  snippet: string;
  /** Mode-dependent rank (BM25 / cosine / RRF; see server docs). */
  rank: number;
  /** BM25 when the hit matched FTS, else `null`. */
  fts_rank: number | null;
  /** Cosine similarity when ranked by vector, else `null`. */
  vec_score: number | null;
}

export interface TextSearchResponse {
  items: TextSearchHitDto[];
  total: number;
  limit: number;
  offset: number;
  /** The effective mode used (after embeddings-off degradation). */
  mode: TextSearchMode;
}
