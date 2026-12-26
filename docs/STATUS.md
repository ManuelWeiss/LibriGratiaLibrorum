# Implementation status

## Current status (main @ 92448b8, 2026-12-20)

- **What main contains today:** Phases 0–2 complete, Phase 3 substantially
  complete + Phase 4 features; UI Phases 0–6; topbar nav dropdowns (Browse/Organize/Admin);
  upload UI (Library dialog, sequential multipart) + byte-level upload
  progress with cancel; shared `wireMenu` keyboard model for nav/user/
  Actions menus; full-text search Phase A (FTS5 chunk index +
  `GET /api/v1/search/text`) and Phase B (semantic vectors + hybrid
  RRF, local embeddings, off by default); CI audit fix (fxhash ignore,
  `.cargo/audit.toml`).
- **Test counts:** 472 workspace tests passing (source: the Phase B
  slice entry below — api 2, auth 7, calibre 10, cli 10, collfs 15,
  core 2, embed 8, formats 47, jobs 4, scanner 40, server 288,
  storage 39; the only slice since, audit-fxhash, touched no Rust).
  Latest CI on main is green (source: `gh run list --branch main` —
  run 50584068234 on `92448b8`, success, 2026-12-20; details below).
  Playwright e2e suite lives in `frontend/e2e` (no exact count stated:
  slice entries report 75/76 with one pre-existing flake).
- **How to run:** see the Quick start in [`README.md`](../README.md)
  (frontend build → `cargo build --release` → config → first admin →
  `lgl-server`).
- **Standing queue (NOT on main — do not claim):** frontend search page
  for `/api/v1/search/text` (reviewed-pending branch `opencode/search-ui`,
  not merged); int8 vector quantization (Phase B measured the brute-force
  BLOB scan fetch-bound at ~0.35 GB/s, int8 would cut it ~4×); type-ahead
  for the disclosure menus (deferred in menu-keyboard: 1–4 items per menu).

---

Phases 0–2 are complete; the Phase 3 backend + UI are substantially complete
(edit UI single + bulk, move/copy transfer + physical + copy with UI, outbox
retention, SSE caps + visibility + live views, Playwright e2e suite, plus the
first Phase 4 feature: EgressGuard + Open Library metadata provider with
match-and-merge UI).
All code is clippy-clean under `-D warnings` (zero warnings),
fmt-clean, with 425 workspace tests passing plus 33 Playwright e2e specs
(verified 2026-12-16: `cargo test --workspace`, `cargo clippy --workspace
--all-targets -- -D warnings`, `cargo fmt --check`, `npx playwright test`,
`jscpd`, and a Schemathesis API-fuzz run of ~6.5k cases against the live
server — details below).

## Phase 0 — Foundations (done)

- 11-crate workspace (`core`, `collfs`, `formats`, `storage`, `scanner`,
  `jobs`, `auth`, `api`, `server`, `cli`, `calibre`) with core-first
  dependency direction.
- `AppConfig`: loopback bind default, no trusted proxies by default,
  Basic-over-HTTP refused; validated by `libris-server --check-config`.
- Gate docs: `docs/security-model.md`, `docs/consistency-model.md`,
  `docs/configuration.md`.
- ADRs: file-level authorization, transactional outbox, `SecureCollectionFs`.
- CI: fmt, clippy, build+test, audit, deny.

## Phase 1 — Secure foundation (done)

| Crate | What it does |
|---|---|
| `core` | Domain types (`Collection`, `Book`, `BookFile`, `User`), `Actor`/`ExecutionContext`, versioned JSON envelope |
| `collfs` | `SecureCollectionFs`: single-syscall `openat2(RESOLVE_BENEATH)` opens on Linux, locked best-effort fallback elsewhere. Regular files only, symlinks confined to the root, `O_NONBLOCK` so FIFOs fail fast instead of hanging |
| `formats` | Own EPUB parser (`zip` + `quick-xml`, streaming caps, DTD/entity rejection, bounded cover decode/re-encode, nav/NCX TOC) and MOBI parser (bounded PDB/MOBI/EXTH, DRM flagged, covers deferred). Shared `ParseLimits`, `sort_key`, `ammonia` description sanitizer |
| `storage` | SQLite schema (full FKs, norm-collision uniques, scan lock, jobs, sharing tables; `STRICT` tables), `Db::open` verifies FK enforcement, repositories, `checkpoint()` for backups |
| `scanner` | Walk/diff/classify, fingerprint + full-hash identity, hash-confirmed move detection, sibling grouping, exact-duplicate joining (incl. same-scan races), content-probing format detection (magic wins over extension), covers cached content-addressed, missing marked only on fully clean scans |
| `server` | Config check only (HTTP binds in Phase 3) |
| `cli` | `collection-add/list`, `scan`, `inspect` (metadata JSON), `reindex` (integrity check), `backup` (checkpoint + file copy) |

### Verification

- Phase 1 baseline was 35 tests: filesystem security (traversal, symlinks in/out, FIFO, limits),
  hostile EPUB/MOBI fixtures (zip bomb, XXE, absolute entries, entry caps,
  DRM), scanner convergence, rename identity, duplicates, missing gating,
  restore, 48-case property test over random add/delete/rename sequences.
- End-to-end smoke test on throwaway books: scan → rescan converges to
  zero, rename detected as move, delete marked missing, backup + integrity
  check pass. One real bug found this way and fixed (moved file wrongly
  marked missing in the same scan; regression test added).

### Test corpus

Unit tests build all fixtures in memory, so CI needs no files. Real-world
EPUBs can be dropped into `~/ebook-samples/` (git-ignored, never committed)
for manual validation scans.

## Phase 2 — Consistent backend (done)

Delivered on `main` via `opencode/*` branches (reviewed and merged:
`opencode/cli-admin`, `opencode/calibre-import`).

| Area | What landed |
|---|---|
| `storage` | Users/sessions/tokens/sharing/outbox/jobs tables, FTS index, `Tx` transaction wrapper with `outbox_emit` |
| `collfs` | `SecureCollectionFs` write operations |
| `auth` | argon2id password hashing, sessions (only SHA-256 + prefix stored), tokens, `DbAuthz` |
| `scanner` | Commits via `Tx`, outbox events emitted on commit |
| `jobs` | Lease-based job worker with heartbeats |
| `cli` | Admin commands: `user`, `token`, `share`, `scan`, `worker`, `search` |
| `calibre` | New `libris-calibre` crate: reads an existing Calibre library's `metadata.db` strictly read-only, fills empty fields of already-scanned books, locked-field semantics. Never writes into the Calibre library |
| `watch` (`scanner`) | `watch.rs`: debounced `notify` watcher + optional scheduled rescan (`libris watch COLLECTION [--settle-secs 1..300] [--rescan-every-hours 1..168]`), root-relative path filtering (cache/hidden/temp ignored), Ctrl-C + SIGTERM shutdown; 11 new tests incl. live notify round-trip |
| CI | `cargo-deny` fixed: MIT/Apache-2.0 license texts, versioned path deps, license allow list |

### Verification

- 79 tests passing across the workspace: auth 5, calibre 6, cli 8,
  collfs 11, core 2, formats 13, jobs 4, scanner 19, server 1, storage 10
  (counts taken from the suite's own result lines, 2026-12-10).
- `cargo clippy --workspace --all-targets -- -D warnings`: clean, zero warnings.
- `cargo fmt --check`: clean.
- Review gate on the watcher branch before merge: full `watch.rs` read,
  gates re-run locally, plus a real end-to-end run of `libris watch`
  (new EPUB picked up live, scan converged to zero, SIGTERM → `watch
  stopped`, exit 0).

### Phase 2 remaining (checked against `docs/implementation-plan.md` §6; updated 2026-12-12)

- Move/copy service + `move_files` job (§2.2, plan item 11) — not started.
- Sharing over HTTP (§2.1, plan item 10): service logic exists
  behind the CLI (`lgl share`); the members API
  (`GET/POST /collections/{id}/members`,
  `PATCH/DELETE /collections/{id}/members/{user_id}`) and Share
  dialog are not built.
- Exit gate (authz-matrix integration tests per endpoint, kill-9
  fault-injection) — the HTTP-layer matrix landed with the contract
  suite; kill-9 fault-injection still open.
- Done since (was listed here before): lifecycle merge/split (§11,
  `POST /books/merge` + `POST /books/{uuid}/split`), login
  hardening (per-IP + per-account rate limiting, dummy-hash
  enumeration guard).

## Phase 3 — HTTP skeleton (landed, `opencode/http-skeleton` reviewed + merged)

Axum server binds per validated `AppConfig` (loopback default, `--check-config`
preserved). `crates/server/src/app.rs`:

| Surface | Behaviour |
|---|---|
| `GET /healthz` | Liveness, no DB touch, `{"status":"ok","version"}` |
| `GET /readyz` | Read-only `Db::open_read_only` + `integrity_check`; 200, else 503 `application/problem+json` with generic detail (real error in `tracing::warn!` only) |
| `GET /openapi.json` | utoipa scaffold, `/healthz` + `/readyz` paths, `Health`/`ProblemDetails` schemas |
| Unknown route / wrong method | 404 / 405 `problem+json` |
| Every response | `nosniff`, `no-referrer`, `CSP default-src 'self'; frame-ancestors 'none'`, `X-Frame-Options: DENY`; no `CorsLayer` (deny-by-default, verified by test) |

Supporting changes: `api` gained RFC 9457 `ProblemDetails` (`ApiError` shapes
unchanged); `storage` gained fail-closed `Db::open_read_only` (no file creation,
no migrations); new deps via workspace (`axum`, `tower-http`, `utoipa`, `tower`).

### Verification

- 89 tests passing (suite's own lines, 2026-12-10): auth 5, calibre 6, cli 8,
  collfs 11, core 2, formats 13, jobs 4, scanner 19, server 9 (1 existing + 8
  new), storage 10. Zero clippy warnings, fmt clean.
- Review gate before merge: full `app.rs` read, gates re-run locally, plus a
  live server run — `/healthz` 200, `/readyz` 503 without DB then 200 after
  `libris user list` initialised it, `/openapi.json` valid with both paths,
  404 is `problem+json`, no `access-control-allow-origin` on cross-origin
  request. Security invariants hold: loopback bind, headers on all surfaces
  incl. errors, generic 503 detail, read-only probe (per-request pool open is
  a known inefficiency, fine for the skeleton).

## Phase 3 — Auth endpoints + first authorized reads (merged, reviewed)

`crates/server/src/app.rs` extended (skeleton kept: `ApiDoc`,
`problem+json`, header layers):

| Surface | Behaviour |
|---|---|
| `POST /api/v1/auth/login` | argon2 via `libris-auth` Basic path (dummy verify for unknown users); opaque 256-bit session, hash-only at rest, `HttpOnly; SameSite=Lax; Path=/; Secure` when `https_enforced`, rotated on login; 401 `invalid_credentials` identical for unknown user vs wrong password vs disabled; 429 `rate_limited` after 5 failures/60s per-IP + per-account (bounded map, `Retry-After`) |
| `POST /api/v1/auth/logout` | Valid session required (401 else); server session destroyed, cookie cleared (`Max-Age=0`) |
| `GET /api/v1/auth/me` | Current user or 401 `unauthenticated` `problem+json` (never redirect) |
| `GET /api/v1/collections` | Visible collections only (SQL `JOIN collection_access`; admin sees all as `write`); no `root_path` exposed; `book_count` post-filter |
| `GET /api/v1/books` | `EXISTS` over present files + `collection_access` in SQL; `limit`/`offset` pagination (default 50, max 200, clamped; `total` counts after filtering); hidden books excluded |

Supporting changes: `auth` session helpers (`hash_session_secret`,
`session_prefix`, `session_expiries` 30d idle / 90d absolute,
`create/delete_session_by_secret`, idle renewal capped at absolute);
`storage` migration `0003_session_absolute` + `visible_collections` /
`list_visible_books`. Headers: + `Cache-Control: private, no-store`
(every response) + HSTS when `https_enforced`. No new external deps.

### Verification

- 103 tests passing (2026-12-10): auth 7, calibre 6, cli 8, collfs 11,
  core 2, formats 13, jobs 4, scanner 19, server 21, storage 10; zero
  clippy warnings, fmt clean. New tests cover cookie flags, identical
  login failures, 429, logout kill, `/me` 401, two-user filtering with
  post-filter totals, pagination, rotation, expired sessions, OpenAPI.
- Live server run: healthz/readyz 200; `/me` 401 without cookie; login
  401 identical for wrong vs unknown; bob login `Secure; HttpOnly;
  SameSite=Lax` cookie; `/me`, `/collections` (only bob-priv),
  `/books` (`total: 1`) 200; logout 204 clears cookie; `/me` 401 after;
  6 rapid failures trip 429 `rate_limited` + `Retry-After`.
- Review gate before merge: full `app.rs` + `auth`/`storage` diffs read
  (rate limiter bounded, SQL static + parameterized, sessions fail closed
  on NULL absolute, no secret logging); gates re-run locally (103/0);
  live two-user run — bob sees only `bob-priv`/`Bob Only` (no `root_path`
  leaked), wrong/unknown/disabled share one 401, logout 204 then 401,
  fixed-window limiter trips to 429 as configured.

## Phase 3 — Book detail + downloads/covers + token auth (merged, reviewed)

`crates/server/src/app.rs` extended again (same skeleton: `ApiDoc`,
`problem+json`, header layers, `authenticated_user`):

| Surface | Behaviour |
|---|---|
| `GET /api/v1/books/{uuid}` | Same visibility rule as the list in SQL (≥1 present file in a readable collection; hidden excluded). Adds `files`: only files the caller may read (basename only, never a path). Invisible and nonexistent uuids are a byte-identical 404 `not_found` (never 403) |
| `GET /api/v1/books/{uuid}/files/{file_id}/download` | Per-file check on the exact `book_files` row in SQL: the file must belong to the book AND sit in a readable collection, else the identical 404 (cross-book `file_id` swaps and non-numeric ids included — IDOR-safe). MIME sniffed from content via `libris-formats` probes (never the extension; unknown → `application/octet-stream`), server-derived ASCII-sanitized `Content-Disposition` filename, `nosniff`, bytes streamed from the single fd opened descriptor-relative via `SecureCollectionFs` (never re-resolved by path; reading stops at the open-time length, plan §11). Authorized-but-missing-on-disk is 503 `file_unavailable` `problem+json` (documented choice: the DB says present, so absence is a server inconsistency, not a caller 404) |
| `GET /api/v1/books/{uuid}/cover` | Matrix cover rule in SQL: served only when the `cover`/`orig` asset's `source_file_id` is a present file of this book in a collection the caller can read (NULL provenance ⇒ deny, strictly). Otherwise the identical 404. Bytes read from the content-addressed cache (`<data_dir>/cache/{64hex}.png`, name-shape validated before any path is built; read-only, never writes outside it) and verified as PNG before serving as `image/png`; missing/tampered cache file is 503 `file_unavailable` |
| Bearer token auth (all protected routes) | `Authorization: Bearer libris_...` accepted alongside the session cookie via `libris-auth` (prefix+hash at rest, expiry, immediate revoke, disabled-owner check, throttled `last_used_at`; collection rights re-checked in SQL per request). A token without the `read` scope is out of scope ⇒ the identical 401 as every other token failure (invalid/expired/revoked), indistinguishable from the cookie failure. Stricter choice, documented in code: any presented `Authorization` header takes precedence over the cookie and a malformed/non-Bearer value fails closed as 401 (no silent cookie fallback); bearer `POST /auth/logout` is a 204 no-op (a token has no session to destroy; revocation stays with `libris token`) |

Supporting changes: `storage` gained `visible_book_detail` /
`visible_book_files` / `visible_book_file` / `visible_book_cover`
(all filtering in SQL, same `EXISTS` policy as the list),
`get_book_by_uuid`, `set_book_hidden`, and a `create_token` read-back
that no longer hides already-expired rows; `server` gained
`libris-formats` + `libris-collfs` deps (sniffing + fd streaming) and
`futures-core` (chunk stream). No token issuance endpoint (CLI
`libris token` owns that, unchanged).

### Verification

- 113 tests passing (2026-12-10): auth 7, calibre 6, cli 8, collfs 11,
  core 2, formats 13, jobs 4, scanner 19, server 31, storage 10; zero
  clippy warnings, fmt clean. New tests (server, two-user fixture
  with real on-disk files): detail 404 byte-identical for
  invisible/nonexistent/hidden; cross-book `file_id` swap,
  wrong-collection file, nonexistent and non-numeric `file_id` all
  byte-identical to the detail 404; download MIME sniffed with the
  extension lying in both directions (`.epub` name with MOBI bytes,
  `.mobi` name with EPUB bytes); missing-on-disk download 503;
  cover denied when its only source is inaccessible (allowed for the
  source owner and for admin), missing cache file 503; bearer happy
  path on `/me`, list, detail, download, cover (bytes identical to
  cookie) + bearer logout no-op keeps the token valid; garbage,
  expired, revoked, write-only-scope, and empty bearer values all
  byte-identical 401 on every protected route (incl. bad-bearer +
  good-cookie precedence and disabled-owner tokens); OpenAPI now
  contains the three new paths.
- Live server run: scan-generated library (real EPUBs with covers),
  bob cookie — detail 200 with only his file, alice book / nonexistent
  detail both 404 identical, alice-file download and cross-book swap
  both 404, own download 200 `application/epub+zip` +
  `attachment; filename="bob.epub"` (bytes = the scanned EPUB, valid
  zip), own cover 200 `image/png` (82-byte PNG), alice cover as bob
  404; `Authorization: Bearer` read token — `/me`, detail, download
  and cover 200 with bytes identical to the cookie flow,
  write-only-scope and `--expires-days 0` tokens 401, garbage 401,
  revoked token (`libris token revoke 1`) 401 on the very next
  request, unauthenticated detail/cover/download 401, `/openapi.json`
  lists all three new paths.
- Review gate before merge: full `app.rs` + `storage`/`auth` diffs read
  (path params never reach the filesystem except through
  `SecureCollectionFs` with DB-stored raw/norm pairs; cover cache name
  shape-checked before joining; no secret/cookie/token logging; SQL
  static + parameterized); gates re-run locally (113/0); live
  two-user run as above except cover-allowed (synthetic EPUBs carry no
  cover — allowed-path covered by the green unit tests, denied-path
  404 verified live).

## Phase 3 — Rest of the §7 matrix over HTTP (merged, reviewed)

`crates/server/src/app.rs` extended again (same skeleton: `ApiDoc`,
`problem+json`, header layers, `authenticated_user`), with the filtering
in `storage`:

| Surface | Behaviour |
|---|---|
| `GET /api/v1/search` | FTS5 search (storage `books_fts`) over books with ≥1 accessible `present` file (hidden excluded). `q` required, non-empty after trimming, ≤500 chars (else 400 `invalid_input`); limit/offset pagination like `/books`. `total` and `facets` (authors, series, languages, formats; ≤100 values each) are computed over the whole post-filter match set before pagination, so inaccessible books leak through neither counts nor facet values |
| `GET/POST /api/v1/shelves`, `GET/DELETE /api/v1/shelves/{uuid}`, `POST/DELETE /api/v1/shelves/{uuid}/books[/{book_uuid}]` | Per-user shelves, own rows only (admins included — ownership is never widened; shelf uuids added by migration `0004_shelf_uuid`, backfilled in `Db::open`). Another user's shelf uuid is an identical 404 to nonexistent (never 403). Shelf reads re-check book visibility every time, so `book_count` and the book list are post-filter. Add is idempotent; remove is idempotent and oracle-free (removing a non-member/nonexistent book from an owned shelf is still 204). Shelf sharing gap (stricter option, documented in storage): the `shared` flag is stored but grants nothing — there is no shelf-shares table, so access is own-only |
| `GET /api/v1/books/missing` | `missing` files in readable collections (hidden books excluded), filtered by collection access in SQL like search. The present-file test is deliberately not applied: a book whose only file is missing has no present file, and this listing is where it must be found |
| `GET /api/v1/duplicates` | Exact-duplicate groups (same full content hash on ≥2 `present` files of non-hidden books), strictly filtered: a group is listed only when *every* file carrying its hash is in a readable collection, so a cross-collection copy hides the whole group from both sides instead of leaking through a partial group (admin sees all) |
| `PATCH /api/v1/books/{uuid}` | Scalar edits (title, series, series_index, publisher, pubdate, language, description, source_rating; absent = unchanged, explicit null clears, unknown fields 400, `title_sort` recomputed from a new title). Requires write on ≥1 collection of the book; invisible/nonexistent/hidden is the identical 404 as detail, visible-but-read-only is 403 (existence is already authorized to be revealed by the detail read). Calibre-locked fields — the importer's exact aliases, including `title_sort` when the title changes and `series` locking `series_index`, plus corrupt lock shapes failing closed — reject 422 `locked_field`. Edit + outbox audit event commit atomically |
| `POST /api/v1/books/bulk-edit` | One patch over ≤100 uuids (else 400; de-duplicated). Every book is checked (visible + writable first, locked second, so locked status of invisible books never leaks) before any write: any non-editable book rejects the whole batch 422 `not_editable` (generic detail, never names the failing uuid — no existence oracle), any locked field rejects 422 `locked_field`; zero partial writes, all edits + one outbox audit event in a single transaction |
| Bearer tokens on state-changing routes | Effective requirement is `read` (existing `authenticated_user` gate) plus `write`: a bearer token without the `write` scope fails the identical 401 as every other token failure; sessions carry full rights |

Supporting changes: `storage` gained `search_visible_books` (+ facets),
`list_visible_missing`, `list_visible_duplicate_groups`, `book_is_writable`,
`patch_book_metadata` (`Db` + `Tx`), the shelf methods above, and shelf
`uuid` migration `0004_shelf_uuid`; `calibre` exposed its locked-field
parser (`locked_field_names` / `is_locked_field`) so HTTP edits cannot
widen what the importer treats as locked; `server` gained the
`libris-calibre` dep (plus `sqlx` as a dev-dep for fixture locking in
tests). Relation edits (authors/tags/identifiers) are deliberately out
of scope for the patch DTO and are rejected 400 as unknown fields.
Audit uses the existing transactional outbox (`book.metadata_edited` /
`books.bulk_edited`), so no warn-log fallback was needed.

### Verification

- 118 tests passing (2026-12-10): auth 7, calibre 6, cli 8, collfs 11,
  core 2, formats 13, jobs 4, scanner 19, server 36 (31 existing + 5
  new), storage 10; zero clippy warnings, fmt clean. New tests (server,
  two-user fixture): search totals + author/format facets hide
  inaccessible books and shift only for the authorized user when a book
  is added (hidden books drop out; missing/empty `q` is 400);
  shelf isolation (bob's list is empty, bob's read/add/remove/delete of
  alice's shelf and add of alice's book are the plain 404, add/remove
  idempotent); missing (own file only) and duplicates (own group only,
  cross-collection group hidden from both, admin sees all 3);
  single edit (title_sort recomputed, outbox event landed, locked
  title 422 `locked_field` with value unchanged while an unlocked
  field still edits, invisible PATCH byte-identical to nonexistent,
  read-only 403, read-scoped token 401 / read+write token 200);
  bulk all-or-nothing (one bad uuid ⇒ 422 and zero changes via
  re-read, nonexistent uuid same generic 422, locked batch 422 with
  zero writes, empty/101-uuid batches 400); OpenAPI now lists all new
  paths.
- Live server run (CLI-seeded users/collections/shares, SQL-seeded
  books): alice `q=Zebra` total 1 `Alice Zebra`, bob total 1
  `Bob Zebra` (facet `epub: 1` each, no leak); missing `q` 400;
  bob missing 1 (`Bob Missing`), alice duplicates 1
  (`hash-alice-dup`), bob duplicates 1 (`hash-bob-dup`); alice shelf
  create 201, bob list `[]`, bob read/add on alice's shelf both 404,
  alice add 204 + detail `book_count: 1`; PATCH alice title 200
  (`alice zebra revised`), bob read-only PATCH 403, bob PATCH of
  alice's book 404, bulk `[alice, bob]` 422 `not_editable` with
  re-read still `language: de` (not `fr`), bulk `[alice]` 200
  `updated: 1`; `/openapi.json` lists all new paths.
- Review gate before merge: full `app.rs` + `storage`/`calibre` diffs
  read (SQL static + parameterized, FTS query escaped by the existing
  `fts_escape`, shelf ownership in every query, locked check after
  authz in bulk, no secret/uuid-oracle logging); gates re-run locally
  (118/0); live two-user run — search totals differ per user
  (admin 3 / bob 1), strict duplicate rule holds live (bob sees 0
  groups, admin sees the pair), shelf isolation + bulk 422 with zero
  writes verified.

## Phase 3 — OPDS 1.2 + SSE realtime (merged, reviewed)

New modules `crates/server/src/opds.rs` + `crates/server/src/events.rs`
(touching `build_router` only to mount routes; `ApiDoc` gains the three
paths with `String` bodies — feeds and the stream are non-JSON and carry
no JSON schemas). Same skeleton throughout: `problem+json` errors,
header layers, `authenticated_user` reused for SSE and for non-Basic
OPDS requests:

| Surface | Behaviour |
|---|---|
| `GET /opds` | OPDS 1.2 navigation feed (`application/atom+xml; charset=utf-8`): the caller's visible collections via the same `visible_collections` query as `GET /api/v1/collections` (basename-safe, XML-escaped; no `root_path`). Each entry links `rel="subsection"` to the acquisition feed for that collection |
| `GET /opds/collections/{uuid}` | Acquisition feed: books with ≥1 `present` file *in that collection* (storage `list_visible_books_in_collection`, same hidden-excluded + readable-collection rule as the book list; capped at 1000 entries, no OPDS pagination yet). Invisible and nonexistent collection uuids are the identical 404 `problem+json` as book detail. Entry `<link>`s point at the existing handlers — `.../files/{file_id}/download` (only files in this collection the caller may read, via `visible_book_files_in_collection`) and `.../cover` (only when `visible_book_cover` returns a row, i.e. the cover's source file is readable) — so per-file and provenance enforcement stays in exactly one place |
| OPDS auth | Session cookie, Bearer (`libris_...`, read scope, same as REST), or HTTP Basic (same `DbAuthz::Basic` verification path as login, sharing the login rate limiter per-IP + per-account). Any presented `Authorization` wins over the cookie and fails closed; all OPDS 401s are `problem+json` + `WWW-Authenticate: Basic realm="libris", Bearer`. Basic transport policy (same as login/config): allowed when `https_enforced` (TLS terminated externally) or when `allow_basic_over_http_lan` is set (which itself requires `https_enforced=false`) — plain-HTTP (`https_enforced=false`, `allow_basic_over_http_lan=false`) is refused with 401 before any password work. REST keeps its contract: Basic on e.g. `/me` is still a hard 401 |
| `GET /api/v1/events` | SSE `text/event-stream` (cookie/Bearer via `authenticated_user`; Basic is OPDS-only) fed by polling the transactional outbox (read-only `outbox_since` — never claim/ack, so the stream stays replayable; the future dispatcher/webhooks slice owns delivery). `id:` is the outbox id, `event:` the topic, `data:` single-line JSON, `: heartbeat` comments every 15 s, 30-minute bounded lifetime, `Cache-Control: private, no-store`, `Connection: keep-alive` |

Supporting changes: `storage` gained `list_visible_books_in_collection`,
`visible_book_files_in_collection` (per-collection narrowings of the
visible-book rules — same `EXISTS` policy, no fork), `outbox_since` /
`outbox_max_id` (read-only poll), and the SSE predicates
`is_collection_readable` / `is_book_visible_by_id` /
`file_subject_visible` (status-agnostic per-file check so
`file.missing` still reaches readers of that collection; hidden always
suppresses). `server` gained `base64` (Basic decode) + `time` (RFC3339
feed timestamps) deps and `http-body-util` (dev, SSE test framing);
`AppState` now carries `allow_basic_over_http_lan` (wired from
`AppConfig` in `main.rs`).

SSE filtering (fail closed, plan §7): `book.metadata_edited` checks
`visible_book_detail` for its uuid; `books.bulk_edited` narrows
`book_uuids` to the uuids this subscriber may read (suppressed when none
remain); `file.*` checks `file_subject_visible` and forwards ids only
(`file.moved` `from`/`to` paths stripped); `book.created` checks
`is_book_visible_by_id`; `scan.*`/`calibre.imported` checks
`is_collection_readable`; unknown topics and unparsable payloads are
suppressed for everyone. Payloads carry ids/uuids/counts only — never
secret hashes, tokens, or paths. `Last-Event-ID` (resync): a parsable id
with ≤1000 rows of backlog replays filtered events with `id > that`
before going live; absent/unparsable/stale ids start from the head (no
history), so SSE is a best-effort notification, not a reliable log —
clients MUST resync via the REST list/detail reads on first connect and
after any gap, and reconnect with the last seen id. Account disable
closes live streams on the next poll; revocation is re-checked per
event, so the next event after a revoke is already filtered. Webhooks
are explicitly a later slice (HMAC, EgressGuard, retries) — not built
here.

### Verification

- 127 tests passing (2026-12-10): auth 7, calibre 6, cli 8, collfs 11,
  core 2, formats 13, jobs 4, scanner 19, server 45 (36 existing + 9
  new: 5 in `app.rs` + 3 in `opds.rs` + 1 in `events.rs`), storage 10;
  zero clippy warnings, fmt clean. New tests (server, two-user
  fixtures): navigation filtered per user (bob's feed has only
  `bob-priv`, 401 `problem+json` + `WWW-Authenticate`); acquisition
  filtered per user with download/cover links only for readable files
  in that collection (alice-sourced cover linked for alice, hidden from
  bob; bob's shared-book entry links only his file), invisible
  collection byte-identical to nonexistent, cross-user download via
  the OPDS link target byte-identical to the detail 404, hidden books
  drop out; Bearer happy path on both feeds, write-only token identical
  401; Basic happy path, wrong-vs-malformed Basic identical 401, Basic
  over plain HTTP refused by default (`https_enforced=false`,
  `allow_basic_over_http_lan=false`) yet allowed with the LAN opt-in,
  REST `/me` Basic stays a hard 401; SSE delivers a real PATCH edit to
  its owner (`book.metadata_edited` + own uuid) and suppresses the same
  event for the other user (no uuid, no topic), resync (no
  `Last-Event-ID` replays nothing), SSE 401 unauthenticated; OpenAPI
  lists `/opds`, `/opds/collections/{uuid}`, `/api/v1/events`; unit
  tests for feed XML escaping/MIME hints/Basic parsing and
  `Last-Event-ID` parsing.
- Live server run (CLI users/collections/shares + scanned EPUBs, LAN
  config `https_enforced=false`, `allow_basic_over_http_lan=true`):
  bob `GET /opds` lists only `bob-priv`, alice only `alice-priv`;
  acquisition shows `Bob Zebra`/`Alice Zebra` only to the owner with
  `.../files/{id}/download` links; bob on alice's collection 404
  identical `problem+json`; unauthenticated `/opds` 401 +
  `WWW-Authenticate: Basic realm="libris", Bearer`; own download 200
  `application/epub+zip` (valid zip bytes), cross-user download 404
  `not_found`; Bearer `/opds` + download 200; SSE as alice with
  `Last-Event-ID: 8` receives the triggered
  `book.metadata_edited` (`id: 9`, own uuid) while bob with the same
  cursor receives nothing; SSE without `Last-Event-ID` receives no
  history; second instance with `allow_basic_over_http_lan=false`
  refuses Basic 401 while Bearer still works; `/openapi.json` lists
  all three paths. Cover link verified live after seeding a provenance
  asset (feed shows `image`/`thumbnail` `.../cover`, cover 200
  `image/png`).
- Review gate before merge: full `opds.rs`/`events.rs`/`storage` diffs
  read (SQL static + parameterized, no new authz path — links resolve
  through the existing handlers, XML escaped, Basic never logged,
  payloads ids-only with `from`/`to` stripped, SSE never claims/acks
  the outbox); gates re-run locally (127/0); live two-user run —
  bob's feed shows only `bob-priv`, cross-user acquisition 404,
  Basic works with TLS-terminated config and 401s without it while
  Bearer still passes, bob's 25 s stream carries only a heartbeat
  while alice's edit lands (suppression verified live).

## Phase 3 — Read-only embedded SPA (merged, reviewed)

Vanilla TypeScript + Vite (zero runtime deps, History-API router):
login (session cookie, 401 → re-login), library grid/list with
search + facets + pagination, book detail (metadata, file downloads,
cover, add-to-shelf), collections, shelves (list/create/detail/
add/remove/delete), missing + duplicates views. All rendering via
`textContent`, API responses validated by type guards at the boundary,
no localStorage tokens, external assets only (CSP-compatible).

Serving (`crates/server/src/frontend.rs`, new): `rust-embed` over
`frontend/dist`, exact-match lookup (no path traversal possible),
correct MIME + `nosniff`, SPA fallback to `index.html` for non-`/api`
`GET`/`HEAD` (deep links survive refresh), `/api/*` keeps the
identical `problem+json` 404. `build.rs` copies a committed
placeholder page when `dist/` is absent so clean-checkout `cargo
build` stays green without Node (with a warning + documented
two-step); `frontend/dist/` is git-ignored.

### Verification

- 135 tests passing (2026-12-11): previous 127 + 8 new `frontend::tests`
  (mime map, `/` serves app, SPA fallback byte-identical to index,
  static asset MIME, HEAD empty-body, `/api/*` stays `problem+json`,
  non-GET not-index, login round-trip). Zero clippy warnings, fmt clean.
- Review gate before merge: full `frontend.rs` + `build.rs` read (embed
  lookup exact-match only, API paths never HTML, placeholder fallback
  honest); conflict resolution with the OPDS slice (`main.rs` modules,
  router mounts, workspace deps — additive, no behavior change);
  gates re-run locally on the merged tree (135/0); live run against a
  real `npm run build` bundle — `/` 200 `text/html` with module
  script, hashed asset `text/javascript`, deep link serves index,
  `/api/nope` stays JSON 404, login → `/me` round-trip 200.

## Phase 3 — Formats/calibre/scanner/cli splits (pure refactor, `opencode/split-rest`)

Salvaged the superseded storage-split worktree's WIP onto the
consolidated `main` (rebased `eb2c6d7`, stash-applied; one conflict in
`crates/auth/src/lib.rs` — kept the WIP module split and re-applied the
`access_allows` dedup from `opencode/dedup` (`b151f40`) on top, so no
dedup was lost) and finished the remaining crate splits.
`crates/formats/src/lib.rs` (1,793), `crates/calibre/src/lib.rs`
(1,445), `crates/scanner/src/lib.rs` + `watch.rs` (1,399 + 598), and
`crates/cli/src/main.rs` (1,307) are now module trees, every file
≤250 lines (largest: `epub/opf.rs` 251, `cli_tests.rs` 229,
`epub/package.rs` 227). The WIP also carried `api`/`auth`/`collfs`/
`core`/`jobs` splits; each was inspected and kept after verifying it
is a pure area-split (details below) — none was dropped, and nothing
else changed. Public APIs unchanged (thin roots with `pub use`
re-exports; `pub(crate)` widened only where cross-module use
requires it). No behaviour, dependency, or API change; `#[allow]`
count identical to main (re-added main's `too_many_lines` on
`parse_opf` verbatim — it moved with the function).

| Surface | Behaviour |
|---|---|
| `formats` (12 files, 1,836 lines) | `lib.rs` holds the format-neutral types (`Format`, `RawMetadata`, `Cover`, `TocEntry`, `ParseLimits`, `FormatError`, the `FormatHandler` port) + text helpers (`sort_key`, `truncate_field`, `unescape_xml`); `epub.rs` is the `EpubHandler` + `OpfData` plumbing, `epub/opf.rs` OPF metadata, `epub/package.rs` ZIP/package + cover wiring, `epub/toc.rs` cover-decode + nav/NCX TOC; `mobi.rs` is the `MobiHandler` + `mobi/parse.rs` record parsing; `xml.rs` the XML-side helpers (`sanitize_description`, `check_xml_bytes`, `Deadline`). Tests: `epub_tests.rs`, `mobi_tests.rs`, `formats_tests.rs` + `formats_test_support.rs`. |
| `calibre` (10 files, 1,506 lines) | `lib.rs` holds `CalibreImportOptions`/`CalibreReport` + re-exports; `import.rs` the orchestration (`import_collection`), `import_apply.rs` book filling (locked-field aware, fill-empty-only), `load.rs` datatype/language maps + linked-name loading, `load_data.rs` books/identifiers/comments/data loading, `load_custom.rs` custom columns, `locks.rs` `metadata_locked_json` parsing, `norms.rs` row structs + schema/column introspection + path normalizations. Tests: `calibre_tests.rs` (fixtures) + `calibre_import_tests.rs`. |
| `scanner` (14 files, 2,093 lines) | `lib.rs` is the thin root (re-exports `CollectionRow`, `scan_collection`, `ScanError`/`ScanOptions`/`ScanOutcome`/`ScanReport`); `types.rs` the public scan types, `scan.rs` the orchestration loop (`scan_collection`, candidate iteration), `discover.rs` the tree walk, `classify.rs` path/format classification + handler dispatch, `fingerprint.rs` blake3 fingerprint + full hash, `parse.rs` parse-new/refresh-changed, `scan_commit.rs` the commit phase (move detection, grouping, duplicates, missing), `books.rs` book creation + metadata/cover storage, `watch.rs` + `watch_sched.rs` the notify watcher + scheduled rescan. Tests: `scanner_tests.rs` + `scan_state_tests.rs` + `watch_tests.rs` + `watch_run_tests.rs`. |
| `cli` (12 files, 1,423 lines) | `main.rs` holds the Clap definitions for all subcommands (204 lines: `Cli`, `Cmd`, `UserCmd`, `TokenCmd`, `ShareCmd`, `WorkerCmd`, `CalibreCmd` + `main`); `commands.rs` top-level dispatch (collections, scan, watch, inspect, reindex, backup, search, calibre); `commands_admin.rs` admin dispatch (user/token/share/worker); `cmd_helpers.rs` scan/enqueue/worker/search/calibre/stdin implementations; `users.rs`/`tokens.rs`/`shares.rs` the per-domain admin operations (kept separate: each is one domain, matching the server-split handler pattern); `backend.rs` data-dir/runtime/Db-open/jobs-handler wiring; `watch.rs` the watcher command. Tests: `cli_test_support.rs` + `cli_tests.rs` (users/tokens/shares/scan/worker) + `cli_tests2.rs` (search/watch/expiry/calibre). |
| Kept WIP (`api` 2 files, `auth` 7, `collfs` 4, `core` 2+1, `jobs` 2) | `api`: tests extracted to `api_tests.rs` (lib 73, tests 25). `core`: tests extracted to `core_tests.rs` (lib 90, domain 108, tests 20). `jobs`: tests extracted to `jobs_tests.rs` (lib 204, tests 102). `collfs`: `lib.rs` (port types + trait, 190), `fs_linux.rs` (Linux backend, 286 — merged back the WIP's `fs_linux.rs`/`fs_linux_write.rs` pair: one backend, one module; read vs. write was a splinter), `fs_fallback.rs` (fallback, 217), `collfs_tests.rs` (202). `auth`: `lib.rs` (error, constants, `expiry_after_days`, re-exports, 67), `authz.rs` (`DbAuthz` authenticate + `access_allows`/`can_read`/`can_write`, 216), `password.rs` (argon2id, 58), `session.rs` (64-hex cookie secrets, 54), `token.rs` (`lgl_<hex>` bearer secrets, 31), `types.rs` (`Presented`/`Role`/`AuthnContext`, 41), `auth_tests.rs` (235). |

### Verification

- 178 tests passing (suite's own lines) — identical to main, same
  test names: api 2, auth 7, calibre 6, cli 8, collfs 11, core 2,
  formats 13, jobs 4, scanner 20, server 92, storage 13. Pure moves
  (test-name sets diffed against `main` exactly; every assertion
  untouched). Zero clippy warnings
  (`cargo clippy --workspace --all-targets -- -D warnings`;
  the earlier storage-slice clippy blocker in `cli_tests2.rs` no
  longer exists — workspace clippy is clean), `cargo fmt --check`
  clean.
- `jscpd crates frontend/src --min-lines 10 --min-tokens 50
  --threshold 5`: **28 clones / 463 lines (1.48%) → 28 clones /
  462 lines (1.46%)**, exit 0 — the same pre-existing pairs
  (calibre↔scanner test fixtures, `scan_commit` insert-file ×2,
  storage/server/typescript/SQL pairs), only relocated by the moves.

## Next — consolidated (2026-12-12, pre-test-drive)

Landed since the last queue update: merge/split backend + UI,
filename fallback + display leftovers, bulk shelf add, login hero,
correct Latin (`lgl-*` IDs), license allowlist fix, server + storage
splits with area-consolidation, jscpd dedup (workspace 6.14% →
2.47%), `lgl-frontend` skill, Node 26 on the worker box, and two
dogfooding rounds (login width, loading indicator, search links,
author/series links, select-all bulk bar).

Standing conventions now recorded in `AGENTS.md`: file size is a
guideline (~250, split by area not count, justify over ~400);
`lgl-gates` = fmt + clippy + tests + `jscpd crates frontend/src`
(threshold 5%). Deliberately deferred past v1: shelf sharing
(`shelf_shares` table; sharing must never confer access).
Decided: `webapp-testing` skill gets installed (for UI e2e), React
and generic-rust skill collections skipped (vanilla TS; repo gates
already cover style).

Reprioritization (2026-12-13, owner): collection sharing is NOT
important — deferred indefinitely (stays CLI-only). Order going
forward: UI polish, then admin UI (users, jobs/scans,
collections management), then move/copy, outbox + webhooks, UI e2e.

Remaining, in order:
1. Crate splits — LANDED (`908ee80`, 178/178 green).
2. UI polish P1 (this branch): shell/topbar, button/disabled
   system, bulk-bar shelf picker + help blocks, empty states.
3. Admin UI over HTTP (new endpoints + views): users admin
   (list/create/disable, password reset, session revoke); jobs &
   scans (trigger scan, live SSE progress, cancel); collections
   management (create/delete, members read-only — no sharing UI).
4. Move/copy between collections (plan §2.2: physical move,
   reference transfer, copy as a queued audited `move_files` job;
   service first, UI on book detail + bulk selection after).
5. Outbox retention + webhook delivery (HMAC, EgressGuard, retries).
6. UI end-to-end tests (install `webapp-testing` first — needs a
   worker restart, so bundle it with a quiet window).

## Phase 3 — API contract tests over the OpenAPI spec (landed, `opencode/contract-tests`)

New suite `crates/server/src/contract.rs` (28 tests) plus the
`jsonschema` dev-dependency (workspace `Cargo.toml`, `default-features =
false`; validators built `.offline()` from the served components, so
after `cargo fetch` the suite runs under `cargo test --offline`).
Tests only — no handler, DTO, or router behaviour changed. The
contract under test is the *served* `GET /openapi.json` fetched
through the live router at test time, never a hand-copied spec.

| Surface | Behaviour |
|---|---|
| Coverage | `CONTRACT_MAP` (method × spec path → contract test name) checked **both ways** against the parsed served spec: a spec operation without a map entry, or a stale map entry, fails with the offending operation named. The served bytes are also asserted identical to `ApiDoc::openapi()` (locks the `/openapi.json` handler to the derive). |
| Served-route locking | Wrong-method probes for **every** spec path: each must answer `405 problem+json` (a dropped route would fall through to the `404` fallback; the embedded-SPA root and `/openapi.json` itself are the only documented served routes outside the spec). |
| Per-operation schemas | Every JSON 200/201/4xx/5xx body is validated against the schema the served spec declares for that (path, method, status) — including nested `$ref`s, array roots (`/collections`, `/shelves`), and every `ProblemDetails`. The answered status itself must be one the spec declares for the operation. 204s assert empty bodies; binary/XML/SSE 200s assert the promised `Content-Type` and bytes instead (see spec notes). |
| Authz core | All authenticated-route credential failures (no credential, dead/expired session, garbage/expired/revoked/out-of-scope tokens, malformed/`Basic`-on-REST `Authorization`, disabled-owner token, and `Basic`-over-plain-HTTP-without-LAN-opt-in on OPDS) are byte-identical `401 unauthenticated problem+json`; login failures (unknown / wrong / disabled) are byte-identical `401 invalid_credentials`. Invisible vs nonexistent is byte-identical `404 not_found` on **every** per-object route (detail, download, cover, OPDS acquisition, shelf get/delete, shelf add-book, PATCH) and `422 not_editable` on bulk-edit; counts/facets/shelf-counts re-verified post-filter. |
| Negative shapes | Wrong types, missing required fields, unknown fields, oversized field (>64 KB) and oversized body (>2 MB) all → `400 problem+json` (never `500`, never HTML); unknown `/api/*` routes → `404` with the exact `application/problem+json` content type. |

Spec-vs-server findings (reported, not "fixed" — tests-only slice;
the server is right in each case, the spec labels are coarse
utoipa defaults): `ProblemDetails` is declared `application/json`
but correctly served as `application/problem+json`; OPDS 200s are
declared `text/plain` but correctly served as
`application/atom+xml; charset=utf-8`; `/api/v1/events` 200 is
declared `text/plain` but correctly served as `text/event-stream`;
download/cover 200s use a `Vec<u8>` (`array<integer>`) schema
placeholder while MIME is sniffed content; wrong-method `405`s are
served but undeclared; `POST /api/v1/auth/login` tolerates unknown
fields while shelf/patch/bulk DTOs (`additionalProperties: false`)
reject them; oversized bodies collapse Axum's `413` into uniform
`400 invalid_input`. Tightening the spec descriptions is a follow-up
slice that would need a behaviour/spec decision, not a silent edit.

### Verification

- 163 tests passing (2026-12-11, suite's own lines): api 2, auth 7,
  calibre 6, cli 8, collfs 11, core 2, formats 13, jobs 4, scanner 19,
  server 81 (53 existing + **28 new** `contract::*`), storage 10; zero
  clippy warnings, fmt clean; `cargo fetch` then
  `cargo test --offline -p libris-server` green (the new dep is
  fetched + lock-pinned, validators need no network).
- Mutation proof (temporary breakage, red, then reverted): returning
  `BookListResponse` as hand-built JSON with `"total": "1"` (string)
  instead of the integer fails the contract suite with
  `get /api/v1/books 200 OK body must validate against served
  schema: ["\"1\" is not of type \"integer\""]` (the same breakage
  trips the pre-existing value assertion with the less precise
  `left: String("2") right: 2`). After revert, `books_list_contract`
  is green again. A `mutation_breakage_turns_suite_red` canary test
  in the suite pins the same property permanently (required
  `CurrentUser.username` removal fails `"username" is a required
  property`).
- Live run (loopback, no DB needed for the spec surface): `/healthz`
  200 `application/json`; `/openapi.json` lists the same 24 operations
  the coverage map covers; unauthenticated `/api/v1/auth/me` 401
  `{"type":"about:blank","title":"unauthenticated","status":401,...}`;
  `/api/v1/does-not-exist` 404 `application/problem+json`;
  `POST /healthz` 405 `application/problem+json` + `Allow: GET,HEAD`.
- Review gate before merge: full `contract.rs` read; gates re-run on
  the final tree (163/0); no production-code diff (only
  `Cargo.toml`/`crates/server/Cargo.toml`/`src/main.rs` test-gated
  module registration + the new suite itself).

## Phase 3 — Docker image + backup/restore drill (merged, reviewed)

Shippable backend container, plan §§10.3, 8.6 (`Dockerfile`,
`docker-compose.example.yml`, `docs/deployment.md`,
`docs/backup-restore.md`, `scripts/backup-restore-drill.sh`).

| Surface | Behaviour |
|---|---|
| Multi-stage image | `rust:1-bookworm` builder runs `cargo build --release --locked` (exact CI command); `debian:bookworm-slim` runtime ships only `libris` + `libris-server`, `ca-certificates`, `curl` (healthcheck). debian-slim over alpine/musl: glibc parity with the dev/CI-tested target; no musl cross-build gate exists yet. Frontend slot is a documented, commented stage — the image builds/runs without any SPA assets |
| Runtime | Non-root `libris` (uid 10001), `VOLUME /data` (rw: `db.sqlite`, disposable `cache/`, config, backups), collections mounted `:ro` (verified: no production reader/writer path touches collection roots — `SecureCollectionFs` write methods have zero callers outside `collfs` tests; all writes land under `/data`), `HEALTHCHECK` on `/healthz`, loopback bind default (`127.0.0.1:8080`; publishing needs the explicit `LIBRIS_BIND_ADDR=0.0.0.0:8080` opt-in in compose), config via `/data/config.toml` (auto-picked by the entrypoint) + `LIBRIS_` env, tracing logs to stdout (`RUST_LOG=info` in image) |
| Backup/restore (§8.6) | `libris backup` = checkpoint + single-file DB snapshot (cache/collections/config excluded, documented); restore = copy back `0600`, `reindex`, rescan converges. Pre-migration manual backup (no auto pre-migration snapshot exists yet) + interrupted-migration = restore snapshot + retry. Full procedure + drill transcripts in `docs/backup-restore.md` |

### Verification

- One Rust change on this branch: `libris backup` now creates missing
  parent dirs of its output path (the Docker drill caught the documented
  `/data/backups/db-<date>.sqlite` procedure failing on a fresh volume with
  `Error: No such file or directory`; `std::fs::copy` does not create
  parents). Dockerfile/CLI/docs otherwise only. Cargo gates re-run after
  the fix, 2026-12-10: 118 tests, fmt/clippy green; the native drill
  (`scripts/backup-restore-drill.sh`) is green as well (fix is additive —
  it only creates parents that were missing), and the Docker drill below
  was rerun green against the rebuilt image, which contains the fix.
- Real `docker build -t librisgratialibris:latest .` green (exit 0, 171MB;
  builder `cargo build --release --locked` 9m41s in-image). Image checks:
  build-smoke `--check-config` prints `config ok: bind=127.0.0.1:8080
  data_dir=/data`; runtime fs holds only `libris` + `libris-server` +
  entrypoint (no sources/`/src`); container process uid 10001 (`libris`);
  `HEALTHCHECK` reports `healthy`; sole in-container listener is
  `127.0.0.1:8080` (published port gets no host HTTP response under the
  loopback default — the documented opt-in is
  `LIBRIS_BIND_ADDR=0.0.0.0:8080`); entrypoint auto-picks
  `/data/config.toml` (invalid file fails validation, exit 1).
- Drill (seed 3 EPUBs → collection-add readonly → scan `added=3` →
  rescan zeros → `/healthz`+`/readyz` 200 → login+`/me` → backup → wipe
  `db.sqlite`+`cache` → restore → `reindex` `integrity_check: ok` → rescan
  `added=0 updated=0 moved=0 restored=0 missing=0` → users intact →
  reboot → `/healthz` 200 + login intact): green natively
  (`scripts/backup-restore-drill.sh`), inside the bookworm rootfs, and
  against the real Docker image (named `/data` volume, `:ro` collection
  mount, snapshot copied off-volume; transcripts in
  `docs/backup-restore.md`).
- Readonly-collection proof: rescan of a `chmod 555` tree returns zeros,
  exit 0 (server never writes into collections).
- Review gate before merge: full `Dockerfile` + drill script + deployment
  docs read (non-root, loopback default, `:ro` mounts, checkpoint+copy;
  noted follow-up: the Dockerfile's commented frontend stage is now
  stale — the SPA landed separately, wiring it into the image build is
  open); conflict resolution with the OPDS/SPA slices (STATUS only);
  `cargo fmt --check` clean, `clippy --workspace --all-targets
  -- -D warnings` zero warnings, 135/0 on the merged tree; native
  `scripts/backup-restore-drill.sh` re-run green locally (seed 3 →
  scan → login → backup → wipe → restore → reindex → zeros →
  DRILL GREEN).

## Phase 3 — Small follow-ups batch (landed, `opencode/small-ones`)

Four scoped items from the contract/OPDS/Docker hardening leftovers.
All three relation fields are backed by the formats/storage layer, so
none had to be left out (see below).

| Surface | Behaviour |
|---|---|
| `PATCH /api/v1/books/{uuid}` + `POST /api/v1/books/bulk-edit` (relations) | `BookPatch` gains `authors` (list of names in order, OPF creators → `book_authors`), `tags` (list, OPF subjects → `book_tags`), `identifiers` (scheme → value map, OPF identifiers → `identifiers`). Absent = unchanged, explicit `null` or empty list/map clears; lists/maps are full replacements (trimmed, de-duplicated, ≤100 entries; entry ≤ `max_field_len`, schemes ≤128). Same gates as scalars: write on ≥1 collection of the book (403 read-only, identical 404 invisible/nonexistent), Calibre-locked aliases mirror the importer (`authors`/`author`/`author_sort`, `tags`/`tag`, `identifiers`/`identifier` plus `isbn`-scheme carrying locked) reject 422 `locked_field`, corrupt locks fail closed, all-or-nothing per object (single tx + outbox; bulk checks visibility/writability then locked before any write, 422 `not_editable` generic). `BookDetailDto` (PATCH response and `GET` detail) now carries `tags: string[]` + `identifiers: object` with the legacy `authors: string\|null` joined in position order, so edits round-trip. FTS follows automatically via the `book_authors`/`book_tags` triggers in the same tx |
| OPDS pagination + OpenSearch | `GET /opds/collections/{uuid}` takes `limit`/`offset` exactly like `GET /api/v1/books` (default 50, max 200, clamped; non-numeric → 400 `invalid_input` after auth). Filter-before-paginate: `opensearch:totalResults` is the post-filter per-collection total (never global), plus `startIndex`/`itemsPerPage` and `rel="next"`/`previous"` links. New `GET /opds/opensearch.xml` (`application/opensearchdescription+xml`, same OPDS auth, static; template points at `GET /api/v1/search?q={searchTerms}`), linked from the navigation feed via `rel="search"`. Same paths, extended contract tests; the new path has its own `CONTRACT_MAP` entry + test |
| Spec tightening (behaviour/spec decisions, no silent behaviour change) | Served reality kept; spec now says it precisely: `ProblemDetails` errors `application/problem+json` (was `application/json`); OPDS 200s `application/atom+xml; charset=utf-8` (was `text/plain`); `/api/v1/events` 200 `text/event-stream` (was `text/plain`); OpenSearch 200 `application/opensearchdescription+xml`; downloads declare all three sniffed types (`application/epub+zip`, `application/x-mobipocket-ebook`, `application/octet-stream`) with an EPUB example; covers declare `image/png` with an example; tiny XML/SSE examples added. Locked by `spec_media_types_are_accurate` against the served spec |
| Docker frontend stage | `node:22-bookworm-slim` stage runs `npm ci && npm run build`; the Rust builder copies `dist/` to `frontend/dist` before `cargo build --release` so `rust-embed` embeds the real SPA (no runtime `/srv/frontend` copy — the binary serves from its embed). `docs/deployment.md` updated (multi-stage order, `GET /` serves the app). Backup/restore procedure unchanged |

### Verification

- 166 tests passing (2026-12-11, suite's own lines): api 2, auth 7,
  calibre 6, cli 8, collfs 11, core 2, formats 13, jobs 4, scanner 19,
  server 84 (54 + 30 `contract::*`), storage 10; zero clippy warnings,
  fmt clean. New/changed tests: single-edit relations (set/replace,
  clear via empty, absent-preserves, `authors`/`tags`/`identifiers`/`isbn`
  locks 422, wrong-typed/empty entries 400) + bulk relations (happy re-read,
  all-or-nothing with good book untouched, locked-tags batch 422 zero writes);
  OPDS pagination (total 6 post-filter, disjoint pages, next/previous,
  clamp 200, bad `limit` 400, unauthenticated beats bad pagination) +
  OpenSearch document (200 content type, `ShortName`, search template,
  401 + challenge) + navigation search link; contract patch/bulk/detail
  with `tags`/`identifiers` schema assertions + negative shapes with a true
  unknown field + `spec_media_types_are_accurate` (content keys for
  SSE/OPDS/OpenSearch/cover/download/problem+json, examples present,
  `BookPatch` array/object nullable, detail fields present).
- Live server run (drill-restored DB, 3 books): `PATCH
  {"authors":["Drill Author","Second Author"],"tags":["drill","live"],
  "identifiers":{"isbn":"978-live-001"}}` → 200 with `"authors": "Drill
  Author, Second Author"`, `"tags": ["drill","live"]`,
  `"identifiers": {"isbn": "978-live-001"}`; OPDS acquisition
  `?limit=2&offset=0` → `totalResults 3, itemsPerPage 2, rel="next" …offset=2`,
  `?offset=2` → `Drill Book 3` + `rel="previous"`; OPDS entry now shows both
  `<dc:creator>` values; `/opds/opensearch.xml` 200
  `application/opensearchdescription+xml` with `ShortName` + REST template,
  unauthenticated 401 `problem+json` + `Basic, Bearer`; `/openapi.json`
  download content keys `['application/epub+zip',
  'application/octet-stream', 'application/x-mobipocket-ebook']`, cover
  `['image/png']`, patch 422 `['application/problem+json']`.
- Real `docker build -t librisgratialibris:latest .` green (frontend
  `npm ci`/`npm run build` + builder `cargo build --release --locked`
  6m14s in-image + build-smoke `config ok`). Image checks:
  `GET /` 200 `text/html` with `<script type="module"
  src="/assets/index-CJn00RbB.js">` (real bundle, no placeholder text),
  hashed asset 200 `text/javascript; charset=utf-8`, deep link
  `/books/some-uuid` 200 HTML, `/openapi.json` lists
  `/opds/opensearch.xml`.
- Drills: native `scripts/backup-restore-drill.sh` green (scan
  `added=3` → rescan zeros → `/healthz`+`/readyz` 200 → login → backup →
  wipe → restore → `integrity_check: ok` → rescan zeros → DRILL GREEN);
  Docker drill green against the rebuilt image (named `/data` volume,
  `chmod 555` collection mounted `:ro`, `LIBRIS_BIND_ADDR=0.0.0.0:8080`
  published port: `/healthz`/`readyz` 200, SPA + OpenSearch live, login,
  backup to `/data/backups/db-2026-12-11.sqlite`, wipe + restore `0600`,
  `reindex` ok, rescan zeros, reboot `/healthz` + login intact; container
  uid 10001, health `healthy`).
- Spec mismatch list shrank: `ProblemDetails`, OPDS, SSE, downloads/covers
  media labels are fixed and asserted (see `contract.rs` module docs).
  Remaining documented gaps: binary bodies still carry the `Vec<u8>`
  `array<integer>` placeholder schema (now under accurate content types —
  no utoipa spelling for `format: binary`); wrong-method 405s served but
  undeclared; `POST /api/v1/auth/login` tolerates unknown fields while
  shelf/patch/bulk DTOs reject them; oversized bodies collapse 413 → 400.
- Fields left out of the relation edit: none. Authors, tags, and
  identifiers all have formats (`RawMetadata`: creators/subjects/identifiers)
  + storage (`book_authors`/`book_tags`/`identifiers` + scanner linkage)
  backing, so all three landed. Non-goals untouched: shelf sharing,
  merge/split, outbox retention/webhooks, UI tests — still open (see Next).

## Phase 3 — Rename to Libri gratia librorum (`lgl-*`) (landed, `opencode/rename-lgl`)

Pure rename, no behaviour change. Display phrase `Libri gratia librorum`
(was the incorrect Latin `LibrisGratiaLibris` / `Libris Gratia Libris`),
technical prefix `lgl`.

| Surface | Now |
|---|---|
| Crates/binaries | `lgl-core`, `lgl-collfs`, `lgl-formats`, `lgl-storage`, `lgl-scanner`, `lgl-jobs`, `lgl-auth`, `lgl-api`, `lgl-server`, `lgl-cli`, `lgl-calibre`; binaries `lgl` (CLI) + `lgl-server`; image `lgl:latest`; compose service/container `lgl`, volume `lgl-data`, container user `lgl` |
| Env | `LGL_BIND_ADDR`, `LGL_DATA_DIR`, `LGL_BASE_URL`, `LGL_READER_BASE_URL` (old `LIBRIS_*` ignored — no fallback). Migration note in `docs/deployment.md` |
| Wire identifiers | Session cookie `lgl_session`, API-token prefix `lgl_`, OPDS realm `lgl`, feed URN `urn:opds:navigation:lgl`, titles `Libri library` — existing sessions/tokens no longer authenticate (note in `docs/deployment.md`) |
| Skills | `libris-gates`/`libris-drill`/`libris-e2e` → `lgl-gates`/`lgl-drill`/`lgl-e2e` (dirs + contents) |
| Unchanged | GitHub repo name + git history + this file's merged-work entries (owner renames the repo separately); `CONTRACT_MAP` and all routes |

### Verification

- 166 tests passing (suite's own lines): api 2, auth 7, calibre 6, cli 8,
  collfs 11, core 2, formats 13, jobs 4, scanner 19, server 84, storage 10 —
  identical to the pre-rename counts; zero clippy warnings, fmt clean.
  Only rename fallout: the watcher's temp-name fixture now uses the new
  marker spelling (`Book.LGL-TMP-1`); no code changed.
- Native `scripts/backup-restore-drill.sh` green (`DRILL GREEN`).
- `docker build -t lgl:latest .` green; `--check-config` prints `config
  ok: bind=127.0.0.1:8080 data_dir=/data`; `/healthz` 200,
  `GET /` serves the app with `<title>Libri gratia librorum</title>`;
  compose example validates.
- `grep -ri libris` remainder: STATUS history (this file's older entries),
  the migration note's old-name references in `docs/deployment.md`, and the
  GitHub repo/dir name (`repository` field, README clone block,
  `housekeeping.md` paths) — repo rename is the owner's separate step.

## Phase 3 — Filename fallback for metadata-less books (landed, `opencode/filename-fallback`)

Dogfooding fix, presentation-only: books with an empty stored title no
longer render blank tiles/rows. No scanner backfill — stored titles stay
as-is — and no shelf-sharing / UI-e2e change.

| Surface | Behaviour |
|---|---|
| `GET /api/v1/books`, `GET /api/v1/search`, `GET /api/v1/shelves/{uuid}`, `GET`/`PATCH /api/v1/books/{uuid}` | `BookDto` / `SearchHitDto` / `BookDetailDto` gain `file_name: string \| null` (utoipa-exampled `metadata-less-book.epub`): basename (never a path) of the first `present` file the caller may read, or `null` when none is readable. Computed filter-before-pick in SQL (`storage` correlated subquery, same `collection_access` rule as the list filter — never a global first file; admins: first by file id; per-collection OPDS listing: first in that collection), basename via the existing `file_basename` |
| Frontend `library.ts` + `book.ts` (`ui.displayTitle`) | Renders `title \|\| file_name \|\| "Untitled"` for cards, rows, and the detail heading/meta/cover-alt. TS `BookDto` / `SearchHitDto` / `BookDetailDto` + guards require the new nullable field |

Supporting changes: `storage` `VisibleBookRow` / `SearchRow` carry the
raw first-readable path (`first_file_rel_path_raw`, never exposed);
`server` converts it to the basename (`book_file_name`, `None` on
missing/empty). The `book_dto()` helper covers shelves + detail/PATCH;
the browse list and FTS search construct their DTOs from the same raw
field. Same routes — `CONTRACT_MAP` unchanged.

### Verification

- 167 tests passing (2026-12-11, suite's own lines): api 2, auth 7,
  calibre 6, cli 8, collfs 11, core 2, formats 13, jobs 4, scanner 19,
  server 85 (84 existing + **1 new** `book_file_name_is_first_visible_
  basename_on_list_search_and_shelf`), storage 10; zero clippy warnings
  (`clippy --workspace --all-targets -- -D warnings`), fmt clean.
  Frontend `tsc --noEmit` + `vite build` green via `node:22-bookworm-slim`.
  New app test (two-user + admin fixture): helper basename/none cases;
  list/search/shelf carry `file_name` as basename only; shared book
  returns each user's own file (alice `both-a.epub`, bob `both-b.epub`,
  admin first-by-id `both-a.epub`); bob's list contains none of
  `both-a.epub` / `no-metadata.epub` / `zebra-tale.epub` (no leak via
  `file_name`); metadata-less item falls back to `no-metadata.epub`
  from `deep/nested/no-metadata.epub`.
- Contract: `books_list_contract` (`alice.epub`), `search_contract`
  (`alice.epub`), `shelves_contract` (`alice.epub`), `book_detail_
  contract` + `book_patch_contract` (`bob.epub` / `alice.epub`)
  value assertions; `spec_media_types_are_accurate` pins
  `BookDto` / `SearchHitDto` / `BookDetailDto` `file_name` as
  `["string","null"]` with the `metadata-less-book.epub` example.
  Happy-path bodies validate against the served schemas unchanged.
- Live run (CLI users/collections/shares + scanned EPUBs, alice is
  admin by first-user rule, bob non-admin): blank EPUBs scanned with
  empty language-only OPF, stored stem titles then cleared to the
  legacy empty state. Alice (admin) `GET /api/v1/books` —
  `{"title":"","file_name":"no-metadata.epub"}` (basename of
  `sub/no-metadata.epub`, never the path) alongside
  `{"title":"Alice Titled","authors":"Alice Author","file_name":"alice.epub"}`
  and `{"title":"Bob Titled","file_name":"bob.epub"}`; bob
  `GET /api/v1/books` total 2 (`bob.epub` + `bob-no-metadata.epub`,
  no `alice.epub` / `no-metadata.epub`); alice `GET /api/v1/search?q=Titled`
  total 2 with `file_name` `alice.epub` / `bob.epub`.
- Review gate before merge: full `storage`/`app.rs` diffs read (bind
  order in the 10 edited queries checked against textual `?`
  order — SELECT subqueries precede WHERE binds where they appear
  first; no raw path in any response, only its basename); gates
  re-run locally (167/0); live two-user run as above.
- Left as noticed (not changed here): the scanner's title fallback
  `stem_of(raw)` keeps the directory (`sub/no-metadata` in the scan
  above) rather than the basename stem; shelves detail / missing /
  duplicates views and the OPDS acquisition `<dc:title>` still show
  the empty title for metadata-less books (same `displayTitle`
  helper applies to them in a follow-up slice).

## Deferred

- `cargo-fuzz` harness (needs nightly toolchain); hostile-input unit tests
  cover the same payloads meanwhile.

## Phase 3 — Bulk add-to-shelf (batch endpoint + multi-select UI) (landed, `opencode/shelf-batch-add`)

| Surface | Behaviour |
|---|---|
| `POST /api/v1/shelves/{uuid}/books/batch` (`{book_uuids: [...]}`) | All-or-nothing batch add, single transactional storage method (`Db::add_books_to_shelf` → `Tx::add_shelf_books`: every check + insert on one connection, commit only on success, drop-to-rollback otherwise). A foreign/nonexistent shelf is the identical 404 `not_found` as the single-add endpoint (checked first, never 403). Any invisible/nonexistent/hidden book in the batch rejects the whole request 422 `not_addable` (generic detail, never names the failing uuid — the same oracle-free semantics as `POST /api/v1/books/bulk-edit`'s 422 `not_editable`) with zero writes, so a batch cannot probe invisible books. Empty/blank-entry/>100-uuid batches are 400 `invalid_input` (cap checked before de-duplication); uuids are trimmed + de-duplicated; already-present books are no-ops (204, `INSERT OR IGNORE`). Bearer tokens need the `write` scope like every other state-changing route. utoipa path + `ShelfBooksBatchRequest` schema carry an example; response set `204` (+ `400`/`401`/`404`/`422` `problem+json`, mirroring the single-add endpoint) |
| Spec decision (documented, stricter option) | The task text pairs "invisible/nonexistent book → identical 404" with "any bad uuid ⇒ 422 all-or-nothing (bulk-edit semantics)". A single batch cannot answer both per-book 404 and all-or-nothing atomically, so the batch follows bulk-edit: shelf misses stay byte-identical 404, book misses are the generic 422 (identical for invisible vs nonexistent, no uuid named). The single-add endpoint keeps its per-book 404 unchanged |
| Frontend (grid + list, `frontend/src/views/library.ts` + `api.ts` `addShelfBooks`) | Checkboxes on cards/rows, page-scoped selection (a `Set` cleared on every re-render — page/query/layout changes never leak selection; no cross-page memory), select-all-on-page toggle with indeterminate state, and a bulk bar (live count + shelf picker from `GET /api/v1/shelves` + Add button) that calls the batch endpoint exactly once in page order. Success clears the selection and banners `Added N books to shelf.`; errors banner the problem detail and keep the selection. Partial states are impossible by API design, so there is no per-book reporting. Reuses `h`/`infoBanner`/`errorBanner`/`inline-form`/`check` helpers + one `.bulk-bar` style; no new deps. Picker failure degrades to a muted note and a disabled Add — browsing never breaks |

### Verification

- 167 tests passing (suite's own lines): api 2, auth 7, calibre 6, cli 8,
  collfs 11, core 2, formats 13, jobs 4, scanner 19, server 85 (84 existing
  + **1 new** `contract::shelf_books_batch_contract`), storage 10; zero
  clippy warnings, fmt clean. New contract test: happy path (2 books →
  204 empty body, re-read `book_count: 2` in order), idempotent re-add +
  in-batch duplicate (still 2), all-or-nothing (invisible `bob` book in
  batch → 422 `not_addable` naming no uuid, re-read `book_count: 0`;
  nonexistent uuid → byte-identical 422 body, still 0), 404 identity
  (foreign vs nonexistent shelf byte-identical), 400s (101 uuids, empty,
  blank entry, unknown field, wrong type), served-spec example present,
  401; new `CONTRACT_MAP` entry (coverage + wrong-method 405 probes pick
  the new operation up automatically).
- Live server run (CLI users/collections/shares + scanned EPUBs): batch
  `[alice1, alice2]` → 204, re-read `book_count: 2`; idempotent re-add
  204, still 2; bob's batch `[bob1, alice1]` → 422 `not_addable` with
  re-read `book_count: 0`; bob on alice's shelf vs nonexistent shelf
  both 404 `not_found` identical; 101 uuids → 400 `invalid_input`;
  unauthenticated → 401 `unauthenticated`; `/openapi.json` lists the
  batch path with responses `204/400/401/404/422` and the request
  example. (First live pass used the admin alice for the all-or-nothing
  demo and correctly got 204 — admins see all books — so the demo was
  rerun as the non-admin bob, above.)
- Frontend build note: this environment has no Node toolchain, so
  `tsc --noEmit` / `vite build` could not be run and the embedded SPA
  check (`GET /`) covers only the committed placeholder page. The new
  TypeScript was reviewed against the existing `h`/`ViewCtx`/client
  contracts by hand; the batch client call shape matches the endpoints
  verified live above. A real-bundle build + browser pass of the bulk
  bar remains the one unverified surface.

## Phase 3 — Display-fallback leftovers (landed, `opencode/display-leftovers`)

Follow-up to the filename-fallback slice, closing its two leftovers
(scanner stem, `displayTitle` everywhere). No scanner backfill, no
schema/route change — `CONTRACT_MAP` unchanged.

| Surface | Behaviour |
|---|---|
| Scanner stem (`crates/scanner/src/lib.rs`) | A metadata-less EPUB's stored title is now the **basename stem**: `stem_of(file_basename(raw))` at both fallback sites (new-file parse + changed-file refresh) via a new `file_basename` helper — `sub/no-metadata.epub` stores `no-metadata`, not `sub/no-metadata`. Sibling grouping already used the basename stem and is unchanged. No rescan/backfill migration (see Left as-is) |
| Frontend `shelves.ts` / `missing.ts` / `duplicates.ts` (`ui.displayTitle`) | `title \|\| file_name \|\| "Untitled"` now covers the shelf-detail book table + its add-search results, the missing-books list, and the duplicate-group tables. Missing/duplicates items carry `filename` (basename, never a path) instead of `file_name`, so they call `displayTitle({ title, file_name: filename })`; shelf books are full `BookDto`s and pass straight through. Also fixed the library grid checkbox `aria-label`, which still copied raw `book.title` |
| OPDS acquisition (`crates/server/src/opds.rs`) | `<dc:title>` for a book with an empty stored title emits the first readable file's basename (never a path, via `book_file_name` — the same helper as the REST `file_name`, now `pub(crate)`), else `Untitled`; non-empty titles unchanged |

### Verification

- 169 tests passing (suite's own lines): api 2, auth 7, calibre 6,
  cli 8, collfs 11, core 2, formats 13, jobs 4, scanner 20 (19 + **1
  new** `metadata_less_file_in_subdirectory_stores_bare_stem_title`),
  server 86, storage 10; zero clippy warnings, fmt clean. Server count
  note: STATUS said 85, but this tree runs 86 and this slice adds no
  server test functions (test-attribute counts identical to HEAD) —
  the 85 was stale by one.
- Scanner regression test: blank-OPF EPUB at `sub/no-metadata.epub`
  scans `added=1` and the stored `books.title` is exactly
  `no-metadata`.
- Contract: `opds_acquisition_contract` extended in place — seeds a
  title-less book with raw path `sub/untitled-book.epub` and asserts
  `<dc:title>untitled-book.epub</dc:title>`, no `<dc:title></dc:title>`,
  no `<dc:title>sub/` path leak. Same routes, `CONTRACT_MAP`
  unchanged. Missing/duplicates/shelf DTOs are unchanged (the stored
  title stays raw; the fallback is client-side), so the existing
  assertions already cover the inputs the views render from.
- Live run (CLI users/collection + scanned EPUBs, alice admin):
  scan 1 `added=4`; stored titles `'Titled Book'` + `'no-metadata'`
  (bare stem, via sqlite3 query). After `UPDATE books SET
  title=''` (legacy empty-title simulation): OPDS entry
  `<dc:title>no-metadata.epub</dc:title>` (basename only, no path);
  books list `{"title":"","file_name":"no-metadata.epub"}`; missing
  `{"title":"Titled Book","filename":"gone.epub"}`; duplicates group
  `copy.epub`/`titled.epub`; shelf add 204 + detail
  `{"book_count":1,"title":"","file_name":"no-metadata.epub"}` (the
  inputs `displayTitle` renders as `no-metadata.epub`).
- Frontend build note: no Node toolchain in this environment, so
  `tsc`/`vite build` could not be run; the edits are one-line
  `displayTitle` routes whose argument shapes match the live DTOs
  above (`BookDto.file_name`; missing/duplicates adapt `filename`).
  A real-bundle build + browser pass of these views remains the one
  unverified surface.
- Left as-is (explicit, no backfill): DBs scanned before this slice
  keep directory-prefixed titles like `sub/no-metadata` until the
  file changes and is re-scanned — the fallbacks only kick in for
  empty titles, so old prefixed stems keep showing as stored. A
  one-time `UPDATE` backfill or rescan is the operator's call, not
  this slice.

## Phase 3 — Merge/split execution (§11 lifecycle, backend only) (landed, `opencode/merge-split`)

Book merge + split, backend only (no frontend UI, no move/copy §2.2,
no delete book, no upload quarantine, no providers, no shelf
sharing, no outbox/webhooks delivery).

| Surface | Behaviour |
|---|---|
| `POST /api/v1/books/merge` `{book_uuids: [...], into?: uuid}` | 2–20 books → 1 survivor (≤20, else 400; smaller-than-2-distinct 400; `into` must be listed, else 400; default survivor = first listed). `200 {survivor_uuid, merged_from}` — 200 (not 204): 204 cannot carry the survivor uuid, and the caller needs it without an extra read. Visibility + write on *every* collection holding any file (present or missing) of *any* merged book (stricter than the single-edit ≥1 rule); any invisible/nonexistent/hidden book or missing write rejects the whole merge 422 `not_editable` (generic detail, never names the failing uuid) with zero writes. Conflict rule per field: Calibre-locked wins (locked holders compete first), else most-recently-updated wins (ties: survivor, then earliest listed); an empty value never beats a non-empty one; title+title_sort and series+series_index resolve as pairs (title_sort recomputed). Authors/tags/identifiers union when no holder locks them (identifiers union by scheme, most-recent value per scheme); a locked relation is authoritative (most-recent locked holder wins outright). Survivor's locked fields = union of all holders. Per-user `user_book_state`: the whole row of the most-recent state per user wins (ties: survivor). Shelves unioned; all files (present + missing) join the survivor; `field_values` copied; survivor asset wins per `(kind, variant)`. Losers soft-hidden (not deleted); provenance in `books.provenance_json` (migration `0005_book_provenance`: survivor accumulates `merged_from`, each loser stamped `merged_into_uuid`). Merge + `book.merged` outbox audit commit atomically. Idempotency: no idempotency key; a repeated identical request finds losers hidden → same generic 422, zero additional writes (safe to retry) |
| `POST /api/v1/books/{uuid}/split` `{file_ids: [...]}` | Moves `present` files to a new book copy (missing files never split, stay on source); ≥1 `present` file must remain on the source (else 422). New book copies scalars + locked fields + authors/tags/identifiers + `field_values`, keeps the source title (provenance via `split_from_uuid`, not renaming); assets whose source file moves transfer, the rest stay (`NULL` provenance stays). Same all-or-nothing authz: write on *every* collection holding any file of the source; invisible/nonexistent/hidden source, unknown/foreign/missing file id, or missing write → generic 422 `not_editable`, zero writes. Split + `book.split` audit commit atomically. Idempotency: no key; repeat finds files already off source → same generic 422, no duplicate book. Empty list 400. `200 {source_uuid, new_book_uuid, file_ids}` (200 so the new identity returns without an extra read) |
| **Exact user-state rules** | **Split:** the whole `user_book_state` row (status + rating + progress) moves to the new book *only* when its `progress_json` names a moving file — top-level `file_id` (integer `book_files.id`) or `file_uuid` (string `book_files.uuid`); rows with no file reference, an unparsable/non-object blob, or a reference to a non-moving file stay on the source (never move ambiguous progress). **Shelves on split stay with the source** (the book the user shelved/interacted with); the new book gets no shelf rows. **Merge:** most-recent row per user wins (whole row, ties to survivor); losing rows stay on the hidden losers. |
| Audit / SSE | Existing transactional-outbox pattern (no warn-log fallback needed): `book.merged {survivor_uuid, merged_from, by_user_id}`, `book.split {source_uuid, new_book_uuid, file_ids, by_user_id}`. SSE filters added: merges forward only `{survivor_uuid, by_user_id}` gated on survivor visibility (`merged_from` stripped — losers are hidden and cannot be re-checked); splits forward the full payload only to new-book readers, else a narrowed `{source_uuid, file_ids, by_user_id}` to source-only readers (no new-book existence leak, same narrowing as bulk). |
| Storage (`lgl-storage`) | Migration `0005_book_provenance` (`books.provenance_json`, rollback = `DROP COLUMN`, provenance-only, no data loss); `BookRow.provenance_json`; `Db::list_book_files` / `all_collections_writable` / `list_user_book_states` / `list_shelf_books_for_books` / `list_book_assets`; `Tx::merge_books` / `Tx::split_book` (server resolves conflicts, storage executes atomically); `progress_file_refs` (two-spelling file reference) + provenance accumulators. Bearer tokens need `write` scope like every other state-changing route. utoipa paths + DTO examples; two new `CONTRACT_MAP` entries. |

### Verification

- 178 tests passing (suite's own lines): api 2, auth 7, calibre 6,
  cli 8, collfs 11, core 2, formats 13, jobs 4, scanner 20,
  server 92 (86 existing + 6 new: 4 `app::*` + 2 `contract::*`),
  storage 13 (10 existing + 3 new); zero clippy warnings, fmt clean.
  New app tests (two-user fixtures): conflict outcomes (newer wins
  title/language/description, unions, most-recent-per-scheme
  identifiers, file union, locked-wins with `into`, inherited lock
  rejects a later title PATCH), shelf union (both shelves hold the
  survivor), progress most-recent + losing rows stay on hidden
  losers, split progress-follows-file (both spellings; no-ref stays)
  + shelves stay, bob-cannot-merge/split alice-only books → 422 with
  zero writes asserted by re-read (+ byte-identical 422 for
  invisible vs nonexistent), read-only blocks, limits (empty /
  single / 21 / `into`-not-listed / empty file list → 400),
  repeat-merge/split → 422 with no second audit row, bearer
  read-token 401. New contract tests validate the 200 bodies + every
  400/401/422 shape against the served spec. New storage tests pin
  the provenance accumulators, the two-spelling progress reference
  (fail-closed), and `Tx::split_book` (state moves, last-file split
  is `InvalidInput`, 0005 default backfill).
- Live server run (loopback; CLI users (`admin` first-user, alice/bob
  regular), collections + shares, SQL-seeded books/files/state):
  merge `200 {"survivor_uuid":"aaaaaaaa-…-aa","merged_from":["bbbbbbbb-…-bb"]}`;
  survivor detail `language:"fr"` (newer loser wins),
  `authors:"Author A, Zed Author, Author B"` (union), 2 files;
  loser detail 404; shelf with the loser pre-merge contains the
  survivor post-merge (`book_count:1`); bob merge of alice's
  survivor `422 not_editable`, re-read still `fr`/2 files (zero
  writes); split file `2` `200 {"new_book_uuid":"01a264d0-…"}` with
  DB proof `user_book_state` (alice, rating 5, `file_id:2`) on the
  new book, provenance `merged_from`/`merged_into_uuid`/
  `split_from_uuid`, outbox `book.split` + `book.merged`; bob split
  of alice's survivor `422 not_editable`; `/openapi.json` lists both
  new paths.
- Stricter choices noted: write required on *every* collection of
  *any* involved file (present and missing, not just ≥1 present);
  empty values never win (locked or not); locked fields only ever
  widen on merge (union); losers are hidden, never deleted; split
  files must be `present`, shelves never move without a file
  reference, and ambiguous progress never moves.

## Phase 3 — Server split into small modules (pure refactor, `opencode/split-server`)

`crates/server/src/app.rs` (8,323 lines) + `contract.rs` (3,560) are
now 91 files, every one ≤250 lines (largest: `opds_acquisition.rs`
248, `contract_fixtures.rs` 244, `test_library.rs` 246). No behaviour,
dependency, or API change; `CONTRACT_MAP` byte-identical.

| Surface | Behaviour |
|---|---|
| Production (`crates/server/src`) | `app.rs` is a thin router (`build_router` + `/openapi.json` + 404/405); `doc.rs` holds `ApiDoc`; `errors.rs` holds `application/problem+json` + pagination; `state.rs` holds `AppState` + the login rate limiter; `session.rs` (cookie/bearer + `authenticated_user`) + `auth.rs` (login/logout/me); DTOs in `dto_auth/books/search/shelves/edit.rs`; handlers by domain (`health`, `collections`, `books`, `book_detail`, `download`, `cover`, `search`, `listings`, `shelves`, `shelf_books`, `edit`, `bulk_edit`, `merge` + `merge_load/resolve/relations`, `split`, `opds` + `opds_feeds/acquisition`, `events` + `events_filter`, `frontend`, `config`). `merge_books` split into load/resolve phases (pure moves; same order, same picks). |
| Tests | New convention (in `AGENTS.md`): tests live in `src/<name>_tests.rs` as `#[cfg(test)] mod <name>_tests;` in `main.rs`; no inline `mod tests` over 20 lines; prod files hold no test code. App suites are per-domain (`health/auth/catalog/file_name/detail/download/cover/bearer/search/shelves/edit/bulk_edit/opds_feed/opds_extra/sse/merge*/split*`); unit tests `opds/events/frontend/config_tests.rs`; contract suites `contract_*_tests.rs` + `contract_client/spec/fixtures/cases` support (CONTRACT_MAP moved to `contract_map.rs` unchanged). Shared router helpers in `test_support.rs` / `test_extra.rs` / `test_build.rs` (the previously duplicated client/fixture helpers, moved once). |
| Only non-move deltas (same assertions) | Scaffold constructors `AppState::new`/`with_db` are now `#[cfg(test)]` (test-only, so both `#[allow(dead_code)]` are gone; no new `allow` anywhere). `pub(crate)` widened only where cross-module use requires it (handlers, error helpers, OPDS/SSE/frontend helpers). Four oversize test bodies freed by moving *setup/plumbing* (not assertions) into helpers: `file_name_fixture` (test setup), `patch_book`(+`patch_book_bearer`) for single-edit PATCH blocks, `make_shelf` + `pin_updated_at` for merge, and the not-found download/shelf/bulk case helpers. No file exceeds 250 lines, so no cap exception is needed (the static-table exception was not used). |

### Verification

- 178 tests passing (suite's own lines): api 2, auth 7, calibre 6,
  cli 8, collfs 11, core 2, formats 13, jobs 4, scanner 20,
  server 92, storage 13 — identical to pre-split (moves only; no new
  or changed assertions; `CONTRACT_MAP` unchanged). Zero clippy
  warnings (`clippy --workspace --all-targets -- -D warnings`), fmt
  clean. No other crate touched; no new deps.

## Phase 3 — Merge/split UI (frontend only) (landed, `opencode/merge-split-ui`)

Frontend-only slice over the live merge/split backend (`crates/*`
untouched — owned by the parallel `opencode/split-rest` slice; this
slice touches only `frontend/` + this file). No new dependencies;
reuses `displayTitle`, `h`/`errorBanner`/`infoBanner` helpers and the
existing styles (`.bulk-bar`, `.inline-form`, `.btn`/`.btn-primary`/
`.btn-danger`, `.muted`/`.card`/`.table`) — `style.css` and
`package.json` unchanged.

| Surface | Behaviour |
|---|---|
| `frontend/src/api.ts` (`mergeBooks` / `splitBook` + guards) | `mergeBooks(bookUuids, into?)` → `POST /api/v1/books/merge` `{book_uuids, into?}` → `MergeResponse {survivor_uuid, merged_from}`; `splitBook(uuid, fileIds)` → `POST /api/v1/books/{uuid}/split` `{file_ids}` → `SplitResponse {source_uuid, new_book_uuid, file_ids}`. Both 200 bodies are type-guarded at the boundary like every other DTO (fail-closed `ApiShapeError`), and errors flow through the existing typed errors: 401 → `UnauthorizedError` → the app-level hook navigates to `/login`, every other non-2xx → `ApiProblemError` with the RFC 9457 title + detail, which `describeError` renders verbatim in the views' error banners |
| Duplicates view (`frontend/src/views/duplicates.ts`) | Checkbox per book (one checkbox cell per file row, but keyed by `book_uuid`: all rows of a book in the group share one state, and the distinct-book list dedupes by first appearance). Per-group "Merge selected" bar: live count + the survivor label + the button, which stays disabled until ≥2 distinct books are selected. Clicking it opens an inline confirm step (existing helpers, no `window.confirm`) stating the merge rule — authors and files are unioned, locked metadata wins, and the other books are hidden into the survivor — with Cancel / Confirm merge. Success navigates to `/books/{survivor_uuid}`; errors banner the problem detail and keep the selection for retry. Groups carrying a single book (one book, several identical files) render the read-only table plus a muted note — there is nothing to merge (the server needs ≥2 distinct books). |
| Book detail files table (`frontend/src/views/book.ts`) | Checkbox per file + a bar with the live count and "Split selected into new book". The button is disabled unless ≥1 file is selected AND ≥1 file remains on the source (counted over the files the table shows — the present files the caller may read; the server 422 is the backstop for any count the client cannot see). Selecting all files shows the hint "At least one file must stay on this book." and keeps the button disabled (clicking would also be refused client-side). There is no confirm step for split (the button is the explicit act, and it disables during the request so a double-click cannot fire twice); success navigates to `/books/{new_book_uuid}` and errors banner the problem detail. The same all-files-selected refusal guards the request itself, so the server 422 path stays reachable if state races. |

UX decisions (documented in code, not just here): survivor =
**first selected book in listed order** (group order as listed,
not click order), shown in the bar as "Survivor: … (first
selected)" and sent explicitly as `into` with the uuids in listed
order, so the server's first-listed default agrees — chosen over a
survivor picker as the simpler clear UX (a picker adds a control
without adding clarity for duplicate groups where the listed first
book is the obvious survivor). Merge is per-group (never merges
books across different hashes), selection is page-scoped and
cleared on every re-render/pagination (same rule as the library
bulk bar), and any checkbox change dismisses an open confirm so
its snapshot cannot go stale. The server is the authority for every
rule (≥2 distinct books, ≤20, ≥1 file remaining, write on every
affected collection): the client only pre-checks what the table
shows and relies on the 422 otherwise, never hiding the server's
problem detail.

### Verification

- Rust side unchanged (`git diff crates/` empty), but the `lgl-gates`
  trio was still run on the final tree: `cargo fmt --check` clean,
  `cargo clippy --workspace --all-targets -- -D warnings` zero
  warnings, `cargo test --workspace` 178 passed / 0 failed
  (api 2, auth 7, calibre 6, cli 8, collfs 11, core 2,
  formats 13, jobs 4, scanner 20, server 92, storage 13).
- Live curl run (loopback `127.0.0.1:8099`; CLI admin `alice`,
  scanned EPUBs; the scanner joins byte-identical files into one
  book, so a second distinct-book duplicate needed one SQL-seeded
  book sharing the hash — the same technique as the test fixtures
  — giving a real `book_count: 2, file_count: 3` group). These are
  the exact request/response shapes the client was written against:
  merge single book → `400 invalid_input` (`merging needs at
  least 2 distinct books`); merge without auth → `401
  unauthenticated`; split all files of a book → `422 not_editable`
  (`one or more books are not editable`); merge happy (`{book_uuids:
  [a, b], into: a}`) → `200 {"survivor_uuid": "aaaaaaaa-…-000001",
  "merged_from": ["01a26718-…-38737"]}`, loser re-read `404
  not_found`, survivor detail 3 files with unioned `authors: "Dup
  Author"`; split file `2` → `200 {"source_uuid": "01a26718-…-271a",
  "new_book_uuid": "01a26718-f181-70f4-bdda-40a83cd44fa6",
  "file_ids": [2]}`, source keeps file `1`, new book holds file
  `2`; repeat split of the moved file → `422 not_editable` again
  (no duplicate book, as documented server-side).
- **Frontend build note: this environment has no Node toolchain,
  so `tsc --noEmit` / `vite build` were NOT run** — the stack has
  `node`/`npm`/`tsc`/`vite` all absent, and no other JS toolchain
  exists on the box. The new TypeScript was hand-verified against
  the existing `h`/`ViewCtx`/client contracts (every import used,
  contextual types match the `Api` interface, the `json<T>` guard
  shapes mirror the handler DTOs in `dto_edit.rs`, successful
  navigation reuses `ctx.router.navigate`), follows only existing
  patterns (library bulk-bar checkboxes, shelves async banners),
  and keeps both view files under the 250-line spirit of the cap
  (`duplicates.ts` 210, `book.ts` 176; `api.ts` grows 559 → 610,
  same single-file client pattern as before). **Real-bundle
  verification (typecheck + build + browser pass of the merge and
  split flows) is the reviewer's job** and remains the one
  unverified surface.
- Left as noticed (not changed): the frontend `BookDetailDto` does
  not name the server's `tags`/`identifiers` fields yet (guards
  tolerate the extras); the split "remaining" count can only see
  the caller's readable files, so it is stricter than the server's
  all-present-files count when a book also has present files in
  unreadable collections — the server 422 stays authoritative
  there, by design.

Next (this slice's remainder): a real-bundle browser pass of the
two new flows (login → duplicates merge → survivor; book split →
new book), then the still-open follow-ups: metadata-edit UI
(PATCH/bulk-edit relations), move/copy + delete book (server not
yet built), outbox retention + webhooks, and UI e2e.
## Phase 3 — jscpd dedup, server+auth scope (pure refactor, `opencode/dedup`)

`jscpd` became a gate (`lgl-gates`: `jscpd crates --min-lines 10
--min-tokens 50 --threshold 5`). Baseline on main was
124 clones / 1,768 duplicated lines (6.14%) workspace-wide, of which
76 clones / 1,056 lines (7.68%) in this slice's scope
(`crates/server` minus `opds*`, plus `crates/auth`). This slice
eliminates every clone inside the scope by extracting shared
helpers — no behaviour, API, dependency, or spec change
(`openapi.json` is byte-identical before/after, verified by diff;
`CONTRACT_MAP` unchanged).

| Surface | Sharing |
|---|---|
| Production auth/query (`session.rs` + `errors.rs`) | `authenticated_db` (cookie/bearer + db in one step), `authenticated_writer` / `authenticated_writer_db` (write scope ± db), `authenticated_page` (auth → pagination → db for the `BookListQuery` listings, same order), `db_ref`, `query_params` + `json_body` (uniform 400 `invalid_input` extractor failures). Adopted by `collections`, `book_detail`, `cover`, `shelves`, `shelf_books`, `bulk_edit`, `merge`, `split`, `edit`, `books`, `listings`, `download`, `events`. The listings→`opds_acquisition` cross-boundary clone disappears on this side |
| Production detail builder (`book_detail.rs`) | `detail_response` (files + `detail_relations` + `BookDetailDto`) shared by `GET` detail and `PATCH` (per-handler file-lookup log message preserved via a parameter) |
| Production book mapping (`books.rs` / `search.rs`) | `list_books` maps through `book_dto` (was an inline copy); `search_hit_dto` builds the core via a destructured `BookDto` then `SearchHitDto` (FTS rank/snippet) |
| Production DTOs (`dto_books.rs` / `dto_search.rs`) | `book_core_struct!` macro defines the 10 shared book fields once; `BookDto`, `BookDetailDto`, `SearchHitDto` invoke it with their own suffix fields (file-name docs/examples and trailing fields unchanged, so serde order + OpenAPI schema unchanged) |
| Production stream (`channel_stream.rs`+, `download.rs` / `events.rs`) | One `ChannelStream<E>` mpsc `Stream` impl shared by the download fd chunks and the SSE frames |
| `crates/auth` | `DbAuthz::access_allows` behind `can_read_collection` / `can_write_collection` (scope, admin, grant) |
| Test client consolidation (`test_support.rs` + `contract_client.rs` + `test_extra.rs` + `test_build.rs`) | One canonical `on_req`/`oneshot` request builder (incl. raw-`Authorization` `send_with_authorization`); `contract_client::*` delegates to it; `test_extra::get_with_raw_auth` delegates to it; shared `events_response` + `sse_text(stop_on)` behind both SSE readers (contract reader keeps its status/content-type asserts + stop-on-`book.metadata_edited`); `frontend_tests` own mini-client replaced by the same helpers |
| Test fixtures (`test_library.rs`, `test_files.rs`, `test_matrix.rs`, `contract_fixtures.rs`) | `seed_library_users` + `two_private_collections` + `alice_bob_cookies` shared by all five two-user fixtures (roots/levels stay per-fixture); `contract_fixtures` re-exports the shared app/user/token/byte builders and delegates, keeping the contract `Fx` shape |
| Test builders (`test_extra.rs` / `test_build.rs` / `contract_http.rs`++) | `get_json` / `search_json` / `assert_single_hit` (app + contract search), `assert_problem_title`, `add_zebra_nights`, `second_present_file`, `add_to_shelf` / `delete_expect` (shelves/split), `post_json_value` / `download_expect` / `download_file`, `login_request`, `create_shelf` (contract + batch + `make_shelf`), `lock_book`, `send_json_ok` / `send_json_problem` / `patch_ok` / `patch_problem` / `opds_collection_text` (new `contract_http.rs`, split from `contract_spec.rs` to stay under the 250-line cap) |

### Verification

- 178 tests passing (suite's own lines): api 2, auth 7, calibre 6,
  cli 8, collfs 11, core 2, formats 13, jobs 4, scanner 20,
  server 92, storage 13 — counts identical to main (refactor only:
  every assertion still executes; `assert_single_hit`,
  `assert_problem_title`, `send_json_ok`/`problem`, and
  `sse_text` carry the same checks). Zero clippy warnings
  (`clippy --workspace --all-targets -- -D warnings`), fmt clean.
- `jscpd` scope (`crates/server` minus `opds*` + `crates/auth`,
  88 files): 76 clones / 1,056 duplicated lines (7.68%) → **0 clones
  / 0 lines (0.00%)**. Workspace `jscpd crates --min-lines 10
  --min-tokens 50 --threshold 5` (119 files): 124 clones / 1,768
  lines (6.14%) → **47 clones / 698 lines (2.47%), exit 0** — the
  remaining clones are all in the excluded crates/ignored files
  (`storage` ~1,000-line clones land with the `split-rest` slice;
  the two cross-boundary pairs `listings`↔`opds_acquisition` and
  `contract_files_tests`↔`opds_feed_tests` are gone on this side, so
  the parallel slice can drop its copies). No test was weakened or
  deleted; no `#[ignore]` added; the only new `#[allow]` is a
  `too_many_arguments` on the 8-arg contract helper with the same
  shape as the pre-existing test-client allows.
- `openapi.json` served by the built binary is byte-identical
  before/after (45,834 bytes, `cmp` clean); `CONTRACT_MAP`
  unchanged. No file over 250 lines in `crates/server` (verified);
  `crates/auth/src/lib.rs` stays 670 lines as on main (out of
  server-split scope; only its internal `can_read/write` pair was
  factored).
## Phase 3 — Storage split into small modules (pure refactor, `opencode/split-rest`)

`crates/storage/src/lib.rs` (5,231 lines) is now 44 `.rs` files, every
one ≤250 lines (largest: `storage_tests.rs` 248, `tx_split.rs` 221,
`rows.rs` 215). Public API unchanged (re-exports in `lib.rs`: `Db`,
`Tx`, `StorageError`/`db_err`/`new_uuid`, `fts_escape`, helpers,
rows). No behaviour, dependency, or API change; `#[allow]` count
identical to main (8, all `clippy::too_many_arguments` on the public
`Db`/`Tx` wrappers).

| Surface | Behaviour |
|---|---|
| Production | `lib.rs` is a thin crate root (mods + re-exports + `pub(crate) use error::db_err`); `error.rs` (`StorageError`/`db_err`/`new_uuid`), `db.rs` (`Db` + open/checkpoint/integrity), `collections`, `visible_books`/`visible_files`/`visible_in_collection`/`visible_subjects`, `search`/`search_facets`, `listings`, `book_read`, `shelves`/`shelf_books`, `users`/`access`, `books`/`relations`, `files`, `scan`, `fields`, `helpers`, rows (`rows`/`rows_book`/`rows2`), `outbox`/`job_queue`/`fts`, `tx` + `tx_books`/`tx_merge`/`tx_split`/`tx_relations`/`tx_files`/`tx_fill`/`tx_fields`. |
| `sql_fragments.rs` (dedup) | Shared consts `BOOK_AUTHORS_AGG`, `BOOK_META_JOINS`, `VIS_{ADMIN,NONADMIN,COLL_ADMIN,COLL_NONADMIN}`, `FIRST_FILE_{ADMIN,NONADMIN,COLL_ADMIN,COLL_NONADMIN}`, `MATCHED_{ADMIN,USER,RANK_ADMIN,RANK_USER}` composed into the 10 visible-book rows queries (`list`/`detail`/`in-collection`/`search`/`shelf` × admin+nonadmin) + the 8 facet CTEs, via two SELECT builders (`visible_book_rows_sql`, `visible_shelf_book_rows_sql`) for the 8 rows queries sharing one head. Fragments are byte-equivalent modulo whitespace (same tables/columns/`?` order); proven with `EXPLAIN QUERY PLAN` (see Verification). |
| `exec*.rs` (dedup) | 31 `Db`<->`Tx` statement-identical pairs factored into 30 `*_on` executor helpers (`ensure_author/series/tag/publisher/named_on`, `insert_book/get_book/update_book_metadata/patch_book_metadata_on`, `ensure_field_definition/count_book_authors/count_book_tags/has_field_value/identifier_exists/insert_field_value_on`, `upsert_asset/insert_identifier/link_author/link_tag/list_files_by_collection/mark_missing/refresh_file/set_file_hash_on`, `get_file/insert_file/update_file_format/set_file_present/find_present_by_hash/touch_file/update_file_paths_on`; the 31st pair shares `ensure_named_on` for author+series). `Db` methods acquire one pooled connection per call; `Tx` methods pass `&mut *self.tx`. Bind order unchanged (same `?` positions). The four many-arg impls take bundled `BookInsert`/`BookUpdate`/`BookPatch`/`FileInsert` param structs so the shared impls need no `#[allow]` (the 8 public-wrapper allows are kept as-is). |
| Tests | `storage_tests.rs` (9 tests) + `storage_tx_tests.rs` (4 tests), `#[cfg(test)] mod` in `lib.rs`; shared `test_db` (`pub(crate)`, setup only, no asserts moved). All 13 test names identical to main; every assertion untouched. |

### Verification

- 13 `lgl-storage` tests passing (suite's own line) — identical to
  main (pure move; no new or changed assertions). Full workspace
  `cargo test --workspace` green (178 passed, 0 failed: api 2,
  auth 7, calibre 6, cli 8, collfs 11, core 2, formats 13,
  jobs 4, scanner 20, server 92, storage 13).
- `cargo fmt --check` clean; `cargo clippy -p lgl-storage
  --all-targets -- -D warnings` zero warnings. (Workspace clippy is
  blocked by a later slice's file — `crates/cli/src/cli_tests2.rs`
  unused `root` ×2 — left untouched per scope; storage alone is
  green.)
- **EXPLAIN audit (scratch DB from the 5 migrations, old queries
  from `git show main:crates/storage/src/lib.rs`, new from
  `sql_fragments.rs` consts + builders; `?` bound to dummies
  identically on both sides): 19/19 pairs normalized-SQL-identical
  AND `EXPLAIN QUERY PLAN` identical — 6 rows + 4 totals
  (list/detail/in-collection × admin/nonadmin), 2 shelf, 2 search
  totals, 2 search rows, 2 facet CTEs (rows 3–15 per query).**
  Fragments occur 10× (authors/join), 4× (first-file), 1× (first-file
  per-collection), 5× (matched CTE per side: 1 search total + 4
  facets) in main, mapping 1:1 to the shared consts.
- `jscpd crates/storage --min-lines 10 --min-tokens 50`: rust
  **9.33% (31 clones, 488 lines, 1 file) → 2.19% total (11 clones,
  129 lines, 44 files; rust 1.91%)**; workspace
  `jscpd crates --threshold 5` at **4.71%** (102 clones), exit 0.

## Phase 3 — Merge button in library bulk bar + shelf-detail layout parity (frontend only) (landed, `opencode/merge-shelf-ui`)

Frontend-only dogfooding slice over the live merge/split backend
(`crates/*` untouched — owned by the parallel `opencode/split-rest2`
slice; this slice touches only `frontend/` + this file). No new
dependencies; reuses `displayTitle`, `h`/`errorBanner`/`infoBanner`
helpers and the existing styles (`.bulk-bar`, `.inline-form`, `.btn`/
`.btn-primary`/`.btn-danger`, `.muted`/`.card`/`.table`, `.check`
nowrap) — `style.css`, `package.json`, `package-lock.json` unchanged.

| Surface | Behaviour |
|---|---|
| Library bulk bar (`frontend/src/views/library.ts`, `buildBulkBar`) | "Merge" button (`btn`) next to "Add to shelf", enabled iff ≥2 books are selected (`mergeBtn.disabled = selected.size < 2` in `sync()`). Clicking snapshots the selection in page order (not click order) and opens the `panel` survivor picker: a radio list of exactly the selected books (first in page order checked by default, each label is a `.check` nowrap label whose text tracks the survivor) plus the confirm wording reused from `duplicates.ts` — `Merge N books into "X"? Authors and files are unioned, locked metadata wins, and the other N-1 books are hidden into the survivor.` — and Cancel / "Confirm merge" (`btn-danger`). Confirm calls the existing `ctx.api.mergeBooks(uuids, survivor)` once. Success clears the selection + unchecks the boxes, closes the panel, and banners `Merged N books into "X".` (no navigation — the page stays put; hidden losers disappear on the next render). Any problem (422 `not_editable` or otherwise) banners the problem detail and clears nothing: selection, checkboxes and the open panel stay for a retry, and there is no navigation. A checkbox/select-all change dismisses the open panel (stale-snapshot guard, same rule as duplicates); the shelf-picker change does not. Selection stays page-scoped (cleared on every `render()`). |
| Shelf detail (`frontend/src/views/shelves.ts`, `renderShelfDetail`) | Same layout as the library: grid mode shows book cards with covers (`.book-grid`, `coverImg`, authors/series/year/lang/rating sub-line via `displayTitle`); list mode shows table rows with the library's columns (checkbox, Title, Authors, Series, Year, Lang) plus a Remove column; same grid/list toggle control (`.view-toggle`, `Grid`/`List` with `aria-pressed`, `aria-label="Layout"`). Per-book Remove is kept in both modes (one button per card/row, same handler as before). New page-scoped bulk bar like the library (`.check` " Select all on page" with indeterminate state + live "N selected" count + "Remove selected"): there is no batch-remove endpoint, so it calls the existing `removeShelfBook` sequentially in page order; success clears the selection, re-renders the shelf, and banners `Removed N books from shelf.` via the existing `message` slot; errors banner the problem detail and keep the selection. The add-by-search form (`addForm`/`addResults`) is untouched. No shelf-to-shelf moves, no sharing (still no shelf-shares table). |

File-size note (AGENTS.md guideline): `library.ts` is now 440 lines
and `shelves.ts` 395 — the library bulk bar (exported-page plumbing
+ facets + pagination + survivor panel) is one cohesive responsibility
and splitting it would add cross-module wiring for no benefit;
`shelves.ts` stays just under the ~400 line the guideline flags.

### Verification

- Frontend build green on Node 26 (see `lgl-frontend`):
  `npm ci` (0 vulnerabilities) then `npm run build` — `tsc --noEmit`
  silent, `vite build` succeeds (`dist/index.html` + hashed
  `index-CJDNrTVL.css` + `index-V1svwmKD.js`, 37.29 kB).
- Rust side unchanged (`git diff crates/` empty), but the `lgl-gates`
  trio was still run on the final tree: `cargo fmt --check` clean,
  `cargo clippy --workspace --all-targets -- -D warnings` zero
  warnings, `cargo test --workspace` 178 passed / 0 failed
  (api 2, auth 7, calibre 6, cli 8, collfs 11, core 2,
  formats 13, jobs 4, scanner 20, server 92, storage 13).
- `jscpd crates frontend/src --silent --min-lines 10 --min-tokens 50
  --threshold 5` green (32 clones / 533 lines, 1.69%, exit 0);
  the 4 new clones are the intentionally mirrored library
  checkbox/card/row/sync snippets (the codebase already duplicates
  this pattern per view — `duplicates.ts`, `book.ts`, `library.ts`).

Next (this slice's remainder): a real-bundle browser pass of the two
new flows (login → library select ≥2 → survivor picker → Confirm
merge → banner stays on page; shelf grid/list toggle + Remove
selected), then the still-open follow-ups: metadata-edit UI
(PATCH/bulk-edit relations), move/copy + delete book (server not yet
built), outbox retention + webhooks, and UI e2e.

## Phase 3 — Auth/collfs splits (pure refactor, `opencode/split-rest` — slice 2 of 3)

Finished the `auth` + `collfs` splits carried as WIP in the
formats/calibre/scanner/cli slice: verified each module holds one
cohesive area (no further split/merge beyond the two collfs
fidelity fixes below), the `access_allows` dedup from `b151f40`
is byte-identical, and there is no behaviour/API/dependency change
(pure moves). `crates/auth/src/lib.rs` is the 67-line thin root
(error, constants, `expiry_after_days`, re-exports); `crates/collfs/src/lib.rs`
is the 192-line port root (types + trait + `open_collection`). Slice-3
scope (`api`/`core`/`jobs` tests) untouched — diff is collfs-only
plus this section.

| Surface | Behaviour |
|---|---|
| `auth` (7 files, 702 lines) | `lib.rs` (67) is the crate root; `authz.rs` (216) is `DbAuthz` — `authenticate` (session/token/basic) + `scope_allows` + `access_allows`/`can_read_collection`/`can_write_collection`/`can_manage_users` + readable/writable collections; `password.rs` (58) is low-level secret crypto (argon2id `hash_password`/`verify_password`/`dummy_hash`, `os_random`, `random_hex`/`sha256_hex` shared by session/token — kept together, not splintered); `session.rs` (54) 64-hex cookie secrets (mint/hash/prefix/expiries/create/delete); `token.rs` (31) `lgl_<hex>` bearer secrets (mint/match/split); `types.rs` (41) `Presented`/`Role`/`AuthnContext`; `auth_tests.rs` (235) tests. No file changed in this slice — verified as one-area-per-module as-is. |
| `collfs` (4 files, 899 lines) | `lib.rs` (192) port types (`RelativePath`, `FileMetadata`, `FsError`, `check_components`, `OpenedFile`) + `SecureCollectionFs` trait + `open_collection` dispatch + `mtime_ns_of`; `fs_linux.rs` (286) single merged Linux backend (`RustixCollectionFs`, one `openat2(RESOLVE_BENEATH)` per open; read/write pieces merged back — one backend, one module, justification: cohesive fd helpers + trait impl, under the ~400 guideline flag); `fs_fallback.rs` (219) non-Linux fallback; `collfs_tests.rs` (202) tests. This slice's only code changes: `fs_fallback.rs` dropped the split's duplicate `use std::path::{Path, PathBuf}` + unused top-level atomic import and restored the fallback module doc from main; `fs_linux.rs` tightened split-widened `pub(crate)` helpers/fields back to private (main parity — none are used cross-module); `lib.rs` restored the `open_collection` doc from main. |

### Verification

- 178 tests passing (suite's own lines) — identical to main, same
  test names: api 2, auth 7, calibre 6, cli 8, collfs 11, core 2,
  formats 13, jobs 4, scanner 20, server 92, storage 13. Pure moves
  (test-name sets diffed against `main` exactly; every assertion
  untouched).
- `cargo fmt --check` clean; `cargo clippy --workspace --all-targets
  -- -D warnings` zero warnings. `jscpd crates --min-lines 10
  --min-tokens 50 --threshold 5` green (26 clones / 438 lines,
  1.51%, exit 0) — the collfs `finish_open` pair is pre-existing
  (both backends shared that tail before the split), no NEW clone
  introduced by this slice.
- `access_allows`/`can_read_collection`/`can_write_collection`
  byte-identical to `b151f40` (diffed); `#[allow]` count identical
  to main (0 in both crates); public API identical (auth: 6 `pub
  fn`/`pub enum`/`pub struct` + 2 `pub const` sets match; collfs:
  same `pub use` re-exports `RustixCollectionFs`/`FallbackCollectionFs`);
  `crates/auth/Cargo.toml` + `crates/collfs/Cargo.toml` unchanged
  (no dependency change).

## Phase 3 — Api/core/jobs test splits (pure refactor, `opencode/split-rest` — slice 3 of 3)

Finished the `api`/`core`/`jobs` test splits carried as WIP in the
formats/calibre/scanner/cli slice (`cc5fafd`): verified each is a
pure test move — inline `mod tests` out of `lib.rs` into the
`src/<name>_tests.rs` file declared as `#[cfg(test)] mod
<name>_tests;` in `lib.rs`, per the AGENTS.md test-placement rule.
No test file needed a change in this slice (the WIP moves were
already verbatim), and the production diff versus this slice's
starting HEAD is empty (`git diff HEAD -- crates/api/src/lib.rs
crates/core/src/lib.rs crates/jobs/src/lib.rs` prints nothing);
auth/collfs/formats/calibre/scanner/cli/frontend/server/storage
untouched.

| Surface | Behaviour |
|---|---|
| `api` (2 files, 98 lines) | `lib.rs` (73) production only (`Health`/`ApiError`/`ProblemDetails`); `api_tests.rs` (25) tests. |
| `core` (3 files, 218 lines) | `lib.rs` (90) production only (`Actor`/`ExecutionContext`/`AccessLevel`/`CoreError`/`Versioned` + `domain` re-exports); `domain.rs` (108) unchanged; `core_tests.rs` (20) tests. |
| `jobs` (2 files, 306 lines) | `lib.rs` (204) production only (`JobState`/`JobKind`/`idempotency_key` + lease `Worker`); `jobs_tests.rs` (102) tests. |

### Verification

- 178 tests passing (suite's own lines) — identical to main, same
  test names: api 2, auth 7, calibre 6, cli 8, collfs 11, core 2,
  formats 13, jobs 4, scanner 20, server 92, storage 13. Pure moves
  (test-name sets diffed against `main` exactly). Assertion
  integrity: extracted each crate's inline `mod tests` from
  `3bc0451` and the new `*_tests.rs`, stripped only the import
  lines (`super::*` → `crate::{...}`/`crate::*` + `uuid::Uuid` in
  core) and whitespace-normalized — **all three crates are token-
  identical** (api 2 tests / 12 `assert*` sites, core 2 / 2, jobs
  4 / 12; 0 `#[ignore]` added, no test weakened, deleted, or
  renamed). No test-helper extraction in this slice — the jobs
  handlers/`test_db` fixture moved verbatim with the tests.
- Production parity: each `lib.rs` minus its `#[cfg(test)] mod`
  declaration is byte-identical to `3bc0451`; versus `main` the
  only `lib.rs` change is that declaration (`mod tests` → `mod
  api_tests`/`core_tests`/`jobs_tests`); `#[allow]` count identical
  to main (api 0, core 0, jobs 1 — `async_fn_in_trait`, unchanged
  in place); `crates/{api,core,jobs}/Cargo.toml` unchanged (no
  dependency change).
- `cargo fmt --check` clean; `cargo clippy --workspace
  --all-targets -- -D warnings` zero warnings.
  `jscpd crates --min-lines 10 --min-tokens 50 --threshold 5`
  green (26 clones / 438 lines, 1.51%, exit 0) — no clone in
  `crates/api`, `crates/core`, or `crates/jobs`; the 26 are the
  same pre-existing pairs as slice 2.

Next: orchestrator merge of `opencode/split-rest` (all crate
splits complete on this branch after slices 1–3); the standing
queue after that is collection sharing over HTTP + Share dialog,
move/copy between collections, outbox retention + webhooks, and UI
e2e (see "Next — consolidated" above).


## Polish P1 — shell + bulk bars + empty states (2026-12-13, `hermes/polish-p1-shell-bulk`)

Owner reprioritization: sharing deferred indefinitely, polish first,
then admin UI. First polish slice, done locally with browser
verification (Chromium against a scratch instance: 5-book fixture
library, admin + reader users):

- Topbar stays a single row at every width (`nowrap`, nav scrolls
  horizontally, user area pinned right); active nav gets an
  underline in addition to bold. Narrow-width topbar padding/brand
  tightening under 700px.
- Button system: `:disabled` keeps 0.55 opacity and now shows
  `not-allowed`; searchbar stretches so input/button heights match.
- Bulk bars (library + book detail): shelf `<select>` gets a visible
  `Shelf` label and a `Choose shelf…` placeholder; with zero shelves
  the picker + Add leave the bar and a `help-block` below it links
  to `/shelves` instead of the old inline `muted` text. Book-detail
  Add stays disabled until a shelf is chosen (plus an empty-value
  guard in the handler).
- `emptyState()` is now a centered `.empty-state` block instead of
  a bare muted paragraph (library, shelves, shelf detail).

Verification: `tsc --noEmit` clean, `vite build` green; browser
walk: login, library (both no-shelf help and populated picker),
shelf create, book detail, collections/shelves/duplicates/missing.
No Rust touched — cargo suite untouched (still 178/178 on `main`).

Next: P2 (loading/error/empty consistency across views,
collections table actions) then admin UI slices (users, jobs/scans,
collections management) per the reordered queue above.

## Polish P2 + rescan trigger (2026-12-13, `opencode/polish-p2*` + rescan)

- P2a collections table actions, P2b shelves, P2c missing/duplicates
  loading/empty consistency (2-line loading-clear fix included).
- `POST /api/v1/collections/{name}/scan` + Rescan button on the
  collections view; live browser proof (5 books, generation 1).
- Gates green (179/0 at the time), `jscpd` under 5%, banner verified live.

## MOBI title fix (2026-12-13, `opencode/mobi-title-fix`)

- Root cause: EXTH walk read binary as text (blank titles); fixed walk +
  blank-sanitize. `lgl inspect` + browser verified against
  `Diary of a Wimpy Kid` sample. Merged `493b37f`.

## Hostile-input / fuzz program (2026-12-13, `opencode/fuzz-*`)

- `cargo-fuzz`-style hostile rounds over formats, API, scanner + leftovers.
  Ratified limits: plain-text fields 8192 chars (descriptions 65536),
  username/password 64 chars (identical 401 either way), scan max depth 32
  (skip-with-warning), warnings cap 50 + summary. Machine-owned data is
  normalized (strip controls + truncate); human-typed input is rejected
  (400). Calibre S1 via `clean_text_field`/`clean_description`.
- Suite grew to ~238 tests; `main` green throughout.

## Admin UI (2026-12-13/14, `opencode/users-admin-*`, `jobs-admin-1`, `jobs-2-worker`, `coll-mgmt-*`)

- Users: list/create/disable, password reset, session list + revoke
  (revoke-own → login proven live). Jobs: admin list/detail/cancel +
  server background worker + async scan enqueue + admin poll UI.
- Collections: private-collection creation + delete/unregister
  (scan-lock held for delete duration) + Rescan. All contract-tested,
  browser-verified, merged.
- Standing follow-ups (not done): non-admin job-progress reads need an
  `initiator_user_id` migration; collection sharing deferred indefinitely
  (CLI-only, owner decision 2026-12-13).

## Metadata edit UI + null-clear fix (2026-12-14, `opencode/edit-ui-*`, `opencode/null-clear-fix`)

- Single-book "Edit metadata" form (`editable` flag on `BookDetailDto`)
  + bulk edit panel on the library bulk bar (same fields, same null/[] mapping).
- Real bug found post-merge: serde collapsed JSON `null` into absent, so
  scalar Clear silently kept the old value. Fixed with a tri-state
  `Option<Option<T>>` deserializer (`opt_opt`); no handler changes needed
  (consumers were already tri-state-correct). Proven live:
  `'HarperCollins Publishers'` → PATCH `{"publisher": null}` → 200 → `None`.
- 266/0 at merge; browser-verified (edit persisted across reload).

## Move/copy between collections (2026-12-14, `opencode/move-1-transfer`, `move-2-physical`, `move-3-ui`)

- `POST /api/v1/books/move` `{book_uuids, dest_collection, mode}` →
  202 `{job_id}` (one `move_files` job per request, server worker).
  Modes: `transfer` (row reassignment only, overlapping roots;
  anti-resurrection via `0006_file_transferred_marker` column + scan
  skip rule, proven: rescan adds 0), `physical` (hash-verified copy +
  commit-then-delete; crash window covered by the transfer marker),
  `copy` (same pipeline minus source delete; rescans create no dupes).
- Auth: read source + write dest, invisible==nonexistent, writer-only
  paths 422-consistent. Destination dedup joins on exact content-hash.
- UI: shared Move/Copy panel on book detail + library bulk bar (mode
  radio with plan semantics, 202 → poll → success banner; selection kept
  on failure; non-admin writers see queued-only — initiator scoping still
  open, see above). Browser-proven incl. the negative (physical out of a
  readonly collection refused, banner + selection kept).
- 291/0 at merge.

## Outbox retention (2026-12-14, `opencode/outbox-retention`)

- `prune_outbox(older_than_days)`: deletes rows older than
  `outbox_retention_days` (default 30, TOML + `LGL_` env) keeping the
  newest row (max-id cursors stay valid) and never touching claimed rows.
  Hourly from the server worker loop. Stale SSE cursors unaffected
  (gap-tolerant range scan). Webhooks stay on ice (owner decision).
- 273/0 at merge.

## UI end-to-end suite (2026-12-14, `opencode/ui-e2e-1`)

- Vendored `webapp-testing` skill project-local (`.opencode/skills/`);
  no worker restart needed. Worker box can now run real browsers without
  sudo (user-space Node + Chromium headless shell + `apt-get download`
  system libs into `~/.local`).
- `frontend/e2e/` (Playwright, chromium headless shell, serial): login
  ± wrong password, bulk edit, move copy, shelves, users admin
  (create/disable/revoke + real invalidation), jobs view, SSE visibility,
  SSE consume — 11 specs, retries:0, green on both boxes (suite is
  portable; only requires the pinned browser rev per the README).
- 298/0 + 11 e2e at merge.

## SSE hardening + live views (2026-12-14, `opencode/sse-caps-1`, `sse-visibility-1`, `sse-consume-1`)

- Caps: global 64 + per-user 8 concurrent streams (config + env),
  over-cap → 429 problem-details + `Retry-After: 5`. RAII guard in
  `state.rs` (every exit path releases; counters return to baseline —
  leak-tested). Poll model, 30-min lifetime, per-poll revocation
  re-check unchanged.
- Client: the frontend never opened `/events` before — new `sse.ts`
  `SseClient` (fetch + explicit `Last-Event-ID`, since native
  EventSource can't set headers) with hidden-tab close + replay
  reconnect (single backoff path, toggle-guard, 401 stops, 429 honors
  Retry-After). Surfaced as `window lgl:sse-event`.
- Views consume it: library/jobs/shelves/collections re-fetch on
  relevant topics (300ms shared debounce, silent, selection + open
  forms preserved/deferred per view; jobs 5s poll kept as fallback).
  Two-context e2e + live two-tab browser proof (edit elsewhere appears
  without reload). First live event delivery in app history.
- 298/0 + 11 e2e at merge.

## Next — consolidated (2026-12-16, supersedes 2026-12-14)

Done since the 2026-12-14 note: initiator-scoped job reads
(`initiator_user_id` migration, `opencode/jobs-initiator-1`),
server-emitted shelf topics (`opencode/shelf-sse-1`), isolated-origin
reader (`reader-1`/`reader-2`), OPDS audit (`opencode/opds-1`),
uploads + watched folder (`opencode/upload-1`), merge-suggestion queue
(`opencode/suggest-1`), OpenAPI closed loop — checked-in canonical
`docs/openapi.json`, full 3.1 validity, router→spec coverage, CI drift
job (`opencode/openapi-spec-1` + the CI-drift job commit `27c3084`), Schemathesis API
fuzzing + libFuzzer groundwork (`opencode/schemathesis-1`).
Workspace total **425 tests, 0 failures** (server 275) + **30/30**
Playwright green; main as of `adf72e1`.
Outstanding: stateful Schemathesis (create-then-use links so the
200-paths fuzz currently 404-heavy), periodic nightly fuzz CI (workflow
+ corpus persistence — smoke commands in `fuzz/README.md`),
Phase 4 remaining (remaining metadata providers Hardcover/ISBNDB/Google,
webhooks on ice, MOBI/AZW3 on-demand conversion as a later plugin,
subprocess parser isolation deferred until fuzzing/field experience
warrants), Phase 5 plugins/OIDC/Postgres
(see implementation-plan §§12–15).

## EgressGuard (2026-12-14, `opencode/egress-1`)

- SSRF-safe outbound fetch in `crates/server/src/egress.rs` (server crate,
  no new crate): resolve every A/AAAA, refuse if ANY is
  loopback/private/link-local/reserved/multicast/unspecified or a
  cloud-metadata address (169.254.169.254, 100.100.100.100,
  fd00:ec2::254, NAT64/discard too), connect to pinned validated IP,
  redirects off by default (3xx → `RedirectRefused` naming Location;
  per-hop re-validation hook built, max 5), header 16KiB cap, caller
  timeout + body-size cap.
- Failure taxonomy: `RefusedTarget` (Display exactly "egress: target
  address refused" — no resolved IPs leaked), timeout, over-cap,
  redirect-refused, non-2xx. No variant echoes the body.
- TLS prerequisite for providers (HTTPS-only OL): SNI = original
  hostname, cert verified against it, TCP to pinned IP (`webpki-roots`
  bundled roots over system roots; `rcgen` dev-only for the test
  self-signed CA, `#[cfg(test)]` trust anchor only). Refused targets
  refused BEFORE any handshake.
- 319/0 at merge (21 per-rule socket tests, no new prod deps besides
  the TLS stack, no wiremock).

## Open Library provider + match-and-merge UI (2026-12-14, `opencode/provider-ol-1`, `provider-ui-1`)

- `GET /api/v1/books/{uuid}/provider-candidates` (writer-only, mirrors
  metadata-edit authz: bearer needs `write` scope; invisible → 404,
  read-only → 403; unknown `provider` → 422 listing `["openlibrary"]`
  — the multi-provider extension point; egress failure → generic 502
  `provider_unavailable`, never echoed). No DB writes.
- Adapter (`providers/openlibrary.rs`): ISBN branch
  (`/isbn/{isbn}.json`, 404 → empty list, hops re-validated) else
  `/search.json?q={title author}&limit=5`. Defensive parsing (unknown
  ignored, one bad record skipped). Limits: 10s total, 1MiB cap.
- UI: "Match metadata" on book detail (same `editable` gate as Edit),
  per-field "Use" picks across candidates (first checked wins per
  field, stated in panel copy), single all-or-nothing PATCH via the
  tri-state path. Year applicable (pubdate free-text `"2008"`); ISBN
  reference-only (no identifier editing invented). Suggest-only —
  nothing auto-applies. 502 → errorBanner + Retry; failure keeps picks.
- E2E: browser-stubbed candidates GET (server-side mirror impossible
  without a Rust change — `#[cfg(test)]`-only base override), real
  PATCH to the real backend. Suite 337/0 + 15 e2e at merge; live
  Open Library query proven (Clean Code via ISBN + title/author).

## Phase 4 Reader slice 1 — inline content + sandboxed placeholder (2026-12-14, `opencode/reader-1`)

- Backend `GET /api/v1/books/{uuid}/files/{file_id}/content` (`content.rs`):
  same per-file read as download (shared `open_visible_book_file` in
  `download.rs` — one descriptor-relative open, sniff head from the
  same fd, stream the opened snapshot, never re-open by path), sniffed
  MIME (EPUB/MOBI/octet-stream), bare `Content-Disposition: inline`
  (no filename leak), `Content-Length`, `nosniff`,
  `Content-Security-Policy: default-src 'none'; sandbox`, and
  `Accept-Ranges: bytes` reserved. No `Range` in slice 1 (whole-file
  stream; slice-2 TODO in `content.rs`). Invisible/nonexistent is the
  byte-identical 404, unauthenticated 401, missing-on-disk 503.
  Global CSP layer is now `if_not_present` so this sandbox policy
  survives (every other handler sets no CSP and still gets the app
  default).
- `GET /api/v1/reader-config` (`reader.rs` + `dto_reader.rs`,
  authenticated any-scope, no secrets): `{reader_base_url,
  mode: "isolated"|"dev-fallback"}` from the wired config value
  (`AppState::with_reader_base_url`; normalised: trimmed, trailing
  slash stripped, non-`http(s)` fails closed to dev-fallback).
- Frontend: `/reader/{uuid}?file={id}` (`views/reader.ts` + route in
  `main.ts`); book detail gets a "Read {file}" link per file row.
  Isolated mode frames `{reader_base_url}/reader?book=&file=`, dev
  fallback frames `/reader-frame.html` (`frontend/public/`) with a
  `console.warn` deprecation. Sandbox is `allow-scripts` ONLY.
  Parent fetches content same-origin, then postMessages
  `{type:'lgl:book', mime, title, buffer}`; the placeholder frame
  (classic script, text-node rendering) shows title / MIME /
  `N bytes` / "Reader placeholder — epub.js lands in slice 2".
  Unauth → login with `next`, 404 → "Book not found", non-ebook MIME
  → error banner, fetch failure → errorBanner + Retry.
- Sandbox findings (proved live, documented in code): a
  `allow-scripts`-only iframe has an opaque origin, so (a) postMessage
  must use `"*"` (a specific targetOrigin is dropped) — mitigated by
  the frame accepting only `event.source === window.parent` and the
  payload carrying book bytes only, no credentials; (b) module
  scripts are CORS-blocked from opaque origins under deny-by-default,
  so the frame script is classic; (c) the app's
  `frame-ancestors 'none'` default would block the frame page itself,
  so `frontend.rs` serves it with `frame-ancestors 'self'` (the one
  frameable embedded page).
- Verification: 346 tests passing (api 2, auth 7, calibre 10, cli 8,
  collfs 15, core 2, formats 42, jobs 4, scanner 35, server 202,
  storage 19; +9 server tests this slice); `cargo fmt --check`,
  `cargo clippy --workspace --all-targets -- -D warnings`, `jscpd`
  2.44% (exit 0), `npm run typecheck` + `npm run build` green.
  Playwright `reader-view.spec.ts` 2/2 (placeholder mime/size +
  sandbox flags, 404 path; content GET browser-stubbed — server
  legs proven Rust-side against real on-disk EPUBs in
  `content_tests`/`content_contract`). Live curl: login →
  `reader-config {"reader_base_url":null,"mode":"dev-fallback"}` →
  content 200 `application/epub+zip` `inline` CSP-sandboxed 1538-byte
  body (PK magic) → download still `attachment` → unauth 401s →
  404 `not_found` → `/reader-frame.html` frameable-by-self →
  OpenAPI lists both new paths.
- Next slice: isolated-origin delivery + epub.js (serve the real
  reader app at `reader_base_url` with no app cookies, EPUB CSP
  `img-src/media-src/font-src` self-only, scripts in EPUB content
  stripped/blocked; implement HTTP `Range` 206/416 on the content
  endpoint; parent postMessage source-check on the isolated reader;
  progress sync later).

## Phase 4 Reader slice 2 — isolated origin + epub.js + Range (2026-12-14, `opencode/reader-2`)

- **Range on `GET /api/v1/books/{uuid}/files/{file_id}/content`**
  (`content.rs` + `errors.rs::range_not_satisfiable`, `parse_single_range`):
  single byte-ranges (`bytes=start-end`, `bytes=start-`,
  `bytes=-suffix`) → `206` with `Content-Range: bytes start-end/total`
  + slice `Content-Length` + `Accept-Ranges: bytes`, streamed by
  `seek`-ing the already-opened fd (never re-opened; sniff head read
  from the same fd first). Invalid/unsatisfiable (bad unit, `start >
  end`, `start >= total`, `-0`, empty, overflow) and *multi-range*
  (any comma, no `multipart/byteranges` — documented in the OpenAPI
  description) → `416` `problem+json` `range_not_satisfiable` with
  `Content-Range: bytes */total` + `Accept-Ranges`. No `Range` is `200`
  whole-file. Authz runs first (`401`/`404` outrank `416`; missing
  on-disk stays `503`). Download (`/download`) never reads `Range`
  (always `200` whole-file).
- **Isolated origin — Host-header routing, one listener**
  (`reader_origin.rs`, guard middleware in `app.rs`, Host-aware
  `frontend::fallback`): the `Host` header vs the normalised
  `reader_base_url` authority decides the origin. Different host
  strings are different browser origins *and* different cookie
  partitions (cookies ignore ports), so the app session cookie is
  never sent to, nor set for, the reader host (no `Set-Cookie` on any
  reader response; `/api/*` on the reader host is the identical `404`
  without CORS — the reader origin carries no privileged API).
  The reader host serves only the epub.js document (`/reader`,
  `/reader.html`) + hashed assets (`/assets/*`); the app host never
  serves the reader document (`/reader*` → SPA index there). Reader
  CSP: `default-src 'self'; img-src/media-src/font-src 'self' blob:`
  (`data:` for fonts), `script-src 'self'`, `style-src 'self'
  'unsafe-inline'` (epub.js book styles), `frame-ancestors` =
  `base_url` origin when configured else `'self'` (documented
  same-config fallback — set `base_url` for cross-host), plus
  `base-uri 'self'`, `form-action 'none'`, `connect-src 'none'`.
  Legacy `X-Frame-Options` is `ALLOW-FROM <app-origin>` / `SAMEORIGIN`
  (global layer switched `overriding` → `if_not_present` so reader
  responses keep their framing policy; the app default `DENY` is
  unchanged elsewhere). Static bundle responses carry
  `Access-Control-Allow-Origin: *` (ES modules from the opaque
  sandbox need CORS; the bundle is public static with no credentials,
  `/api/*` stays `404` without CORS). `AppState::base_url` is now
  wired (`main.rs` + `with_base_url`) for the `frame-ancestors`
  value; app CSP is built per-process as
  `default-src 'self'; frame-ancestors 'none'; frame-src 'self'
  <reader-origin>` so the app page may embed the cross-origin
  reader iframe.
- **Bytes: parent `postMessage`, whole file (Slice 1 contract kept,
  documented choice).** No single-use token table (nothing to expire,
  revoke, store, or log; the reader origin stays credential-free and
  the parent already holds the session). Tradeoff noted: the whole
  EPUB is buffered in the parent and cloned into the iframe (one
  `ArrayBuffer`, no chunking — chunking would add assembly state
  without removing the buffering); `Range` on `/content` is the escape
  hatch for a later direct-fetch design. The reader accepts only
  `event.source === window.parent` messages (opaque-origin sandbox,
  so origin-string checks cannot work).
- **epub.js bundled (`epubjs@0.3.93` pinned, no CDN) as a second Vite
  entry** (`vite.config.ts` `rollupOptions.input {main, reader}`,
  `reader.html` + `src/reader_main.ts` + `src/reader.css`): the reader
  chunk (354 kB) is code-split from the app bundle (73 kB, no epub.js
  leak). The reader uses epub.js `InlineView` (deep import
  `epubjs/src/managers/views/inline.js`) with TOC (from
  `book.loaded.navigation`), prev/next (`rendition.prev/next`),
  close (`postMessage {type:'lgl:close'}` → parent navigates back to
  the book page after a source check), and graceful text errors
  (MOBI is download-only; corrupt EPUBs end in `Could not open this
  EPUB.` via the `openFailed` event + 15 s timeout race, because
  epub.js `ready` never settles on archive failure alone). No
  `innerHTML` in the reader code (text nodes only; epub.js handles
  sanitisation). The default iframe views cannot paginate under the
  required `allow-scripts`-only sandbox (nested `srcdoc`/blob frames
  get fresh opaque origins: `contentDocument` is null, rendition
  stuck hidden at 0x0) — documented in `reader_main.ts`. Book-detail
  "Read" links are unchanged; the parent's view (`views/reader.ts`)
  auto-selects isolated vs dev-fallback from `reader-config` and now
  also listens for `lgl:close`.
- **Fixture validity (`scripts/make-epub.py`):** nav is now valid
  EPUB3 (`<nav epub:type="toc">` — epub.js requires the type to list
  any TOC) and chapters carry a `<head><title>` (epub.js head hooks
  for base/canonical/identifier otherwise throw `No Element
  Provided`). The scanner/formats parser is lenient about both, so
  no Rust fixture changed.

### Verification

- 354 tests passing (suite's own lines): api 2, auth 7, calibre 10,
  cli 8, collfs 15, core 2, formats 42, jobs 4, scanner 35,
  server 210 (202 existing + 8 new: 4 `content_range_tests`
  (byte-exact slices, suffix/open-ended, 416 set, authz-first +
  download-ignores-Range) + 3 `reader_origin_tests` (authority/host
  matching, reader CSP + no-cookie, API-blocked + app-unaffected)
  + 1 `content_range_contract` (206/416 declared + download
  unchanged)), storage 19; zero clippy warnings
  (`clippy --workspace --all-targets -- -D warnings`), `cargo fmt
  --check` clean, `jscpd crates frontend/src --silent --min-lines
  10 --min-tokens 50 --threshold 5` green (81 clones / 1224 lines,
  2.39%, exit 0). `npm run typecheck` + `npm run build` green
  (`dist/index.html` + `dist/reader.html`, reader chunk
  `reader-*.js` 359 kB with epub.js; main chunk unchanged at
  73 kB — no epub.js in the app bundle).
- Playwright `reader-view.spec.ts` 5/5 (placeholder mime/size + sandbox
  (reader-config stubbed to dev-fallback), 404 path, isolated epub.js
  TOC/title + `alpha-marker` page text + close navigation with real
  server bytes, Range 206/416/200 via `fetch` in the browser context
  (PK magic `50 4b 03 04`, `Content-Range`/`Content-Length` asserted),
  graceful-error path with stubbed garbage bytes); full suite 21/21
  green (boot now configures `reader_base_url=http://localhost:PORT`
  + `base_url=http://127.0.0.1:PORT`, so isolated tests exercise the
  real Host-routing server).
- Live curl (boot-seeded EPUB, loopback): `Range: bytes=0-99` →
  `206 Partial Content`, `content-range: bytes 0-99/1709`,
  `content-length: 100`, slice bytes `50 4b 03 04` (PK) and
  `cmp`-identical to `whole[0..100]`; unsatisfiable
  `Range: bytes=999999999-` → `416` `problem+json`
  `{"title":"range_not_satisfiable","status":416,...}` with
  `content-range: bytes */1709`; no-Range → `200` whole file
  (1709 bytes). Reader origin (`Host: localhost:PORT`
  `/reader?book=…&file=1`): `200 text/html`, reader CSP with
  `img-src 'self' blob:` + `frame-ancestors http://127.0.0.1:PORT`,
  `X-Frame-Options: ALLOW-FROM …`, `Access-Control-Allow-Origin:
  *` on the bundle, no `Set-Cookie`; `/api/v1/reader-config` on the
  reader host → `404 not_found` with reader CSP and no `Set-Cookie`.
- File-size note: `reader_origin.rs` is 318 lines (one cohesive
  responsibility — host matching + CSP + fallback — kept whole per
  the AGENTS.md guideline, under the 400-line flag); `app.rs` is
  307 lines (thin router + the Host-guard closure).
- Next slice (Phase 4 order per plan §12): progress/sync UI
  (KOReader/Kobo-compatible `user_book_state` progress API + reader
  position reporting), then OPDS audit follow-ups, then managed
  uploads + watched import folder (quarantine flow §11).
  Webhooks stay on ice (owner decision).

## Phase 4 Progress sync — reading position + rating (2026-12-14, `opencode/progress-1`)

- **Backend `GET|PUT /api/v1/books/{uuid}/progress`** (`progress.rs`
  + `dto_progress.rs`, storage `ProgressData`): per-user
  `user_book_state` (rating column + versioned `progress_json`
  `{"v":1, file_id/file_uuid, cfi, percent, page, position_hex}`).
  GET (read scope) is 200 with every optional field `null` when
  never read — visibility is the only 404 (identical
  invisible/nonexistent/hidden, outranking 400). PUT (write scope,
  same as shelves/edit — read bearer is the identical 401) is a
  partial merge, last-writer-wins on the server clock: absent
  keeps, explicit `null` clears, a value sets; empty `{}` returns
  current without a write. `percent` is **0..=100** (the existing
  seed scale — `{"percent":90}` etc. — and KOReader `percent` /
  Kobo `percentRead`); out-of-range is 400 `invalid_input` (never
  clamped). `rating` is **0..=10**, mirroring `source_rating`
  (user rating lives only in `user_book_state`, never mixed with
  the imported global). `page` (1..=100000, KOReader page),
  `cfi` ≤2048 (Kobo locator), `position_hex` ≤512 opaque verbatim.
  `file_id`/`file_uuid` annotate the file read — either must name
  a `book_files` row of this book, else 400; both spellings are
  stored when annotated, so split's file-following rule is
  unchanged. `updated_at` is always server time; repeated
  identical PUTs store the same position.
- **Display fields on every book-carrying DTO** (`dto_books.rs` +
  `dto_search.rs`): `user_rating`, `progress_percent`,
  `progress_updated_at` (post-filter in-memory merge via
  `progress_by_uuid` — list, search, detail, shelf; one extra
  query per page, no existence leak). Contract map + OpenAPI
  declared for both verbs.
- **Frontend:** reader posts `lgl:progress` on `relocated` + a 30 s
  heartbeat + before close; the parent throttles to one PUT per
  3 s (trailing flush, keepalive `beforeunload`) and restores via
  `lgl:book` `cfi` (file-annotated only). Detail shows `X% read ·
  Last read …` + Your-rating UI (0..=10, save/clear through the
  partial PUT); library cards/rows show the percent. epub.js
  0.3.93 findings documented in `reader_main.ts`: the InlineView
  `relocated` path throws (`s.width is not a function`, no
  `width()`/`height()`/`offset()`), so chapter positions come
  from `displayed`'s spine section as the chapter-start CFI
  (`epubcfi(<cfiBase>!/4/2)`); a second `rendition.display(cfi)`
  hangs (already-visible branch), so restore scrolls via
  `getRange` + `scrollIntoView`.

### Verification

- 362 tests passing (suite's own lines): api 2, auth 7, calibre 10,
  cli 8, collfs 15, core 2, formats 42, jobs 4, scanner 35,
  server 217 (210 existing + 7 new: 6 `progress_tests` (empty-GET +
  roundtrip + idempotent, partial-merge preserve/clear, 400 set
  incl. foreign file, identical-404 + 401, cross-user isolation +
  bearer scopes, display fields) + 1 `progress_contract`), storage
  20 (19 + 1 `progress_roundtrip_and_fail_closed_parse`); zero
  clippy warnings, `cargo fmt --check` clean, `jscpd` green
  (86 clones / 2.41%, exit 0). `npm run typecheck` + `npm run build`
  green (main 76 kB — no epub.js leak; reader 360 kB).
- Playwright `progress-sync.spec.ts` 5/5 (PUT→GET roundtrip
  persists across reload, cross-user isolation via two browser
  contexts, 400 set incl. boundaries, detail `55% read` + rating
  persists across reload with partial-merge check, reader reports
  a real CFI through route-capture + real backend and restores it
  on reopen); full suite 25/25 green.
- Live curl (seeded EPUB, loopback): empty GET `200` all-null →
  `PUT {"file_id":1,"cfi":"epubcfi(/6/4!/4/2:0)","percent":42.5,…}`
  → `200` with `file_uuid` + server `updated_at` → GET roundtrip
  identical → detail carries `{user_rating:8, progress_percent:42.5}`
  → `PUT {"percent":150}` + `{"file_id":999999}` → `400`
  `invalid_input` → unauth → `401` → nonexistent → `404
  not_found`.
- File-size note: `progress.rs` is 376 lines (handlers +
  validation + merge + display-attach + file-resolve in one
  cohesive module, under the 400-line flag); `progress_tests.rs`
  is 409 lines (shared-fixture two-user tests).
- Next slice (Phase 4 order per plan §12): OPDS audit follow-ups,
  then managed uploads + watched import folder (quarantine flow
  §11). Webhooks stay on ice (owner decision).

## Phase 4 OPDS audit — token + Basic, same policy layer (2026-12-14, `opencode/opds-1`)

Audit of the existing slice (`/opds`, `/opds/collections/{uuid}`,
`/opds/opensearch.xml`, `opds*.rs` + the storage policy queries)
against plan §12 item 2 (first half) + §7. Two gaps found and
fixed; the rest already matched the REST policy and is now pinned
by regression tests.

| Gap | Fix |
|---|---|
| **No HTTP token issuance** (CLI `lgl token` only): OPDS readers on a remote box had no web path to a credential | Session-cookie-only self-service endpoints (below). CLI issuance untouched |
| **OPDS links were unfollowable under Basic**: feeds accept Basic, but the download/cover link targets (`authenticated_user`) rejected every `Basic` scheme — a Basic-browsing reader got 401 on every book | `download` + `cover` now authenticate via `opds_authenticated_user` (cookie/Bearer/Basic, same transport guard + shared login rate limiter). JSON REST routes keep the cookie/Bearer-only contract (Basic on detail/`/me` still a hard 401, pinned) |
| **Navigation ordering** (`ORDER BY name`) had no tiebreak | `visible_collections` is now `ORDER BY name, id` (both admin and non-admin arms; REST list + OPDS nav share the query, so parity is by construction) |
| Shelves/progress sync | Deliberately NOT built: that is the second half of §12.2 (KOReader/Kobo) and stays out of this slice. OPDS has no shelf surface; regression test pins that shelf names/uuids never appear in feeds |

| Surface | Behaviour |
|---|---|
| `GET /api/v1/auth/tokens` | Caller's own OPDS tokens (id, name, prefix, scopes, expiry, last-used — no secret material). Session only: bearer/Basic get the identical 401, so an OPDS token cannot enumerate tokens |
| `POST /api/v1/auth/tokens` (`{name, expires_days?}`) | Issues a read-only (`["read"]`) token; 201 body carries the `lgl_...` secret once (only prefix + SHA-256 hash stored; never logged). `name` 1-64 chars trimmed, no control chars; `expires_days` absent = never, else 1-365. No `scopes` field (`deny_unknown_fields` — asking for `write` is 400, never silent narrowing) |
| `DELETE /api/v1/auth/tokens/{id}` | Immediate revoke (next Bearer use is the identical 401). Other user's / nonexistent / non-numeric id are the identical 404 `not_found` (never 403) |
| `POST /api/v1/auth/tokens/{id}/regenerate` | Atomic rotation (`rotate_user_token` transaction: same name, expiry carried over, scopes forced to `read` — a CLI write token rotates down, never up; no window with both/neither valid). 201 with the new secret; old token is 401 on next use; cross-user/nonexistent/non-numeric = identical 404 |
| Download/cover as OPDS link targets | Accept cookie/Bearer/Basic via `opds_authenticated_user` (non-Basic delegates to `authenticated_user` verbatim, so precedence/fail-closed semantics are unchanged); Basic failures carry `WWW-Authenticate: Basic realm="lgl", Bearer`. Download/cover byte parity with the cookie flow is pinned for Bearer, Basic, and LAN-opt-in cases; wrong/unknown/disabled Basic is the identical 401 |

Already at parity (audited, now pinned — no changes needed):
collections visibility via the shared `visible_collections` query
(no `root_path`, internal ids, or owner fields in feeds);
per-collection acquisition via `list_visible_books_in_collection`
(same ≥1-present-file, hidden-excluded rule; invisible collection
== nonexistent == identical 404); per-file links only for files in
that collection the caller may read (`visible_book_files_in_collection`,
ordered by id) with basename-only titles (never a relative path);
cover links only when `visible_book_cover` returns a row (provenance
rule); pagination is limit/offset exactly like `GET /api/v1/books`
(filter-before-paginate, post-filter `totalResults`, `rel=next/previous`,
`ORDER BY title_sort, id` — walk test pins disjoint + order-stable);
content types (`application/atom+xml; charset=utf-8`,
`application/opensearchdescription+xml`); every error is
`application/problem+json`; entries carry no `user_rating`,
`source_rating`, progress percent, or CFI — even when the caller's
own `user_book_state` row exists (seeded in the test); no presented
token or password is ever echoed in feed/link/list bodies; a
cross-user token sees exactly its owner's collections (its
`user_id` flows into the same SQL policy).

### Verification

- 372 tests passing (suite's own lines): api 2, auth 7, calibre 10,
  cli 8, collfs 15, core 2, formats 42, jobs 4, scanner 35,
  server 227 (217 existing + 10 new: 5 `tokens_tests` (issue→list→
  use→revoke roundtrip with bytes-identical download/cover,
  regenerate rotation + expiry carry-over + no-secret list,
  cross-user 404 identical to nonexistent incl. non-numeric,
  session-only 401s on every management verb incl. Basic, issue
  validation incl. `scopes`→400), 4 `opds_audit_tests` (Basic +
  Bearer on download/cover with byte parity, wrong-vs-malformed
  identical 401, plain-HTTP refusal + LAN opt-in, cross-user
  Basic 404 identical, Basic still off JSON REST; feeds carry no
  token/password/root paths/rel-paths/ratings/progress/shelf
  names-uuids; cross-user token opacity on all five OPDS surfaces
  incl. revoked; pagination walk disjoint + order-equal to the
  full page) + 1 `tokens_contract` (declared statuses, schema-valid
  201/list bodies, 204 empty, 401/404/400 problems));
  storage 20 (unchanged count — `revoke/rotate_user_token`
  exercised through the HTTP tests). Zero clippy warnings,
  `cargo fmt --check` clean, `jscpd` green (90 clones / 2.46%,
  exit 0; token handlers mirror the shelves/auth handler shapes).
  `npm run typecheck` + `npm run build` green (main 76 kB;
  reader 360 kB) — note: this box's `node` is v22.24.0, not the
  v26 the `lgl-frontend` skill says to expect (reported, not
  worked around per the skill; Vite 6/tsc green regardless).
- Playwright full suite 25/25 green (`npm run test:e2e`, 1.1 min).
- Live curl (CLI-seeded alice(admin)/bob, two scanned EPUBs each,
  `allow_basic_over_http_lan=true`): unauthenticated `/opds` 401
  `problem+json` + `WWW-Authenticate: Basic realm="lgl", Bearer`;
  bob cookie `/opds` lists only `bob-priv`; `POST
  /api/v1/auth/tokens` 201 with the secret once; list body
  grepped secret-free; Bearer navigation shows only `bob-priv`;
  acquisition lists the two bob titles with `.../files/{id}/download`
  links; Bearer + Basic download 200 `application/epub+zip`
  (valid zip, 5 entries, `attachment` basename); Basic acquisition
  200 `application/atom+xml`; garbage token 401; bob token on
  alice's collection and on a random uuid both 404 identical;
  bearer-on-management 401; regenerate → old token 401, new token
  200; cross-user revoke 404 identical to nonexistent; revoke →
  204 then 401; OpenSearch 200 with
  `application/opensearchdescription+xml` via Basic. (Drill EPUBs
  carry no cover image, so no cover link appeared live; the cover
  link auth is pinned in Rust: Basic + Bearer cover 200
  byte-identical to the cookie.)
- File-size notes: `tokens.rs` 277 + `opds_audit_tests.rs` 346
  (one cohesive token-domain module / audit suite, under 400);
  `tokens_tests.rs` is 429 lines (5 two-user fixture tests, same
  precedent as `progress_tests.rs`); `download.rs` is exactly 250
  after the Basic wiring; `storage/users.rs` 296 (users/sessions/
  tokens remain one storage area).
- Next slice (Phase 4 order per plan §12): managed uploads +
  watched import folder (quarantine flow §11). Webhooks stay on
  ice (owner decision).

## Phase 4 — Managed uploads + watched import folder (landed, `opencode/upload-1`)

Quarantine flow (plan §12 item 5 / §11): `POST /api/v1/uploads`
(one multipart EPUB/MOBI file, writer-only) + optional
`watched_dir` drop-folder poller share one validation + import
path. Webhooks, merge suggestions, OPDS stay untouched.

| Surface | Behaviour |
|---|---|
| `POST /api/v1/uploads` (201 `{book_uuid, file_id, deduplicated}`) | Writer-only auth (session or `read`+`write` bearer; read-only/unauth are the identical 401). Streams the single file part to `<data_dir>/quarantine/<uuid>.bin` (`O_EXCL`, fsync) under `max_upload_bytes` (default 500 MiB; over is 413 `payload_too_large`, streamed incrementally, never buffered in memory, route-scoped `DefaultBodyLimit::disable()` so the 500 MiB cap — not Axum's 2 MB — governs). Sniffs magic bytes only (EPUB `PK`+`infer` zip, MOBI `BOOK/MOBI` probe; never extension/MIME header) and parses metadata+cover under scanner `ParseLimits` (zip-bomb ratio/total/entry caps, zip-slip, XXE, image-bomb caps are the scanner's). Unknown/PDF/DRM/malformed is 400 `invalid_input`, quarantine deleted, never indexed. Client filename is discarded except as a sanitized display stem (last component, both `/` `\` stripped, controls/Windows-invalid chars replaced, NFC, 100 chars); stored name is server-chosen `<stem>.<sniffed-ext>` (MOBI bytes always `mobi`, never `azw3` — the extension is untrusted). No-clobber copy (`write_stream` temp+fsync+`NOREPLACE`), re-hash verify, one DB transaction (book + author/tag/identifier links + file + content-addressed cover cache + `book.created`/`file.added`; FTS via triggers). Dedupe by blake3 full hash in the destination collection (repeat returns existing ids with `deduplicated: true`, no disk write). Audit via a structured `tracing::info!` line (ids + hash + size, never secrets/paths/contents). Destination: `uploads_collection` collection NAME when set (invisible/nonexistent = identical 404, visible-but-not-writable = 400), else first writable managed (name order). Axum `multipart` feature enabled via the workspace dep. |
| `watched_dir` poller (off by default) | Polls every `watched_poll_secs` (default 60, the plan's 1 min; 2 s in e2e) and imports stable files only (size+mtime identical across 2 polls — partial writes never import). Recursive, regular files only, symlinks never followed (`SecureCollectionFs` `follow_symlinks=false` + `symlink_metadata` gate), hidden/ignore-pattern names skipped, 32-deep cap like the scanner. Each stable file goes through the exact upload quarantine path into the uploads destination (configured name, else first managed by name; no caller). Imported/rejected/deduped versions are recorded by (path, size, mtime) so a restart never re-indexes the same bytes and a poison file never retries until rewritten. Source kept unless `watched_delete_on_import` (then only after success/dedupe, never after rejection). No `notify` watcher: polling is deterministic and NFS-safe (documented in the module). |
| Config (`config.example.toml`, `docs/configuration.md`) | `max_upload_bytes` (500 MiB), `uploads_collection`, `watched_dir`, `watched_delete_on_import=false`, `watched_poll_secs=60` + `LGL_*` env overrides; startup validation rejects zero/over-2GB caps and zero poll intervals. `AppState` carries the cap + destination name (tests override via `with_upload_limits`). |

### Verification

- 389 tests passing (suite's own lines): api 2, auth 7, calibre 10,
  cli 8, collfs 15, core 2, formats 42, jobs 4, scanner 35,
  server 244 (227 existing + 17 new: 8 `uploads_tests` (happy→visible
  + isolation, dedupe ids + single disk file, text/PDF 400 + MOBI
  content-wins, oversize 413 + quarantine sweep, traversal flat
  name + nothing outside, zip-bomb ratio 400, unauth/read-only-
  scope byte-identical 401 + read+write 201, invisible-
  nonexistent byte-identical 404 + readonly 400 + none-writable
  400), 5 `watched_tests` (2-poll stability + once + copy-not-move,
  symlink escape rejected, unknown rejected + source kept + MOBI
  parity, delete-on-import removes source, startup-then-restart
  hash idempotent), 1 `uploads_contract` (declared statuses,
  schema-valid 201, 401/400 problems), 3 `config_tests` (defaults,
  TOML round-trip, cap/poll validation)); storage 20 (unchanged).
  Zero clippy warnings, `cargo fmt --check` clean, `jscpd` green
  (97 clones / 2.52%, exit 0). `npm run typecheck` + `npm run build`
  green (main 76 kB; reader 360 kB). Playwright full suite 27/27
  green (`npm run test:e2e`, 1.2 min; boot now writes
  `uploads_collection=e2e-main` + `watched_dir` @ 2 s poll).
- Live curl (CLI-seeded alice(admin), `live-main` managed,
  `watched_dir` @ 2 s): `/openapi.json` lists
  `/api/v1/uploads`; upload real EPUB `201
  {"book_uuid":"01a2771f-0b8a-70f4-9c9b-ef79cba509bd","file_id":1,
  "deduplicated":false}`; re-upload same bytes `201` same ids
  `"deduplicated":true`; text-as-`.epub` `400 invalid_input`
  ("unsupported or unrecognized file format"); unauthenticated
  `401 unauthenticated`; dropped `watched-live.epub` appears in
  `GET /api/v1/search?q=Watched` (`total: 1`, `"Watched
  Live"`) within ~7 s without any upload call.
- File-size notes: `upload_import.rs` 508 + `watched.rs` 431
  (one cohesive import path / one poll loop + single-file import;
  splitting further would scatter the quarantine→place→verify→
  commit chain and the stability state machine); `uploads.rs` 265,
  `upload_validate.rs` 269 (validator: sniff/parse/hash/names);
  `uploads_tests.rs` 513 (8 two-user fixture tests, same precedent
  as `progress_tests.rs`); `watched_tests.rs` 189,
  `contract_uploads_tests.rs` 84. Justified per AGENTS.md (split by
  area, not count).
- Security decisions (stricter option where ambiguous): sniff
  wins over extension/MIME in both directions (MOBI bytes named
  `.epub` import as `.mobi`); PDF is unknown (400, no handler —
  never guessed); DRM is rejected (400, not a scanner stub — an
  explicit upload of unreadable bytes is a caller error);
  MOBI/AZW3 uploads store as `mobi` (extension fully distrusted);
  dedupe is destination-scoped (a hash in another collection is a
  different book there and must not leak); destination 404s are
  byte-identical (config name is not echoed); the `uploads_collection`
  name is a collections NAME (not uuid/path), first-managed is
  name order; writes are flat at the collection root (no
  client subdirectories); watched files are never moved under the
  default (copy-only) and never deleted on rejection.
- Next slice (Phase 4 order per plan §12): identifier/title-author
  merge suggestions queue (suggest-only). Webhooks stay on ice
  (owner decision); subprocess parser isolation stays deferred
  until fuzzing/field experience warrants it.

## Phase 4 — Identifier/title-author merge suggestions (landed, `opencode/suggest-1`)

Suggest-only queue (plan §12 item 4). Webhooks stay out. Existing
duplicate logic is exact-content-hash only (`GET /api/v1/duplicates`,
listing in `crates/storage/src/listings.rs`) — there was no
identifier/title-author grouping, so this slice builds the minimal
deterministic grouping with explicit match reasons. New `/suggestions`
view (duplicates view untouched — it stays hash-only).

**Storage choice (one row per GROUP, not per pair).**
`merge_suggestions` (migration `0007_merge_suggestions.sql`:
`id`, unique `group_key`, `reason` (`identifier`|`title_author`),
`score`, `detail`, `state` (`pending`|`dismissed`), timestamps) plus
`merge_suggestion_members` (`suggestion_id`+`book_id`, both
`ON DELETE CASCADE`). A candidate set is N > 2 books (e.g. three
editions on one ISBN); pair rows would fragment it and over-count
the queue. Idempotency: `UNIQUE(group_key)` + `ON CONFLICT DO
NOTHING`; the generator never touches `dismissed` rows (tombstones
frozen — a dismiss survives re-runs and is never resurrected) and
prunes stale `pending` rows whose key is no longer desired (edited/
merged/deleted books). Accept hard-deletes the row (the merge hid
the losers); dismissed rows are never deleted by generation.

**Grouping logic + thresholds.** Library-wide candidates are
non-hidden books with ≥1 `present` file (caller visibility filters
at read time, never at generation). Two passes in Rust, one
transaction to persist:
- (a) **Identifier** — every row of `identifiers` (all schemes, not
  just ISBN/OCAID) grouped by normalized (scheme, value). Scheme:
  lowercase/trim. ISBN-family values compare alphanumerics-only
  (`978-0-13` == `978013`); others lowercase + whitespace-collapsed
  (punctuation kept, so `details/x` stays distinct). Score **1.0**,
  `group_key = id:{scheme}:{norm}`.
- (b) **Title+author** — normalized `title_sort` (already the
  `lgl-formats::sort_key` article-move at ingest) + first-author
  sort (earliest `position`). Normalization: lowercase, punctuation
  → space (`J.R.R.` == `J R R`), single-space; both sides non-empty
  required. Score **0.9**, `group_key = ta:{blake3 hex}`. There is
  **no fuzzy matching** — exact normalized equality is the whole
  heuristic (stricter option, documented in the migration); a
  same-set title group duplicating an identifier group keeps the
  stronger identifier reason only. Members are ordered by
  `(title_sort, id)`; groups list ordered by `score DESC, group_key`
  (identifier first, stable after renames: a PATCH that makes a
  second book's title match a first book's groups on the next
  generation).

**API.** `GET /api/v1/suggestions` (read scope; `total` post-filter,
strict like the duplicates listing — every stored member must be
visible, so a cross-collection group hides entirely and no
invisible title/count leaks; groups show only visible members by
construction). `POST /api/v1/suggestions/refresh` (writer; enqueues
`suggest_merges` with the global idempotency key, re-enqueue returns
the same job; mirrors the scan enqueue). `POST
/api/v1/suggestions/{id}/accept` (`{book_uuids?, into?}`, both
optional — absent/empty = all members, absent = first listed
survivor; a given subset must ⊆ members, else generic 400) runs
through the extracted `crate::merge_exec::run_merge` (the same
validation, locked/most-recent conflict rules, provenance, and
`book.merged` audit as `POST /api/v1/books/merge` — merge.rs is now
a thin handler delegating to it; hidden losers are never
resurrected). Success deletes the suggestion and answers 200 with
the merge shape. `POST /api/v1/suggestions/{id}/dismiss` (writer +
write on *every* member collection, same check as merge — a
read-only caller cannot globally hide a suggestion) tombstones to
`dismissed`, 204 empty. Invisible/dismissed/nonexistent/non-numeric
ids are the identical 404 on accept/dismiss (never 403); unauth and
read-bearer are the identical 401 everywhere. Repeat dismiss/accept
of a consumed suggestion is 404 (not idempotent by design — the
group is no longer pending). Background job: new `JobKind::SuggestMerges`
(`suggest_merges`) claimed by both the server worker (5s poll) and
the CLI worker (`lgl worker run --kinds suggest_merges`).

**UI.** `/suggestions` (nav entry next to Duplicates):
suggest-only banner ("Nothing auto-applies…"), per-group reason +
confidence (`identifier match · confidence 1.00` /
`title+author match · confidence 0.90`) + matched-key detail,
member table with checkboxes, per-group "Merge selected" (inline
confirm, survivor = first selected in listed order) navigating to
the survivor, "Dismiss" (re-renders the queue), "Refresh
suggestions" (enqueues + bounded poll to settle, no fake instant
list), page-scoped selection cleared on re-render like
duplicates/library. Guards mirror every DTO (fail-closed
`ApiShapeError`); no new deps.

### Verification

- 400 tests passing (suite's own lines): api 2, auth 7, calibre 10,
  cli 8, collfs 15, core 2, formats 42, jobs 4, scanner 35,
  server 250 (244 existing + 6 new: 5 `suggestions_tests`
  (identifier+title-author grouping incl. rename-then-group and
  social-edition ordering, invisible-member-hidden + cross-user
  404/401, refresh same-job + generate-twice idempotent +
  accept→merge (survivor/loser-hidden/audit/group-removed/
  repeat-404), subset-accept + non-member 400 + read-bearer 401,
  dismiss tombstone + write-gate 422) + 1 `suggestions_contract`
  (declared statuses + schema-valid 200/202/204 bodies, all error
  shapes)), storage 25 (20 existing + 5 new
  `storage_suggestions_tests` (ISBN normalization, title+author
  +rename-prune, generate-twice + dismiss-survives, strict
  invisible hiding incl. admin-sees-all, hidden/missing
  excluded)); zero clippy warnings
  (`clippy --workspace --all-targets -- -D warnings`), `cargo
  fmt --check` clean, `jscpd` green (102 clones / 2.54%, exit 0).
  `npm run typecheck` + `npm run build` green (main 81.96 kB with
  the suggestions view; reader 360 kB — note: this box's `node` is
  v22.24.0, not the v26 the `lgl-frontend` skill says to expect,
  reported not worked around per the skill; Vite 6/tsc green
  regardless). Playwright full suite
  28/28 green (`npm run test:e2e`, new
  `suggestions.spec.ts`: seeded same-title+author pair appears
  after Refresh with banner/reason/confidence, Dismiss → gone,
  regeneration does not resurrect).
- Live curl (CLI-seeded alice(admin)/bob, scanned library,
  loopback): unauthenticated `GET /suggestions` 401
  `unauthenticated`; bob (no access) 200 `total: 0` empty; alice
  `POST /suggestions/refresh` 202 `{"id":1,"state":"queued"}` →
  after drain (5s worker poll) `GET /suggestions` total 1
  `{"reason":"title_author","score":0.9,"detail":"title+author:
  live pair / live author"}` with both "Live Pair" members
  (`d1.epub`/`d2.epub`); `POST /suggestions/1/dismiss` 204, list
  `total: 0`, re-refresh + drain still `total: 0` (tombstone);
  repeat dismiss and random-id dismiss both 404 `not_found`
  byte-identical; second fresh DB: refresh → group → accept `{}`
  200 `{"survivor_uuid":"…","merged_from":["…"]}` (200, group
  removed); `/openapi.json` lists all 4 suggestion paths; `/`
  serves the SPA (`200 text/html`, deep link `/suggestions` served
  as app).
- File-size notes: `storage/src/suggestions.rs` 479 lines (one
  storage area — normalize + generate + strict list/get/dismiss
  share the normalizers and member query; splitting would scatter
  the rule per the AGENTS.md guideline, same precedent as
  `upload_import.rs` 508 / `watched.rs` 431); `suggestions_tests.rs`
  579 (5 two-user fixture tests, precedent `progress_tests.rs` /
  `uploads_tests.rs`); `merge_exec.rs` 206 (shared execution);
  `suggestions.ts` 250 (exactly at the cap).
- Security decisions (stricter option where ambiguous): the list
  hides the *whole* group when any member is invisible (duplicates
  strict rule, not partial display — a partial group would leak
  that an invisible book participates); dismiss requires write on
  *every* member collection (not just visibility), so a read-only
  caller cannot hide a suggestion globally; accept subsets are
  subset-gated (400 generic, names no uuid) so accept can never
  merge outside the suggestion; dismissed suggestions are frozen
  (membership changes do not silently un-dismiss them); the
  identifier-vs-title same-set duplicate keeps the identifier
  reason (no double-suggestion for one set); no fuzzy threshold
  exists (exact equality only — field experience can loosen the
  0.9/1.0 calibration later without a schema change).
- The `OpenAPI 3.1`/contract coverage: the 4 new operations each
  have a `CONTRACT_MAP` entry (`get /api/v1/suggestions`,
  `post /api/v1/suggestions/refresh`,
  `post /api/v1/suggestions/{id}/accept`,
  `post /api/v1/suggestions/{id}/dismiss`) — both-ways coverage
  and the wrong-method 405 probes cover them automatically.
- Next slice (Phase 4 remaining per plan §12): remaining provider
  adapters (only Open Library exists), outbox webhook delivery
  stays on ice (owner decision), subprocess parser isolation stays
  deferred. Phase 5 (WASM plugins / OIDC / Postgres) follows.

## Phase 4 — Shelf SSE topics (landed, `opencode/shelf-sse-1`)

SSE shelf topics (Phase 4 leftover 2). Shelf mutations now emit
`shelf.*` outbox events in the same transaction as the change; the
SSE filter delivers them only to the shelf owner; the shelves views
resync live through the existing `sse_consume.ts`
debounce/preservation path that was already wired speculatively for
these prefixes.

**Events.** Four are produced today, one is reserved:
`shelf.created` (`POST /shelves`), `shelf.book_added` (single +
batch — one event per newly inserted membership, so a 100-book batch
fans out like a scan's per-file events), `shelf.book_removed`
(`DELETE …/books/{book_uuid}` that actually removed a row),
`shelf.removed` (`DELETE /shelves`). `shelf.renamed` is filtered but
has no producer: no REST rename endpoint exists (create/get/delete
only), so a rename slice emits it in one line — the filter arm and
payload shape are already pinned and unit-tested. Payload is
minimal: `{shelf_uuid, shelf_name, owner_user_id}` plus `book_uuid`
on the membership events. No other user's private data exists in
the payload: the only recipient is the owner, and `owner_user_id`
is the subscriber's own id on every delivered frame.

**Storage (transactional emission).** One new module
`tx_shelf.rs` (the `Tx` single-connection facade, split-by-area like
`tx_books`/`tx_files`): `Tx::create_shelf` (read-back on the same
connection), `Tx::delete_shelf` (payload built from the pre-delete
row — after the delete there is nothing to look up),
`Tx::remove_shelf_book`, and `Tx::add_shelf_books` (moved from
`tx.rs`, now emitting per inserted row, each gated on
`rows_affected() == 1`). `Db` methods keep their signatures and
become thin tx+commit facades; single-add routes through the batch
path (`add_books_to_shelf` with a one-element slice — same
`ShelfBookAdd` outcomes and the same visibility rule, so the
handler's byte-identical-404 mapping is unchanged). Idempotent
no-ops emit nothing: re-adding a present book and re-removing an
absent one return 204 with no outbox row (no fake change fans out
on retries). Merge-driven shelf unions emit no `shelf.*` events:
the merge already emits `book.merged`, which the shelf detail view
resyncs on via its `book.` prefix, and a `book_added` there would
hand the owner a survivor uuid they may no longer read.

**Filter (owner-only, pure payload).** `events_filter.rs` gains an
arm for the five `shelf.*` topics: deliver iff
`payload.owner_user_id == subscriber`. Shelves are own-only in the
visibility model (`crates/storage/src/shelves.rs`: the stored
`shared` flag grants nothing — there is no `shelf_shares` table),
so the visibility basis is the owner alone. A non-owner —
including an admin, who is never widened into another user's
shelves (same rule as `GET /shelves`) — is suppressed, and a
missing/malformed `owner_user_id` fails closed. No DB lookup, so
`shelf.removed` still reaches the owner after the row is gone (the
payload is the only place the owner id survives). Invisible shelf
== no event, never an error.

**Frontend.** No new plumbing: the shelves list
(`prefixes: ["shelf."]`) and shelf detail (`["shelf.", "book.",
"books.", "file."]`) views were already subscribed to these prefixes
through `subscribeSseRefresh` (300 ms debounce, busy-deferred,
selection preserved via `renderShelf(true)`) — they resync on the
now-live topics with no logic change; only the two stale
"emits none today" comments were replaced.

### Verification

- 403 tests passing (suite's own lines): api 2, auth 7, calibre 10,
  cli 8, collfs 15, core 2, formats 42, jobs 4, scanner 35,
  server 253 (250 existing + 3 new: lifecycle emit+delivery+
  non-owner/admin suppression, batch-rejection atomicity, direct
  filter owner-only + fail-closed), storage 25 — prior 400/0 + 3;
  zero clippy warnings (`clippy --workspace --all-targets -D
  warnings`), `cargo fmt --check` clean, `jscpd` green (106 clones /
  2.60%, exit 0). `npm run typecheck` + `npm run build` green (main
  81.96 kB — comment-only frontend change; reader 360.54 kB).
  Playwright full suite 29/29 green (new `shelf-sse.spec.ts`:
  create in tab A (alice) → shelf name + `shelf.created` frame in
  tab B (alice) list live; add-book → book on tab B detail live +
  `shelf.book_added` frame; tab C (bob) receives neither event in
  2 s. One first-run fix: the event collector must be installed
  after `goto` (navigation replaces the window it lives on)).
- Live curl (CLI-seeded alice(admin)/bob, scanned single-EPUB
  library, loopback): alice login → `POST /shelves` 201; `curl -N
  --max-time 7 /api/v1/events` streams (alice + bob cookies) opened
  1 s before; POST add-book 204, DELETE book 204, DELETE shelf
  204. Alice's stream frames:
```
id: 5
event: shelf.created
data: {"owner_user_id":1,"shelf_name":"Curl Shelf","shelf_uuid":"01a2789f-9b08-752e-b9cd-ccba968760dc"}

id: 6
event: shelf.book_added
data: {"book_uuid":"01a2789f-90d4-7561-af39-bb66b357d3c4","owner_user_id":1,"shelf_name":"Curl Shelf","shelf_uuid":"01a2789f-9b08-752e-b9cd-ccba968760dc"}

id: 7
event: shelf.book_removed
data: {"book_uuid":"01a2789f-90d4-7561-af39-bb66b357d3c4","owner_user_id":1,"shelf_name":"Curl Shelf","shelf_uuid":"01a2789f-9b08-752e-b9cd-ccba968760dc"}

id: 8
event: shelf.removed
data: {"owner_user_id":1,"shelf_name":"Curl Shelf","shelf_uuid":"01a2789f-9b08-752e-b9cd-ccba968760dc"}
```
Bob's stream: empty (no shelf frame). Checks: alice saw all four
events / bob saw none — OK.
- File-size notes: `storage/src/tx_shelf.rs` ~200 (the shelf tx
  area — same split-by-area precedent as `tx_books.rs` /
  `tx_files.rs`; avoids growing `tx.rs` further); `server/src/
  shelf_sse_tests.rs` ~200 (3 two-user tests, one doubling as the
  filter unit test). Storage `shelves.rs` shrank to list/get + the
  tx facade, `shelf_books.rs` shrank (single-add delegates to the
  batch transaction), `tx.rs` shrank by moving its shelf batch
  shard out. No file over ~400 lines, so no cap exception.
- Security decisions (stricter option where ambiguous): the
  visibility basis is owner-ONLY (the placement text named "owner +
  shared-with" but `shelves.rs` stores `shared` and grants nothing —
  there is no share table, and a share-based rule would deliver
  shelf membership to users with no REST read on the shelf); an
  admin neither reads nor receives other users' shelf events
  (ownership is never widened anywhere, including the filter);
  `shelf.renamed` is pinned as filtered-but-unproduced rather than
  inventing a rename endpoint inside an SSE-only slice; no-op
  adds/removes emit nothing (a delivered event must be evidence of a
  mutation, or every retry repaints every client); payload carries
  the owner's own id only, no actor/book metadata beyond the
  membership uuid the owner shelved.
- No new routes: the OpenAPI/contract surface is unchanged (the
  SSE description now names the owner-scoped `shelf.*` behaviour;
  `CONTRACT_MAP` untouched).
- Next slice: initiator-scoped jobs (slice 3). Outbox webhook
  delivery stays on ice (owner decision); `shelf.renamed` emits
  only when a shelf-rename endpoint lands (one `tx.outbox_emit`
  line). Phase 5 (WASM plugins / OIDC / Postgres) follows.

## Phase 4 — Initiator-scoped jobs (`opencode/jobs-initiator-1`)

Plan §7 row "Jobs list/status/cancel": admin, or initiator for own
jobs. `jobs.initiator_user_id` (migration `0008_job_initiator`:
nullable FK `ON DELETE SET NULL` + `idx_jobs_initiator`; rollback =
DROP INDEX + DROP COLUMN) stamps HTTP enqueues (scan, move,
suggestions refresh) with the caller's id; CLI/system/watcher jobs
stay NULL and are admin-visible only (the stricter default).
`JobRow` + `JobDto` carry the flat `initiator_user_id` (no username
join; the raw payload stays unexposed as before). `enqueue_job`
takes the initiator as its last arg, `list_jobs_newest` takes the
filter (`None` = admin/all, `Some(uid)` = own only, newest-first +
LIMIT in SQL); `get_job`/`cancel_job` are unchanged (the server
scopes). The `/api/v1/admin/jobs*` paths are kept to avoid contract
churn (handler names + OpenAPI tag renamed to non-admin); foreign /
NULL-initiator jobs for a non-admin are the identical 404
`not_found` (never 403), non-numeric ids the identical 404. Bearer:
list/get need `read`, cancel needs `write` (the existing
`authenticated_user` / `authenticated_writer` split). Re-enqueue
returns the first row with the first enqueuer's initiator — never
overwritten, so a stranger cannot steal visibility (documented in
`enqueue_job` + migration). The Jobs nav link + view are shown to
every logged-in user (the server filters); the view notes "You see
only your own jobs here; admins see all jobs, including CLI/system
jobs."

### Verification

- 404 tests passing (suite's own lines): api 2, auth 7, calibre 10,
  cli 8, collfs 15, core 2, formats 42, jobs 4, scanner 35,
  server 254 (253 existing + 1 new: initiator cancel + bearer
  read/write + disabled-owner + HTTP scan-stamp matrix; the
  `admin_jobs_contract` two-user matrix was reworked in place —
  non-admin 403 loop replaced by scoped list/404 assertions,
  admin asserts + payload/key + cancel idempotency kept),
  storage 25 (initiator + non-overwrite + filter assertions inside
  `job_lifecycle`); prior 403/0 + 1. Zero clippy warnings
  (`clippy --workspace --all-targets -D warnings`; one justified
  `too_many_arguments` allow on the 8-arg `enqueue_job`, same
  precedent as `books.rs`), `cargo fmt --check` clean, `jscpd`
  green (106 clones / 2.59%, exit 0). `npm run typecheck` + `npm
  run build` green (Node v22.24.0 on this box, not v26 — same as
  the e2e README notes; main 82.12 kB, reader 360.54 kB).
  Playwright `jobs.spec.ts` 2/2 green (new non-admin spec: bob
  sees the Jobs nav link + view, scope note, and an empty list
  despite the seeded NULL-initiator CLI job existing).
- Live curl (CLI-seeded admin/alice/bob, alice-priv write-shared,
  loopback `127.0.0.1:18099`): alice `POST
  /collections/alice-priv/scan?mode=enqueue` → `{"id":1,
  "state":"queued"}`; alice list = exactly job 1
  (`initiator_user_id: 2`, `summary: "alice-priv"`); bob list =
  `[]`; bob GET job 1 = 404 `not_found` byte-identical to bob GET
  `999999`; bob cancel job 1 = 404; alice re-read of job 1 still
  `queued` (zero state change); admin list + GET = job 1 with
  `initiator_user_id: 2`; `/` 200 `text/html`. Transcript pasted
  in the slice report.
- File-size notes: `server/src/jobs.rs` ~200 (scoped handlers +
  shared `get_visible_job`); `server/src/contract_jobs_tests.rs`
  ~470 (the over-400 file — one cohesive two-user matrix + the
  bearer/disabled matrix; splitting it would fragment the
  fixture flow, so it stays whole per the guideline); storage
  `job_queue.rs` ~200. No other file over ~400 lines.
- Security decisions (stricter option where ambiguous): NULL
  initiator = admin-only (never guessable by non-admins);
  re-enqueue never overwrites the initiator; paths kept under
  `/admin/jobs` (a `/jobs` rename was considered and rejected —
  contract churn for no security gain; the tag/handlers now say
  non-admin); DTO exposes the raw id only, no username join.
- Next slice: lift the scan/move async tails for non-admin
  writers (collections Rescan + move panel still keep the inline /
  queued-banner UX even though the server now serves their own
  jobs). Outbox webhook delivery stays on ice (owner decision);
  `shelf.renamed` emits only when a shelf-rename endpoint lands.
  Phase 5 (WASM plugins / OIDC / Postgres) follows.

## OpenAPI spec export + CI drift check + full 3.1 validity (`opencode/openapi-spec-1`)

Closes the loop on the auto-generated spec. `docs/openapi.json`
(5,217 lines, 167 KB; 48 paths, 55 operations, 56 schemas) is the
checked-in canonical export of `ApiDoc::openapi()` — the same document
served live at `GET /openapi.json` — rendered deterministically by
`contract_spec::canonical_spec_json`: the parsed value is rebuilt with
object keys sorted at every depth (explicit sort, so byte-stability
holds even if a future `preserve_order` feature unification flips the
`serde_json` map), pretty-printed, newline-terminated. It is the spec
source of truth for SDK/client generation and for the Schemathesis
slice — never hand-edit it (`docs/openapi.json` is pure JSON, so its
canonical status lives in the root README + `contract_export_tests`
header, and the `spec_export` drift assertion is the enforcement).
Regeneration is one command:
`LGL_WRITE_SPEC=1 cargo test -p lgl-server spec_export` (with
`LGL_SPEC_OUT` redirecting the write, e.g. to a temp file for CI;
without the flag the same test is the drift check — `cargo test`
fails byte-for-byte on a stale file with a regenerate hint, printing
only lengths, not the 167 KB documents). `app.rs` gained the
authoritative `route_table()` (one line per route path, in the former
registration order, the single source `build_router` loops over;
`route_paths()` derives from it under `#[cfg(test)]`); the new
`router_routes_are_documented_in_spec` derives its path set from
`route_paths()` and probes the served methods (served = anything but
405 from `method_not_allowed`) against `spec["paths"]` both ways, so a
new unannotated endpoint fails instead of shipping undocumented.
`GET /openapi.json` is the sole allowlisted served-but-undeclared
operation (it cannot declare itself); the SPA fallback is not a table
entry at all, and `HEAD` is ignored (auto-derived from `GET`, never
declared separately). Validity is `spec_validates_against_openapi31_schema`:
`ApiDoc::openapi()` validated offline against the vendored official
`https://spec.openapis.org/oas/3.1/schema/2022-10-07` document
(`crates/server/src/openapi31.schema.json`, 1,440 lines, `$id`
asserted, sha256 `da01ba28…`; built with
`jsonschema::draft202012::options().offline()` — its only metaschema
dependency is draft 2020-12, embedded in `jsonschema`, so the suite
runs under `--offline`), with an in-test negative canary pinning
non-vacuity. CI gained an `openapi-drift` job (existing jobs
untouched): `LGL_WRITE_SPEC=1 LGL_SPEC_OUT="$RUNNER_TEMP/openapi.json"
cargo test -p lgl-server spec_export --locked`, then
`diff -u docs/openapi.json "$RUNNER_TEMP/openapi.json"` — any drift
fails the job. No handler/DTO behaviour changed: the router refactor
is a mechanical chain→table move (same 49 paths, same order, same
fallback/layers incl. the uploads-scoped `DefaultBodyLimit::disable()`),
and the checked-in file is byte-identical to the regenerated one.

### Verification

- 407 tests passing (suite's own lines): api 2, auth 7, calibre 10,
  cli 8, collfs 15, core 2, formats 42, jobs 4, scanner 35,
  server 257 (254 existing + **3 new**: `spec_export`
  (drift check / write-under-`LGL_WRITE_SPEC`), `spec_validates_against_openapi31_schema`
  (full 3.1), `router_routes_are_documented_in_spec` (router→spec
  coverage)), storage 25; prior 404/0 + 3. Zero clippy warnings
  (`clippy --workspace --all-targets -- -D warnings`),
  `cargo fmt --check` clean, `jscpd crates frontend/src
  --min-lines 10 --min-tokens 50 --threshold 5`: **109 clones /
  1,628 lines (2.63%)**, exit 0 (was 106/2.59% — the 3 new JSON
  clones are *inside* the vendored schema file itself, repetitive
  OpenAPI subschema patterns; total stays well under 5%).
- Mutation proof (temporary breakage, red, then reverted): appending
  one byte to `docs/openapi.json` fails `spec_export` with
  `docs/openapi.json is stale (… bytes on disk vs … canonical)` (then
  green again after restore); adding
  `("/api/v1/undocumented-probe", get(healthz)…)` to `route_table()`
  fails `router_routes_are_documented_in_spec` with
  `router serves operations missing from the spec …:
  ["get /api/v1/undocumented-probe"]` (then green); requiring a
  nonexistent field in the vendored schema fails
  `spec_validates_against_openapi31_schema` with
  `"nonexistent-required-field-for-mutation" is a required property`
  (then green, schema sha re-verified `da01ba28…`). The validity
  in-test canary (`{"openapi":"3.1.0"}` missing `info` must be
  rejected) is the standing non-vacuity pin.
- Live run (debug `lgl-server`, `LGL_BIND_ADDR=127.0.0.1:18099`,
  temp `LGL_DATA_DIR`): `GET /healthz` 200; `GET /openapi.json`
  102,643 bytes compact, `openapi: 3.1.0`, 48 paths, semantically
  identical to `docs/openapi.json` (parsed equality `True`); CI-style
  drift check green —
  `LGL_WRITE_SPEC=1 LGL_SPEC_OUT=/tmp/opencode/openapi-regen.json
  cargo test -p lgl-server spec_export` then
  `diff -u docs/openapi.json /tmp/opencode/openapi-regen.json`
  empty (`DRIFT-OK`). Transcript pasted in the slice report.
- File-size notes: `server/src/app.rs` 385 (chain→table move, no
  logic change); `server/src/contract_spec.rs` 242 (canonical +
  validator helpers); `server/src/contract_spec_tests.rs` 209
  (validity + coverage appended); `server/src/contract_export_tests.rs`
  75 (single cohesive export/drift test + canonical-status header).
  No source file over 400 lines; `docs/openapi.json` (5,217 lines) and
  the vendored schema (1,440 lines) are generated/third-party data,
  not hand-written source.
- Security decisions (stricter option where ambiguous): the exported
  spec carries only public API shapes (DTOs already exclude hashes/
  secrets/`root_path`; `info.version` is the package version, no
  host/path disclosure); sorted-key normalization is chosen over
  `to_pretty_json()` (byte-stability across `utoipa`/derive
  reordering and any `preserve_order` unification — the cost is a
  key order that differs from the live compact bytes, with semantic
  equality locked by `openapi_spec_contract`); `/openapi.json` is
  the *only* served-but-undeclared operation (no ambient allowance
  for future routes — each new path must earn its utoipa annotation);
  the vendored schema is pinned by `$id` + sha256 and built
  `.offline()` (a tampered schema fails closed on build, never
  silently skips validation).
- Next slice: Schemathesis (fuzz/contract generation over the
  canonical `docs/openapi.json`). Phase 5 (WASM plugins / OIDC /
  Postgres) follows.

## Schemathesis + libFuzzer groundwork (`opencode/schemathesis-1`)

Continuous HTTP fuzzing against the live server with the
canonical `docs/openapi.json` (seed 42) plus coverage-guided
parser groundwork. Harness `fuzz/http/` (pytest, not a crate):
boots the real `lgl-server` per test against an isolated temp
DB + throwaway collections (admin/alice/bob, `fuzz-lib`
readonly with 3 scanned EPUBs + `fuzz-managed` managed for
uploads, alice `write` / bob `read`), runs `schemathesis run`
(`--seed 42 --max-examples 50 --workers 4 --phases
examples,fuzzing`, SSE excluded — it never terminates, covered by
Rust `sse_*` tests) over five fresh-server phases: alice bearer
(read+write token), bob bearer (read), alice session cookie
(session-only `/auth/tokens`), admin bearer (admin validation
past the 403), unauthenticated. Checks stay default
(`status_code_conformance`, `response_schema_conformance`,
`not_a_server_error`, …); per-operation ST202 400/422
allowances live in `fuzz/http/schemathesis.toml` (each pinned
by a Rust replay). Replay corpus is Rust:
`crates/server/src/contract_schemathesis_tests.rs` (18 tests,
one per ST202 input). libFuzzer: `fuzz/Cargo.toml` +
`fuzz/fuzz_targets/{epub,mobi}.rs` (probe/metadata/cover/TOC
at `ParseLimits::default()`, `#![no_main]`, own `[workspace]`
so the main workspace ignores it), `fuzz/README.md` smoke
(`cargo +nightly fuzz run epub/mobi -- -max_total_time=5`).

### Verification

- 425 tests passing (suite's own lines): api 2, auth 7,
  calibre 10, cli 8, collfs 15, core 2, formats 42, jobs 4,
  scanner 35, server 275 (257 existing + **18 new**
  `contract_schemathesis_tests::*`), storage 25; prior 407/0
  + 18. Zero clippy warnings
  (`cargo clippy --workspace --all-targets -- -D warnings`),
  `cargo fmt --check` clean, `jscpd crates frontend/src
  --min-lines 10 --min-tokens 50 --threshold 5`: **110 clones /
  1,640 lines (2.63%)**, exit 0 (was 109/2.63% — one new replay
  clone, well under 5%).
- Schemathesis baseline (seed 42, `--max-examples 50`, alice
  bearer, pre-fix spec + no allowances): **1,167–1,183 cases
  per phase, 54/55 operations, 16 (alice) / 18 (admin) unique
  ST202 failures, zero 500/panic, zero
  response_schema_conformance**; unauthenticated 225 cases
  clean. Every ST202 triaged plan-intended (400 boundary the
  spec under-constrains, or 422 business rule for invisible
  ids / unknown provider/mode, all `application/problem+json`,
  never 500/403-instead-of-404). Post-fix suite green:
  alice bearer manual run **1,407 generated, 1,407 passed,
  0 failures** (`Test cases: 1407 generated, 1407 passed, Seed:
  42`); pytest suite (`python3 -m pytest fuzz/http/
  test_schemathesis.py -v`) **5 passed in ~115s** (five phases,
  ~1.3–1.4k cases each, ~6.5k total).
- One real spec fix: `GET /api/v1/search?q` `required: false →
  true` (`crates/server/src/search.rs:83`; the annotation
  disagreed with its own description + the handler's
  missing-`q` 400). Regenerated with
  `LGL_WRITE_SPEC=1 cargo test -p lgl-server spec_export`
  (drift check then green; byte delta −1, `q` now
  `required: true`). No response-schema drift was found, so no
  response annotation changed — all other ST202 400/422s are
  documented as allowances in `fuzz/http/schemathesis.toml`
  (server stricter than the unconstrained schema, never a leak).
- Live verification transcripts pasted in the slice report:
  schemathesis summary lines above + `python3 -m pytest
  fuzz/http/test_schemathesis.py -v` 5/5 green; libFuzzer
  `cargo +nightly fuzz build` green (epub/mobi binaries) and
  5s smokes green (epub ~69–72k runs, mobi ~182k runs, no
  crash); `cargo test --workspace` / clippy / fmt / jscpd all
  green.
- File-size notes: `server/src/contract_schemathesis_tests.rs`
  325 (18 replays, one responsibility — the replay corpus;
  splitting would fragment the triage mapping, so it stays
  whole per the guideline); `fuzz/http/conftest.py` ~225
  (seed + boot), `test_schemathesis.py` 73 (five phases),
  `fuzz/fuzz_targets/*.rs` ~25 each. No source file over ~400
  lines.
- Security decisions (stricter option where ambiguous, pre-declared
  plan limits): machine-owned data normalized (strip controls +
  truncate), human-typed input rejected 400, `username`/
  `password` 64 chars (identical 401 either way, oversized before
  limiter/dummy-verify — fuzzing proved no leak, no new limit
  added); read-only scan is the generic 422 (no oracle);
  `/api/v1/events` excluded from request/response fuzzing (never
  terminates) rather than weakened into a bounded replay.
- libFuzzer status: **built** (`cargo-fuzz 0.13.2`,
  `cargo +nightly fuzz build` green after `[workspace]` +
  `#![no_main]` fixes, 3 attempts), smokes green; CI wiring
  deliberately absent (workflow-file change, out of scope) —
  the smoke commands in `fuzz/README.md` are the CI-ready
  one-shot.

Next slice: stateful Schemathesis (links between
create-then-use operations) and periodic nightly fuzz CI
(workflow + corpus persistence). Phase 5 (WASM plugins / OIDC /
Postgres) follows.

## Phase 4 — MOBI/AZW3 (KF8) title/author soup fix (`opencode/mobi-azw3-fix`)

User-reported AZW3 ("The Accomplice (Theodore Boone, n. 7) by John
Grisham.azw3") imported with title/author `DH�n` — PalmDOC-header
bytes (`44 48 00 00 00 06 6e 82`) read as the record title. The
slice hypothesis was a +16 KF8 shift of title/language/EXTH-flag
offsets vs classic MOBI. **The probe disproved that hypothesis
(no offset change shipped):** on the real file
(`MOBI` version 8, `header_len` 264 `0x108`, encoding 65001)
the record-0-relative fields at `0x54/0x58/0x5C/0x80` already
resolve to the real metadata — `(1476, 31)` = "Theodore Boone -
The Accomplice", language 9, EXTH flags `0x50`; the
MOBI-relative trap pair at `+0x10` is `(0, 8, 120, 0)`, which
applied record-0-relative gives exactly `DH�n`. Spec ground
truth agrees (MobileRead/KF8 readers: "Full Name Offset" at
record-0 `0x54`, "Offset … inside record 0"; EXTH flags `0x80`).
Shifting KF8 reads +16 would have *created* the reported
symptom. What was real: any extracted soup field survived
`clean_text_field` and was stored as truthy title/author, with
no filename fallback unless the field was wholly `None`.

| Surface | Behaviour |
|---|---|
| `formats` (`lib.rs`) | New `is_garbage_field` binary-decode soup detector (single shared rule, next to `clean_text_field`): any U+FFFD with ≥30% replacement ratio, or any U+FFFD in a ≤4-char field (`DH�n`: 1/4). Clean titles/authors incl. legitimately short ones ("It") never flagged; one stray � in a long title is not soup |
| `formats` (`mobi/parse.rs`) | **No offset change** (probe-verified correct already); new KF8 regression test mirroring the real file's header (version 8, `0x108`, obfuscated PDB name, record-0-relative fields, EXTH 100/101/503/524) in `mobi_tests.rs` |
| `scanner` (`books.rs`) | `book_title` shared by create + refresh: extracted title wins unless missing/soup, then filename fallback (`filename_title`: stem, `_`/`-` → space, whitespace collapsed, single `clean_text_field` rule). `link_metadata` drops soup creators, never stores them |
| `scanner` classification | Unchanged (`detect_format`: magic wins, single `Format` per file — `.azw3` + MOBI magic → `azw3`, `.mobi` + MOBI magic → `mobi`; `scan_commit` EPUB > MOBI > AZW3 preference untouched), now pinned by a twin-file test |

### Verification

- 429 tests passing (suite's own lines): api 2, auth 7, calibre 10,
  cli 8, collfs 15, core 2, formats 44 (42 + `is_garbage_field…`
  + `kf8_record_relative_offsets_and_exth`), jobs 4, scanner 37
  (35 + soup-fallback + classification tests), server 275, storage
  25; zero clippy warnings, fmt clean. One existing test updated to
  the specified fallback behaviour (`no-metadata` → `no metadata`).
- `jscpd crates frontend/src --min-lines 10 --min-tokens 50
  --threshold 5`: exit 0 (total ~2.7%, rust ~2.6%).
- Live proof (CLI `collection-add`/`scan` against a temp
  collection holding the user's file under its original name):
  `scan live: Completed gen=1 added=1 …`; `books` row =
  `Theodore Boone: The Accomplice: Theodore Boone 7 | en`
  (the real EXTH 503 title; the record title
  "Theodore Boone - The Accomplice" is what the header fields
  resolve to when EXTH is absent); author row = `Grisham, John`;
  `book_files` = `…/The Accomplice (Theodore Boone, n. 7) by John
  Grisham.azw3 | azw3 | present` (one row, single format);
  `SELECT title FROM books WHERE title LIKE '%�%'` → no rows;
  rescan `added=0 updated=0 moved=0 missing=0` (no flip-flop).
  No description was extracted because the file carries no EXTH
  103 record (verified in the header dump) — nothing to invent.
- PDB fallback keeps working: a no-EXTH KF8 file falls back to the
  record-0-relative record title; the obfuscated PDB name is only
  used when the record title is missing.
- File-size notes: `scanner_hostile_tests.rs` grew past 400 lines
  (test corpus for hostile filesystem + format behaviour, one
  responsibility — kept whole per the guideline); no production
  file over ~250 lines. The user's 1MB book was never committed;
  fixtures are synthetic byte arrays only.

Next slice: dual-format (KF7 + KF8 boundary at EXTH 121) metadata
— record-0-only parsing is correct for standalone AZW3 but
ignores the KF8 section's own header in dual-format files. Then
stateful Schemathesis + nightly fuzz CI (workflow + corpus
persistence). Phase 5 follows.
## Phase 4 — Group-by-author grid view (landed, `opencode/group-by-author-1`)

Library layout gains a third mode next to Grid/List ("By author"):
one row per author (alphabetical; books by title within the row),
each row a sticky author header button leading a horizontally
scrollable strip (`scroll-snap` per card) of the unchanged `bookCard`
components, so bulk checkboxes, title clicks, and SSE repaint keep
working. Client-side grouping over the current page's retained
items (≤ 50, documented page-scope v1); a multi-author book appears
in EACH author's row; author-less books land in a trailing "Unknown
author" group. Header click sets the library query to the author
name (FTS approximate match, documented in `pickAuthor`) and shows
the plain grid with a "Viewing books by X" banner whose
"← All authors" button restores the grouped/unfiltered state. New
CSS: `.author-groups`, `.author-group-row`, `.author-header`
(focus-visible ring), `.author-strip`, `.author-banner` (class names
avoid the edit-form authors widget's `.author-rows`/`.author-row`).

### Verification

- 425 workspace tests passing (api 2, auth 7, calibre 10, cli 8,
  collfs 15, core 2, formats 42, jobs 4, scanner 35, server 275,
  storage 25 — no Rust changes in this slice). `cargo
  clippy --workspace --all-targets -D warnings` clean, `cargo
  fmt --check` clean, `jscpd` green (110 clones / 2.63%, exit 0).
  `npm run typecheck` + `npm run build` green (Node v22.24.0 on
  this box, not v26 — same as the e2e README notes).
- Playwright `library-grouped.spec.ts` 2/2 (rows ≥2, the seeded
  same-author pair in one row of 2; header opens the filtered
  plain grid of 2 with the banner; back restores the grouped view;
  multi-author book in both rows; author-less book in Unknown);
  full suite 33/33 green. Screenshot: `/tmp/group-by-author.png`.
- File-size notes: `frontend/src/views/library.ts` 999 (holds
  `renderLibrary` — mode state, bulk bar, both list/search branches;
  the new pure grouping helpers `bookAuthors`/`groupByAuthor` went
  module-level; extracting the grouped view would split the shared
  selection/panel closures, so it stays whole); `style.css` 609
  (one design system + one rule group per feature area).

Next slice: grouped view over the full filtered set (not just the
current page) and the reader/OPDS surfaces for
multi-author display names.


## UI Phase 1 — Shell: grouped nav + user menu (landed, opencode/ui-phase-1)

The flat 8-item topbar became Browse / Organize / Admin groups
(DESIGN.md Layout) plus a user dropdown; the nav never scrolls
horizontally (`overflow-x: auto` deleted from `.main-nav`) and the
topbar is sticky at 56px (`--layout-topbar` shim). Group labels are
plain body-sm muted text (`role="group"` + `aria-label`, so the
groups are named for assistive tech and tests). The Admin group
(Users, Jobs) renders only when `me.role === "admin"`; the server
re-checks authorization on every route regardless of nav links.
Below 700px a single "Menu" button toggles the full grouped nav
as a dropdown panel (brand and user menu stay visible). The user
area is a dropdown button (display name, plus "(Admin)" hint for
admins) whose menu carries username, role (Admin/User), and Log
out; Escape closes with focus returned to the button and
click-outside closes, via one shared disclosure helper whose
document listeners are abort-scoped to each shell render.
`aria-current` + underline active state is unchanged. No routes,
views, or behavior beyond the shell changed; no new dependencies.

Two deliberate behavior changes, both mandated by DESIGN.md
Layout + the Phase 1 spec: (1) Jobs is now hidden from non-admin
users (jobs.spec.ts updated — bob's /jobs view still serves his
own scoped list; only the nav link is gone), (2) Log out moved
from a bare topbar button into the user dropdown (helpers.ts /
login.spec.ts updated to open the menu first). Token gaps
(currently hand-maintained shims in tokens.css): topbar height
56px (--layout-topbar), sticky + overlay shadows (--shadow-sticky,
--shadow-overlay), overlay layering (--z-overlay).

### Verification

- 429 workspace tests passing (api 2, auth 7, calibre 10, cli 8,
  collfs 15, core 2, formats 44, jobs 4, scanner 37, server 275,
  storage 25 — no Rust changes in this slice). `cargo
  clippy --workspace --all-targets -D warnings` clean, `cargo
  fmt --check` clean, `jscpd` green (112 clones / 2.65%, exit 0).
  `npm run build` (tsc + vite) green (Node v22.24.0 on the box,
  not v26 — same as the e2e README notes).
- Playwright 38/38 green, including the new nav-shell.spec.ts
  (5 tests: group labels + aria-current at 1280px with a
  no-horizontal-scroll assertion; Users hidden for non-admin,
  visible for admin; user menu open / Log out / Escape + focus
  return / click-outside; 390px Menu button + full panel + no
  horizontal scroll). Screenshots:
  frontend/test-results/phase1-library-1280.png (three labeled
  groups in one row, Library underlined active, user button right)
  and phase1-library-390.png (Menu button + open panel; the
  panel initially painted under the library bulk bar — fixed by
  giving the sticky topbar itself z-index: var(--z-overlay),
  since the panel's own z-index stays inside the header's
  stacking context).
- File-size notes: frontend/src/main.ts 378 (holds the router,
  the new grouped-nav construction, the shared disclosure helper,
  and the shell render; views stay in views/ per the module
  layout); style.css 678 (one design system + one rule group
  per feature area).
- e2e total is now 38 specs (was 33).

Next slice: Phase 2 — Library per DESIGN.md (page-head component,
facet rail + chips, bulk bar with Add-to-shelf primary + overflow,
view-toggle segmented control with a real active state, card
metadata hierarchy).


## UI Phase 2 — Library: sticky bulk bar, facet chips, display names (landed, opencode/ui-phase-2)

Segmented view-toggle with a real pressed state (filled primary /
on-primary via `[aria-pressed="true"]`) on Library and Shelf detail
(the shared `.view-toggle` class covers both). The bulk bar is now
sticky at the viewport bottom (`position: sticky; bottom: 0`,
`--z-bar: 10`, below the topbar's `--z-overlay: 20`), hidden at
zero selection (but kept visible while a status banner renders
inside it), with the `N selected` count in label weight, a Clear
button, Add-to-shelf (primary), and an Actions overflow menu
(Merge / Edit / Move; same disclosure pattern as the user menu).
The selection is session-scoped now: it survives pagination, layout
toggles, facet toggles, and live SSE repaints, and bulk ops act on
the whole (possibly cross-page) selection. Result totals are always
visible via "Showing X–Y of Z" (browse included), plus a page-size
select (25/50/100).

Facet chips: clicking a facet toggles a removable chip above the
results (never replaces the text query); text and chips AND (the
effective query is `text + facet values` as one FTS query). Active
facets carry `aria-pressed`. Facet/language values render through
`languageName()` (ui.ts, ISO primary subtags → display names, `und`
→ "Undetermined", unknown codes fall back to the raw code). Card
metadata is capped at three facts (authors ink; series · year ·
language muted; progress as a thin progressbar), with source rating
and your rating as separate labeled components ("Source ★ N" /
"Yours N"). Missing covers show title + author text on the border
color; card titles clamp to 2 lines; list view's `Lang` header is
`Language`; book detail shows the language display name. Drive-by:
nav landmark renamed "Library" → "Primary" (main.ts).

API gap (no API change this slice): browse-mode facets. `listBooks`
returns no facet data and `/search` rejects an empty `q` (400), so
no match-all facet fetch exists — the facet rail renders in search
mode only. Language/format chips are best-effort FTS terms (the
FTS index has no language/format columns); author/series chips are
precise. Documented in the library.ts module comment. By-author
strips keep the mode and gain a right-edge fade affordance.

Token gaps (hand-maintained shims in tokens.css): bulk-bar layering
`--z-bar: 10`; card progress thickness
`--layout-progress-height: 4px`. No new dependencies, no Tailwind,
no API/backend changes.

### Verification

- 429 workspace tests passing (api 2, auth 7, calibre 10, cli 8,
  collfs 15, core 2, formats 44, jobs 4, scanner 37, server 275,
  storage 25 — no Rust changes in this slice). `cargo
  clippy --workspace --all-targets -D warnings` clean, `cargo
  fmt --check` clean, `jscpd` green (109 clones / 2.58%, exit 0).
  `npm run build` (tsc + vite) green (Node v22.24.0 on the box).
- Playwright 43/43 green, including the new
  library-phase2.spec.ts (5 tests: bulk bar hidden at 0 / visible on
  select / hidden after Clear at 780px; selection across page-size +
  layout re-renders; facet chip add/remove narrows/widens with
  text+chip AND; "English"/"Undetermined" never raw codes incl. a
  language-patched book; pressed-segment computed background +
  page-size select). Existing specs updated for the Actions menu
  (library-bulk-edit, move-copy, sse-consume) and the card progress
  bar (progress-sync). Screenshots:
  frontend/test-results/phase2-library-grid-1280.png,
  phase2-library-list-1280.png, phase2-bulk-bar-780.png,
  phase2-chip-filtered.png.
- One honest limitation: with 5 seeded books and page sizes ≥25, an
  actual offset change to page 2 is not exercisable in e2e; the
  selection-survival test covers the shared render() path (page-
  size re-render + layout toggle). True two-page survival is a
  seed-size gap, not a code path.
- File-size notes: `frontend/src/views/library.ts` 1211 (module =
  one view: browse/search branches, bulk bar, chips, grouped view;
  the bulk panel closures share selection/panel state, so it stays
  whole); `style.css` 819 (one design system + one rule group per
  feature area); `ui.ts` 160 (DOM helpers + languageName +
  coverImg fallback).

Next slice: Phase 3 — Book detail per DESIGN.md (sticky header
with Read/Download primary actions, compact progress strip, Files,
secondary sections in a right rail; language display names already
landed here).

## UI Phase 3 — Book detail: sticky Read header, rail layout (landed, opencode/ui-phase-3)

The seven-section single-column scroll is retired. Book detail is
now a main column (sticky header / compact progress strip / Files)
plus a right rail at >=900px holding Edit metadata, Match
metadata, Move / Copy in that order; the rail stacks below the
main column on narrow viewports. The sticky header (cover at
112px, h1, meta dl, primary actions) sticks under the topbar
(`top: var(--layout-topbar)`, `z-index: var(--z-bar)`, below the
topbar overlay layer). Primary actions: Read (btn-primary;
single readable file links straight to /reader/:uuid?file=<id>,
multiple files open a small picker panel with one Read per file
via the shell/library disclosure shape), Download (first file),
and Add to shelf (the existing picker, relocated inline into the
header actions - no standalone section). The duplicated Title row
is dropped from the meta dl (the h1 carries it). Progress is a
compact strip (percent + last read) with ONE labeled ratings
group: Source rating (imported value, still editable in the Edit
metadata form) vs Your rating (per-user, same putProgress
save/clear behavior and 0-10 validation). The Files table gains
an Actions header, short Read/Download buttons (the filename is
already the File cell), and a nowrap Size cell (the 13.8 / MiB
wrap is gone); the split bar and its at-least-one-file hint are
unchanged. Edit/Match/Move internals are untouched.

Drive-by (Phase 2 review finding, scope-growth vs server caps):
the session selection can exceed the server 100-uuid batch cap
(shelf-batch / bulk-edit / move are each 100, 400 above). The
library bulk bar now disables Add/Edit/Move past 100 with the
muted note "Selection is capped at 100 books for batch actions
(server limit)". Merge is deliberately NOT capped client-side;
the server <=20 rule and its 422 stay the feedback. That guard
is the only library.ts change this phase.

Token gaps (hand-maintained shims in tokens.css): sticky-header
cover `--layout-cover-detail: 112px`; right-rail width
`--layout-rail-width: 320px`. No new dependencies, no Tailwind,
no API/backend changes.

### Verification

- 429 workspace tests passing (api 2, auth 7, calibre 10, cli 8,
  collfs 15, core 2, formats 44, jobs 4, scanner 37, server 275,
  storage 25 - no Rust changes in this slice). `cargo
  clippy --workspace --all-targets -D warnings` clean, `cargo
  fmt --check` clean, `jscpd` green (111 clones / 2.60%, exit 0).
  `npm run build` (tsc + vite) green (Node v22.24.0 on the box).
- Playwright 48/48 green, including the new
  book-detail-phase3.spec.ts (5 tests: single-file header Read
  navigates to the reader with the file id in the URL; multi-file
  Read opens the picker and the chosen file navigates; sticky
  header computed position/top + no Title row + ratings group +
  short actions + nowrap size + rail order; >100 selection
  disables Add/Edit/Move with the cap note while Merge stays
  enabled; screenshots at 1280/780 asserting Read above the fold
  plus rail-vs-stacked geometry). Existing specs updated for the
  short Read buttons (reader-view, progress-sync scope the header
  primary to .book-detail-header). Screenshots:
  frontend/test-results/phase3-book-detail-1280.png and
  phase3-book-detail-780.png; page heights 1599px at 1280 and
  2260px at 780 (DESIGN.md pre-Phase-3 height was ~2,400px).
- Honest stub notes: the multi-file leg stub-widens the real
  detail GET to two files (seeds are single-file; a real
  two-file book needs a merge that would destroy shared
  fixtures), and the >100 leg stubs the list GET to 101 books
  returned on one page. What runs for real in both legs is the
  component path under test (picker disclosure + navigation;
  bulk-bar sync() disable logic + cap note), only the payload
  shape is widened.
- Pre-existing bug found, NOT fixed (out of scope - the only
  library.ts change allowed this phase was the cap guard): the
  pagination Next/Previous buttons always render disabled. The
  `h()` helper sets `disabled: ""` as an attribute, and a
  present boolean attribute disables the button regardless of
  value, so offset pagination past page 1 is unreachable in the
  UI (Phase 2 e2e only ever asserted the disabled state at 5
  books). Follow-up slice should fix the helper or the call site
  and add a two-page e2e.
- File-size notes: `frontend/src/views/book.ts` 756 (one view:
  header + progress/ratings + files + shelf picker + edit/match/
  move sections; section closures share detail state, so it stays
  whole); `style.css` 958 (one design system + one rule group per
  feature area, Phase 3 group appended); `library.ts` 1227
  (Phase 2 file + the 100-cap guard in sync()).

Next slice: Phase 4 — Admin / health per DESIGN.md (Users, Jobs;
tables with >6 columns must not overflow the page), plus the
pagination disabled-attribute fix noted above.

## UI Phase 4 — Admin & health (landed, `opencode/ui-phase-4`)

Implemented directly by Hermes (the delegation fallback model
`meta/muse-spark-1.3-contributor` in `fallback_providers` is not
an OpenRouter model, so subagent dispatch dies at startup; the
review discipline — gates re-run, diff read, screenshots — was
unchanged; see the delegation note in the report).

Jobs: state → badges (done/running/failed/queued, `dead` → Failed,
`cancelled` → Cancelled; raw state strings never render); times →
relative (`3m ago`, absolute in `title`). The Jobs and Users
tables scroll inside `.table-scroll` (never the page) with a
sticky-right Actions column.

Users: create form rebuilt on the labeled `field-grid` pattern
(visible labels, placeholders as hints; aria-labels kept equal to
the visible labels so the accessible names match); Role/Status →
badges (Admin/User/Active/Disabled); Created → relative time;
Sessions panel shows `Session N` + device + expiries (the raw
token prefix no longer renders; revoke still keys on it
internally); password reset behind a per-row disclosure; table in
the shared scroll container. Two CSS regressions found by
screenshot and fixed in-slice: badges shipped without padding
(`.badge` gained `4px 8px` + radius), and the Admin checkbox
stretched in its grid cell (`.field-grid > .check` pins to
start). A global `[hidden] { display: none !important }` guard was
added — author `display: flex` beats the UA hidden rule, which
made the reset form show despite `hidden`.

Collections: browser table ABOVE the create form (steady-state
primary content first); same labeled form pattern; mode select
options descriptive ("Read-only — files never modified" /
"Managed — LGL may move/copy files", values unchanged); table
mode column short display form (Read-only/Managed).

Duplicates + Suggestions: group heading leads with the first
book's title (was `Hash abc…`), counts second, hash demoted to a
muted detail line. Merge survivor unified to the radio picker
(Library pattern, first listed = default, sent as `into`) in both
views; confirm copy and the bar's "Survivor defaults to …" label
updated to match. Reason + confidence stay on suggestion cards.

Missing: page-head component; each row's collection name links
to the Collections page; writers/admins get an inline Rescan (one
consistent blocking POST — the same call the Collections writer
path uses — with the counts banner; the async admin poll exists on
the Collections page and is not duplicated here). Status slot sits
above the re-rendered body so banners survive row refreshes.

Fold-in 4a (Hermes screenshot finding): the topbar still
clipped at 780px — the Menu collapse only engaged <700px. The
fit point was measured in-browser (inline topbar needs 1067px:
fits at 1100, not at 1000); the breakpoint is now 1120px, e2e
asserted at 780 and 1000 with the stale "below 700px" comment
updated.

Fold-in 4b (pagination always-disabled bug, fixed here): `h()`
set every attribute unconditionally, so `disabled: cond ?
"disabled" : ""` put a present `disabled` attribute on every
pagination button. `h()` now treats `disabled` by value
(empty = enabled) and `hidden` by presence (empty = hidden), so
all four pagination builders (library, duplicates, missing,
suggestions) page for real. New e2e drives Next/Previous across
3 stub-widened pages.

Token gaps (hand-maintained shims in tokens.css): none new —
badge layout rides on the existing success/primary/danger/border
tokens. No new dependencies, no Tailwind, no API/backend
changes.

### Verification

- 429 workspace tests passing (api 2, auth 7, calibre 10, cli 8,
  collfs 15, core 2, formats 44, jobs 4, scanner 37, server 275,
  storage 25 — no Rust changes in this slice). `cargo
  clippy --workspace --all-targets -D warnings` clean, `cargo
  fmt --check` clean, `jscpd` green (exit 0). `npm run build`
  (tsc + vite) green.
- Playwright 56/56 green, including the new
  admin-health-phase4.spec.ts (8 tests: job badge + relative time
  + sticky actions + in-container scroll at 780px; no page
  overflow on Users/Jobs at 780px; labeled create form + badges
  + relative created + reset disclosure hidden-until-toggle;
  collections table-above-form by bounding box + labels +
  descriptive mode options; duplicates title-first heading +
  hash detail via a stubbed group; missing collection link +
  Rescan button + inline scan banner; pagination Next actually
  paging 1→2→3 with the disabled states flipping; topbar fit at
  780/1000 via the Menu collapse). Existing specs updated for
  the badge label text ("Done"/"Active"/"Disabled"), the
  labeled create form, and the prefix-free revoke banner.
- Screenshots eyeballed by Hermes on the live build (Users —
  badges/labels/checkbox fixed in-slice; Jobs/Duplicates via e2e
  geometry + heading assertions).
- Stub notes: duplicates group + missing row + pagination totals
  75 are stub-widened payloads over the real component paths
  (radio picker, rescan POST + banner, pagination rendering),
  because the 5 seeds produce no duplicate group, no missing
  file, and only one real page.

Next slice: Phase 5 — Shelves (Add-a-book above the grid, Delete
out of the header, shelf-card metadata hierarchy), login (form
above the fold), reader chrome (Back-to-book + file switcher).

## UI Phase 5 — Shelves, login, reader (landed, `opencode/ui-phase-5`)

Implemented directly by Hermes (same delegation note as Phase 4:
the fallback model is invalid, so subagent dispatch dies at
startup).

Shelves: Add a book now sits ABOVE the shelf contents (the only
action for an empty shelf used to be below the fold); the empty
state carries an "Add a book" button that focuses the add search.
Delete shelf left the header row (where it sat next to the layout
toggle) for a "Shelf settings" disclosure at the page bottom with
an inline confirm in the banner pattern — no native confirm().
The layout toggle hides for empty shelves. Shelf cards get the
Phase 2 metadata hierarchy (authors ink / series-year-language
muted with display names / labeled Source-vs-Yours ratings /
progress bar), the row header "Lang" becomes "Language", and the
progress bar moved to `ui.ts` shared by Library and Shelves
(removing the Library copy so three copies don't exist).

Login: two columns on desktop — form left (brand h1, then the
task), hero right — so the form fits above the fold at laptop
heights (before it sat under an 890px hero-first stack). Below
900px the page stacks with a short 224px hero banner under the
form. Heading order fixed (h1 brand before the "Log in" h2).

Reader: sticky sub-header under the topbar with "← Back to book",
the title, and — when the book has >1 file — a file switcher
select that navigates to the chosen file. The old h1 + bottom
Back link are gone. The dev-fallback frame no longer leaks raw
MIME/byte counts: it renders the title plus "In-browser reading
isn't switched on for this server yet. Download the book file…"
(`reader-view.spec.ts` updated to assert the absence of raw
values; the isolated-mode epub.js specs pass unchanged).

Token gaps (shims in tokens.css): `--layout-hero-mobile: 224px`.
No new dependencies, no Tailwind, no API/backend changes.

### Verification

- 429 workspace tests passing (api 2, auth 7, calibre 10, cli 8,
  collfs 15, core 2, formats 44, jobs 4, scanner 37, server 275,
  storage 25 — no Rust changes in this slice). `cargo
  clippy --workspace --all-targets -D warnings` clean, `cargo
  fmt --check` clean, `jscpd` green (exit 0). `npm run build`
  (tsc + vite) green.
- Playwright 60/60 green, including the new
  shelves-login-reader-phase5.spec.ts (4 tests: login submit
  above the fold at 1280x800 with form-left/hero-right geometry;
  shelf detail with Add-a-book above contents, empty shelf with
  no toggle + the empty-state action, Delete behind Shelf
  settings with the inline confirm deleting to /shelves;
  reader sub-header with Back link + title, no switcher for a
  single-file book, friendly fallback text and no raw MIME/bytes;
  multi-file switcher via a stub-widened detail payload with
  selectOption navigation).
- Login + shelf + reader layouts screenshot-checked by Hermes on
  the live build.

Next slice: Phase 6 — Continue Reading at the top of Library
(Manuel's decision) + per-collection Library filter. Both need
backend slices first (in-progress list endpoint; collection param
on /books + /search with post-filter counts).

## UI Phase 6 — Continue Reading + per-collection filter (landed, `opencode/ui-phase-6`)

Implemented directly by Hermes (same delegation note as Phases
4-5: the fallback model is invalid, so subagent dispatch dies at
startup).

Backend (new, additive): `GET /api/v1/reading` — the caller's
in-progress books, most-recently-read first. "In progress" is
graded in SQL from the caller's own `user_book_state` blob
(`json_extract(progress_json, '$.percent')` present and < 100; a
corrupt blob excludes, exactly like `parse_progress`); the
visibility rule matches the book list (≥1 present file in a
readable collection; hidden excluded), so a book whose last
readable copy was removed drops out automatically. Each item
carries the `file_id` from the stored position for a reader
deep-link. `?collection=<name>` on `/books` and `/search` (hits,
facets AND totals narrowed — the FTS "matched" CTEs take an
optional narrow clause; the book list reuses the existing
in-collection storage query). A name that does not exist and a
name the caller cannot read answer identically (400
`invalid_input` "unknown collection" — collection names are
listable, so there is no oracle). Contract-map entry
`reading_contract`, OpenAPI spec regenerated
(`LGL_WRITE_SPEC=1`).

The one real bug found in this slice was mine: I bound
`collection_id` unconditionally, but the narrow clause's `?`
only exists when narrowed. sqlx ignores extra *trailing* binds,
so counts/facets looked right while the rows query got shifted
binds (`LIMIT` received the page limit value, `OFFSET` the
offset, and in the non-admin rows query `LIMIT` received the
`user_id`) — returning empty pages with correct totals. It
surfaced in 3 old tests (`counts_and_facets_are_post_filter`,
`search_contract`, the file_name index test). Fixed by binding
`collection_id` ONLY when narrowed, everywhere the CTEs are
used (total, rows, and all 8 facet aggregates — the facet
queries now share one `facet_query` helper so the rule lives in
one place). Narrowed queries were always correct, which is why
the new tests passed before the old ones caught it.

Frontend: `listReading(limit, offset)` → Continue Reading rail
at the top of Library (between the page head and the search bar,
horizontal card scroller with cover, progress bar, "43% read ·
Last read 4d ago"); cards link to `/reader/{uuid}?file=<id>` when
the position carries a file, else the book page. The rail is
built once at mount (live repaints never re-fetch it) and hides
itself on any fetch failure, so a standing rail can never block
the library list. `?collection=` narrows both browse and search
with a banner + back button (the author-filter pattern);
collection rows on the Collections page link to
`/books?collection=<name>` (the Library's path alias; `/library`
is not a route — caught by e2e).

### Verification

- 429 workspace tests passing (server suite grew from 275 to 279
  with the new reading tests). `cargo
  clippy --workspace --all-targets -D warnings` clean, `cargo
  fmt --check` clean, `jscpd` green (exit 0). `npm run build`
  (tsc + vite) green.
- Playwright green, including the new library-phase6.spec.ts
  (3 tests: rail hidden when empty / renders above the search
  bar with the file deep-link when stubbed; collection row
  deep-links, banner + clear; filter persists through search).
- Server suite plus contract map + spec-export green against the
  regenerated `docs/openapi.json`.

Program complete: Phases 0-6 (tokens, shell/nav, library/
shelves/collections, book detail, admin/health pages, shelves/
login/reader, continue-reading/collection filter) are all
merged. The UI-findings backlog is done; no further slices were
planned.

## Nav dropdowns (landed, `opencode/nav-dropdowns`)

Frontend-only: the topbar grouped nav (label + inline links) is
now three dropdowns — Browse / Organize / Admin buttons
(`aria-haspopup="menu"`, `aria-controls` → overlay panel, links
stacked vertically, DESIGN.md Elevation shadow/radius/border via
tokens). Reuses `wireDisclosure` with a per-dropdown click-outside
exemption + a shared registry so only one nav dropdown is open at
a time; Escape refocuses the button; link clicks navigate via the
existing `dataset.route` interception and close the panel. The
group containing the current page gets `nav-group-btn-active`
(ink / label weight / underline, the `nav-link-active` token) on
its button; the link keeps `aria-current="page"`. Admin stays
admin-only. Mobile (<1120px): the "Menu" panel is unchanged and
the group buttons still open their panels inside it, now
in-flow (static) so an open panel pushes the next group's button
down instead of covering it — every link reachable, no sideways
scroll. No Rust/API changes.

### Verification

- 433 workspace tests passing, 0 failed (no Rust changes in this
  slice). `cargo clippy --workspace --all-targets -D warnings`
  clean, `cargo fmt --check` clean, `jscpd` green (2.93%, exit 0).
  `npm run build` (tsc + vite) green.
- Playwright 65/65 green, including the rewritten
  nav-shell.spec.ts (7 tests: buttons visible/links hidden until
  opened, one-open-at-a-time, Escape refocus, link navigation,
  active group + `aria-current`, admin-only, mobile Menu panel
  exposing all links, no horizontal overflow at 1280px/390px).
- Scripted live check (e2e-boot server + real Chromium, DOM/aria
  only): Browse `aria-haspopup=menu`/`aria-expanded=false`/
  `aria-controls=nav-panel-browse` with Shelves hidden → open →
  `aria-expanded=true`, Shelves visible, Library
  `aria-current=page`, Browse button active → click Shelves →
  `/shelves`, dropdown closed, no horizontal overflow. Green.
## Full-text search Phase A — FTS5 body index + `GET /api/v1/search/text` (landed, `opencode/fulltext-search-a`)

EPUB body text indexed per FILE (not per book) and searchable behind
the same collection-access SQL authz as metadata search. No
embeddings, no vector search, no sqlite-vec (Phase B, local-only,
config-flagged — not touched here). MCP/frontend untouched: this
slice is backend-only (no `frontend/src/main.ts` or `style.css`
changes).

| Surface | Behaviour |
|---|---|
| Migration `0009_fulltext_chunks` | `chunks(id, file_id → book_files ON DELETE CASCADE, chapter_title, location, chunk_index, content)` + `chunks_fts` external-content FTS5 (`content='chunks'`, `content_rowid='id'`, `porter unicode61 remove_diacritics 2`) + `chunks_ai/ad/au` sync triggers + `chunk_index_state(file_id PK → book_files CASCADE, fingerprint, chunk_count, indexed_at)`. Tokenizer differs from `books_fts` (`unicode61 remove_diacritics 2`) only by added `porter`: body text gets stemming, metadata stays exact. Fingerprint reuses `book_files.fingerprint` (size + head/tail blake3) — no second hash |
| Extraction (`lgl-formats`) | `extract_epub_text`: walk the OPF spine in reading order; per spine doc strip XHTML via quick-xml reusing `check_xml_bytes` (DTD/entity rejection), `max_xml_depth`, deadline; paragraph/heading boundaries kept as `\n`; chapter title from nav/NCX TOC label for the spine href, else first h1–h6; `location` = spine href. New cap `ParseLimits::max_extracted_text_bytes` (20 MB/file) so many spine docs cannot grow retained text unboundedly. `chunk_sections`: ~1500-char windows, 200-char overlap, paragraph/sentence-preferred breaks, deterministic (`chunk_index` stable). EPUB only; MOBI/AZW3 explicitly NOT indexed (skip, no stub) |
| Indexing pipeline | `Db::index_file_chunks(file_id, fingerprint, chunks)`: single transaction — DELETE + INSERT (FTS sync via triggers only) + state upsert. Scanner hook: synchronous AFTER the scan commit (no background executor in the scanner context), idempotent via fingerprint; failures warn with file id only (never book text) and never fail/roll back the scan. CLI backfill `lgl index [--collection NAME]`: walks present EPUB files, skips unchanged, prints indexed/skipped/failed |
| `GET /api/v1/search/text?q=&limit=&offset=` | Same auth/validation as `/search` (empty/whitespace/control/oversize `q` → 400 `invalid_input`). Storage `search_text(collection_ids, …)`: `fts_escape(q)` → `chunks_fts MATCH`, bm25 rank, `snippet()` with `<b>` highlights, EXISTS over present `book_files` in readable collections (copied from `search_books`); empty collection list matches nothing; `(hits, total)` paged like `/search`. DTO: book_uuid, book_title, file_id, file_uuid, chapter_title, location, snippet, rank. Snippet is stored content with `<b>` the ONLY markup (frontend must sanitize, treat all else as literal text). No book filter (omitted: Phase A core is q+limit+offset) |

### Verification

- 444 workspace tests passing (api 2, auth 7, calibre 10, cli 8,
  collfs 15, core 2, formats 47, jobs 4, scanner 37, server 281,
  storage 31 — +15 over 429). `cargo
  clippy --workspace --all-targets -- -D warnings` clean, `cargo
  fmt --check` clean, `jscpd crates frontend/src` green (2.95%,
  exit 0). New tests: storage (index/search/highlight, reindex
  stability + change, CASCADE delete of file row + state, FTS5
  special-char safety `C++: foo-bar (test)` / unbalanced quotes /
  `OR 1=1` never error/widen, authz zero-hits, cross-collection
  move keeps search via new collection), formats (spine order,
  tag strip, chapter title, paragraph breaks, deterministic
  chunk overlap, XXE rejected), server contract (happy path +
  validation + read/write both search + invisible never leaks,
  OpenAPI-validated). OpenAPI spec regenerated (`LGL_WRITE_SPEC=1`).
- Positive control: `git stash -u` pre-change tree has no
  `0009_fulltext_chunks.sql` migration and no
  `storage_fulltext_tests.rs` (`cargo test -p lgl-storage
  storage_fulltext` runs 0 tests) — the new tests cannot fail
  pre-change because the tables/tests do not exist there.
- Live run (real EPUB via `scripts/make-epub.py`, marker
  `quokkafeather` in body): scan indexed via the hook
  (`chunks: 1`); `lgl index --collection main` →
  `indexed=0 skipped=1` (idempotent), then with state cleared
  `indexed=1`, again `indexed=0 skipped=1` (resumable). Alice
  `q=quokkafeather` → `total:1` with `snippet` carrying
  `<b>quokkafeather</b>` plus book/file/chapter/location fields;
  bob (no access) → `total:0`; empty `q` → 400.
- Known cosmetic: spine-doc `<title>`/header text is included in
  the extracted body text (e.g. snippet shows the doc title).
  Snippet sanitization is the future UI's contract (see DTO docs).

Next slice: Phase B vector/RRF (local embeddings only, config-flagged;
sqlite-vec vs `libsqlite3-sys` 0.40 compatibility to resolve;
avoid `FULL OUTER JOIN` in the hybrid query).

## Upload UI (landed, `opencode/upload-ui`)

Frontend-only: the landed `POST /api/v1/uploads` endpoint now has
a UI. A secondary "Upload" button in the Library page head
(Search stays the view's one primary) opens an inline dialog
panel (`role="dialog"`, `aria-labelledby`, in the bulk-panel
visual language — DESIGN.md "inline, never modal-native"; no
native `<dialog>`, no new routing) with a `multiple` file
picker (`accept=".epub,.mobi"` as a hint only — the copy says
"EPUB/MOBI only, checked by content"; the server sniffs magic
bytes). Files upload SEQUENTIALLY (one `uploadBook` request
per file, since the endpoint is single-file) with per-file
rows: `filename — uploading…` → `imported` / `already in
library` (deduplicated, with a "View book" link to the returned
`book_uuid` in both cases) / `failed: <problem detail>` — one
failure never aborts the queue. After ≥1 import the Library
re-renders with the `Uploaded N book(s).` banner (the
`bulkFlash` pattern); the dialog stays open showing results.

Read-only determination reuses the missing.ts/move.ts
precedent verbatim (`listCollections()` +
`level === "write"`, never `user.role`). Fail-closed: the
button starts disabled and is only enabled once a write
collection is proven (no enabled-then-401 flow); a
collections-fetch failure leaves it disabled (the missing.ts
degradation — the Library list stays usable). The disabled
button is wrapped in a span carrying `title="read-only user"`
(a natively disabled button fires no mouse events) with an
`aria-describedby` visually-hidden explanation; it never opens
the dialog. Client: `UploadResponse` DTO + guard
(`api_dto.ts`/`api_guards.ts`, mirroring `dto_uploads.rs`)
and `uploadBook(file)` via a dedicated multipart transport
(`requestMultipart` — NOT the JSON helper, which would stamp
`application/json` over the boundary; same 401/problem/guard
handling, and no timeout/abort, matching the rest of the
client, so 500 MiB uploads are not cut off). No Rust/API
changes; DESIGN.md unchanged (the Library layout description
— search row, facet rail + results — is untouched; Upload is
a page-head secondary action).

### Verification

- 433 workspace tests passing, 0 failed (no Rust changes in
  this slice). `cargo clippy --workspace --all-targets -D warnings`
  clean, `cargo fmt --check` clean, `jscpd` green (2.95%, exit 0).
  `npm run build` (tsc + vite) green (node v22.24.0 on this box,
  as documented in `frontend/e2e/README.md`).
- Playwright 71/71 green (65 pre-existing + 6 new
  `upload.spec.ts`: writer happy path + book in library;
  Escape/focus-return; re-upload → "already in library" with no
  duplicate; read-only bob greyed-out + hover title +
  `aria-describedby` + no dialog; invalid file per-file failure;
  multi-file bad-first queue-continues). Positive control: the
  read-only + invalid tests run against the stashed pre-change
  tree fail with `getByRole('button', {name:'Upload'})`
  "element(s) not found" (no button / no dialog).
- Scripted live check (e2e-boot server): alice login →
  `curl -F file=@live-upload.epub /api/v1/uploads` → 201
  `{"book_uuid":"…","file_id":6,"deduplicated":false}` → search
  returns the uploaded title, `total:1`. The dialog flow itself
  is covered by the Playwright run above (real Chromium, DOM
  assertions only).

Next slice: upload progress for large files (the current
client is fetch-based, so per-file progress is status text
only — byte-level progress would need an XHR/upload-progress
transport change), and a destination-collection picker if
`uploads_collection` is ever unset in deployments where the
"first writable by name" default is surprising.

## Upload progress (landed, `opencode/upload-progress`)

Frontend-only: byte-level per-file progress for the Upload
dialog. `uploadBook` (and only it) moved from fetch to
`XMLHttpRequest` (`xhr.upload.onprogress` → `loaded/total`,
`withCredentials` for the same-origin session cookie, no
`Content-Type` so the browser keeps the multipart boundary,
`xhr.timeout` never set). XHR was chosen over fetch
`ReadableStream` upload streaming (`duplex: "half"`):
browser/TS support for the latter is incomplete, while XHR
progress works in every modern browser. `requestJson` is
untouched; error semantics are preserved exactly (401 →
`UnauthorizedError` + `onUnauthorized` before the body is
read, problem+json → `ApiProblemError` title/detail,
network error → `ApiProblemError(0, "network_error", …)`,
`isUploadResponse` guard at the boundary, no timeout) —
the only new outcome is caller abort → `UploadCancelledError`.
The dialog reuses the `ui.ts` progress-bar helper (now with
an optional caller label and a `null` indeterminate mode:
no `aria-valuenow`, animated fill, never `NaN%`) showing
percent + "x of y" (`formatSize`) per file; on complete the
bar hits 100% then the existing imported/already-in-library
line, on failure/cancel the bar is removed for the
failed/cancelled line. A "Cancel upload" button aborts the
in-flight XHR; that file reports "cancelled" (not "failed")
and the queue STOPS (remaining files not attempted), dialog
open, focus to the file input. Close/Escape while busy now
also abort (previously ignored) since Close is no longer
disabled mid-upload. Limitation: no unmount hook (Library
teardown clears the host), so navigating away mid-upload
cannot abort the current file — it finishes against
detached DOM and the next file is not started.

### Verification

- `npm run build` (tsc + vite) green (node v22.24.0 on this
  box, not v26 — reported, not worked around); `cargo
  fmt --check` clean; `jscpd crates frontend/src` 2.94%
  (exit 0). No Rust files touched, so `cargo clippy/test`
  were out of scope for this slice (the server binary was
  rebuilt only to embed the new bundle for e2e).
- Playwright `upload.spec.ts` 11/11: the 6 pre-existing
  tests pass unmodified (diff is additions-only in the
  spec), plus 5 new: CDP-throttled real upload shows an
  intermediate percent and records 100% before "imported"
  (MutationObserver order log — polling can miss the
  transient 100%; Playwright route interception was probed
  and rejected for progress because intercepted bodies
  never fire `xhr.upload` progress), cancel mid-upload →
  "cancelled" + queue stopped + dialog open/focus, and 3
  stubbed error-parity tests (problem detail verbatim,
  network abort → "could not reach the server", 401 →
  /login via the hook).
- Full suite: 75/76 in two runs (one pre-existing flake:
  `book-detail-phase3` "route already handled" — fails
  intermittently on the stashed clean tree too, passes in
  isolation; sibling suite running in parallel on the same
  box). All upload tests green in every run.
- File-size notes: `upload.ts` 292, `api_client.ts` 617
  (XHR transport + `Api` surface, split by area as before).
  Note: a bare `git stash pop` during the clean-tree check
  popped a sibling worktree's stash (shared stack);
  recovered as the "RECOVERY menu-keyboard WIP" stash
  entry + `/tmp/menu-keyboard-wip-RECOVERY.patch` — no
  stash use remains in this branch.

Next slice: a destination-collection picker if
`uploads_collection` is ever unset in deployments where the
"first writable by name" default is surprising.
## Menu keyboard semantics (landed, `opencode/menu-keyboard`)

Frontend-only: the three disclosure menus (nav-group dropdowns +
user menu in `frontend/src/main.ts`, Library Actions menu in
`frontend/src/views/library.ts`) now implement the WAI-ARIA menu
keyboard model from one shared implementation — `wireMenu` in
`frontend/src/ui.ts`. `main.ts`'s `wireDisclosure` remains only
for the mobile "Menu" disclosure (not a menu; unchanged), and
`library.ts`'s `wireActionsMenu` is now a thin adapter over
`wireMenu` (visibility `apply` + `isAlive` self-removal), so
keyboard logic exists exactly once. Mouse behavior is untouched
(click toggle, click-outside, hover/positioning, active-group
underlines, mobile in-flow panels). Behavior: button
Enter/Space/ArrowDown opens + focuses the first item, ArrowUp
opens + focuses the last; in the panel ArrowDown/ArrowUp move
with wrap-around, Home/End jump to first/last, Escape closes +
returns focus to the button, Tab closes and lets focus move on
(no trap, no return); disabled items (Actions Merge below two
selections) are skipped. Nav links + Log out gained
`role="menuitem"` (links keep `href` + `dataset.route`; Enter
on a menuitem link navigates via the same document-level route
interception — e2e-verified). Focus visibility uses the
existing universal `:focus-visible` rule (tokens.css: 2px
primary outline) — no new tokens, no CSS change. Type-ahead is
deferred (1–4 items per menu; see `wireMenu` docs). DESIGN.md
unchanged (no user-visible behavior description there covers
keyboard interaction; Layout prose still describes the overlay
menus accurately).

### Verification

- `npm run build` (tsc strict + vite) green; no `as any` /
  `@ts-ignore`; no Rust changes.
- Playwright: all pre-existing nav-shell + library specs pass
  (selectors only: nav panel items + Log out re-queried as
  `menuitem` after the role change — same visibility/click
  assertions, mouse behavior unchanged) plus 3 new keyboard
  tests (nav dropdown, user menu, Actions menu incl.
  disabled-skip). Positive control: new keyboard tests fail on
  the stashed pre-change tree.

## Full-text search Phase B — semantic vectors + hybrid RRF (landed, `opencode/fulltext-search-b`)

Semantic search over the Phase A chunks: local embeddings
(`lgl-embed`, local-only — no API provider, ever), vectors as a plain
BLOB keyed by `chunks.id`, scored in Rust (cosine = dot of
L2-normalized vectors), fused with FTS by Reciprocal Rank Fusion in
Rust (never a FULL OUTER JOIN). `GET /api/v1/search/text` gains
`mode=fulltext|semantic|hybrid`; embeddings are OFF by default
(Phase A behaviour is then byte-identical).

**Step 0 spike verdict (compat with sqlx 0.9 / libsqlite3-sys 0.40):
sqlite-vec NOT adopted; BLOB fallback chosen.** Evidence, compiled +
run, not read: `sqlite-vec` 0.1.9 (and 0.1.10-alpha.4) compiles
alongside `sqlx 0.9.1` / `libsqlite3-sys 0.40.0` with a unified link
(spike build green; sqlite-vec ships NO `links = "sqlite3"` and NO
libsqlite3-sys dependency — it `cc`-compiles `sqlite-vec.c` into a
static lib with `#[link(name = "sqlite_vec0")]` only). BUT
registration requires `sqlite3_auto_extension(vec_init)` — an
`unsafe` FFI call that `unsafe_code = "forbid"` blocks, with no safe
wrapper in 0.1.10-alpha.4 and no auto-extension hook in sqlx 0.9 (only
`load_extension(path)` for on-disk `.so` files, which sqlite-vec does
not ship; vendoring its ~250 KB C source to build one was rejected as
fragile/fragile distribution). `toolu-orm-sqlite-vec-register`
(rusqlite-based) was rejected: extra `libsqlite3-sys` link + process-
global registration. Fallback cost measured on the reference box
(2 cores): pure dot 3.3 GB/s (1T), 6.3 GB/s (2T) from Vec<f32> — but
end-to-end SQLite BLOB stream (200k × 512-dim): ~0.35 GB/s
(fetch-bound, ~10× arithmetic), i.e. 200k visible vectors ≈ 1.2 s,
2M ≈ 12 s. With the collection ACL applied in SQL as part of the
candidate fetch (never after LIMIT), the scan covers visible chunks
only; FTS stays instant. Verdict: viable at personal-library scale,
zero native deps, zero `unsafe` — chosen.

| Surface | Behaviour |
|---|---|
| Migration `0010_chunk_vectors` | `chunk_vectors(chunk_id INTEGER PK → chunks ON DELETE CASCADE, embedding BLOB)` (vectors keyed by `chunks.id`, no second chunk identity), `chunk_index_state.embedding_identity TEXT` (opaque `model:dims:provider` string), `chunks_ad` recreated to also `DELETE FROM chunk_vectors`. Cascade test: delete `book_files` row → chunks + FTS + vectors gone |
| `lgl-embed` (new crate) | `EmbeddingProvider` trait (`async embed_batch(&[String], EmbedInputType) -> Result<Vec<Vec<f32>>>`, `dimensions()`, `model_name()`, `embedding_identity()`, `embed_documents` batch-sliced at 64; `Send + Sync + Debug`, object-safe via `async-trait`; CPU-bound providers do their work synchronously inside the async method). `MockProvider` (deterministic bag-of-words hashing, model-free, tests only). `FastEmbedProvider` behind `--features lgl-embed/fastembed` (off by default: it downloads ~100 MB of prebuilt ONNX Runtime binaries at build time, which would break the documented offline `cargo test --offline` flow). nomic-embed-text-v1.5 (768-dim) via fastembed 8.0 (`hf-hub-rustls-tls`, `ort-download-binaries-rustls-tls` — no OpenSSL toolchain needed, openssl-sys build fails on this box otherwise). Model card convention verified (official HF README): `search_document: `/`search_query: ` prefixes + Matryoshka truncate-to-512 then L2-renormalize. fastembed 8.0 provides neither (spike-grep + runtime proof), so the provider does both. Lazy init: construction never downloads/networks (`is_ready()` false until first `embed_batch`); weights land in `<data_dir>/fastembed_cache` (first run needs network) — never at server startup nor in tests |
| Indexing | `Db::index_file_chunks_with_vectors(file, fp, chunks, embeddings, identity)`: chunks + vectors in the SAME transaction, delete-then-insert per file. `index_file_chunks` delegates with `None` (its existing callers/tests unchanged). Scanner hook + `lgl index` both compare `(fingerprint, identity-or-emb-off)`: fingerprint match with a different identity re-embeds (spec §8 (6)). Embed-before-tx in chunks of 64 (Document); inference/download errors warn (file id only) and write text-only with NULL identity (retried next pass) — never fail the scan, Phase A semantics. `lgl index [--collection NAME] [--embed-model MODEL] [--embed-dims N]` opts into vectors |
| `GET /api/v1/search/text` | `mode` param: `fulltext` (Phase A path, unchanged), `semantic` (vec top-40), `hybrid` (RRF k=60 over per-source top-40, Rust-side UNION fusion). `TextSearchMode` + effective-mode resolution in the handler: default = hybrid iff embedder configured AND vectors exist, else fulltext; explicit semantic/hybrid without provider/vectors or with embed failure degrades to fulltext (warn-logged, never 500 — the response `mode` reports the effective mode). Unknown mode → 400 `invalid_input`. Authz: vector candidates are filtered INSIDE the SQL by the Phase A `EXISTS collection_access` policy before scoring/limit — a one-collection user gets that collection's hits (never a post-LIMIT empty page). Per-hit: `rank` (mode-dependent, Phase A field preserved), plus `fts_rank` (BM25, `None` for semantic-only), `vec_score` (cosine, `None` for FTS-only). Snippet: FTS `<b>` highlight when the hit matched FTS (Phase A contract intact), plain 240-char excerpt with no markup for semantic-only hits. `mode` reported in the response (required field; additive otherwise) |
| Config | `[embeddings]` table (`enabled`, `model`, `dims`) + `LGL_EMBEDDINGS_ENABLED`/`LGL_EMBED_MODEL`/`LGL_EMBED_DIMS` env. Validation: enabled + `dims` outside 64..=768 or an unknown model selector is a startup error (typos fail fast); the selector check runs even in feature-less builds. Without the `fastembed` feature, embeddings are unavailable and the server prints a loud startup warning + degrades to FTS (see `FEATURE_ENABLED`). `config.example.toml` + `docs/configuration.md` updated |

### Verification

- 472 workspace tests passing (api 2, auth 7, calibre 10, cli 10,
  collfs 15, core 2, embed 8, formats 47, jobs 4, scanner 40,
  server 288, storage 39 — +28 over 444: embed 8, storage 8, server
  7 (4 search-text vec + 3 config), scanner 3, cli 2).
  `cargo clippy --workspace --all-targets -- -D warnings` clean,
  `cargo fmt --check` clean, `jscpd crates frontend/src`
  (2.98%, exit 0; the same pre-existing pairs, tests relocated —
  my new test files share a few rows), `cargo deny check`
  (advisories/bans/licenses/sources ok; pre-existing duplicate-version
  warnings only), `cargo audit` (0 vulnerabilities; 1 allowed
  warning: `fxhash 0.2.1` unmaintained — only in the optional
  `fastembed` feature tree, never linked by default builds).
  New tests: lgl-embed (mock determinism/norm, shared-word
  proximity, MRL truncate/normalize math, prefix strings vs model
  card, provider validation without a model, feature-disabled
  error, batching lossless, identity format); storage (BLOB
  round-trip + `has_vectors`, semantic top-40 by cosine with
  snippet/order, hybrid RRF overlap-first with FTS highlight
  kept + excerpt markup-free, cascade delete (vectors gone),
  FTS injection strings in hybrid+semantic, one-collection-user
  semantic authz, identity-change vector replacement + width
  mismatch skip, embedding-count mismatch rolls back); scanner
  (scan with mock embeds; width change re-embeds; no embedder is
  text-only); cli (`index_cmd` text-only preserves Phase A +
  skip idempotence, mock backfill + width-change re-embed);
  server (default hybrid-with-vectors vs fulltext-off, explicit
  modes, unknown mode 400, hybrid-falls-back-when-off, bob
  semantic isolation, injection strings never 500, config
  defaults/parse/validate). OpenAPI regenerated
  (`LGL_WRITE_SPEC=1 cargo test -p lgl-server spec_export`;
  additive diff: `mode` query param, `mode`/`fts_rank`/`vec_score`
  fields).
- Live run WITH THE REAL MODEL (built with
  `--features lgl-embed/fastembed`): seeded 2 EPUBs (River
  Chemistry — river-water-sample analysis; Market Day — copper
  coins/beets), `lgl scan` (both Completed), then
  `lgl index --embed-model nomic-embed-text-v1.5-quantized
  --embed-dims 512` → `indexed=2 skipped=0` in 24s incl. the
  137 MB model download (fp32 path untested — too large for this
  box). `chunk_vectors`: 2 rows, 2048 bytes (512×f32) each,
  unit norm (verified in Python: norm 1.0000, cos(river,beets)
  0.7207), identity `nomic-embed-text-v1.5-quantized:512:
  lgl-embed/0.1.0`. Server with embeddings enabled, paraphrase
  query "experimenter stirring chemical solution hue" (ZERO words
  present in either book — verified lexically disjoint):
  fulltext `total:0`; semantic `River Chemistry (0.664) > Market
  Day (0.562)` in ~1.5s; hybrid `River (0.0328 = 1/61 two-source)
  > Market (0.0161 = 1/62)`. Default (no `mode`) → hybrid.
  Keyword hybrid "reagent": River first with both scores +
  `<b>reagent</b>` snippet. bob (no access) semantic `total:0`.
  `mode=bogus` → 400 `invalid_input`. Embeddings-off instance:
  explicit hybrid → `mode: fulltext`, Phase A items identical.
  RRF fused values in the live output match the k=60 formula.
- Skipped-vs-new note for reviewers: `cargo clippy` initially
  flagged `crates/calibre/src/calibre_tests.rs` `test_opts`
  (ScanOptions gained the `embedder` field; fixed with
  `embedder: None`).
- The embeddings-off default is exercised in the unit tests with
  the mock provider injected via `AppState::with_embedder` —
  no test constructs `FastEmbedProvider` or touches the network.

Next slice: frontend search-text consumption of `mode` +
`fts_rank`/`vec_score` (the `/search` UI exists in the SPA, but
no `search/text` UI does yet), and int8 vector quantization for
the 4 GB/s→1 GB/s fetch-bound brute-force scan (parallel range
streams or int8 would cut the measured ~0.35 GB/s scan by ~4×).

## CI audit fix — fxhash unmaintained ignored (landed, `opencode/audit-fxhash`)

Config-only slice, no Rust touched. CI job `audit`
(`rustsec/audit-check@v2`) failed on main HEAD `1f177c7`:
"no vulnerabilities" but one informational warning (fxhash 0.2.1
unmaintained, RUSTSEC-2025-0057), and audit-check fails on any
warning while plain `cargo audit` exits 0 — which is why the
Phase B gates missed it. New `.cargo/audit.toml` (the only
location cargo-audit reads — a repo-root `audit.toml` is ignored,
verified empirically) ignores RUSTSEC-2025-0057 with the
justification inline: informational/no vulnerability, transitive
via `fxhash ← ptr_hash ← tk-encode ← tokenizers ← fastembed ←
lgl-embed` inside the OPTIONAL `lgl-embed/fastembed` feature
tree only (never linked in default builds), no maintained
drop-in replacement (rustc-hash is not a drop-in for ptr_hash);
revisit if fastembed becomes a default feature. No fastembed
bump/removal, no `Cargo.lock` change, no CI weakening (no
severity filter, no ignore-all). audit-check runs `cargo audit
--json --file ./Cargo.lock` from the repo root, so it picks up
the same config (JSON `settings.ignore` carries the id).

### Verification

- `cargo audit` → exit 0, no fxhash warning printed (was `warning: 1
  allowed warning found`). Simulated audit-check exactly (`cargo
  audit --json --file ./Cargo.lock` from repo root) → exit 0,
  `vulnerabilities.found: false`, `settings.ignore:
  ['RUSTSEC-2025-0057']`, 0 warnings — the exact pass condition.
  Negative control: config moved to repo-root `./audit.toml` →
  warning reappears (root file unread).
- `cargo deny check` still passes (advisories/bans/licenses/sources
  ok; pre-existing duplicate-version warnings only), `cargo
  fmt --check` clean. No Rust files changed (`git status` shows
  only `.cargo/audit.toml` + this entry).

## Frontend search page — full-text + semantic (`/search`, landed, `opencode/search-ui`)

Frontend-only consumption of the already-merged
`GET /api/v1/search/text` backend (Rust/API untouched): a new
dedicated SPA page at route `/search`, added to the Browse nav
group as the third item `["Search", "/search"]` after Library and
Shelves. The Library metadata search bar and its `/api/v1/search`
endpoint are byte-untouched (different endpoint, different
purpose — no unification in this slice). No Rust file changed, so
`cargo fmt/clippy/test` were out of scope (the server binary was
rebuilt only to embed the new bundle for e2e).

The client mirrors the server exactly (`dto_search.rs`):
`TextSearchMode = "fulltext" | "semantic" | "hybrid"`,
`TextSearchHitDto { book_uuid, book_title, file_id, file_uuid,
chapter_title, location, snippet, rank, fts_rank, vec_score }`,
`TextSearchResponse { items, total, limit, offset, mode }` with
the `mode` field required in the guard (every success path
reports the effective mode; a missing/unexpected value fails
closed via `ApiShapeError`, never a guessed mode).
`Api.searchText(q, mode, limit, offset)` mirrors `search`
(`requestJson` + `paginationQuery` + guard). Page size 50,
matching every other list view (Library default, Missing,
Duplicates, Suggestions). Layout: `page-head` (h1 `Search`; the
single primary `Search` button sits in the search row below the
head, following the Library pattern where search is below the
head — no second primary), search row (query input labelled
`Search book text` + `view-toggle` segmented mode control in a
`role="group" aria-label="Search mode"` group, labels exactly
`Full-text` / `Semantic` / `Hybrid`, default `Hybrid`, pressed
segment filled via the existing `view-toggle` styling), results
as cards linking to `/books/<book_uuid>` with muted
chapter/location, snippet, and muted scores (`Score <rank>`
always plus `FTS <fts_rank>` / `Vector <vec_score>` only when
present, raw `String(value)` unrounded — `2` reads `2`,
`0.664` reads `0.664`). Pagination mirrors Missing
(prev/next + `Showing X–Y of Z` with `role="status"` on the
count, offset = 0/50/100… in memory). Empty query makes no
request and shows helper text; zero results show
`No matches — try different words, or Semantic mode for paraphrases`;
400/network errors banner the server detail verbatim. Snippet
safety: `appendSnippet` splits on the literal `<b>` / `</b>`
markers into text nodes (only marked spans become `<b>`
elements, never `innerHTML`, no sanitizer pass). Effective-mode
honesty: when the response `mode` differs from the requested
mode (embeddings off degrades to `fulltext`) a muted note
`Embeddings off — showing full-text results` shows above the
results (generic labelled fallback for any future mismatch).
Deep-linking is implemented through the existing `Router`
(`router.navigate("/search?q=…&mode=…")` on submit, initial
`q`/`mode` read from `match.query`, auto-run when `q` is
present, remount on `popstate` so back/forward works — no
second router; pagination stays in-memory offset and does not
touch the URL). Query input is focused on load, Enter submits
via the form, mode group is labelled, focus-visible comes from
the universal `tokens.css` rule. No new CSS tokens and no new
CSS rules: the view reuses `page-head`, `searchbar`,
`view-toggle`, `book-list`, `card`, `muted`, `pagination`,
`empty-state`, `loading`, and banner patterns. DESIGN.md Layout
now lists Browse as `(Library, Shelves, Search)` — the section
enumerates the nav groups, so the one-line update keeps the
spec accurate. `search.ts` is 206 lines (within the ~250
guideline); `api_dto.ts`/`api_guards.ts`/`api_client.ts`/
`main.ts` were already over-400 area aggregators before this
slice (DTO types, guard registry, client surface, shell) and
grew only additively.

### Verification

- `npm ci` + `npm run build` (`tsc --noEmit` strict + vite)
  green (node v22.24.0 on this box, not v26 — reported, not
  worked around); no `as any` / `@ts-ignore`.
  `jscpd crates frontend/src --silent --min-lines 10
  --min-tokens 50 --threshold 5` → 2.93% (exit 0, baseline
  2.98% — the new pagination mirrors Missing without lifting
  the score). No Rust files touched, so `cargo fmt/clippy/test`
  were not run (a Rust change would have been out of scope).
- Playwright `search-ui.spec.ts` 9/9: writer (alice) + reader
  (bob, read share on `e2e-main`) search the planted body word
  `alpha` (token of `alpha-marker` in Bulk Alpha's EPUB body)
  → hit with `<b>` highlight and book-link navigation to the
  book page; Semantic-mode degradation shows the effective-mode
  note while the degraded fulltext leg still matches (the e2e
  boot writes no `[embeddings]` config and the binary is
  built without `--features fastembed`, so embeddings are OFF
  and a true semantic hit cannot exist in e2e — none is faked);
  deep link `/search?q=alpha&mode=fulltext` auto-runs; XSS
  stub (`<script>alert(1)</script> <b>ok</b>`) renders the
  script literally with only `ok` bold and no `script` element
  under `#search-body`; stubbed pagination (total 51 at page
  size 50) pages Next/Previous with exact `Showing 1–50 of 51`
  / `Showing 51–51 of 51` counts; empty query makes zero
  `/search/text` requests (route-call counter) and zero
  results teaches; stubbed 400 banners the detail verbatim
  (`q is too long`); Browse nav gains `Search` with
  `aria-current="page"` on `/search`. Positive control: the
  same 9 specs fail pre-change (no `/search` route — heading
  `Search` never appears, logged before implementation).
- Regression: `search-ui` + `nav-shell` +
  `library-phase2` + `library-phase6` + `library-bulk-edit` +
  `library-grouped` 30/30; `nav-shell` keyboard spec updated
  for the third Browse item (Library → Shelves → Search wrap).
  Full suite 87/88: the single failure
  (`admin-health-phase4` topbar fit at 1000px) passes in
  isolation (8/8) and is unrelated to this slice (topbar
  metrics do not change with a hidden dropdown item) —
  shared-server load flake, reported not fixed here.

Next slice: nothing in this scope remains; follow-ups are
outside `/search` (e.g. no unification with the Library
metadata search, and no true-semantic e2e until an e2e boot
with embeddings enabled exists).

## CI release builds on version tags (landed, `opencode/release-ci`)

Workflow + docs only (no Rust files changed, `git diff --stat
crates/` empty). `.github/workflows/release.yml`: trigger ONLY on
pushed `v*` tags (no branch trigger, no tag created; `main` pushes
do not build a release); single `x86_64-unknown-linux-gnu` build on
`ubuntu-latest` (glibc/Debian, no musl cross-build — Dockerfile
rationale, stated in the workflow header); frontend
(`npm --prefix frontend ci` + `run build`) BEFORE
`cargo build --release --locked` (default features, no `fastembed`
variant — embeddings stay the opt-in documented rebuild), same
order as the Dockerfile; tarball `lgl-<tag>-linux-x86_64.tar.gz`
containing `lgl`, `lgl-server`, `config.example.toml`,
`SHA256SUMS` (hashes of the other three, generated before `tar`);
verify-from-extraction before publish (`sha256sum -c`,
`lgl --help`, `lgl-server --check-config` on a minimal config, live
`/healthz` + `/` smoke on a scratch data dir asserting the real
SPA — module script + `/assets/`, placeholder sentence absent,
since both pages share the `<title>`); publish via the built-in
`gh` CLI with `GH_TOKEN` (`gh release create --generate-notes`
when missing, then `gh release upload` without `--clobber` — a
re-run for a published tag fails at upload instead of silently
replacing the asset); `contents: write` on the release job only
(`ci.yml` untouched; `actions/checkout@v7` +
`actions-rust-lang/setup-rust-toolchain@v2` reused from `ci.yml`,
Node 26 per the Dockerfile, `actions/setup-node@v4` added for the
frontend build); `concurrency: release-${{ github.ref }}` without
cancel-in-progress. `gh` over a third-party release action:
`gh` is preinstalled on `ubuntu-latest` and does create +
generated-notes + upload natively, so no new maintainer action
enters the supply chain. README gains a "Releases" subsection
under Quick start (how a `v*` tag becomes a GitHub Release, fresh
install, update = backup via `lgl backup` then replace binaries;
full backup/restore procedure linked to
`docs/backup-restore.md`, not duplicated). `docs/deployment.md`
untouched (Docker-titled; native LXC/systemd deployment docs are
a follow-up slice, not done here).

### Verification

- Workflow YAML parses (`python3 yaml.safe_load`: trigger is
  exactly `push: tags: [v*]`, one job, `contents: write` on that
  job only, step order frontend → cargo → package → verify →
  publish). No `shellcheck` in the repo (checked `which
  shellcheck` — absent), so the `run:` shell was reviewed by eye
  (`set -euo pipefail`, quoted vars, trap-cleaned server, no
  unquoted expansions).
- Local packaging simulation (no real tag created, no release
  published — the workflow itself is unproven until the first real
  `v*` tag; say so plainly): `npm --prefix frontend ci` (51
  packages, 2 vulnerabilities, exit 0) → `npm --prefix frontend
  run build` (`tsc --noEmit` + vite, `dist/index.html` 0.55 kB +
  hashed assets, exit 0) → `cargo build --release --locked`
  (finished in 15m13s, `lgl` 16M + `lgl-server` 27M) →
  tarball `lgl-v0.0.0-sim-linux-x86_64.tar.gz` (15M; `tar -tzf`
  lists exactly `lgl`, `lgl-server`, `config.example.toml`,
  `SHA256SUMS`) → extracted to a scratch dir: `sha256sum -c`
  prints `lgl: OK`, `lgl-server: OK`, `config.example.toml: OK`;
  `lgl --help` prints the admin CLI usage (exit 0);
  `lgl-server --config <minimal> --check-config` prints
  `config ok: bind=127.0.0.1:18080 data_dir=/tmp/opencode/release-verify/data`;
  live server on `127.0.0.1:18080`: `/healthz` and `/readyz` both
  `{"status":"ok","version":"0.1.0"}`, `/` serves the real app
  (`<script type="module" crossorigin
  src="/assets/main-mtxRINZq.js">`, placeholder sentence "The
  library web app is not built" absent); README install commands
  (`tar -xzf … -C`, `sha256sum -c`, `cp config.example.toml
  config.toml`, `--check-config`, env-var first-admin
  `lgl user add … --admin --password-stdin`) and the update-flow
  backup (`lgl --data-dir … backup …/db-sim.sqlite` →
  `backup written to …`, then `chmod 0600`) all executed green
  against the simulated tarball.
- Cheap repo gates on the final tree: `cargo fmt --check` silent
  (exit 0), `jscpd crates frontend/src --silent --min-lines 10
  --min-tokens 50 --threshold 5` → 2.93% (exit 0). No Rust changed,
  so `cargo clippy` / `cargo test --workspace` were not run (task
  gate definition for workflow+docs slices; the packaging
  simulation above is the gate evidence).
- Honesty note: the GitHub Actions workflow has never run — it
  cannot be proven from here without pushing a real `v*` tag,
  which would publish a release and pollute the repo. The first
  real tag push is its acceptance run; until then treat the
  workflow as simulation-verified only.

Next slice: cut the first real `v*` tag and confirm the Release
+ asset + generated notes land; after that, native LXC/bare-metal
deployment docs (systemd unit) as a separate follow-up.

## Dynamic ONNX loading for the fastembed build (landed, `opencode/embed-dynamic`)

The `lgl-embed/fastembed` feature no longer statically links ONNX
Runtime: the binaries now link only ort's Rust shim (`ort`
`load-dynamic` — `ort-sys` with `disable-linking`, loaded via
`libloading`/`preload-dylibs`), and `libonnxruntime.so` (ONNX
Runtime **1.31.0**) ships separately as `lib/libonnxruntime.so`
next to the binaries, `dlopen`ed on first use. The model-weights
download (`<data_dir>/fastembed_cache`) is unchanged. Measured
release sizes: default `lgl` 16.6 MB / `lgl-server` 27.3 MB
(byte-identical to before), dynamic `lgl` 24.2 MB /
`lgl-server` 30.7 MB (vs static 53.8 / 60.4 MB) — the 29 MB ONNX
payload now ships once, instead of ~33–37 MB baked into each
binary.

| Surface | Behaviour |
|---|---|
| Cargo | Workspace `fastembed`: `default-features = false`, `["ort-load-dynamic", "hf-hub-rustls-tls"]` — `ort-load-dynamic` implies `onnx`, so a bare `onnx` is not listed; every `default` entry stays off (documented in the `Cargo.toml` comment): `image-models` (unused `ImageEmbedding` surface), `onig`/`fancy-regex` (tokenizer regex backend; already off in the static build), candle/GPU/accelerator EPs, `optimum-cli`, `online` (rustls chosen), all `ort-download-binaries*` (the point of the change — ort-sys never downloads ONNX; model download is HF Hub, unchanged). `lgl-embed/fastembed` now also enables a direct `ort = "=2.0.0-rc.15"` (`load-dynamic`) so the provider owns the registration call; fastembed unifies `ndarray`/`std`/`api-24` onto the same crate build (`api-24` ⇒ loaded `.so` must report ONNX Runtime ≥ 1.24; shipped 1.31.0 is the exact `ms@1.31.0` dist ort's own table names). Lock diff: out `hmac-sha256`/`lzma-rust2`/`ureq` (build-time download/verify), in `libloading 0.9.1`. `unsafe_code = "forbid"` holds: diff contains no `unsafe` in our crates (only a comment saying so) |
| `.so` discovery | `lgl-embed/src/provider.rs`: `discover_onnx_runtime()` = `$ORT_DYLIB_PATH` when set (ort's own documented override), else `<current_exe>/lib/<dylib>` (release-tarball layout — no env, any cwd), else the bare name. `onnx_environment()` does the single lazy `ort::init_from` + `build` into a cached shared `Environment` passed to fastembed via `with_environment`; failures are NOT cached (retryable by dropping the `.so` in without restart). Every load-failure mode (absent file, foreign shared object, runtime too old) returns `Err` from `init_from` — this never panics. Missing/incompatible `.so` → `EmbedError::Init` → existing degrade paths (text-only indexing + FTS search + warning); server startup unaffected |
| Release workflow | Second asset `lgl-<tag>-linux-x86_64-fastembed.tar.gz` (`lgl`, `lgl-server`, `lib/`, `config.example.toml`, `SHA256SUMS` covering all). Downloads the pinned OFFICIAL ONNX Runtime release — `https://github.com/microsoft/onnxruntime/releases/download/v1.31.0/onnxruntime-linux-x64-1.31.0.tgz`, sha256 `cc5c72baf5ae5c8238a6841f0897227be2d02826b9cf98eaf02fdefaeeb03a57` — digest-verified before extraction, installs `libonnxruntime.so*` + the `$ORIGIN`-relative `libonnxruntime_providers_shared.so` sibling into `lib/`. New verify-from-extraction step (the README/STATUS claim now exists for real): checksums + `--check-config` on both trees, a live SPA smoke on the default tree, an `ldd` no-DT_NEEDED assertion, then a REAL quantized-model embedding via `lgl index --embed-model nomic-embed-text-v1.5-quantized` from the extracted fastembed tree (`env -u ORT_DYLIB_PATH`, foreign cwd), and the `lib/`-removed degrade case (exit 0, warn, text-only index — never panic). Default tarball name/shape unchanged |
| Docs | Same feature name; README gains the tarball layout, the `.so` source + `target/release/lib/` install commands (verified), and the missing-`.so` behaviour; `config.example.toml` + `docs/configuration.md` match |

### Verification

- **Step 0 spike (proven, not read):** standalone crate with the
  exact planned feature set (`ort-load-dynamic` +
  `hf-hub-rustls-tls`, direct `ort/load-dynamic`) builds with no
  `download-binaries`, `ldd` shows no ONNX `DT_NEEDED`; with the
  official 1.31.0 `.so` in `lib/` next to the binary (env unset,
  cwd `/`) a real `nomic-embed-text-v1.5-quantized` embedding ran
  (`n=2`, 768-dim, norm 0.999999); missing `.so` → `dlopen
  failed` error, exit 0; foreign shared object (`libc`) →
  `does not export OrtGetApiBase`, exit 0; fastembed's own default
  discovery path (flat `.so` next to exe) also embeds identically
  (same first-4 floats) and also degrades cleanly when absent.
- Repo gates on the final tree: `cargo fmt --check` exit 0;
  `cargo clippy -p lgl-embed --all-targets --features fastembed
  -- -D warnings` clean; `cargo clippy --workspace --all-targets
  -- -D warnings` clean; `cargo test --workspace` (default
  features) **472 passed, 0 failed** (per-crate unchanged from
  main: api 2, auth 7, calibre 10, cli 10, collfs 15, core 2,
  embed 8, formats 47, jobs 4, scanner 40, server 288, storage
  39); `cargo test -p lgl-embed --features fastembed` 8/8,
  including the NEW `fastembed_provider_without_so_reports_init_error`
  (missing `.so` → `Err(Init)`, no panic, no network); `cargo
  audit` exit 0 (nothing new — `libloading` clean; the existing
  fxhash/RUSTSEC-2025-0057 ignore untouched); `cargo deny check`
  all ok (advisories/bans/licenses/sources).
- Release sizes (pasted from `ls -la`): default `lgl` 16642000 /
  `lgl-server` 27342192; dynamic `lgl` 24153600 / `lgl-server`
  30730512 (rebuilt twice, byte-identical sizes — reproducible).
- **Workflow rehearsed locally, step-for-step, with a rehearsal
  tag** (tarballs built with the workflow's own commands; the
  `Verify extracted tarballs` `run:` block executed verbatim):
  tarballs `lgl-v0.0.0-sim-linux-x86_64.tar.gz` (15 MB) and
  `lgl-v0.0.0-sim-linux-x86_64-fastembed.tar.gz` (30 MB);
  `sha256sum -c` OK everywhere; `--check-config` ok on both;
  SPA smoke on the default tree: `/healthz` ok, `/` serves the
  real SPA (title/module/assets, no placeholder); `ldd` no-ONNX
  assertion; positive embed: `index: indexed=1`, no warning, and
  the DB ground truth shows 1 chunk + 1 vector (2048 B = 512×f32)
  with identity `nomic-embed-text-v1.5-quantized:512:lgl-embed/0.1.0`
  (132 MB model cache populated); negative (`.so` removed):
  warning `ONNX Runtime not loadable at …/lib/libonnxruntime.so`
  + `index: indexed=1`, exit 0, zero `panicked` occurrences, DB
  ground truth 1 chunk / 0 vectors / NULL identity. Server from
  the extracted fastembed tree with embeddings enabled:
  `--check-config` ok, boots, HTTP 200 with the real SPA. Workflow
  YAML parses (`python3 yaml.safe_load`) and every `run:` block
  passes `bash -n`.
- Honesty note: the workflow still has never run on GitHub (no
  real `v*` tag pushed) — it is simulation-verified only, on the
  same basis as the `release-ci` entry. The first real tag push
  (which will publish BOTH tarballs after the verify step) is its
  acceptance run. Pre-existing doc gap closed incidentally: the
  `release-ci` STATUS entry described a verify-from-extraction
  step that was not in the landed workflow; it is now present
  (and covers the SPA smoke as claimed).

## Startup URL + scan progress (`opencode/startup-url-scan-progress`)

Two terminal-usability fixes: `lgl-server` prints one plain clickable
URL line on start, and scans report per-file progress through a
callback instead of staying silent until done.

| Surface | Behaviour |
|---|---|
| Server URL | New pure helper `crates/server/src/startup.rs::startup_url(base_url, local_addr)`: `Some`/non-empty `base_url` (trimmed, trailing `/` stripped) wins for reverse-proxy deployments; otherwise host = bound IP with unspecified (`0.0.0.0`/`::`/`[::]`) → `127.0.0.1`, IPv6 bracketed `[host]`, loopback/specific pass through, result `http://{host}:{port}/`. `main()` prints `LibriGratiaLibrorum: {url}` to stdout right after the listener binds (the existing `tracing::info!(addr…)` line untouched); `--check-config` output unchanged (returns before the print). 7 unit tests (`startup_tests.rs`): unspecified v4, unspecified v6, loopback v4, loopback v6, specific v4, `base_url` set, empty/blank `base_url` fallback |
| Scanner | `ScanOptions.progress: Option<Arc<dyn Fn(ScanProgress) + Send + Sync>>` (default `None`, `Debug` shows `<fn>`), `ScanProgress { phase, done, total, current }` with `ScanPhase::{Walk, Scan, Index, Done}` (`walk`/`scan`/`index`/`done`), plus `scan_progress_step(total) = max(1, total/100)`. Emitted: Walk `done=0, total=candidates.len()` right after `discover()`; per candidate `done=i, total=candidates.len(), current=rel raw`; per present-EPUB `done=i, total=present_epubs.len(), current=rel raw_raw`; Done `done=total=candidates.len()` at the end of successful `run_scan`. `None` is a no-op (byte-identical behaviour); `current` is always a relative path, never file contents/book text. No new deps, no tracing in `lgl-scanner` |
| Wiring | `scan_inline` (stderr `eprintln!`, stdout summary untouched), CLI `CliHandler` (stderr), server `ServerHandler` (tracing `info!`). Throttle at all three: print when `done == 0`, or `done` is a multiple of `scan_progress_step(total)`, or phase == `Done` — ≈1% buckets, ≤~100 lines per phase, every update for small libraries. `watch.rs::handle_stable_batch` stays `None`; server inline `POST …/scan` also stays `None` (out of scope) |
| Docs | README gains ONE sentence (server URL line + `lgl scan` stderr progress). `docs/configuration.md` skipped — it documents config keys, not CLI/stdout behaviour. `DESIGN.md` skipped — it is frontend design tokens (colours/typography); this slice changes terminal output only |

### Verification

- Repo gates on the final tree: `cargo fmt --check` exit 0;
  `cargo clippy --workspace --all-targets -- -D warnings` clean;
  `cargo test --workspace` **483 passed, 0 failed** (per-crate:
  api 2, auth 7, calibre 10, cli 10, collfs 15, core 2, embed 8,
  formats 47, jobs 4, scanner 44, server 295, storage 39 —
  scanner +4 progress tests, server +7 `startup_url` tests).
  No dependencies touched, so `cargo audit` / `cargo deny check`
  not run.
- Live check (debug binaries, temp `LGL_DATA_DIR`, 5-EPUB fixture):
  server on `127.0.0.1:18080` prints
  `LibriGratiaLibrorum: http://127.0.0.1:18080/` to stdout and
  `curl /healthz` returns `{"status":"ok","version":"0.1.0"}`;
  `lgl scan main` prints progress to stderr BEFORE the stdout
  summary, e.g. `scan main: 3/5 scan sub/d.epub` then
  `scan main: Completed gen=1 added=5 …`.
  `--check-config` output unchanged (no URL line).
- Positive control (red pre-change): not staged as an assertion
  failure — the new tests import symbols (`startup_url`,
  `ScanProgress`/`ScanPhase`/`scan_progress_step`,
  `ScanOptions.progress`) that did not exist before this slice, so
  a pre-change run can only fail at compile time, not as a
  `#[test]` assertion. The post-change test
  `progress_callback_reports_phases_and_totals` asserts the
  callback contract directly (`None` default, Walk `0/total`,
  nondecreasing `done` within the Scan and Index segments,
  final `Done` with `done == total`, `current` paths only).

## Scan lock force-release + admin visibility (`opencode/scan-lock-force`)

A killed/cancelled scan stranded its 15-minute `scanner_state` lease
with no recovery short of expiry and no admin visibility. This slice
adds the `--force` escape hatch, names the lease in every lock error,
and puts stuck scans in Admin → Scans with an admin release action.

| Surface | Behaviour |
|---|---|
| Storage (`crates/storage/src/scan.rs`) | New `ScanLockState { collection, generation, locked_until, lock_held, last_outcome, updated_at }` (exported). Held rule pinned: HELD iff `locked_until IS NOT NULL AND locked_until >= datetime('now')` (same rule `claim_scan` uses; an expired-but-not-released lease reads as NOT held). `clear_scan_lock(collection_id) -> bool`: sets `locked_until = NULL, last_outcome = 'released-by-admin'` (+ `updated_at`) only where held; idempotent, `false` with no held lock, never errors. `get_scan_lock(collection_id) -> Option<ScanLockState>` (join for the name) and `list_scan_locks()` (one `collections LEFT JOIN scanner_state`, every collection, `generation: 0` + nulls when no row). `claim_scan` Conflict now fetches `locked_until` and answers `scan already in progress (locked until …)` |
| Scanner | `ScanError::LockHeld(String)` with `#[error("{0}; re-run with 'lgl scan --force' to break the lock or wait for it to expire")]` — single-sourced, no double "scan already in progress". `scan_collection` passes the storage Conflict message through. Worker paths (`CliHandler`, `ServerHandler`) unchanged: any `ScanError` still maps to `HandlerError::retry` via `e.to_string()` |
| CLI | `lgl scan <c> --force` (inline only): `--force` + `--enqueue` bails `error: --force applies to inline scans only` (non-zero, no job enqueued). Inline + `--force` resolves the collection by name first (unknown keeps the existing `scan_collection` error path, never clears a non-existent row), then if `get_scan_lock` shows a held lock, clears it and prints `warning: broke scan lock for {collection} (locked until {locked_until})` to stderr (mandatory when held). Silent when no lock was held (no noise on normal runs — documented choice). `force` never applies to enqueued/worker scans |
| Server API | New `crates/server/src/scan_admin.rs` (separate from `scan.rs` so both stay under the ~250-line guideline; `scan.rs` stays the trigger handler). `GET /api/v1/admin/scans` (admin only, `require_admin` first: 401 unauthenticated, 403 non-admin `forbidden`) — 200 array of `ScanLockDto` for EVERY collection from the one join. `POST /api/v1/admin/collections/{name}/scan-lock/release` (admin only, writer scope for bearer tokens like other admin writes; admin checked BEFORE the lookup, so non-admin gets 403 even for an unknown name, admin gets 404 `not_found` for unknown) — 200 `{collection, released}`, idempotent. Inline `POST /collections/{name}/scan` now maps `ScanError::LockHeld` → 409 `conflict` with the scanner message (lease + `--force` hint) as detail (the `DELETE /collections/{name}` precedent); all other `Err` stay 500; enqueue mode unchanged. DTOs `ScanLockDto`/`ScanLockReleaseResponse` in `dto_scan.rs`, registered in `app.rs` + `doc.rs`; `docs/openapi.json` regenerated |
| Frontend | `frontend/src/views/scans.ts` (modelled on `views/jobs.ts`): Scans page, one row per collection (Collection \| State badge Running/Idle via the `badge()` pattern, never raw strings \| Generation \| Locked until \| Last outcome \| Updated \| Action). `Release lock` renders ONLY when `lock_held`, and acts immediately on click (no browser-chrome dialog — breaking a lease is reversible and idempotent, so the DESIGN.md confirm-panel rule does not apply); after release it refreshes + info banner. Manual Refresh + 5s poll with the `host.isConnected` timer lifecycle. One-sentence explanation at the top (an unfinished scan stays visible until released or the lease expires). No SSE subscription (no scan-lock topic exists; poll only, stated in the view comment). `main.ts`: route `/scans` + Admin nav `["Scans", "/scans"]`; client `listScanLocks()`/`releaseScanLock(name)` in `api_client.ts`, DTOs in `api_dto.ts`, guards in `api_guards.ts` |
| Docs | README gains ONE sentence (`lgl scan --force` escape hatch + Admin → Scans). `DESIGN.md` skipped — no new visual tokens; the view reuses the jobs badge/table patterns |

### Verification

- Repo gates on the final tree: `cargo fmt --check` exit 0;
  `cargo clippy --workspace --all-targets -- -D warnings` clean;
  `cargo test --workspace` **489 passed, 0 failed** (per-crate:
  api 2, auth 7, calibre 10, cli 11, collfs 15, core 2, embed 8,
  formats 47, jobs 4, scanner 45, server 296, storage 42 —
  storage +3 scan-lock tests, scanner +1 LockHeld-message test,
  cli +1 force test, server +1 admin-scans contract test).
  `jscpd crates frontend/src --min-lines 10 --min-tokens 50
  --threshold 5`: 3.09% (exit 0). Frontend `npm ci && npm run
  build` (tsc + bundle) green. OpenAPI: `LGL_WRITE_SPEC=1 cargo
  test -p lgl-server spec_export` regenerated `docs/openapi.json`,
  and the drift check (`cargo test -p lgl-server spec_export`
  without the flag) passes.
- Contract: `admin_scans_contract` (401/403 on both new routes —
  403 before 404 on release, list idle → held → released
  `released-by-admin`, idempotent `released: false`, unknown 404
  for admin) plus inline-scan-held → 409 `conflict` whose detail
  contains `locked until` and `--force` (in `contract_scan_tests.rs`,
  mapped in `contract_map.rs`).
- Playwright: `frontend/e2e/scans.spec.ts` (1 spec, admin logs in,
  harness seeds a stale `scanner_state` lease via python sqlite3
  against the boot scratch DB, opens `/scans`, sees the held row
  as Running with `Release lock`, clicks `Release lock`
  (no dialog), sees the `released` banner and the row as Idle with no Release button) —
  1 passed after `cargo build -p lgl-server -p lgl-cli`.
- Live check (debug binaries, temp data dir, pasted in the slice
  report): seeded stale lock → `GET /api/v1/admin/scans`
  `lock_held: true`; `POST …/release` → `released: true`, again →
  `released: false`; re-list → idle `last_outcome:
  "released-by-admin"`; non-admin → 403 on list and on release
  (even for an unknown name), admin unknown → 404, unauthenticated
  → 401; `lgl scan main` with a held lock fails with
  `scan already in progress (locked until …); re-run with 'lgl
  scan --force' …`; `lgl scan main --force` prints
  `warning: broke scan lock for main (locked until …)` to stderr
  and completes; a second `--force` run with no lock prints no
  warning; `--force --enqueue` exits non-zero with
  `error: --force applies to inline scans only`.
- Positive control (real red pre-change, seams that existed
  before): the two new seam tests were run BEFORE the production
  change — `storage_tests::scan_lock_conflict_message_names_locked_until`
  failed `conflict must name locked_until: conflict: scan already
  in progress` and
  `scanner_tests::scan_lock_held_message_names_locked_until_and_force`
  failed `must name lease: scan already in progress` (both FAILED,
  0 passed). After the change both pass. The `clear_scan_lock`
  round-trip test additionally pins idempotence and the
  expired-lease-reads-idle rule.

## Bulk-edit dialog polish (`opencode/bulk-edit-dialog`)

Presentation-only: the bulk-edit field picker becomes a true overlay dialog with a checkbox-only tick box per field and aligned label-above-control rows. No data/API changes — `BookPatch` building, `bulkEditBook`, validation messages, counts, and all-or-nothing semantics are byte-identical (the patch-builder switch is untouched).

| Surface | Behaviour |
|---|---|
| Checkbox-only rows | `createBulkEditRow` renders the tick box with no visible text; the accessible name stays `Apply {label}` (existing e2e selectors unchanged). Header note above the rows: "Tick the fields to change; unticked fields are left unchanged." plus the all-or-nothing sentence verbatim. The only visible "Apply" in the dialog is the footer button. |
| Aligned grid (`.bulk-edit-grid` / `.bulk-edit-row`) | Fixed columns on every row: tick box (`--spacing-xl`), field (`1fr`, label above a full-width control reusing the `.field-grid` input rule), action (`--layout-meta-col`, Clear at full cell width, empty cell for `title` so right edges match). ≤640px: Clear drops under the control. Dialog width reuses `--layout-hero-max` (640px). |
| Overlay dialog | Fixed full-viewport backdrop (`.bulk-edit-overlay`, `z-index: var(--z-overlay)`, new `--color-backdrop` shim token) + centered card (`role="dialog"`, `aria-modal="true"`, `aria-labelledby` → `Edit N selected books` h2, overlay shadow + 12px radius via `.card`), mounted on the view `host` outside the re-rendered `body`. Merge/Move panels stay inline in `panel`. Backdrop click / Cancel / Escape close (inert while an Apply request is in flight, mirroring the old disabled-Cancel window); focus moves to the first checkbox on open, Tab/Shift+Tab loops inside the card (minimal loop in `library.ts` — `ui.ts` has no dialog trap util), and close returns focus to the Actions button. Errors banner inside the dialog; success dismisses without a focus return and re-renders via `bulkFlash`, exactly as before. SSE repaint deferral preserved: `isBusy` also checks `bulkEditOpen`, and every close path flushes deferred repaints like the old Cancel. |
| Docs | `DESIGN.md`: Elevation (overlay-dialog backdrop + one-floating-layer contract) + Components (`bulk-edit` row shape). |

### Verification

- Frontend gate on the final tree: `cd frontend && npm ci && npm run build` green (tsc + vite, exit 0). No Rust changes, so no Rust gates apply (the server was only rebuilt to embed the new bundle for Playwright: `cargo build -p lgl-server -p lgl-cli`, exit 0).
- Playwright `npx playwright test e2e/library-bulk-edit.spec.ts`: **3 passed** (pre-existing happy path + Actions-menu keyboard, plus the new "bulk edit dialog is an overlay with aligned checkbox-only fields" asserting role/aria-modal/heading, full-viewport overlay bbox + viewport-centered card, backdrop `elementFromPoint` interception over the bulk bar, no visible "Apply" in any row (exactly one in the dialog — the footer), all 10 inputs sharing left/right edges within 2px via `boundingBox()`, first-checkbox focus, Escape close + Actions refocus, and the Tags happy path updating both books). The pre-existing spec file is otherwise untouched — aria-labels kept, so no selector changed.
- Positive control (red pre-change): the new test run against the old bundle fails as expected — `expect(dialog).toHaveAttribute("aria-modal", "true")` → `Error: element(s) not found` for `getByRole('dialog')` (the old in-flow panel has no dialog role; full log in the slice report).
- Ad-hoc checks (temporary spec, deleted after the run, not committed): validation banner ("Title is required.") renders inside the dialog with the dialog staying open and the checked field preserved; Tab from Apply wraps to the first checkbox and Shift+Tab wraps back; backdrop click at (5,5) closes and refocuses Actions; at 375px viewport the dialog fits and inputs still share a left edge (2 passed).
- Note on the box: the disk was 100% full at the start (31 GB + 6 GB of `target/` build caches in the sibling worktrees `/home/opencode/LibriGratiaLibrorum{,-dyn}`); those regenerable caches were removed so the server could link. No source was touched outside this branch.


## Authors as a list + surname-aware sort (`opencode/authors-list`)

By-Author split "Flanagan, John" into two fake authors because the API exposed a lossy `", "`-joined display string and the client split it back. `authors` is now a real `[{name, sort}]` list end-to-end (backward-incompatible, intentional); ingest computes the surname-aware `sort`, and By-Author groups by exact `name` ordered by `sort`.

| Surface | Behaviour |
|---|---|
| Storage sort (`crates/storage/src/exec.rs`) | New pure `author_sort_key(name)`: inverted (first token ends with `,`, e.g. "Flanagan, John") verbatim; plain ("John Flanagan") last-token-first ("Flanagan John", only the last token moves, single-space join, whitespace collapsed); single word verbatim. Case-preserving; suffixes out of scope. `ensure_author_on` writes `sort = author_sort_key(name)` (was a copy of `name`). |
| Storage list rows | `VisibleBookRow.authors` / `ReadingRow.authors` / `SearchRow.authors` are now `Vec<AuthorRef>` (`#[sqlx(skip)]`, never `GROUP_CONCAT`). One batch query per page — `Db::authors_for_books` (`WHERE book_id IN (SELECT value FROM json_each(?))`, `ORDER BY book_id, position, name`, joined in Rust, no N+1) — fills every list/detail/search/shelf/suggestion page. `SearchRow` selects `b.id AS book_id` (not exposed) for the batch key. `BOOK_AUTHORS_AGG` dropped (no remaining consumer; OPDS/provider derive text from the list). Facets unchanged. |
| Backfill | `0011_author_sort_backfill.sql` (next after `0010`) backfills the two-token plain case in SQL; `Db::open` finishes with the exact `author_sort_key` (idempotent, rewrites only rows whose `sort` differs — inverted no-op, plain fixed, multi-token/whitespace covered; shelf-uuid precedent). |
| Server DTOs | `AuthorRef { name, sort }` in `dto_books.rs`; `book_core_struct!` `authors: Vec<AuthorRef>` (empty = no authors, replaces `null`) for `BookDto` / `BookDetailDto` / `SearchHitDto` / `ReadingItemDto`, plus `SuggestionBookDto` for consistency. `book_detail` authors ride on the visible row (no second `book_author_names` join). OPDS (`opds_acquisition.rs`) emits one `<dc:creator>` per list entry (XML unchanged); provider query takes the first list entry (fixes the old `split(',')` that truncated "Flanagan, John" to "Flanagan"). `docs/openapi.json` regenerated. Edit PATCH semantics (`omit` vs `[]`) unchanged. |
| Frontend | `AuthorRef` + guards (`isAuthorRef` array, never `isNullableString`) in `api_dto.ts` / `api_guards.ts`; single `joinNames` display helper in `ui.ts` (names joined `", "`, `""` when none) used at every card/row/detail/shelf/suggestion/reading site. `library.ts` `groupByAuthor` groups by exact `name`, sorts groups by `(sort \|\| name).toLowerCase()` then `name` (legacy empty-`sort` fallback); header stays the stored `name`. `book.ts` edit form seeds one row per author (was verbatim-single-row), list comparison for omit-vs-`[]`. `match.ts` provider shape untouched. |

## Docker reader defaults + actionable placeholder (`opencode/docker-reader-docs`)

The isolated reader now works by default in the bundled Docker compose
(two-hostnames trick, no proxy container), and the dev-fallback
placeholder copy tells the operator what to set. No Rust, no CSP, no
cookie handling changed.

| Surface | Behaviour |
|---|---|
| `docker-compose.example.yml` | `lgl` gains `LGL_READER_BASE_URL: "http://localhost:8080"` and `LGL_BASE_URL: "http://127.0.0.1:8080"` (comment-explained: single-listener Host routing, two hostnames = two origins, cookies never reach the reader, browse via `127.0.0.1` so the `localhost` reader origin is distinct). `LGL_BIND_ADDR`, ports, volumes unchanged; no new service. |
| Placeholder copy (`frontend/public/reader-frame.js`) | "In-browser reading is not configured on this server (no reader origin). Set reader_base_url (or LGL_READER_BASE_URL) to a second hostname — see README. You can still download the book file and read it in your e-reader app." Stating the cause + naming the config keys; download/MOBI fallback semantics and title/styling untouched. |
| Docs | `README.md` "In-browser reader (Docker)" (placeholder meaning, the env pair, browse-via-`127.0.0.1` rule, host-local caveat + real-hostname pointer, `Host`-header curl checks); `docs/deployment.md` "In-browser reader (isolated origin)" (same rule for remote/LAN browsers); `docs/configuration.md` `reader_base_url` row + `config.example.toml` comment gain the Docker note. `DESIGN.md` skipped — no visual tokens. |
| E2E | `reader-view.spec.ts` + `shelves-login-reader-phase5.spec.ts` assert the new copy with the same strength (`/not configured.*reader_base_url.*LGL_READER_BASE_URL/`, visible); the old wording does not match. |

### Verification

- Frontend gate: `cd frontend && npm ci && npm run build` green (tsc + vite). `cargo build -p lgl-server -p lgl-cli` green (re-run after each placeholder swap so the embedded `dist/` matches). `cargo fmt --check` clean (no Rust changed — workspace test counts unchanged at 489 per the entry above; nothing to re-count).
- Compose: `docker compose version --short` → `5.8.1`; `docker compose -f docker-compose.example.yml config` renders the service with `LGL_BASE_URL: http://127.0.0.1:8080` + `LGL_READER_BASE_URL: http://localhost:8080` and `docker compose -f docker-compose.example.yml config --quiet` exits 0 (COMPOSE_OK). No nginx/proxy/Caddy config anywhere (the only "reverse proxy" mentions are pre-existing comments).
- Live Host-routing check (debug `lgl-server`, temp config `bind 127.0.0.1:18081`, `base_url http://127.0.0.1:18081`, `reader_base_url http://localhost:18081` — the compose shape): reader `Host: localhost:18081` `GET /reader` → 200; same Host `GET /api/v1/auth/me` → 404 (reader origin carries no API); app `GET /healthz` → 200; reader `GET /healthz` → 404. Env-var path: the compose env pair + `LGL_BIND_ADDR=0.0.0.0:8080` passes `--check-config` (`config ok: bind=0.0.0.0:8080`, exit 0).
- Playwright `npx playwright test e2e/reader-view.spec.ts e2e/shelves-login-reader-phase5.spec.ts`: **9 passed** on the new copy.
- Positive control (red pre-change): with only the old `reader-frame.js` restored (stash, rebuilt frontend + server), the same run gives **2 failed / 7 passed** —  both updated specs fail with `element(s) not found` for `/not configured.*reader_base_url.*LGL_READER_BASE_URL/`; restored via targeted `git checkout stash@{0} -- <file>` + `git stash drop stash@{0}` (no bare `stash pop`) and re-run to 9 passed.

## Scanner rescue: open+fstat fallback when stat fails (`opencode/stat-robust`)

Robust over optimal for SMB shares that refuse `stat` (O_PATH) with EPERM on some files but allow a RDONLY open + fstat: the book is still fingerprinted and indexed. Only a file that cannot even be opened is skipped with a warning, and that scan never marks it missing.

| Surface | Behaviour |
|---|---|
| `crates/scanner/src/discover.rs` | Per-file `stat` failure no longer fails the walk closed. The `Err(e)` arm attempts rescue via `fs.open_read(&relp)` → `OpenedFile::metadata()` (same `FileMetadata` shape, same `RelativePath`/`SecureCollectionFs` guards). Regular + `mtime_ns >= 0` → normal `Candidate` + `stat failed for {raw}: {e} (rescued via open)` warning (prefix kept, paths only, `cap_scan_warnings` unchanged). Rescue error / non-regular → bare `stat failed for {raw}: {e}` warning + norm into `stat_failed`, never `walk_ok = false`. `discover` returns `(candidates, walk_ok, stat_failed)`; only walk-level failures (readdir/enumeration, root escape) set `walk_ok`. `NotFound`/`NotRegularFile` arms unchanged; `mtime_ns < 0` rescued skip is warned+excluded like a doubly-failed file (safer than the silent stat-path skip which could mark an existing pre-epoch file missing). No `rep.outcome` set on either per-file arm (like special-file/control skips), so the outcome stays `Completed` and missing-marking proceeds. |
| `crates/scanner/src/scan.rs` + `scan_commit.rs` | `stat_failed` threaded `discover` → `run_scan` (`pub(crate)` now, for `FakeFs` tests) → `FreshSeen { fresh, seen, stat_failed }` → `commit_scan`. Missing ids exclude `stat_failed` norms (by `rel_path_norm`); the move-detection vanished set excludes them too (the file exists, so never a move candidate). A rescued file is byte-identical to a stat-succeeded file (same candidate, fingerprint comparison, seen set). |
| `crates/collfs/src/lib.rs` | Minimal additive accessor `OpenedFile::metadata() -> FileMetadata` (fstat on the already-opened fd, `mtime_ns_of`, `is_file`, dev/ino on unix). Required because `OpenedFile` exposed only `len()` — real `mtime_ns`/`is_regular_file` cannot be obtained from the opened fd without it; the brief's `metadata()` call assumed it. No backend/open/stat syscall changed. |
| Tests (`scanner_tests.rs`) | `FailFs` test double (per-path `fail_stat` EPERM while `open_read` succeeds — Manuel's pair) wrapping the real fs + 3 tests: rescued indexed (added includes it, row `present`, title parsed, chunk fingerprint matches, warning prefix, outcome `Completed` — the Completed-vs-CompletedWithWarnings choice), doubly-failed skipped (never newly imported, tracked row stays `present`, genuinely deleted file still `missing == 1`, warning present), walk-error still fail-closed (`CompletedWithWarnings`, `missing == 0`, chmod-000 dir, root-tolerant). |
| Docs | README Highlights: one sentence (stat-EPERM files opened+indexed, only unopenable skipped). |


### Verification

- Repo gates on the final tree: `cargo fmt --check` exit 0;
  `cargo clippy --workspace --all-targets -- -D warnings` clean;
  `cargo test --workspace` **492 passed, 0 failed** (per-crate:
  api 2, auth 7, calibre 10, cli 11, collfs 15, core 2, embed 8,

  formats 47, jobs 4, scanner 45, server 297, storage 44 —
  storage +2 author-sort tests, server +1 `authors_list_shape_contract`).
  `jscpd crates frontend/src --min-lines 10 --min-tokens 50
  --threshold 5`: 3.14% (exit 0). Frontend `npm ci && npm run build`
  (tsc + vite) green. OpenAPI: `LGL_WRITE_SPEC=1 cargo test -p lgl-server
  spec_export` regenerated `docs/openapi.json` (new `AuthorRef` schema,
  `authors` array refs on the five DTOs), drift check
  (`cargo test -p lgl-server spec_export`) passes.
- Contract: `authors_list_shape_contract` (list/detail/search all
  return `[{name:"Flanagan, John",sort:"Flanagan, John"}]` for one
  inverted author, position-ordered multi-author with plain-name
  `sort:"Flanagan John"`) plus the retargeted detail/edit/bulk/merge
  assertions (`[]` for cleared, arrays elsewhere). Storage
  `author_sort_key_shapes` (inverted/plain/single/extra-spaces/case)
  + `ensure_author_writes_surname_sort` (DB rows).
- Playwright: `library-grouped.spec.ts` (3, incl. new Flanagan
  one-group + surname-order + header-filter), `library-bulk-edit.spec.ts`
  (3), `edit.spec.ts` (1, per-author rows), plus
  `book-detail-phase3` (5), `library-phase6` (3), `provider-match` (4),
  `shelves` (1), `suggestions` (1) — all green after
  `cargo build -p lgl-server -p lgl-cli`.
- Live check (debug binaries, scanned EPUBs, pasted in the slice
  report): `authors` table `Flanagan, John|Flanagan, John` +
  `John Flanagan|Flanagan John`; `GET /books`, `GET /books/{uuid}`,
  `GET /search?q=Flanagan` all return the array shape; OPDS shows one
  `<dc:creator>` per book. By-Author grouping/order and single-row
  edit are covered by the Playwright legs above.
- Positive control (real red pre-change): the new Flanagan grouped
  test run against the stashed pre-change server + bundle fails
  `Expected: 1, Received: 0` for `View books by Flanagan, John`
  (old DOM has "Flanagan"/"John" headers, full log in the slice report).
- Docs: `DESIGN.md` skipped — no new tokens (group headers +
  cards keep the joined display string verbatim). README skipped —
  the author display contract is unchanged (display strings are
  identical `", "` joins; only the wire shape changed).

  formats 47, jobs 4, scanner 48, server 296, storage 42 — scanner
  +3). No frontend/API/OpenAPI/deps changes.
- Positive control (red pre-change, `FailFs` + tests run before the
  rescue): `stat_eperm_rescued_via_open_is_indexed` FAILED `left: 1
  right: 2` on `added` (old code never opens on stat failure, the
  quirk file gets no row/added); `stat_and_open_failed_skips_without_missing`
  FAILED `left: 0 right: 1` on `missing` (old code blocks missing
  wholesale). After the change both pass; `walk_error...` passes in both.
- Live check (debug `target/debug/lgl`, temp `/tmp/opencode/stat-live`,
  local ext4 — cannot reproduce SMB O_PATH EPERM + RDONLY success):
  `stat` probe on the chmod-000 file exits 0, `open` probe denies
  (so chmod-000 hits neither discover rescue arm: `stat` succeeds,
  the candidate-loop `cannot open` fires); the symlink's `stat`
  returns `NotRegularFile`, so it hits the special-file arm.
  First `lgl scan main` → `CompletedWithWarnings gen=1 added=1`
  with `warning: skipped special file: link.epub` +
  `warning: cannot open secret.epub: I/O error: Permission denied`;
  after `chmod 644` the rescan → `Completed gen=2 added=1` and both
  rows `present`. Neither discover rescue arm ran live; the `FailFs`
  unit tests are the contract for those arms (see report).

## S3 storage Slice 1: schema + config + collection CRUD, zero S3 I/O (`opencode/s3-schema`)

A collection can now be *registered* as `backend = "s3"` (bucket /
prefix / region / endpoint) and validated end-to-end, with no S3
client, no `aws-sdk` dependency, and no bucket ever contacted. All
local behaviour is byte-identical (full existing suite green; the
only wire deltas are additive: the create DTO gains optional
`backend`/`s3_*` fields and `path` becomes schema-optional while
the handler still 400s a missing local path exactly as before).

| Surface | Behaviour |
|---|---|
| Migration `0012` (`-- no-transaction`) | `collections` rebuilt: `root_path` nullable (NULL for s3, UNIQUE still allows many NULLs), `backend TEXT NOT NULL DEFAULT 'local' CHECK (backend IN ('local','s3'))`, `s3_bucket`/`s3_prefix`/`s3_region`/`s3_endpoint`, cross-column CHECK (local: root non-NULL + s3 NULLs; s3: root NULL + bucket/prefix non-NULL non-empty), partial unique index `(s3_bucket, s3_prefix) WHERE backend = 's3'`. `-- no-transaction` is required: `root_path` cannot lose NOT NULL without a rebuild, and a transactional `DROP` of the `collections` parent with FK on would cascade-delete `book_files` / `collection_access` / `scanner_state` children while `PRAGMA foreign_keys=OFF` is a no-op in a transaction; the file disables FK outside `BEGIN`, copies with explicit column lists (existing rows keep every value, now `backend='local'`), drops, renames, and restores FK `ON` before COMMIT. |
| Storage rows | `CollectionRow` / `VisibleCollection` / `VisibleDownloadRow`: `root_path: Option<String>` + `backend` + four `s3_*` fields; `CollectionRow::into_domain` mirrors them into `lgl_core::Collection` (same shape change). Local rows map identically (`Some(path)`, `backend="local"`, s3 fields `None`). `visible_collections` and `visible_book_file` SELECTs carry the new columns for both backends. New dep edge: `lgl-storage` → `lgl-collfs` (workspace path dep only, so `Db::create_s3_collection` reuses `lgl_collfs::check_components` for prefix keys — no new external dep; `Cargo.lock` one edge only). |
| `Db::create_s3_collection` + validators | `validate_s3_bucket` (trimmed, non-empty, no `/` `\` whitespace/control), `validate_s3_prefix` (verbatim, `check_components` + backslash rejection; empty prefix = bucket root rejected in this slice), `validate_s3_region`/`validate_s3_endpoint` (optional; endpoint must be `http(s)` with a host). All surface as `StorageError::InvalidInput`; duplicate `(bucket, prefix)` surfaces as `Conflict` via the partial index (exact parallel of name/root duplicates). `s3_bucket_prefix_in_use` is the fast-path helper; the index is authoritative under races. |
| NULL `root_path` consumers (no panics, fail closed) | Scanner `scan_collection`/`run_scan` → `Aborted` + warning (nothing marked missing); `watch_sched` → bail; download+content (`open_visible_book_file`) → 503 `file_unavailable`; physical `verify_source`/`stage_and_commit`/cleanup/delete → `NotMovable`/job-failure/no-op (Slice 5 owns the s3 copy path); transfer `dest_rel_path`/`verify_present_under_dest` → generic not-movable; upload/watch destinations exclude s3 (`backend == "local"` filter) + `import_validated` backstop; CLI `index` skips s3 collections with a warning, `collection-list` prints `s3://bucket/prefix` as a human label only (DB stays NULL). |
| `POST /api/v1/collections` | `backend` optional, default `local`; s3 requires `s3_bucket`+`s3_prefix` (`s3_region`/`s3_endpoint` optional), rejects a non-empty `path` (400), skips `allowed_roots` + `open_collection`, is ADMIN-ONLY (non-admin 403 `forbidden`, generic like the allowlist denial), duplicate bucket/prefix 409 `conflict`, bad location 400 `invalid_input`. Responses are the existing `CollectionDto` — no `root_path`/s3 fields leak (wire identical for local payloads). OpenAPI descriptions updated; `docs/openapi.json` regenerated. |
| `[s3]` config | `S3Config { region, endpoint_url, force_path_style }` + `LGL_S3_REGION` / `LGL_S3_ENDPOINT_URL` / `LGL_S3_FORCE_PATH_STYLE` (empty env values ignored). Defaults AWS-sane (no region/endpoint, virtual-hosted). `--check-config` validates shape only; no client, no reachability, no credential-chain check in this slice (ADR D4 fail-closed is Slice 2+ work; `config.rs` documents the deferral). `config.example.toml` + `docs/configuration.md` updated. No secrets in config, DB (`settings_json` untouched), or logs. |
| Tests | `storage_s3_tests.rs` (6): s3 round-trip incl. `into_domain` + both `visible_collections` arms, local-identical mapping, duplicate/variant matrix, validation rejects, validators, 0011→0012 upgrade proof (`run_to(11)`, local row + `book_files` + `scanner_state` preserved, `pragma_foreign_key_check` clean, partial-index + cross-CHECKs enforced, `integrity_check: ok`). `config_tests` (+3): defaults, file parse (AWS + R2 shapes), shape rejects. `contract_collections_tests::collections_create_s3_contract`: admin s3 201 (DTO has no root/s3 fields, DB row verified), non-admin 403, duplicate 409, bad backend/bucket/prefix/path 400s, original 3-field local payload unchanged. |

### Verification

- Repo gates on the final tree: `cargo fmt --check` exit 0;
  `cargo clippy --workspace --all-targets -- -D warnings` clean
  (one `derivable_impls` fixed by deriving `Default`, one
  `too_many_arguments` allowed on `create_s3_collection` following
  the existing `books.rs` pattern);
  `cargo test --workspace` **505 passed, 0 failed** (per-crate:
  api 2, auth 7, calibre 10, cli 11, collfs 15, core 2, embed 8,
  formats 47, jobs 4, scanner 48, server 301, storage 50 —
  storage +6 new, server +4 new, all else unchanged).
  `LGL_WRITE_SPEC=1 cargo test -p lgl-server spec_export`
  regenerated `docs/openapi.json` (drift check green after).
- `--check-config`: sample `[s3]` (AWS + R2 shapes) →
  `config ok: bind=127.0.0.1:18091 data_dir=/tmp/opencode/s3-live/data`
  exit 0; malformed `endpoint_url = "ftp://not-http"` →
  `Error: s3.endpoint_url must be an http(s) URL with a host`
  exit 1; `LGL_S3_REGION="auto"` + R2 endpoint env → `config ok`
  exit 0 (full outputs in the slice report).
- Live curl (debug binaries, temp data dir, fresh admin + alice):
  local 3-field create → 201 (DTO identical);
  admin s3 create → 201 `{name: s3-live, level: write, owner: true}`;
  alice s3 create → 403 `{"title":"forbidden",...}`;
  duplicate `(my-bucket, books/main)` → 409
  `{"title":"conflict","detail":"s3 bucket/prefix already in use"}`;
  bad prefix `../escape` → 400 `{"title":"invalid_input",...}`;
  list shows both collections with the same DTO shape.
  DB: `s3-live|s3||my-bucket|books/main|...` (NULL `root_path`);
  `lgl collection-list` shows the `s3://my-bucket/books/main` label;
  `lgl scan s3-live` → `Aborted gen=0` + warning (exit 1 via CLI
  bail, nothing marked missing); `lgl reindex` → `integrity_check: ok`.
- Positive control (real red): the post-change s3 create curl
  against the **pre-change** binary (clean worktree at `1dcea61`,
  test file copied in) → `400 invalid request body` (the old DTO's
  `deny_unknown_fields` rejects `backend`/`s3_*`); the new storage
  tests against pre-change sources fail to compile
  (`no method named create_s3_collection`, `no field backend`,
  `no field s3_prefix`, …) since the surface does not exist yet —
  a runtime assertion red is impossible for a zero-to-one surface,
  so the HTTP 400-vs-201 pair + the compile-failure are the
  honest evidence. Post-change the same flows are 201 / green.
- File-size note: `storage/src/collections.rs` is now 418 lines
  (was 246) and `server/src/collections.rs` 560 lines (was 401):
  both stay whole by design (one module per cohesive area —
  validators sit next to `create_s3_collection`, the handler's
  validation order stays explicit in one place); no splinter split.
- `DESIGN.md` skipped: no visual tokens; the API change is
  additive (old payloads remain valid with identical responses).


## S3 storage Slice 2: `lgl-s3` crate — client + fake, feature-gated (`opencode/s3-client`)

The async object-store trait, its `aws-sdk-s3` implementation, and
the in-memory fake now exist, behind the default-off `s3` feature
(D6). Still zero user-visible behaviour change: nothing consumes
the client yet (Slices 3–5), the default build's dependency graph
is byte-identical in shape to this branch's base (no aws/smithy/h2
anywhere in the `lgl-server`/`lgl-cli` trees), and
`cargo test --offline` works after a feature build.

| Surface | Behaviour |
|---|---|
| `crates/s3` (new workspace member `lgl-s3`) | `ObjectStore` async trait (D2-A): `list(bucket, prefix)` (walks all pages), `stat`, `get_range(bucket, key, ByteRange)` → `ObjectStream`, `put(bucket, key, InputStream, content_length)` → `PutOutcome`, `delete` (idempotent). `ObjectStoreError`: `NotFound`/`Forbidden`/`Transient`/`Permanent`/`Other(sanitized)` + `is_retryable` (Transient only). ETag is never a content hash — stated on `ObjectMeta.etag` and `PutOutcome.etag`. `ByteRange` = `Inclusive{start,end}`/`From{start}`/`Last{suffix}`/`Whole`; document contract: end clamped (S3), unsatisfiable ⇒ `Permanent`, `Whole` is the empty-object-safe read. |
| `client.rs` (AWS impl) | `S3ObjectStore::from_config(&StoreConfig, Option<&CollectionOverrides>)`: std AWS chain via `aws-config` (D4 env-only; no credentials anywhere in config/DB/logs). Per-collection `s3_region`/`s3_endpoint` win over `[s3]`/env (Slice 3 maps rows; this crate does not depend on storage/server). AWS virtual-hosted default; R2 = `endpoint_url` + `region = "auto"` (config only); `force_path_style` for dev backends. Explicit bounded timeouts (SDK defaults rejected for a bulk scanner): connect 5s, read (first byte) 30s, `operation_attempt_timeout = operation_timeout = 900s` (the TOTAL budget incl. retries — covers the 500 MiB upload cap at ~4.6 Mbps, caps any op at 15 min), `RetryConfig::standard().with_max_attempts(3)`. Streaming put is one-shot (SDK cannot replay); exact `content_length` size hint fails short/long bodies instead of truncating. Error mapper: S3 code first, HTTP status second (`err.meta().code()` + raw-response status); messages carry only `"<op>: <code|status>"` tokens — never SDK Display text. |
| `fake.rs` (`FakeObjectStore`) | In-memory impl: explicit `create_bucket`, `enable_versioning` (monotonic synthetic `v<id>`), synthetic `fake-etag-<id>` (never content-derived), second-precision `last_modified`, page-size/continuation list simulation, literal S3 range semantics (clamp + `Permanent`), `content_length` mismatch fails and stores nothing, per-op `inject_failure` queues (all four error classes, each consumed once). Clone = shared state. Limits documented in the module (no version history, snapshot listing). |
| Workspace + feature wiring (D6) | Root `Cargo.toml`: member + workspace deps only (`aws-sdk-s3`/`aws-config` `behavior-version-latest`, `bytes`, `http-body` — all pinned versions verified against docs.rs/crates.io: `aws-sdk-s3 1.167.0`, `aws-config 1.15.0`, unchanged since ADR). `lgl-server` + `lgl-cli`: `[features] s3 = ["dep:lgl-s3"]` + cfg-gated linkage import in `main.rs` (consumption is Slice 3+/6; the import only proves linkage for the cargo unused-dependency lint). `crates/s3/README.md` documents the SeaweedFS test run. |
| D4 `--check-config` (NOT implemented — documented) | The credential-chain fail-closed check stays in Slice 3: `--check-config` never opens the DB (returns before `Db::open`) so "an s3 collection exists" is unknowable there, and chain *resolution* is not no-I/O (`load_defaults` is lazy but `.provide()` can reach IMDS; env-only presence would false-positive on file/IMDS creds). `config.rs` comment rewritten with both reasons. |
| `ammonia 4.2.6 → 4.2.7` (lockfile, 1 line) | Pre-existing repo baseline failure blocked the brief's deny/audit gates: `ammonia 4.2.6` is yanked and vulnerable (RUSTSEC-2026-0716, XSS via `set` tag — the formats description sanitizer). The ADR already recorded this baseline as unrelated to S3; fixed by the advisory's own remedy (`cargo update -p ammonia --precise 4.2.7`; constraint `"4"` unchanged, no API change). No `.cargo/audit.toml` ignore added. |

### Verification

- Repo gates on the final tree: `cargo fmt --check` exit 0;
  `cargo clippy --workspace --all-targets -- -D warnings` clean
  (default AND `--all-features`; the doc-list lint and the cargo
  `unused_dependencies` warning for the not-yet-consumed dep were
  both fixed in code, not silenced);
  `cargo test --workspace` **516 passed, 0 failed** (per-crate:
  api 2, auth 7, calibre 10, cli 11, collfs 15, core 2, embed 8,
  formats 47, jobs 4, s3 11, scanner 48, server 301, storage 50 —
  s3 +11 new, all else unchanged), re-run after the ammonia bump
  and after every change (notably the SeaweedFS mapping fix below).
- `cargo test --workspace --offline` **516 passed, 0 failed**
  after a `--features s3` build (D6 proof).
- `--features s3` builds of `lgl-server` and `lgl-cli` green.
- `cargo deny check` → `advisories ok, bans ok, licenses ok,
  sources ok` exit 0 (after the ammonia bump; bans/licenses cover
  the new aws/smithy tree within the repo allowlist).
- `cargo audit --json --file ./Cargo.lock` → `vulnerabilities
  { found: false, count: 0 }`, `warnings {}` exit 0.
- Dependency-graph proof (`cargo tree -e no-dev -p lgl-server`):
  default = 0 lines matching `aws-sdk-s3`/`smithy`/`h2 v`/
  `aws-config`/`lgl-s3`; `--features s3` = 1 / 94 / 2 / 1 / 1
  (same for `lgl-cli`). Default graphs contain no aws/smithy/h2.
- Binary A/B (release, same target dir, same method as ADR):
  `lgl-server` default **27,711,064** bytes vs `--features s3`
  **29,175,568** bytes → delta **1,464,504 bytes (1.40 MiB)**,
  well under the ADR's 17.00 MiB upper bound. Note: this is the
  link-only skeleton (no call sites yet, so the linker GCs most
  of the SDK); the functional delta grows when Slice 3 calls the
  SDK, still bounded by 17.00 MiB.
- SeaweedFS integration (digest re-verified at pull:
  `sha256:99e4fa17c0e5e449e75faa67957a6216b4c342f9c5ab868474c25d5f028c3aef`
  — matches ADR-0004 exactly; same run shape `server -s3 -dir
  /data -volume.max=100`): `LGL_TEST_S3=1 cargo test -p lgl-s3
  -- seaweedfs --nocapture` green. Trait round-trip passed
  (put/stat/get/list/delete + `NotFound` after delete).
  Capability table (data only, per adaptation — probes belong to
  Slices 3/5):
  - conditional PUT `If-None-Match: *`: **supported (412 on existing key)**
  - version_id: **supported (distinct version ids per put)**
- Real bug found live: SeaweedFS `HEAD` on a missing key returns
  code `NotFound`, not `NoSuchKey` → the mapper classified it
  `Permanent`. Fixed by adding `"NotFound"` to the 404 arm; the
  integration test was red before the fix and green after
  (positive control for the mapping).
- Positive control (zero-to-one crate, per brief): pre-change
  `cargo test -p lgl-s3` fails with `package ID specification
  lgl-s3 did not match any packages` (crate did not exist); the
  dependency-graph proof above is the other half of the honest
  evidence (default graph has no aws tree before or after).
- File-size note: `s3/src/client.rs` 404 lines and `fake.rs` 341,
  `s3_tests.rs` 531: each is one cohesive area (the AWS impl +
  its two stream adapters + the error mapper; the fake; the test
  suite incl. the SeaweedFS probe) — kept whole per the no-
  splinters rule.
- `DESIGN.md` skipped: no user-visible surface.


## S3 storage Slice 3: read path — download + content for s3 collections (`opencode/s3-read`)

Book bytes for `backend = "s3"` collections are now served through
the existing download/content HTTP semantics (proxy reads, D1;
async `await`, D2), with identical authz/404, sniff, Range/416, and
header behaviour to local. The default (feature-off) build is
unchanged: `open_visible_book_file` keeps the Slice 1 fail-closed
503 for s3 rows and the full default suite is green.

| Surface | Behaviour |
|---|---|
| `lgl-s3` trait (+ version pin) | `get_range(bucket, key, range, version_id)` gains the pin: `Some(v)` reads that version, `None` reads current. The AWS impl passes `version_id` to `GetObject`; the fake keeps per-version history on versioned buckets (pinned reads return old bytes; `delete` keeps history like a delete marker; any pin on an unversioned bucket is `NotFound`). New `resolve_credentials()` loads the same `aws_config` chain as `from_config` and verifies it yields credentials — the D4 check below. New direct dependency edge `aws-credential-types` (workspace; already transitive in the lockfile — no new packages). |
| `AppState` factory (`object_store.rs`, `s3` feature only) | Built once at startup from `AppConfig.s3` (`with_s3_config`); per request `store_for(region, endpoint)` resolves the client for the collection row (`s3_region`/`s3_endpoint` win over `[s3]`), cached per override pair. Tests inject the fake via `with_test_object_store`. Feature-off builds have no such field. |
| Download + content dispatch (`download.rs` / `content.rs`) | `open_visible_book_file` (now takes `&AppState`) runs the shared SQL authz/404 gate FIRST, then dispatches on `backend`: `local` = the existing fd path untouched; `s3` = `stat` (total + version pin) → one forwarded `get_range` body stream. Key = `<s3_prefix>/<rel_path_norm>`. Download never honours Range (200 whole); content parses the single range against the stat total (416 before any body fetch) and forwards `Inclusive{start,end}` to the store. MIME is sniffed from the body stream's own head (peeked + replayed via `HeadPrefixedStream`, no second body fetch); a non-zero content range adds one small head probe so sniffing still comes from offset 0 exactly like local. |
| Snapshot rule (decision 4, stated not hidden) | When `stat` reports a `version_id`, the body GET is pinned to it: bytes served are the stat-time version even if the object is overwritten between stat and GET (fake test `s3_version_pinned_read_serves_stat_version`; SeaweedFS live bucket was versioned). On unversioned buckets there is nothing to pin and the single GET itself is the point-in-time read (`s3_unversioned_read_is_point_in_time_get` serves the post-stat bytes) — better than a local fd on a mutated file (no torn read), worse than the fd snapshot (no pin). That is the documented approximation of the "opened snapshot" invariant for s3. |
| Error mapping | Store `NotFound` → identical 404 `not_found`; `Forbidden` → identical 404 too (never a distinct exists-but-forbidden signal); `Transient`/`Permanent`/`Other` → 503 `file_unavailable` (the DB says present, so this is a server-side inconsistency, same rule as missing-on-disk). Logs carry only the sanitized `<op>: <code>` token + book id — never bucket/key/credentials (verified in the live server log). |
| D4 startup check (decision 3) | After `Db::open` in `main.rs` (`ensure_s3_credentials`, `s3` feature only): if any s3 collection exists, `resolve_credentials()` must succeed or the server exits 1 with `s3 collections exist but the AWS credential chain does not resolve; configure credentials (env / shared files / IMDS) and restart`. The check uses the same chain the client uses (no env-only false positives; it may reach IMDS, hence it is NOT in `--check-config`). `--check-config` stays I/O-free, shape only (`config.rs` comment updated to say so). |
| Tests | `s3_read_tests.rs` (6, all `#[cfg(feature = "s3")]`): 200 whole download + content with sniffed MIME (incl. extension-lying), single/suffix/open/oversized Range byte-parity + 416s, invisible/nonexistent/non-numeric → byte-identical 404 with **zero** store calls on a counting fake (also 401/404-outrank-416), version-pinned vs unversioned mutation probes, and every store error class mapped. `s3_tests.rs` +1 pinned-GET test. Fixtures reuse `test_support`/`test_library`/`test_build`. |

### Verification

- Repo gates on the final tree: `cargo fmt --check` exit 0;
  `cargo clippy --workspace --all-targets -- -D warnings` clean
  (default AND `--all-features`);
  `cargo test --workspace` **517 passed, 0 failed** (per-crate:
  api 2, auth 7, calibre 10, cli 11, collfs 15, core 2, embed 8,
  formats 47, jobs 4, s3 12, scanner 48, server 301, storage 50 —
  s3 +1 pinned test, server unchanged at default features).
  `cargo test --workspace --all-features` **523 passed, 0 failed**
  (server 307 = 301 + 6 new s3-read tests). `cargo deny check` →
  `advisories ok, bans ok, licenses ok, sources ok` exit 0.
- Positive control (real red/green): with the s3 dispatch
  temporarily forced to the Slice 1 placeholder 503,
  `cargo test -p lgl-server --features s3 s3_read` → **5 failed /
  1 passed** (`left: 503, right: 200` on the pinned/unversioned/
  download/range/error tests; the invisible-404 test passes both
  ways by design — it asserts the 404 itself). Dispatch restored;
  the same run is 6 passed.
- Live curl pass against digest-pinned SeaweedFS
  (`chrislusf/seaweedfs@sha256:99e4fa17c0e5e449e75faa67957a6216b4c342f9c5ab868474c25d5f028c3aef`
  — re-verified at pull, identical to ADR-0004; run shape
  `server -s3 -dir /data -volume.max=100`, port 18333; server
  `lgl-server --features s3` on 127.0.0.1:18093, `[s3] region
  us-east-1, endpoint http://127.0.0.1:18333, force_path_style
  true`, creds `test`/`test` via env, versioning enabled on the
  bucket, object `books/main/live.epub` put via boto3 with
  `version_id 670b7da1f7c953c9cc672bfb30bef880`, book/file rows
  seeded by SQL since the scanner is Slice 4): login → admin
  create `s3-live` → download `200 application/epub+zip
  attachment; filename="live.epub" content-length: 2048`,
  `BYTES_IDENTICAL`; content `Range: bytes=0-99` → `206
  bytes 0-99/2048`, `RANGE_BYTES_IDENTICAL`; `Range: bytes=-50`
  → `206 bytes 1998-2047/2048 application/epub+zip`
  (head-probe sniffing live), `SUFFIX_BYTES_IDENTICAL`;
  `Range: bytes=99999-` → `416 bytes */2048
  range_not_satisfiable`; logout `204`, `/me` `401
  unauthenticated`. D4 live: restart with creds + s3 collection
  present → `/healthz` ok; restart without creds
  (`AWS_EC2_METADATA_DISABLED=true`, empty HOME) → `Error: s3
  collections exist but the AWS credential chain does not
  resolve...` exit 1; `--check-config` in the same env →
  `config ok` exit 0. Full outputs in the slice report
  (`/tmp/s3-read-report.md`).
- File-size note: `object_store.rs` (~200 lines, factory + D4
  check + error mapping + head-prefixed stream — one cohesive
  s3-wiring area) and `s3_read_tests.rs` (~520 lines incl. the
  counting/mutating wrapper + fixture) are kept whole by design.
- `DESIGN.md` skipped: no visual tokens and no wire change — the
  same JSON endpoints, status codes, and headers as local
  (verified byte/curl-parity above).

## S3 storage Slice 4: scanner for s3 collections (`opencode/s3-scan`)

`lgl scan` now indexes an s3 collection's bucket prefix with the
same DB outcomes as a local scan (added/updated/moved/restored/
missing), via list-based discovery plus the unchanged parse/commit
pipeline. The default (feature-off) build is byte-identical in
behaviour: `scan_collection` keeps the Slice 1 `Aborted` for s3
rows and the full default suite is green.

| Surface | Behaviour |
|---|---|
| Feature graph (D6) | `lgl-scanner` gains `s3 = ["dep:lgl-s3"]`; `lgl-cli` and `lgl-server` `s3` features enable it (`"lgl-scanner/s3"`). Default `cargo tree -e no-dev -p lgl-cli` has 0 `aws-sdk-s3`/`h2` lines; `--features s3` has the full aws/smithy tree (one `aws-sdk-s3 1.167.0`, `aws-config`, `lgl-s3`). |
| Discovery (`discover_s3.rs`) | `ObjectStore::list(bucket, prefix)` (all pages) → prefix-strip to collection-relative paths → same depth/control/ignore/extension/unicode-collision rules and warning shapes as `discover.rs` → one `stat` per key for fresh size, `last_modified` → `mtime_ns` (second precision), and `version_id` pin. Keys failing `check_components` (`..`/empty/absolute/NUL) log + skip without echoing the raw key (no log injection) and are never joined into a path; bytes are fetched only via the full listed key. ANY `list` error (pagination/transport/missing bucket) sets `walk_ok = false` so missing-marking is blocked, exactly the local rule; a missing bucket is a whole-scan failure, never "everything is missing". Per-key `stat` failures record `stat_failed` (that file never marked missing, rest proceeds) like the local rescue last resort. |
| Change detection | Content fingerprint (`size` + first/last 64 KB `blake3`, same `Hasher` sequence and `"{size:x}:{hex}"` format as `fingerprint.rs`) is the authority, unchanged. The ported quick-path is the same `size`/`mtime_ns` compare; because second-precision `LastModified` cannot prove "unchanged" (a same-second same-size re-PUT shares both), S3 additionally verifies the ranged fingerprint before touching. Version/etag changes therefore always trigger a fingerprint; the fingerprint decides (identical bytes re-PUT = touch, new bytes = updated). ETag is never a hash and is not even carried in `Candidate` (only `s3_key` + `s3_version_id` pins, never stored). Stored `mtime_ns` is second-precision nanos (fake and live SeaweedFS tests assert `% 1e9 == 0`), so unchanged objects verify without mtime drift. `deep` skips the probe, byte-parity with local. |
| Async bytes (`scan_s3.rs`) | Direct `.await` against the store (no `block_in_place`/`block_on`). `stat` pins every GET (`version_id` from discovery), so one scan reads one snapshot; unversioned = latest GET (Slice 3 approximation, same as reads). Fingerprint = ranged head/tail GETs through one shared hash helper; parse/hash = one whole-object GET buffered to `Vec`, then `Cursor` (exact `Read + Seek` parity for `Handler::extract_metadata/cover`) and `blake3` over the same bytes. Size mismatch between `stat` and streamed bytes warns and retries next scan (never stores a torn hash). Full-text indexing runs over the store (`index_collection_s3`, same progress/warning shapes, file-id-only warnings). |
| Store construction + D4 (factored, no drift) | `lgl-s3::StoreConfig::from_env()` owns the `LGL_S3_REGION`/`LGL_S3_ENDPOINT_URL`/`LGL_S3_FORCE_PATH_STYLE` names/parsing (CLI has no config file); `lgl-s3::object_key(prefix, rel)` is the single `<prefix>/<rel>` join (server `s3_key` delegates to it). CLI `s3_store_for` = D4 `resolve_credentials` fail-closed (same message as server startup) + `StoreConfig::from_env()` + row `CollectionOverrides` → `S3ObjectStore::from_config` — the exact construction the server factory performs. Server inline scan and queued worker scans resolve through the same `AppState` factory; unknown collections keep the existing not-found path. |
| Server wiring | `trigger_scan` (inline) and `ServerHandler` (queued `scan_collection`) set `ScanOptions.s3_store` from the factory when `backend = "s3"` (store errors → 500/retry, never a storeless scan). Worker `spawn_worker` takes `WorkerFactory` (`Arc` when on, `()` when off) so its signature is stable; test fixtures use `test_factory()`. |
| Watch stays local-only | Directory watchers need a real fs; no polling was built (decision 5). `Watcher::run` still bails for s3 (`s3 collection cannot be watched locally (backend s3)`). `lgl index` skips s3 collections (`warning: s3 collection … skipped (no local files)`, exit 0) — the Slice 1 behavior, verified live below. |
| Tests | `scan_s3_tests.rs` (16, all `#[cfg(feature = "s3")]`) against `FakeObjectStore`: added/converge (unversioned, second-precision mtime), versioned + unversioned same-size updates, moved-by-hash, missing + restored, enumeration-error blocks missing, missing bucket, empty bucket, without-store `Aborted` (Slice 1 control), unicode collision + blocks-missing parity, hostile keys (traversal/empty/control/marker/cross-prefix), stat-failure per-file scope, pagination + prefix isolation, deep refresh, ignored/unrecognized skip, `object_key` join. Fixtures reuse `sample_epub`/`test_opts`; storage/parser/commit are reused, not re-implemented. |

### Verification

- Repo gates on the final tree: `cargo fmt --check` exit 0;
  `cargo clippy --workspace --all-targets -- -D warnings` clean
  (default AND `--all-features`);
  `cargo test --workspace` **517 passed, 0 failed** (per-crate:
  api 2, auth 7, calibre 10, cli 11, collfs 15, core 2, embed 8,
  formats 47, jobs 4, s3 12, scanner 48, server 301, storage 50 —
  identical to Slice 3: s3 tests are feature-gated, no default
  test added).
  `cargo test --workspace --all-features` **539 passed, 0 failed**
  (scanner 64 = 48 + 16 new, server 307 = 301 + 6 existing
  s3-read, rest unchanged). `cargo deny check` →
  `advisories ok, bans ok, licenses ok, sources ok` exit 0.
- Feature-graph proof (`cargo tree -e no-dev -p lgl-cli`):
  default = 0 `aws-sdk-s3` / 0 `h2 v` lines; `--features s3` =
  1 `aws-sdk-s3 1.167.0` (+ `aws-config`, `h2 v0.4.21`, `lgl-s3`)
  — default builds never link aws/smithy (D6), same method as
  Slices 2–3.
- Positive control (Slice 1 Aborted-path red/green pair, per
  brief): pre-slice `scan.rs` returned `Aborted` ("cannot be
  scanned locally… nothing marked missing") for every s3 row
  (NULL `root_path`), so every `added = …` s3 assertion below
  fails there. `s3_without_store_aborts` pins that shape
  (no store → `Aborted`, zero rows); adding the store flips it
  to `Completed` with `added = 1` — the red/green pair by
  construction, without re-running the old tree.
- Live CLI smoke against digest-pinned SeaweedFS
  (`chrislusf/seaweedfs@sha256:99e4fa17c0e5e449e75faa67957a6216b4c342f9c5ab868474c25d5f028c3aef`
  — re-verified at pull, identical to ADR-0004; run shape
  `server -s3 -dir /data -volume.max=100`, port 18333;
  `lgl` built `--features s3`; bucket `scan-smoke` versioning
  enabled, objects `books/main/{a,b,c}.epub` via boto3 with
  distinct `version_id`s; collection row seeded by SQL since
  `collection create --backend s3` is Slice 6):
  ```
  scan s3-main: 0/3 walk … 3/3 done
  scan s3-main: Completed gen=1 added=3 updated=0 moved=0 restored=0 missing=0  (real 0m6.2s)
  scan s3-main: Completed gen=2 added=0 updated=0 moved=0 restored=0 missing=0  (real 0m6.1s)
  re-PUT books/main/a.epub (same size 1696, version_id 670b78aa… → 670b78a4…): 
  scan s3-main: Completed gen=3 added=0 updated=1 moved=0 restored=0 missing=0  (real 0m6.1s)
  warning: s3 collection s3-main skipped (no local files)
  index: indexed=0 skipped=0 failed=0
  Error: s3 collections exist but the AWS credential chain does not resolve… (exit 1, no creds)
  ```
  Wall-time note: ~6s per scan in this debug build is
  dominated by SDK/credential-chain setup (env present, still
  seconds locally), not per-file GETs (3 files, local
  SeaweedFS). The honest S3-vs-local cost is the per-scan
  fingerprint probe for unchanged files (one ranged probe per
  file in `discover_s3`'s stat + probe loop), which a 3-file
  smoke cannot distinguish from setup — no N× regression is
  claimed or hidden; a 10k-book WAN deployment should budget
  list + stat + probe per file per scan (see plan §2.1 cost
  model). Live re-PUT also advanced `LastModified` seconds,
  so the live `updated=1` does not isolate version-only
  detection — the same-second same-size case is the fake
  `s3_updated_same_size_via_fingerprint_versioned` test.
- File-size note: `scan_s3.rs` (720 lines), `scan_s3_tests.rs`
  (690 lines) and `s3/src/client.rs` (480 lines) are each one
  cohesive area (S3 scan orchestration incl. the three
  `parse.rs` mirrors + index mirror; the fake-backed s3
  matrix; the AWS impl + `from_env`/`object_key`) — kept
  whole per the no-splinters rule. `discover_s3.rs` is 160
  lines.
- `DESIGN.md` skipped: no user-visible surface — no new HTTP
  route, status code, or header; the CLI `scan`/`index` verbs
  and output strings are unchanged in shape (s3 reuses the same
  counts, only the backend dispatch is new). Docs/STATUS +
  report carry the contract.

## S3 storage Slice 5: write path — uploads + physical move/copy into s3 (`opencode/s3-write`)

Managed s3 collections now accept uploads (explicitly named via
`uploads_collection`) and local↔s3 / s3↔local / s3↔s3 move/copy
follow the existing hash-verify-then-commit protocol (source
stat+hash → no-clobber copy → destination re-hash → one
transaction → source delete only after commit). The default
(feature-off) build is unchanged: every s3 arm is behind the `s3`
feature, the full default suite is green, and no new dependency
enters the graph (`Cargo.lock` / `Cargo.toml` untouched).

| Surface | Behaviour |
|---|---|
| `lgl-s3` conditional-write surface | `ObjectStore::put_if_absent` (default: "unsupported"; the AWS impl sends `If-None-Match: *` via the SDK; HTTP 412 `PreconditionFailed` is mapped to a new `ObjectStoreError::PreconditionFailed` protocol outcome — never a transport error, never a distinct exists-but-forbidden signal). The fake's `put_impl` is shared by `put`/`put_if_absent` (one lock, atomic check-and-store) with a `conditional_put_supported` flag (default `false` = a header-ignoring backend). `probe_conditional_write` is the runtime capability probe (next row). The read path maps the new variant fail-closed to 503 (it cannot occur there). |
| Probe design (ADR-0004 consequence, decision 1 — measured, never a constant) | On the FIRST write per client (the `OnceCell` in `WriteStore`, cached per `(region, endpoint)` in `ObjectStoreFactory`), the write path probes the configured backend with two `put_if_absent` writes of a small probe object (fresh random key `.lgl-s3-probe/<nanos>-<counter>-<pid>`: first must succeed, second must 412; then best-effort delete). A backend that ignores the header answers the second put with success (harmless probe-object overwrite) and the probe reports `false` → stat + hash compare fallback. Any error also reports `false`. Cost: 2 puts + 1 delete, once per process per client. The outcome is traced once, sanitized (`supported=true/false` only — no bucket/key/credential): SeaweedFS reports `true` live (below); AWS/R2 are measured per deployment, never assumed (`SeaweedFS said yes` is data only, per adaptation). |
| No-clobber discipline (decision 2) | `put_no_clobber`: stat + full hash of an existing object → same hash = idempotent keep (no rewrite), different bytes = `Conflict` (physical: job fails like the local `AlreadyExists` refusal; upload placement: next suffix name, like local). Absent key → probed conditional/plain put → lost race (`PreconditionFailed`) re-stats + re-hashes with the same rule, never deletes the winner's object. A failed PUT or a verify mismatch deletes OUR partial object (idempotent delete) and fails; the source is never touched before the commit. Hash = `blake3` via the scanner's `full_hash` for local reads and streamed `blake3` over store streams (no reimplementation of the hash). |
| Upload path (`upload_import.rs` + `s3_write.rs`) | `resolve_upload_collection` / `resolve_watched_collection`: the CONFIGURED destination (`uploads_collection` name) accepts a managed s3 collection (explicit operator choice — new arm); the UNCONFIGURED name-order pick stays local-only (an s3 collection can never win by name-order accident — decision 5). `import_validated` gains an s3 arm: unique flat placement through `place_upload_s3` (same `-1` suffix loop + DB unique fast-path as local; same-bytes object at a candidate is kept, different bytes takes the next suffix) → probed no-clobber put of the quarantine stream → re-hash from the stored object → the SAME `insert_imported` commit (row size/mtime from the verified stat; fingerprint = the validated quarantine one). Quarantine stays local and is removed on every exit path exactly as before (verified: failure upload leaves an empty quarantine). Watched imports work the same way via a factory field in `WatchedConfig`. |
| Physical/copy (`physical.rs`) | `verify_source` (plan + job) and `stage_file`'s four-direction dispatch: local→local keeps the sync path byte-identical; local→s3 / s3→s3 run through `s3_write::stage_file_backends` (source hash → `put_no_clobber` → re-hash); s3→local pumps the store stream through collfs `write_stream` (NOREPLACE + fsync + rename — the exact local primitive) with parent-dir creation mirrored, then the same local re-hash + `lgl_scanner::fingerprint`. Stage error strings map to the existing job failure shape ("move {mode} -> {dest} failed, books remain in source: …" with sanitized fragments like `destination holds different bytes`, `object store: <op>: <code>`). Post-commit source deletes cover s3 objects (idempotent delete, warn-only on failure — the marker suppresses leftovers exactly like local); pre-commit staged cleanup deletes OUR s3 partials (keeps are never removed). |
| Transfer (`transfer.rs`) | Reference-transfer arms mirror the same shapes: `dest_rel_path` admits mixed backends under the physical same-relative-path layout (local↔s3 / s3↔local / s3↔s3 all `None→same-rel` — never a fabricated root-strip), and `verify_present_under_dest` gains the s3 arm (`stat` + whole-object hash at `<prefix>/<norm>` vs the file row's size + stored hash, same `VerifyError` classes). The request-time and job-time paths both verify through the store (422/zero-writes on unverifiable, zero-copy transfer when the bytes pre-exist — the live test asserts put counters of 0). |
| Fingerprint dedup | `lgl_scanner::fingerprint_hash` is now the single exported fingerprint construction (`fingerprint()` refactored onto it; `scan_s3.rs`'s duplicate deleted in favor of the import), shared by the scanner's ranged probes, the s3 write-path verify (head/tail captured during the re-hash GET), and local stages — stored rows are byte-compatible across backends (the move-then-scan test asserts a converging scan: `added=0 updated=0`). |
| Unregister (existing rule, stated) | `DELETE /collections/{name}` stays SQL-only for every backend: it runs `Db::delete_collection` (pure SQL + cascades) and never touches objects — the live pass unregisters `s3-live` (204) and both bucket objects survive. A stored rule, now also stated for s3 in the register docs; no code path in this slice deletes objects on unregister, and no code path deletes objects at all except post-commit source deletes and OUR partial cleanup. |
| Race window + multipart (stated, not hidden) | The plain-put fallback's no-clobber is exact against every pre-existing object, but a write landing inside the exact stat→put window can clobber (the reason conditional writes exist); conditional mode closes the window entirely (loser = 412 → re-hash rule). Multipart PUT is not built: the server's 500 MiB upload cap is far below S3's 5 GiB single-PUT limit, so one streamed PUT (SDK `ByteStream::from_body_1_x`, pump-bounded memory) serves every legal object. |
| Tests | `s3_tests.rs` +4 (trait-level probe both ways + `put_if_absent` semantics incl. probe-object cleanup). `s3_write_tests.rs` (15, all `#[cfg(feature = "s3")]`) against a counting fake injected through both the `AppState` factory (HTTP) and the `ServerHandler` factory (jobs): upload→s3 commit + byte-parity, dedupe-by-hash (no rewrite), post-crash retry keeps the pre-landed object (no rewrite), put/verify failures → 500 with no row + no object + probe/put counters per mode + cleanup, move local→s3 + scan-converge, s3→local (source gone from the bucket), s3→s3, failed PUT leaves source untouched + dest clean, different-bytes dest never overwritten, retry idempotency (second copy writes nothing, one row), transfer both directions + unverifiable request 422. Fixtures reuse `test_build`/`test_library`/`test_support`; the fake's conditional flag steers both probe arms. |

### Verification

- Repo gates on the final tree: `cargo fmt --check` clean;
  `cargo clippy --workspace --all-targets -- -D warnings` clean
  (default AND `--all-features`);
  `cargo test --workspace` **521 passed, 0 failed** (per-crate:
  api 2, auth 7, calibre 10, cli 11, collfs 15, core 2,
  embed 8, formats 47, jobs 4, s3 16, scanner 48,
  server 301, storage 50);
  `cargo test --workspace --all-features` **558 passed, 0 failed**
  (s3 16 = 12 + 4 probe tests; scanner 64 = 48 + 16 Slice-4;
  server 322 = 301 + 6 Slice-3 + 15 Slice-5 new).
  `cargo deny check` → `advisories ok, bans ok, licenses ok,
  sources ok` exit 0. No `Cargo.lock` / `Cargo.toml` change —
  no new dependency (one trait method + modules only).
- Positive control (real red/green, written first against
  pre-change seams): the three new write tests against the
  untouched Slice-4 tree → **3 failed** (`400 invalid_input: no
  writable managed collection for upload`; move local→s3 job
  `dead: destination is not a local collection`; move s3→local
  `422 not_editable`) → after implementation **15 passed**.
  The moved-then-scanned fingerprint (local write → s3 verify
  capture → `Completed added=0 updated=0`) is the byte-parity
  proof for the unified fingerprint construction.
- Live SeaweedFS pass (digest-pinned
  `chrislusf/seaweedfs@sha256:99e4fa17c0e5e449e75faa67957a6216b4c342f9c5ab868474c25d5f028c3aef`
  — re-verified at pull, identical to ADR-0004; run shape
  `server -s3 -dir /data -volume.max=100`, port 18333;
  server `lgl-server --features s3` on 127.0.0.1:18094,
  `[s3] region us-east-1, endpoint http://127.0.0.1:18333,
  force_path_style true`, creds `test`/`test` via env,
  `uploads_collection = s3-live`, admin `alice`):
  ```
  POST /api/v1/uploads (alice) → 201 {"book_uuid":"01a2ae3f-3251…","file_id":1,"deduplicated":false}
  re-upload same bytes → 201 {"book_uuid":"01a2ae3f-3251…","file_id":1,"deduplicated":true}
  boto3: books/main/novel.epub 1917 bytes; cmp == upload bytes  (BOTO3_STORED_BYTES_IDENTICAL)
  GET .../books/<uuid>/files/1/download → 200; cmp == upload bytes  (API_DOWNLOAD_BYTES_IDENTICAL)
  scan src-local (CLI): Completed gen=1 added=1
  POST /api/v1/books/move {"mode":"physical","dest_collection":"s3-live"} → 202 {"job_id":1,"state":"queued"}
  GET /api/v1/admin/jobs/1 → {"id":1,"kind":"move_files","state":"done",…,"summary":"move physical -> s3-live (1 book(s))"}
  src/sub/ empty (source gone); boto3: books/main/sub/move.epub 1917
  GET .../books/<uuid2>/files/2/download → 200; cmp == move.epub bytes (MOVED_API_DOWNLOAD_BYTES_IDENTICAL)
  DELETE /api/v1/collections/s3-live → 204; boto3 still lists
  ['books/main/novel.epub', 'books/main/sub/move.epub']  (unregister is SQL-only)
  server log: "s3 conditional write probe supported=true"   (first write, SeaweedFS honors If-None-Match: *)
  ```
  Probe outcome recorded, not hardcoded: this deployment
  measured `true`; the same binary against a header-ignoring
  backend would log `supported=false` and use stat + hash
  (the fake's two-way tests pin both paths).
- File-size note: `s3_write.rs` (796 lines), `s3_write_tests.rs`
  (1,033 lines) and the touched `physical.rs` (879, +~200
  dispatch/cfg arms around the untouched sync local staging)
  are each one cohesive area (the write protocol + bounded
  sync/async bridges + four-direction dispatcher and stage
  entry points respectively; tests are the s3 write matrix) —
  kept whole per the no-splinters rule; `upload_import.rs`
  (613, +~100 for the s3 import arm) shares dedupe/commit code
  across backends and is not forked for that reason.
- `DESIGN.md` skipped: no user-visible surface — no new route,
  status code, or header; uploads/moves answer the same shapes
  (201/deduplicated, 202 jobs, the same problem bodies); the
  probe decision is observable only via a sanitized log line +
  this report. Docs/STATUS + report carry the contract.

## S3 storage Slice 6: CLI + deployment docs — final code slice (`opencode/s3-cli`)

`lgl collection-add --backend s3` (aliases: `collection-create`)
registers an s3 collection locally, mirroring the HTTP rules
(admin-only server-side can create s3 only via HTTP; the CLI works
on the local DB directly like local `collection-add`, no new auth
model), plus the `s3-test` SeaweedFS compose profile and the
AWS/R2 deployment docs. The default (feature-off) build is
unchanged: create is registration-only (no `lgl-s3` import needed)
and the four s3 fields are plain optional clap flags validated by
the Slice 1 storage validators inside `Db::create_s3_collection`.

| Surface | Behaviour |
|---|---|
| CLI create (`main.rs` + `commands.rs`) | `CollectionAdd` gains `path: Option<String>` + `--backend local|s3` (default `local`), `--bucket`, `--prefix`, `--region`, `--endpoint`. Local path: unchanged statements (mode parse, canonicalize + is-dir BEFORE `open_db`, so bad paths still never create a DB file; identical `invalid mode …` message). S3 path: path must be empty, `--name` required, bucket/prefix required (region/endpoint optional → inherit `[s3]`/env), then `Db::create_s3_collection(name, bucket, prefix, region, endpoint, mode, false, None)` — validators inside, duplicate `(bucket,prefix)` → storage `Conflict` (the 409-equivalent, surfaces as `Error: conflict: …` like local duplicates do). `println!("added collection {} ({}) s3://{bucket}/{prefix}")` (bucket/prefix from the stored row, never the raw args). Unknown backend → `invalid backend …: use local|s3`; s3 flags with `--backend local` → hard error (`s3 flags (…) require --backend s3`, fail-closed rather than silently ignored). `collection-create` accepted as a hidden alias so the shipped `collection-add` verb and the brief's `collection create` shorthand both parse (the repo verb is `collection-add`; no two-word group was added — that would split `create` across two verbs). |
| List label | `collection_location(&CollectionRow)` (shared by `CollectionList` + tests, same rendering as Slice 1): local → `root_path`, s3 → `s3://bucket/prefix` (DB stays NULL). |
| Compose (`docker-compose.example.yml`) | New `seaweedfs` service, `profiles: ["s3-test"]`: digest-pinned `chrislusf/seaweedfs@sha256:99e4fa17…028c3aef` (re-verified at pull, identical to ADR-0004 — no move), command `server -s3 -dir /data -volume.max=100` on `18333:8333`, `seaweedfs-data` volume (declared, no default runtime effect). The `lgl` service is byte-identical by default (only a commented pass-through block for `AWS_*`/`LGL_S3_*` was added). The profile is DEV/TEST-ONLY (MinIO upstream-dead — ADR-0004 D-1); the shipped targets are AWS S3 + R2. `docker-compose.yml` (the operator's copy) is never committed — the smoke runs it and deletes the copy. `docker compose --profile s3-test config|up -d seaweedfs|down` validated and run. |
| Docs (`docs/deployment.md` + `docs/configuration.md` + `config.example.toml`) | Deployment gains the S3 section: opt-in/D6 framing, `--features s3` build (verbatim `cargo build -p lgl-server -p lgl-cli --features s3`), credential chain table (env/shared files/IMDS, `LGL_S3_*`, fail-closed D4), AWS-sane defaults vs R2 (`region = "auto"`, endpoint `https://<account>.r2.cloudflarestorage.com`) and CLI create (`collection-create` alias noted), plus the full SeaweedFS smoke (compose profile, boto3 EPUB seed, create×2 → list → scan → server → login → download → upload/dedupe → local→s3 physical move → delete; ALL printed commands run verbatim against the pinned image in this pass — outputs in Verification). Configuration's `[s3]` section rewritten from Slice 1: field/env table, boolean parse (`1`/`true`/`yes`/`on`), chain order, `--check-config` shape-only (no credential check there), D4 startup refusal, `--features s3` build, scan/index/watch semantics (`index` skips with warning exit 0, `watch` on s3 fails fast exit 1, `scan` re-indexes), unregister SQL-only (objects stay), HTTP admin-only note, R2 shape. `config.example.toml` `[s3]` comment extended to the CLI (`lgl scan` shares the env names — no config file there) + the `--features s3` note. README skipped (no backends list today — statement in report). No new Linux `deploy`/`storage` lore was invented: AWS/R2 values are the plan/ADR shapes (`auto`, account endpoint) — R2 was never probed from this box (no credentials; ADR-0004 carries that gate). |
| Tests | `crates/cli/src/collection_tests.rs` (9, feature-independent): local layout (derived name, readonly/managed, bad path/file/mode rejects), s3 round-trip (backend/prefix NULL-root/stored region+endpoint/list label), invalid fields (each validator arm + empty name + bogus mode), duplicate `(bucket,prefix)` → `conflict` (different prefix still inserts), `run()`-level: CLI s3 create persists, local create persists, guards (missing prefix / bucket-with-local / path-with-s3 / bogus backend), clap parse of the full s3 flag set + the `collection-create` alias. |

### Verification

- Repo gates on the final tree: `cargo fmt --check` exit 0;
  `cargo clippy --workspace --all-targets -- -D warnings` clean
  (default AND `--all-features`);
  `cargo test --workspace` **530 passed, 0 failed** (per-crate:
  api 2, auth 7, calibre 10, cli 20 = 11 + 9 new, collfs 15, core 2,
  embed 8, formats 47, jobs 4, s3 16, scanner 48, server 301,
  storage 50).
  `cargo test --workspace --all-features` **567 passed, 0 failed**
  (s3 16; scanner 64; server 322 — same as Slice 5 plus 9 CLI).
  Note: the FIRST `--all-features` run showed one scanner test
  failing (63/64, name not captured by the filter); that suite
  then passed 7 consecutive times (alone + full re-run + 6× loop)
  with this change untouched (CLI-only diff); scanner/dependencies
  are not touched here — flake under first-run load, reported
  honestly rather than hidden.
  `cargo deny check` → `advisories ok, bans ok, licenses ok,
  sources ok` exit 0. `jscpd crates frontend/src --silent
  --min-lines 10 --min-tokens 50 --threshold 5` →
  `206 clones / 3063 lines (3.74%)`, exit 0 (≤ 5%).
  No `Cargo.lock` / `Cargo.toml` dep change — the CLI create path
  touches no new crate (validators already in `lgl-storage`).
- Positive control (pre-change): `./target/debug/lgl collection-add
  --backend s3 --bucket b --prefix p --name n --mode readonly` on the
  untouched tree → `error: unexpected argument '--backend' found …
  tip: to pass '--backend' as a value, use '-- --backend'` exit 2.
  Post-change the same invocation registers the collection (live
  outputs below).
- Verbatim SeaweedFS pass (digest re-verified at pull — image "up to
  date" at `sha256:99e4fa17…028c3aef` — run shape `server -s3 -dir
  /data -volume.max=100`, port 18333; both binaries
  `--features s3` debug; `AWS_ACCESS_KEY_ID=test`,
  `LGL_S3_REGION=us-east-1`,
  `LGL_S3_ENDPOINT_URL=http://127.0.0.1:18333`,
  `LGL_S3_FORCE_PATH_STYLE=true`; server `127.0.0.1:18094`,
  `uploads_collection = s3-managed`, `https_enforced = false`):
  ```
  docker pull chrislusf/seaweedfs@sha256:99e4fa17c0e5e449e75faa67957a6216b4c342f9c5ab868474c25d5f028c3aef
  → Digest: …99e4fa17…  Status: Image is up to date
  cp docker-compose.example.yml docker-compose.yml
  docker compose --profile s3-test up -d seaweedfs
  → Container lgl-seaweedfs-s3-test Started          (ready=4)
  python3 (boto3 create_bucket + 2 stored EPUBs)
  → bucket=library keys: ['books/main/alpha.epub', 'books/main/beta.epub']
  ./target/debug/lgl collection-add --backend s3 --bucket library --prefix books/main --name s3-main --mode readonly
  → added collection s3-main (01a2b10e-1cdf-766c-9e1a-8ec1c7755270) s3://library/books/main
  ./target/debug/lgl collection-add --backend s3 --bucket library --prefix books/managed --name s3-managed --mode managed
  → added collection s3-managed (01a2b10e-1cf1-74de-bf86-58058dfcfeaa) s3://library/books/managed
  ./target/debug/lgl collection-list
  → … s3-main  readonly  s3://library/books/main
  → … s3-managed  managed  s3://library/books/managed
  ./target/debug/lgl scan s3-main
  → scan s3-main: Completed gen=1 added=2 updated=0 moved=0 restored=0 missing=0
  ./target/debug/lgl scan s3-main
  → Completed gen=2 added=0 updated=0 moved=0 restored=0 missing=0
  ./target/debug/lgl index
  → warning: s3 collection s3-main skipped (no local files) (+s3-managed)
  → index: indexed=0 skipped=0 failed=0              (exit 0)
  ./target/debug/lgl watch s3-main 2>&1; echo "watch exit=$?"
  → Error: s3 collection cannot be watched locally (backend s3)   ; watch exit=1
  ./target/debug/lgl-server --config /tmp/lgl-s3-example/config.toml --check-config
  → config ok: bind=127.0.0.1:18094 data_dir=/tmp/lgl-s3-example   (exit 0)
  curl -c cookies -d '{"username":"alice","password":"…"}' …/api/v1/auth/login
  → {"username":"alice","role":"admin","display_name":null}
  …/files/2/download -o alpha-downloaded.epub → download status=200
  → DOWNLOAD_BYTES_IDENTICAL   (1156 bytes, boto3 vs curl)
  curl -F file=@upload-me.epub …/api/v1/uploads
  → {"book_uuid":"…","file_id":3,"deduplicated":false}   status=201
  (re-upload) → {"book_uuid":"…","file_id":3,"deduplicated":true}  status=201
  → UPLOAD_BYTES_IDENTICAL   (books/managed/upload-me.epub, 1160 bytes)
  …/api/v1/books/move {"mode":"physical","dest_collection":"s3-managed"}
  → {"job_id":1,"state":"queued"}  status=202
  …/api/v1/admin/jobs/1
  → {"id":1,"kind":"move_files","state":"done",…,"summary":"move physical -> s3-managed (1 book(s))"}
  ls libsrc/sub/ → empty ; bucket: ['books/managed/sub/move.epub','books/managed/upload-me.epub']
  …/files/4/download → moved download status=200 → MOVED_BYTES_IDENTICAL (1156 bytes)
  curl -X DELETE …/api/v1/collections/s3-main → delete status=204
  → bucket keys after unregister: ['books/main/alpha.epub','books/main/beta.epub','books/managed/sub/move.epub','books/managed/upload-me.epub']
  docker compose --profile s3-test down → Network … Removed
  ```
  Full verbatim outputs (incl. the curl headers, the server
  `/healthz`, and the byte-compare one-liners) are pasted in the
  slice report (`/tmp/s3-cli-report.md`). Shell-plumbing honesty:
  two commands differ from the printed lines only by `2>&1 | tail`
  progress plumbing (`scan s3-main` rescan, `scan src-local`, both
  ran identically modulo the pipe) and the server start was run
  with `>`-redirect logging (the printed command is the same
  binary/args/env backgrounded); the invocation cores are identical.
- File-size note: `commands.rs` (322 lines — the create helpers +
  label fn + guards around the dispatch match; one cohesive CLI-dispatch
  area, not fragmented) and `collection_tests.rs` (313 lines — the
  9-test CLI create matrix) are kept whole per the no-splinters rule.
- `DESIGN.md` skipped: no visual surface — no new page, component, or
  wire shape; the CLI help text change is terminal text surface,
  tested via the clap-parse tests + live `collection-add --help`
  output in the report. Docs/STATUS + report carry the contract.
- Packaged-builds interpretation (brief decision 4 says "packaged
  builds enable it"): `Dockerfile`/`release.yml` still build the
  plain (feature-off) default today, and D6 + "self-hosted installs
  change nothing" forbid silently adding the 17 MiB aws tree to the
  shipped default image. The docs therefore state the honest contract:
  building with `--features s3` is the enablement step, and the stock
  Docker image/tarball stays the plain build. Turning the s3
  flavor into a shipped second tarball (the fastembed precedent)
  is a follow-up packaging decision — flagged, not smuggled into
  this slice.

## S3 storage Slice 7: presigned downloads (`opencode/s3-presigned`)

Opt-in D1-B: with `[s3] presigned_downloads = true`, s3-collection
downloads answer `302` to a short-lived presigned S3 URL and S3
serves the bytes (incl. `Range`); default `false` keeps the Slice 3
proxy byte-identical. Local collections never redirect; inline
`.../content` stays proxied even with the flag on (the reader needs
same-origin bytes + its sandboxed headers). ADR D1-B's "MIME stored
at scan time" letter is satisfied with no new column: the presigned
MIME is derived at issue time from the already-stored `format`
(`mime_for_format`: `epub` → `application/epub+zip`,
`mobi`/`azw3` → `application/x-mobipocket-ebook`, else
`application/octet-stream`) — `format` is itself content-derived at
scan time (magic wins over the extension:
`scanner::classify::detect_format` /
`scanner::scan_s3::detect_format_bytes`; `book_files.format` is
CHECK-constrained to `epub`/`mobi`/`azw3`), so every value maps 1:1
to the sniff output. Deviation honestly noted: a row whose object
bytes were replaced out-of-band WITHOUT a rescan keeps its scan-time
format, so the presigned MIME can be stale where the proxied sniff
would be fresh — bytes are identical either way, the MIME is a pure
client hint under `nosniff` + `attachment`, and a rescan fixes the
row. TTL default is `presigned_ttl_secs = 300` (5 min), enforced
`1..=604800` (SigV4's week is the outer limit; `PresigningConfig`
rejects longer). A captured URL can be re-used until expiry even
after logout/revocation; the 5-minute TTL bounds it. Multipart/
presigned PUT stays out of scope (Slice 5 server-side PUTs
unchanged); the CLI is unchanged.

| Surface | Behaviour |
|---|---|
| Signing (`lgl-s3`: `ObjectStore::presign_get` + `PresignHeaders`) | `S3ObjectStore` signs via the SDK presigner (`get_object().presigned(PresigningConfig::expires_in)`) on the same client config Slice 2 built (endpoint/region/path-style); `version_id` pins the stat-time version (same snapshot rule as `get_range`); `response-content-type`/`response-content-disposition` are baked into the signature; a client `Range` is unsigned (only `host` is signed) and rides to S3 on the redirected request. Error mapping reuses the sanitized `<op>: <code>` tokens (no signature in errors). Trait default fails closed (`presign_get: unsupported`); the one seam the server + contract tests inject is the store itself (`with_test_object_store`), with `FakeObjectStore::presign_get` a deterministic STUB (same observable shape — endpoint/bucket/key/version/`X-Amz-Expires`/response headers — never a real signature, documented as such; the real signer is proven by the gated `seaweedfs_presign_get_shape` test through the production wrapper + the live pass, never by fake fuzz). Injection choice: store-seam stub (decision 6) — the fake cannot truly sign, so contract tests assert the branch through the stub's contracted shape and Suite counts presign calls. |
| Server (`config.rs` + `state.rs` + `main.rs` + `download.rs`) | `S3Config` gains `presigned_downloads` (`LGL_S3_PRESIGNED_DOWNLOADS`) + `presigned_ttl_secs` (300; `LGL_S3_PRESIGNED_TTL_SECS`) with shape validation (`1..=604800`) and manual `Default` (TTL can't be struct-default 0); `AppState` carries both (unconditional fields, wired from config's `[s3]` in both feature states; the client factory stays `s3`-gated). Download s3 arm: shared SQL authz/404 gate + `stat` run first (same as proxy — invisible/nonexistent gets the identical 404 with zero store calls, sign included), then — flag on — a present `Range` is validated against the stat total with `content::parse_single_range` (invalid/unsatisfiable/multi → lgl `416` before minting; valid rides to S3), then `302` + `Location`. `Range` + 416 are new ONLY on this opt-in branch (proxied download still ignores `Range`; proxied content unchanged). Local + non-s3-feature builds keep the 200 path (flag inert without the store). |
| OpenAPI / OPDS | `download` description + `302` (Location, no body) and `416` responses declared; `docs/openapi.json` regenerated via `spec_export` (+14/−1 lines). OPDS acquisition links keep pointing at the API download route (verified by a test asserting the feed contains `/files/{id}/download` and never a presigned URL — no separate presign path exists in the feed). |
| Redaction | The signed URL is never logged: no access-log layer exists (only header layers), `map_store_error` logs sanitized tokens only, presign errors are the same token shape, handlers hold the URL opaquely (only `Location` carries it), and `grep` on the live server log found zero signature/Location strings (count 0). Report/live pastes redact `X-Amz-Signature` (values also expired before commit). |
| Tests | `s3_presigned_tests.rs` (11, `#[cfg(all(test, feature = "s3"))]`): 302 shape (bucket/key/`X-Amz-Expires`/encoded MIME + filename, version pin on versioned buckets, 0-byte body, `get_range == 0`), TTL configurability (300 vs 600), 416-before-redirect parity (incl. suffix `bytes=-100` → 302, multi/invalid → 416 with zero presign/get), invisible 404 with zero store calls (sign included), flag-off proxy (200, no `Location`), content never redirects (200/206 proxied), local never redirects, OPDS link still API-pointing, sign failure → 503 with no URL in the body, `mime_for_format` 1:1 matrix. `config_tests` +3 (defaults, file parse, TTL shape). `s3` +2 (fake stub shape incl. no-existence-check + one-shot injection; gated production-path shape). Proxy path tests untouched. |

### Verification

- Repo gates on the final tree: `cargo fmt --check` clean;
  `cargo clippy --workspace --all-targets -- -D warnings` clean
  (default AND `--all-features`);
  `cargo test --workspace` **535 passed, 0 failed** (per-crate:
  api 2, auth 7, calibre 10, cli 20, collfs 15, core 2,
  embed 8, formats 47, jobs 4, s3 18, scanner 48,
  server 304, storage 50);
  `cargo test --workspace --all-features` **583 passed, 0 failed**
  (s3 18; scanner 64; server 336 = 304 + 6 Slice-3 + 15 Slice-5 +
  11 Slice-7 presigned + 3 config — config tests are unconditional,
  presigned tests are s3-gated).
  `cargo deny check` → `advisories ok, bans ok, licenses ok,
  sources ok` exit 0. `jscpd crates frontend/src --silent
  --min-lines 10 --min-tokens 50 --threshold 5` →
  `213 clones / 3236 lines (3.90%)`, exit 0 (≤ 5%).
  No new dependency (`Cargo.toml`/`Cargo.lock` untouched) — the
  presigner rides the existing `aws-sdk-s3`.
- Positive control (real red/green): with the redirect branch
  forced off (`if state.presigned_downloads` → `if false`) the
  presigned suite went **9 passed / 5 failed** — exactly the
  redirect-asserting tests fail (`presigned_download_302_shape...`,
  `presigned_download_pins_stat_version`,
  `presigned_download_ttl_is_configurable`,
  `presigned_range_validated_before_redirect`,
  `presigned_sign_failure...`, each expecting 302/503 where proxy
  yields 200), while local/content/404/proxy/OPDS/config tests
  stay green. Restored; suites re-ran green.
- Live SeaweedFS pass (digest re-verified at run:
  `chrislusf/seaweedfs@sha256:99e4fa17c0e5e449e75faa67957a6216b4c342f9c5ab868474c25d5f028c3aef`,
  identical to ADR-0004). IMPORTANT demo-backend note (measured):
  the stock ADR recipe serves ANONYMOUS reads (`root=200`,
  unsigned object GET `status=200`) and ignores presigned expiry on
  both SigV2 and SigV4 (1s URLs still 200 after 3–11 s). For this
  slice the backend was restarted with an IAM config
  (`-s3.config`, one `admin` identity `test`/`test`); unsigned
  reads then 403 and SigV4 expiry is ENFORCED (immediate 200 →
  after-3s 403; expired mint → `403 Request has expired`). This
  changes nothing shipped (docs' smoke stays the anonymous ADR
  shape; the shipped targets are AWS S3 + R2, where SigV4 expiry
  is mandatory anyway) — without identities the demo could not
  have shown the revocation window at all.
  Server: `lgl-server --features s3`, `https_enforced=false`,
  `[s3] region us-east-1, endpoint http://127.0.0.1:18333,
  force_path_style true, presigned_downloads true,
  presigned_ttl_secs 10` (short demo TTL; default 300 proven in
  the fake + gated tests). Seed: boto3 `library` bucket +
  `books/main/{alpha,beta}.epub`; `lgl scan s3-main`
  (`Completed added=2`, rescan `updated=2` after reseed);
  admin `alice`:
  ```
  GET .../books/<alpha>/files/1/download + Range: bytes=999999-
  → 416 {"type":"about:blank","title":"range_not_satisfiable",...}  (lgl, before minting)
  GET .../files/1/download → 302 Found
  location: http://127.0.0.1:18333/library/books/main/alpha.epub?x-id=GetObject&response-content-disposition=attachment%3B%20filename%3D%22alpha.epub%22&response-content-type=application%2Fepub%2Bzip&X-Amz-Algorithm=AWS4-HMAC-SHA256&X-Amz-Credential=test%2F20261226%2Fus-east-1%2Fs3%2Faws4_request&X-Amz-Date=20261226T194113Z&X-Amz-Expires=10&X-Amz-SignedHeaders=host&X-Amz-Signature=<redacted>
  body bytes: 0
  curl -L <url> → follow status=200 size=1156 → FOLLOW_BYTES_IDENTICAL 1156
  curl -L <url> -H "Range: bytes=0-99" → 206, Content-Range: bytes 0-99/1156,
      Content-Type: application/epub+zip, Content-Disposition: attachment; filename="alpha.epub"
      (both baked at sign time — S3 served them) → RANGE100_IDENTICAL 100
  curl -L <url> -H "Range: bytes=-100" → 206 bytes 1056-1155/1156 → SUFFIX100_IDENTICAL 100
  logout 204 (me → 401) → reuse COOKIELESS url within TTL → 200 (captured-URL window)
  kill lgl-server (healthz → 000) → same url → 200 IDENTICAL (bytes from S3, not lgl;
      S3-side per-request GET lines do not exist at SeaweedFS default log level —
      server-down fetch is the bypass evidence)
  wait past 10s TTL → same url → 403 <Error><Code>AccessDenied</Code><Message>Request has expired</Message>…</Error> (dead)
  server.log redaction grep: 0 matches for X-Amz-Signature/Location (server logs only its startup line)
  LGL_TEST_S3=1 (runner env AWS_*): PRESIGNED_SHAPE http://…/bkt/books/a.epub?x-id=GetObject&response-content-disposition=attachment%3B%20filename%3D%22book.epub%22&response-content-type=application%2Fepub%2Bzip&versionId=v00000001&X-Amz-Algorithm=AWS4-HMAC-SHA256&…&X-Amz-Expires=300&X-Amz-SignedHeaders=host&X-Amz-Signature=<redacted>
      (production wrapper, real signer, same shape as the fake stub)
  ```
  Full verbatim outputs (signatures redacted, which were expired by
  the time of commit anyway) are in the slice report
  (`/tmp/s3-presigned-report.md`).
- File-size note: `download.rs` (+~100: presigned branch + format
  derivation doc), `config.rs` (+~50: two flags + env + validation),
  `client.rs`/`fake.rs`/`lib.rs` presign arms (each one cohesive
  seam), `s3_presigned_tests.rs` (~500 lines — the 11-test branch
  matrix incl. the counting store wrapper) are each one cohesive
  area — kept whole per the no-splinters rule. `s3_tests.rs` was
  already over 400 pre-change; additions are the gated + fake
  presign tests beside the existing ops matrix. `openapi.json`
  (5,218 lines) is the canonical export, never hand-edited.
- DESIGN.md skipped: no visual surface — no new page, component,
  route, or SPA behavior; the only wire change is the opt-in
  302/416 on the download route, declared in the OpenAPI spec.
  Docs/STATUS + report carry the contract.

## S3 storage Slice 7 follow-up: `lgl-s3` aws deps made compile-time optional (`opencode/s3-presigned`)

Wiring-only tightening (no behaviour, no API-shape change): the aws
deps were unconditional in `lgl-s3`, so `cargo test --workspace`
(default features) compiled the whole SDK tree even with `s3` off
on the binaries (linkage was gated, compilation was not). Now the
crates compile the aws tree ONLY when the `client` feature enables
it (embeddings precedent: `lgl-embed`'s `fastembed`/`ort` are
optional inside the crate).

| Surface | Behaviour |
|---|---|
| `crates/s3/Cargo.toml` | `aws-config`, `aws-sdk-s3`, `aws-credential-types` (+ client-only `tokio`/`http-body`, whose only uses are the client read/write adapters) are `optional`, behind `client = ["dep:aws-config", "dep:aws-sdk-s3", "dep:aws-credential-types", "dep:tokio", "dep:http-body"]`; `default = []`. Trait/error/fake/types stay always-compiled; `Cargo.lock` untouched. |
| `crates/s3/src/lib.rs` | `mod client` + `pub use client::{S3ObjectStore, StoreConfig, CollectionOverrides, object_key, resolve_credentials}` are `#[cfg(feature = "client")]`. `probe.rs` was checked and stays always-compiled (it takes only `&dyn ObjectStore`, no aws deps). `ByteRange::range_header` gets `#[cfg_attr(not(feature = "client"), allow(dead_code))]` (client is the consumer; the `range_header_strings` test is the default-mode consumer; `-D warnings` must stay green in both feature states). |
| Consumers | `lgl-server` / `lgl-cli`: `s3 = ["dep:lgl-s3", "lgl-s3/client", "lgl-scanner/s3"]`; `lgl-scanner`: `s3 = ["dep:lgl-s3", "lgl-s3/client"]`. A shipped `--features s3` build links exactly the same client as before (all `lgl_s3::` call sites sit behind the consumers' `s3` feature, and `s3` now enables `client`, so no call site changes). Default = trait + fake only, no aws compile anywhere. |
| Tests | The two SeaweedFS tests (`seaweedfs_capability_probe`, `seaweedfs_presign_get_shape`) gain `#[cfg(feature = "client")]` alongside the existing runtime `LGL_TEST_S3=1` early-return; all fake tests (incl. `range_header_strings`) run in both feature states. |

### Verification

- `cargo tree -e no-dev -p lgl-s3` (default): **25 lines, 0
  `aws-sdk-s3`/`smithy`/`h2` lines** (pre-change baseline: 605
  lines with the full aws stack — that IS the red); with
  `--features client`: **605 lines** (identical aws tree, nothing
  dropped or added). `cargo tree -e no-dev -p lgl-server` default:
  0 aws lines, 0 `lgl-s3` lines; `--features s3`: aws present.
  `lgl-scanner` default: 0 aws lines.
- Repo gates on the final tree: `cargo fmt --check` clean;
  `cargo clippy --workspace --all-targets -- -D warnings` clean
  (default AND `--all-features`); `cargo test --workspace`
  **533 passed, 0 failed** (per-crate: api 2, auth 7, calibre 10,
  cli 20, collfs 15, core 2, embed 8, formats 47, jobs 4,
  s3 **16**, scanner 48, server 304, storage 50 — s3 −2 vs the
  Slice 7 baseline 535, exactly the two gated SeaweedFS tests);
  `cargo test --workspace --all-features` **583 passed, 0 failed**
  (s3 18; scanner 64; server 336 — identical to the Slice 7
  baseline, so the full feature surface is unchanged);
  `cargo deny check` → `advisories ok, bans ok, licenses ok,
  sources ok` exit 0. No new dependency (`Cargo.lock` untouched).
- Feature surface statement: with `client` on (i.e. any
  `--features s3` build) the crate exports exactly what it exported
  before (same trait, same client, same tests semantics, gated
  tests gate on `client` AND `LGL_TEST_S3=1`). With default
  features it exports trait + error + fake + probe + types only.
  `presigned_downloads` stays `false` by default; no server/scanner
  /CLI behaviour change; no multipart.
- DESIGN.md skipped: no user-visible surface — wiring only.
  STATUS + report carry the contract.
