// API client: transport, the `Api` interface, and error rendering.
// Response shapes live in `api_dto.ts`, validators in `api_guards.ts`.

import type {
  AdminUserDto,
  BookDetailDto,
  BookListResponse,
  CollectionDto,
  CurrentUser,
  DuplicatesResponse,
  JobDto,
  MergeResponse,
  MissingResponse,
  MoveResponse,
  ProgressDto,
  ProviderCandidatesResponse,
  ReaderConfigDto,
  ReadingResponse,
  ScanEnqueueResponse,
  ScanLockDto,
  ScanLockReleaseResponse,
  ScanResponse,
  SearchResponse,
  ShelfDetailDto,
  ShelfDto,
  SplitResponse,
  SuggestionRefreshResponse,
  SuggestionsResponse,
  TextSearchMode,
  TextSearchResponse,
  UploadResponse,
} from "./api_dto.js";
import {
  ApiProblemError,
  ApiShapeError,
  isProblemDetails,
  UnauthorizedError,
  UploadCancelledError,
} from "./api_errors.js";
import { guards } from "./api_guards.js";
import { isNullableString, isRecord, isString } from "./api_primitives.js";

/**
 * One row of a user's session list. Mirrors the server DTO: only the
 * non-secret identification fields cross the wire (the 12-char
 * `prefix`, `user_agent`, and the expiries) — never the session id
 * hash or secret, which are the credential itself. Revocation is
 * keyed by `prefix`, so no secret is ever needed client-side.
 */
export interface AdminSessionDto {
  prefix: string | null;
  user_agent: string | null;
  expires_at: string;
  absolute_expires_at: string | null;
}

function isAdminSessionDto(value: unknown): value is AdminSessionDto {
  return (
    isRecord(value) &&
    isNullableString(value["prefix"]) &&
    isNullableString(value["user_agent"]) &&
    isString(value["expires_at"]) &&
    isNullableString(value["absolute_expires_at"])
  );
}

/**
 * Bulk-edit response. Mirrors the server `BulkEditResponse`
 * (`dto_edit.rs`): `updated` is the number of books the one
 * all-or-nothing patch was applied to (`uuids`, de-duplicated). The
 * library bulk-edit UI is the only caller; no other client method
 * exists for `POST /api/v1/books/bulk-edit` (do not add a second).
 */
export interface BulkEditResponse {
  updated: number;
  uuids: string[];
}

function isBulkEditResponse(value: unknown): value is BulkEditResponse {
  return (
    isRecord(value) &&
    typeof value["updated"] === "number" &&
    Array.isArray(value["uuids"]) &&
    value["uuids"].every(isString)
  );
}

/**
 * Metadata patch (request body for `PATCH /api/v1/books/{uuid}`).
 * Mirrors the server `BookPatch` (`dto_edit.rs`): a key left
 * `undefined` is omitted from the JSON (server leaves the field
 * alone); explicit `null` clears the field (scalar nullable fields)
 * or the relation (`authors`/`tags`, where `[]` also clears); a
 * value sets it. `title` is a plain optional string: title cannot be
 * cleared (the server treats a null title like an absent title), so
 * the form rejects an empty title instead of sending a clear.
 * `identifiers` stays view-only in this slice: the form never sets
 * it (scheme+value editing is its own UI problem).
 */
export interface BookPatch {
  title?: string;
  series?: string | null;
  series_index?: number | null;
  publisher?: string | null;
  pubdate?: string | null;
  language?: string | null;
  description?: string | null;
  source_rating?: number | null;
  authors?: string[] | null;
  tags?: string[] | null;
  identifiers?: Record<string, string> | null;
}

/**
 * Partial progress update (request body for
 * `PUT /api/v1/books/{uuid}/progress`). Mirrors the server
 * `PutProgressRequest` (`dto_progress.rs`): a key left `undefined`
 * is omitted (server keeps the stored value); explicit `null`
 * clears; a value sets. The server merges, so a position report
 * never erases a rating and a rating save never erases progress.
 * `file_id`/`file_uuid` annotate the file read (both spellings are
 * stored when either is set); `percent` is 0..=100, `page` 1-based,
 * `rating` 0..=10 (mirroring `source_rating`).
 */
export interface PutProgressRequest {
  file_id?: number | null;
  file_uuid?: string | null;
  cfi?: string | null;
  page?: number | null;
  percent?: number | null;
  position_hex?: string | null;
  rating?: number | null;
}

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

/** One `xhr.upload.onprogress` sample for an in-flight upload. */
export interface UploadProgress {
  loaded: number;
  total: number;
  lengthComputable: boolean;
}

