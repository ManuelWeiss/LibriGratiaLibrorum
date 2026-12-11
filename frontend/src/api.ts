// API client + response validation at the trust boundary (plan §10.2).
//
// The session lives only in the server's HttpOnly cookie; this module
// never reads or writes localStorage/sessionStorage, and never sends
// Authorization headers. Every JSON payload is checked with a type
// guard before the app trusts it: an unexpected shape fails closed
// (ApiShapeError) instead of rendering unvalidated data.

// ---- DTOs (mirror crates/server/src/app.rs) ----

export interface CurrentUser {
  username: string;
  role: string;
  display_name: string | null;
}

export interface CollectionDto {
  uuid: string;
  name: string;
  mode: string;
  level: string;
  book_count: number;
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
  authors: string | null;
  file_name: string | null;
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
  authors: string | null;
  file_name: string | null;
  files: BookFileDto[];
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
  authors: string | null;
  file_name: string | null;
  rank: number;
  snippet: string;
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

export interface SplitResponse {
  source_uuid: string;
  new_book_uuid: string;
  file_ids: number[];
}

export interface ProblemDetails {
  type: string;
  title: string;
  status: number;
  detail: string;
  instance?: string;
}

// ---- Errors ----

export class UnauthorizedError extends Error {
  override readonly name = "UnauthorizedError";
  constructor() {
    super("authentication required");
  }
}

export class ApiProblemError extends Error {
  override readonly name = "ApiProblemError";
  constructor(
    readonly status: number,
    readonly title: string,
    readonly detail: string,
  ) {
    super(detail || title);
  }
}

export class ApiShapeError extends Error {
  override readonly name = "ApiShapeError";
  constructor(path: string) {
    super(`unexpected server response (at ${path})`);
  }
}

// ---- Guards ----

type UnknownRecord = Record<string, unknown>;

function isRecord(value: unknown): value is UnknownRecord {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function isString(value: unknown): value is string {
  return typeof value === "string";
}

function isNumber(value: unknown): value is number {
  return typeof value === "number" && Number.isFinite(value);
}

function isNullableString(value: unknown): value is string | null {
  return value === null || isString(value);
}

function isNullableNumber(value: unknown): value is number | null {
  return value === null || isNumber(value);
}

function isBoolean(value: unknown): value is boolean {
  return typeof value === "boolean";
}

function isProblemDetails(value: unknown): value is ProblemDetails {
  return (
    isRecord(value) &&
    isString(value["type"]) &&
    isString(value["title"]) &&
    isNumber(value["status"]) &&
    isString(value["detail"])
  );
}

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
    isNumber(value["book_count"])
  );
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
    isNullableString(value["authors"]) &&
    isNullableString(value["file_name"])
  );
}

function isBookDto(value: unknown): value is BookDto {
  return isRecord(value) && baseBookFields(value);
}

function isBookFileDto(value: unknown): value is BookFileDto {
  return (
    isRecord(value) &&
    isNumber(value["id"]) &&
    isString(value["filename"]) &&
    isString(value["format"]) &&
    isNumber(value["size"])
  );
}

