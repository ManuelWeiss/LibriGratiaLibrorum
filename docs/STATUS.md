# Implementation status

Phases 0–1 are complete; the Phase 2 backend is substantially complete and
the first Phase 3 slices (HTTP skeleton, auth endpoints, book detail +
downloads/covers + token auth) are merged, with the rest of the §7 matrix
(search/shelves/missing/duplicates/edit/bulk) merged. All code
is clippy-clean under `-D warnings` (zero warnings),
fmt-clean, with 118 tests passing (verified 2026-12-10:
`cargo test --workspace`, `cargo clippy --workspace --all-targets --
-D warnings`, `cargo fmt --check`, plus live end-to-end runs of
`libris watch`, the HTTP skeleton, the two-user auth flow, the
book-detail/download/cover + bearer-token flow, and the §7-matrix slice
(search/shelves/missing/duplicates/edit/bulk — details below).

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

### Phase 2 remaining (checked against `docs/implementation-plan.md` §6)

- Move/copy service + `move_files` job (§2.2, plan item 11) — not started.
- Lifecycle semantics (§11: delete/merge/split/upload/job-cancel rules,
  plan item 9) — not implemented.
- Login hardening (per-IP + per-account rate limiting, enumeration-safe
  failure path, plan item 3) — not present; needed before login is exposed
  over HTTP.
- Exit gate (authz-matrix integration tests per endpoint, kill-9
  fault-injection) — blocked on the HTTP layer, moves to Phase 3.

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

## Phase 3 — Docker image + backup/restore drill (this branch, pending merge — real-Docker verified)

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

## Next — Phase 3 (per `docs/implementation-plan.md` §10)

Proposed next slice: embedded SPA (Docker frontend build stage slot +
`rust-embed`), then OPDS + SSE on the same policy layer.
Follow-ups from this slice: shelf sharing (needs a `shelf_shares`
table — currently own-only by design), relation edits
(authors/tags/identifiers) in the metadata patch, merge/split
execution (§11 lifecycle, separate slice).

## Deferred

- `cargo-fuzz` harness (needs nightly toolchain); hostile-input unit tests
  cover the same payloads meanwhile.