/** Optional progress/cancellation controls for `uploadBook`. */
export interface UploadOptions {
  onProgress?: (progress: UploadProgress) => void;
  /** Aborting this signal aborts the XHR (rejects with `UploadCancelledError`). */
  signal?: AbortSignal;
}

function parseXhrJson(text: string): unknown {
  if (text.length === 0) return null;
  try {
    return JSON.parse(text) as unknown;
  } catch {
    throw new ApiShapeError("$");
  }
}

/**
 * Multipart transport for the one non-JSON endpoint
 * (`POST /api/v1/uploads`), via `XMLHttpRequest` (NOT `fetch`):
 * `fetch` cannot report upload byte progress, while
 * `xhr.upload.onprogress` gives `loaded/total` in every modern
 * browser. `ReadableStream` upload streaming (`duplex: "half"`)
 * was rejected: browser/TS support is incomplete, and XHR
 * keeps same-origin credentials (`withCredentials`) and the
 * browser-generated multipart boundary for free. Deliberately
 * NOT `requestJson`: that helper stamps
 * `Content-Type: application/json` on any body, which would
 * destroy the boundary. Everything else mirrors both
 * `requestJson` and the former fetch implementation exactly —
 * same-origin credentials, 401 → `UnauthorizedError` (+ hook,
 * before the body is read), problem+json errors →
 * `ApiProblemError` with the same title/detail mapping,
 * network error → `ApiProblemError(0, "network_error", …)`,
 * guard at the boundary — and NO timeout (`xhr.timeout`
 * stays the default `0`; uploads can be 500 MiB). The only
 * new outcome is caller-initiated abort →
 * `UploadCancelledError`.
 */
async function requestMultipart<T>(
  hooks: ApiClientHooks,
  path: string,
  form: FormData,
  guard: (value: unknown) => value is T,
  guardPath: string,
  options: UploadOptions = {},
): Promise<T> {
  return new Promise<T>((resolve, reject) => {
    const xhr = new XMLHttpRequest();
    let settled = false;
    const onAbortSignal = (): void => {
      xhr.abort();
    };
    const settle = (fn: () => void): void => {
      if (settled) return;
      settled = true;
      options.signal?.removeEventListener("abort", onAbortSignal);
      fn();
    };

    xhr.upload.onprogress = (event) => {
      options.onProgress?.({
        loaded: event.loaded,
        total: event.total,
        lengthComputable: event.lengthComputable,
      });
    };
    xhr.onload = () => {
      settle(() => {
        if (xhr.status === 401) {
          hooks.onUnauthorized?.();
          reject(new UnauthorizedError());
          return;
        }
        let data: unknown;
        try {
          data = parseXhrJson(xhr.responseText);
        } catch (error) {
          reject(error);
          return;
        }
        if (xhr.status < 200 || xhr.status >= 300) {
          if (isProblemDetails(data)) {
            reject(new ApiProblemError(xhr.status, data.title, data.detail));
          } else {
            reject(new ApiProblemError(xhr.status, "error", `request failed (${xhr.status})`));
          }
          return;
        }
        if (!guard(data)) {
          reject(new ApiShapeError(guardPath));
          return;
        }
        resolve(data);
      });
    };
    xhr.onerror = () => {
      settle(() => reject(new ApiProblemError(0, "network_error", "could not reach the server")));
    };
    xhr.onabort = () => {
      settle(() => reject(new UploadCancelledError()));
    };

    xhr.open("POST", path);
    xhr.withCredentials = true;
    xhr.setRequestHeader("Accept", "application/json");
    // Never set Content-Type: the browser generates the
    // multipart boundary for FormData. Never set xhr.timeout.
    if (options.signal?.aborted) {
      xhr.abort();
      settle(() => reject(new UploadCancelledError()));
      return;
    }
    options.signal?.addEventListener("abort", onAbortSignal, { once: true });
    xhr.send(form);
  });
}

function paginationQuery(limit: number, offset: number): string {
  return `limit=${encodeURIComponent(String(limit))}&offset=${encodeURIComponent(String(offset))}`;
}