function isBookDetailDto(value: unknown): value is BookDetailDto {
  return (
    isRecord(value) &&
    baseBookFields(value) &&
    Array.isArray(value["files"]) &&
    value["files"].every(isBookFileDto)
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

function isFacetCountDto(value: unknown): value is FacetCountDto {
  return (
    isRecord(value) && isString(value["name"]) && isNumber(value["count"])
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

function isSplitResponse(value: unknown): value is SplitResponse {
  return (
    isRecord(value) &&
    isString(value["source_uuid"]) &&
    isString(value["new_book_uuid"]) &&
    Array.isArray(value["file_ids"]) &&
    value["file_ids"].every(isNumber)
  );
}

// ---- Client ----

/** Called on any 401 so the app can send the user to /login. */
export interface ApiClientHooks {
  onUnauthorized?: () => void;
}

async function readJson(response: Response): Promise<unknown> {
  const text = await response.text();
  if (text.length === 0) return null;
  try {
    return JSON.parse(text) as unknown;
  } catch {
    throw new ApiShapeError("$");
  }
}

async function requestJson(
  hooks: ApiClientHooks,
  path: string,
  init: RequestInit,
  guard: (value: unknown) => boolean,
  guardPath: string,
): Promise<unknown> {
  let response: Response;
  try {
    response = await fetch(path, {
      ...init,
      credentials: "same-origin",
      headers: {
        Accept: "application/json",
        ...(init.body !== undefined ? { "Content-Type": "application/json" } : {}),
        ...(init.headers ?? {}),
      },
    });
  } catch {
    throw new ApiProblemError(0, "network_error", "could not reach the server");
  }
  if (response.status === 401) {
    hooks.onUnauthorized?.();
    throw new UnauthorizedError();
  }
  if (response.status === 204) return null;
  const data = await readJson(response);
  if (!response.ok) {
    if (isProblemDetails(data)) {
      throw new ApiProblemError(response.status, data.title, data.detail);
    }
    throw new ApiProblemError(response.status, "error", `request failed (${response.status})`);
  }
  if (!guard(data)) throw new ApiShapeError(guardPath);
  return data;
}

function paginationQuery(limit: number, offset: number): string {
  return `limit=${encodeURIComponent(String(limit))}&offset=${encodeURIComponent(String(offset))}`;
}

export interface Api {
  login(username: string, password: string): Promise<CurrentUser>;
  logout(): Promise<void>;
  me(): Promise<CurrentUser>;
  listCollections(): Promise<CollectionDto[]>;
  listBooks(limit: number, offset: number): Promise<BookListResponse>;
  getBook(uuid: string): Promise<BookDetailDto>;
  search(q: string, limit: number, offset: number): Promise<SearchResponse>;
  listShelves(): Promise<ShelfDto[]>;
  createShelf(name: string, shared: boolean): Promise<ShelfDto>;
  getShelf(uuid: string): Promise<ShelfDetailDto>;
  deleteShelf(uuid: string): Promise<void>;
  addShelfBook(shelfUuid: string, bookUuid: string): Promise<void>;
  addShelfBooks(shelfUuid: string, bookUuids: string[]): Promise<void>;
  removeShelfBook(shelfUuid: string, bookUuid: string): Promise<void>;
  listMissing(limit: number, offset: number): Promise<MissingResponse>;
  listDuplicates(limit: number, offset: number): Promise<DuplicatesResponse>;
  mergeBooks(bookUuids: string[], into?: string): Promise<MergeResponse>;
  splitBook(uuid: string, fileIds: number[]): Promise<SplitResponse>;
}

export function createApi(hooks: ApiClientHooks = {}): Api {
  async function json<T>(
    path: string,
    init: RequestInit,
    guard: (value: unknown) => value is T,
    guardPath: string,
  ): Promise<T> {
    return (await requestJson(hooks, path, init, guard, guardPath)) as T;
  }

  return {
    login: (username, password) =>
      json(
        "/api/v1/auth/login",
        { method: "POST", body: JSON.stringify({ username, password }) },
        isCurrentUser,
        "$",
      ),
    logout: async () => {
      await requestJson(hooks, "/api/v1/auth/logout", { method: "POST" }, () => true, "$");
    },
    me: () => json("/api/v1/auth/me", { method: "GET" }, isCurrentUser, "$"),
    listCollections: () =>
      json("/api/v1/collections", { method: "GET" }, (value): value is CollectionDto[] => Array.isArray(value) && value.every(isCollectionDto), "$"),
    listBooks: (limit, offset) =>
      json(`/api/v1/books?${paginationQuery(limit, offset)}`, { method: "GET" }, isBookListResponse, "$"),
    getBook: (uuid) =>
      json(`/api/v1/books/${encodeURIComponent(uuid)}`, { method: "GET" }, isBookDetailDto, "$"),
    search: (q, limit, offset) =>
      json(`/api/v1/search?q=${encodeURIComponent(q)}&${paginationQuery(limit, offset)}`, { method: "GET" }, isSearchResponse, "$"),
    listShelves: () =>
      json("/api/v1/shelves", { method: "GET" }, (value): value is ShelfDto[] => Array.isArray(value) && value.every(isShelfDto), "$"),
    createShelf: (name, shared) =>
      json("/api/v1/shelves", { method: "POST", body: JSON.stringify({ name, shared }) }, isShelfDto, "$"),
    getShelf: (uuid) =>
      json(`/api/v1/shelves/${encodeURIComponent(uuid)}`, { method: "GET" }, isShelfDetailDto, "$"),
    deleteShelf: async (uuid) => {
      await requestJson(hooks, `/api/v1/shelves/${encodeURIComponent(uuid)}`, { method: "DELETE" }, () => true, "$");
    },
    addShelfBook: async (shelfUuid, bookUuid) => {
      await requestJson(hooks, `/api/v1/shelves/${encodeURIComponent(shelfUuid)}/books`, { method: "POST", body: JSON.stringify({ book_uuid: bookUuid }) }, () => true, "$");
    },
    addShelfBooks: async (shelfUuid, bookUuids) => {
      await requestJson(hooks, `/api/v1/shelves/${encodeURIComponent(shelfUuid)}/books/batch`, { method: "POST", body: JSON.stringify({ book_uuids: bookUuids }) }, () => true, "$");
    },
    removeShelfBook: async (shelfUuid, bookUuid) => {
      await requestJson(hooks, `/api/v1/shelves/${encodeURIComponent(shelfUuid)}/books/${encodeURIComponent(bookUuid)}`, { method: "DELETE" }, () => true, "$");
    },
    listMissing: (limit, offset) =>
      json(`/api/v1/books/missing?${paginationQuery(limit, offset)}`, { method: "GET" }, isMissingResponse, "$"),
    listDuplicates: (limit, offset) =>
      json(`/api/v1/duplicates?${paginationQuery(limit, offset)}`, { method: "GET" }, isDuplicatesResponse, "$"),
    mergeBooks: (bookUuids, into) =>
      json(
        "/api/v1/books/merge",
        {
          method: "POST",
          body: JSON.stringify(
            into === undefined ? { book_uuids: bookUuids } : { book_uuids: bookUuids, into },
          ),
        },
        isMergeResponse,
        "$",
      ),
    splitBook: (uuid, fileIds) =>
      json(
        `/api/v1/books/${encodeURIComponent(uuid)}/split`,
        { method: "POST", body: JSON.stringify({ file_ids: fileIds }) },
        isSplitResponse,
        "$",
      ),
  };
}

/** Human-readable text for any client error (problem detail verbatim). */
export function describeError(error: unknown): string {
  if (error instanceof UnauthorizedError) return "Your session has expired. Please log in again.";
  if (error instanceof ApiProblemError) return error.detail || error.title;
  if (error instanceof ApiShapeError) return "The server returned an unexpected response.";
  if (error instanceof Error) return error.message;
  return "Something went wrong.";
}