export interface Api {
  login(username: string, password: string): Promise<CurrentUser>;
  logout(): Promise<void>;
  me(): Promise<CurrentUser>;
  listCollections(): Promise<CollectionDto[]>;
  createCollection(name: string, path: string, mode: string): Promise<CollectionDto>;
  deleteCollection(name: string): Promise<void>;
  scanCollection(name: string): Promise<ScanResponse>;
  scanCollectionEnqueue(name: string): Promise<ScanEnqueueResponse>;
  listBooks(limit: number, offset: number, collection?: string): Promise<BookListResponse>;
  listReading(limit: number, offset: number): Promise<ReadingResponse>;
  getBook(uuid: string): Promise<BookDetailDto>;
  patchBook(uuid: string, patch: BookPatch): Promise<BookDetailDto>;
  listProviderCandidates(uuid: string): Promise<ProviderCandidatesResponse>;
  bulkEditBook(uuids: string[], patch: BookPatch): Promise<BulkEditResponse>;
  search(q: string, limit: number, offset: number, collection?: string): Promise<SearchResponse>;
  searchText(q: string, mode: TextSearchMode, limit: number, offset: number): Promise<TextSearchResponse>;
  listShelves(): Promise<ShelfDto[]>;
  createShelf(name: string, shared: boolean): Promise<ShelfDto>;
  getShelf(uuid: string): Promise<ShelfDetailDto>;
  deleteShelf(uuid: string): Promise<void>;
  addShelfBook(shelfUuid: string, bookUuid: string): Promise<void>;
  addShelfBooks(shelfUuid: string, bookUuids: string[]): Promise<void>;
  removeShelfBook(shelfUuid: string, bookUuid: string): Promise<void>;
  listMissing(limit: number, offset: number): Promise<MissingResponse>;
  listDuplicates(limit: number, offset: number): Promise<DuplicatesResponse>;
  listSuggestions(limit: number, offset: number): Promise<SuggestionsResponse>;
  refreshSuggestions(): Promise<SuggestionRefreshResponse>;
  acceptSuggestion(id: number, bookUuids?: string[], into?: string): Promise<MergeResponse>;
  dismissSuggestion(id: number): Promise<void>;
  mergeBooks(bookUuids: string[], into?: string): Promise<MergeResponse>;
  moveBooks(bookUuids: string[], destCollection: string, mode: string): Promise<MoveResponse>;
  splitBook(uuid: string, fileIds: number[]): Promise<SplitResponse>;
  uploadBook(file: File, options?: UploadOptions): Promise<UploadResponse>;
  listUsers(): Promise<AdminUserDto[]>;
  createUser(username: string, password: string, displayName: string | null, admin: boolean): Promise<AdminUserDto>;
  setUserDisabled(username: string, disabled: boolean): Promise<AdminUserDto>;
  resetUserPassword(username: string, password: string): Promise<void>;
  listUserSessions(username: string): Promise<AdminSessionDto[]>;
  revokeUserSession(username: string, prefix: string): Promise<void>;
  listJobs(): Promise<JobDto[]>;
  getJob(id: number): Promise<JobDto>;
  cancelJob(id: number): Promise<JobDto>;
  listScanLocks(): Promise<ScanLockDto[]>;
  releaseScanLock(name: string): Promise<ScanLockReleaseResponse>;
  getReaderConfig(): Promise<ReaderConfigDto>;
  getProgress(uuid: string): Promise<ProgressDto>;
  putProgress(uuid: string, patch: PutProgressRequest): Promise<ProgressDto>;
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
        guards.isCurrentUser,
        "$",
      ),
    logout: async () => {
      await requestJson(hooks, "/api/v1/auth/logout", { method: "POST" }, () => true, "$");
    },
    me: () => json("/api/v1/auth/me", { method: "GET" }, guards.isCurrentUser, "$"),
    listCollections: () =>
      json("/api/v1/collections", { method: "GET" }, (value): value is CollectionDto[] => Array.isArray(value) && value.every(guards.isCollectionDto), "$"),
    createCollection: (name, path, mode) =>
      json("/api/v1/collections", { method: "POST", body: JSON.stringify({ name, path, mode }) }, guards.isCollectionDto, "$"),
    deleteCollection: async (name) => {
      await requestJson(hooks, `/api/v1/collections/${encodeURIComponent(name)}`, { method: "DELETE" }, () => true, "$");
    },
    scanCollection: (name) =>
      json(`/api/v1/collections/${encodeURIComponent(name)}/scan`, { method: "POST" }, guards.isScanResponse, "$"),
    scanCollectionEnqueue: (name) =>
      json(`/api/v1/collections/${encodeURIComponent(name)}/scan?mode=enqueue`, { method: "POST" }, guards.isScanEnqueueResponse, "$"),
    listBooks: (limit, offset, collection) => {
      const qs = paginationQuery(limit, offset);
      const withCollection =
        collection !== undefined
          ? `${qs}&collection=${encodeURIComponent(collection)}`
          : qs;
      return json(
        `/api/v1/books?${withCollection}`,
        { method: "GET" },
        guards.isBookListResponse,
        "$",
      );
    },
    listReading: (limit, offset) =>
      json(
        `/api/v1/reading?${paginationQuery(limit, offset)}`,
        { method: "GET" },
        guards.isReadingResponse,
        "$",
      ),
    getBook: (uuid) =>
      json(`/api/v1/books/${encodeURIComponent(uuid)}`, { method: "GET" }, guards.isBookDetailDto, "$"),
    patchBook: (uuid, patch) =>
      json(
        `/api/v1/books/${encodeURIComponent(uuid)}`,
        { method: "PATCH", body: JSON.stringify(patch) },
        guards.isBookDetailDto,
        "$",
      ),
    // The only provider this client ever sends is `openlibrary`
    // (no provider selector exists in the UI), so the server's 422
    // `unknown_provider` is unreachable from here by construction.
    listProviderCandidates: (uuid) =>
      json(
        `/api/v1/books/${encodeURIComponent(uuid)}/provider-candidates?provider=openlibrary`,
        { method: "GET" },
        guards.isProviderCandidatesResponse,
        "$",
      ),
    bulkEditBook: (uuids, patch) =>
      json(
        "/api/v1/books/bulk-edit",
        { method: "POST", body: JSON.stringify({ uuids, patch }) },
        isBulkEditResponse,
        "$",
      ),
    search: (q, limit, offset, collection) => {
      const qs = `q=${encodeURIComponent(q)}&${paginationQuery(limit, offset)}`;
      const withCollection =
        collection !== undefined
          ? `${qs}&collection=${encodeURIComponent(collection)}`
          : qs;
      return json(
        `/api/v1/search?${withCollection}`,
        { method: "GET" },
        guards.isSearchResponse,
        "$",
      );
    },
    searchText: (q, mode, limit, offset) => {
      const qs = `q=${encodeURIComponent(q)}&mode=${encodeURIComponent(mode)}&${paginationQuery(limit, offset)}`;
      return json(
        `/api/v1/search/text?${qs}`,
        { method: "GET" },
        guards.isTextSearchResponse,
        "$",
      );
    },
    listShelves: () =>
      json("/api/v1/shelves", { method: "GET" }, (value): value is ShelfDto[] => Array.isArray(value) && value.every(guards.isShelfDto), "$"),
    createShelf: (name, shared) =>
      json("/api/v1/shelves", { method: "POST", body: JSON.stringify({ name, shared }) }, guards.isShelfDto, "$"),
    getShelf: (uuid) =>
      json(`/api/v1/shelves/${encodeURIComponent(uuid)}`, { method: "GET" }, guards.isShelfDetailDto, "$"),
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
      json(`/api/v1/books/missing?${paginationQuery(limit, offset)}`, { method: "GET" }, guards.isMissingResponse, "$"),
    listDuplicates: (limit, offset) =>
      json(`/api/v1/duplicates?${paginationQuery(limit, offset)}`, { method: "GET" }, guards.isDuplicatesResponse, "$"),
    listSuggestions: (limit, offset) =>
      json(`/api/v1/suggestions?${paginationQuery(limit, offset)}`, { method: "GET" }, guards.isSuggestionsResponse, "$"),
    refreshSuggestions: () =>
      json("/api/v1/suggestions/refresh", { method: "POST" }, guards.isSuggestionRefreshResponse, "$"),
    acceptSuggestion: (id, bookUuids, into) =>
      json(
        `/api/v1/suggestions/${encodeURIComponent(String(id))}/accept`,
        {
          method: "POST",
          body: JSON.stringify(
            bookUuids === undefined && into === undefined
              ? {}
              : {
                  ...(bookUuids === undefined ? {} : { book_uuids: bookUuids }),
                  ...(into === undefined ? {} : { into }),
                },
          ),
        },
        guards.isMergeResponse,
        "$",
      ),
    dismissSuggestion: async (id) => {
      await requestJson(
        hooks,
        `/api/v1/suggestions/${encodeURIComponent(String(id))}/dismiss`,
        { method: "POST" },
        () => true,
        "$",
      );
    },
    mergeBooks: (bookUuids, into) =>
      json(
        "/api/v1/books/merge",
        {
          method: "POST",
          body: JSON.stringify(
            into === undefined ? { book_uuids: bookUuids } : { book_uuids: bookUuids, into },
          ),
        },
        guards.isMergeResponse,
        "$",
      ),
    moveBooks: (bookUuids, destCollection, mode) =>
      json(
        "/api/v1/books/move",
        { method: "POST", body: JSON.stringify({ book_uuids: bookUuids, dest_collection: destCollection, mode }) },
        guards.isMoveResponse,
        "$",
      ),
    splitBook: (uuid, fileIds) =>
      json(
        `/api/v1/books/${encodeURIComponent(uuid)}/split`,
        { method: "POST", body: JSON.stringify({ file_ids: fileIds }) },
        guards.isSplitResponse,
        "$",
      ),
    uploadBook: (file, options) => {
      // Exactly one file part per request (the endpoint rejects a
      // second file part 400); the field name is ignored by the
      // server, `file` is the existing e2e convention.
      const form = new FormData();
      form.append("file", file);
      return requestMultipart(hooks, "/api/v1/uploads", form, guards.isUploadResponse, "$", options ?? {});
    },
    listUsers: () =>
      json("/api/v1/admin/users", { method: "GET" }, (value): value is AdminUserDto[] => Array.isArray(value) && value.every(guards.isAdminUserDto), "$"),
    createUser: (username, password, displayName, admin) =>
      json(
        "/api/v1/admin/users",
        {
          method: "POST",
          body: JSON.stringify(
            displayName === null
              ? { username, password, admin }
              : { username, password, display_name: displayName, admin },
          ),
        },
        guards.isAdminUserDto,
        "$",
      ),
    setUserDisabled: (username, disabled) =>
      json(
        `/api/v1/admin/users/${encodeURIComponent(username)}`,
        { method: "PATCH", body: JSON.stringify({ disabled }) },
        guards.isAdminUserDto,
        "$",
      ),
    resetUserPassword: async (username, password) => {
      await requestJson(
        hooks,
        `/api/v1/admin/users/${encodeURIComponent(username)}/password`,
        { method: "POST", body: JSON.stringify({ password }) },
        () => true,
        "$",
      );
    },
    listUserSessions: (username) =>
      json(
        `/api/v1/admin/users/${encodeURIComponent(username)}/sessions`,
        { method: "GET" },
        (value): value is AdminSessionDto[] => Array.isArray(value) && value.every(isAdminSessionDto),
        "$",
      ),
    revokeUserSession: async (username, prefix) => {
      await requestJson(
        hooks,
        `/api/v1/admin/users/${encodeURIComponent(username)}/sessions/${encodeURIComponent(prefix)}`,
        { method: "DELETE" },
        () => true,
        "$",
      );
    },
    listJobs: () =>
      json("/api/v1/admin/jobs", { method: "GET" }, (value): value is JobDto[] => Array.isArray(value) && value.every(guards.isJobDto), "$"),
    getJob: (id) =>
      json(`/api/v1/admin/jobs/${encodeURIComponent(String(id))}`, { method: "GET" }, guards.isJobDto, "$"),
    cancelJob: (id) =>
      json(`/api/v1/admin/jobs/${encodeURIComponent(String(id))}/cancel`, { method: "POST" }, guards.isJobDto, "$"),
    listScanLocks: () =>
      json("/api/v1/admin/scans", { method: "GET" }, (value): value is ScanLockDto[] => Array.isArray(value) && value.every(guards.isScanLockDto), "$"),
    releaseScanLock: (name) =>
      json(`/api/v1/admin/collections/${encodeURIComponent(name)}/scan-lock/release`, { method: "POST" }, guards.isScanLockReleaseResponse, "$"),
    getReaderConfig: () =>
      json("/api/v1/reader-config", { method: "GET" }, guards.isReaderConfigDto, "$"),
    getProgress: (uuid) =>
      json(
        `/api/v1/books/${encodeURIComponent(uuid)}/progress`,
        { method: "GET" },
        guards.isProgressDto,
        "$",
      ),
    putProgress: (uuid, patch) =>
      json(
        `/api/v1/books/${encodeURIComponent(uuid)}/progress`,
        { method: "PUT", body: JSON.stringify(patch) },
        guards.isProgressDto,
        "$",
      ),
  };
}

/** Human-readable text for any client error (problem detail verbatim). */
export function describeError(error: unknown): string {
  if (error instanceof UnauthorizedError) return "Your session has expired. Please log in again.";
  if (error instanceof UploadCancelledError) return "Upload cancelled.";
  if (error instanceof ApiProblemError) return error.detail || error.title;
  if (error instanceof ApiShapeError) return "The server returned an unexpected response.";
  if (error instanceof Error) return error.message;
  return "Something went wrong.";
}
