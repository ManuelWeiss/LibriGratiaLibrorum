# Libri gratia librorum — Merged Implementation Plan

Status: v1 merged plan (supersedes Draft v2 roadmap)
Sources merged:
- `Ebook Library Design Document.md` (Draft v2) — architecture, data model, goals
- `Ebook_Library_Critical_Design_Review.md` — security, consistency, scope corrections

How to read this: where the two documents conflict, the **review wins** and the
change is noted as `[Review]`. Everything else from Draft v2 is kept.

---

## 0. Decisions resolved by the merge

| Topic | Draft v2 said | Merged decision |
|---|---|---|
| Filesystem safety | canonicalize + check under root | `[Review]` Descriptor-relative access via `cap-std` (`Dir` handle + `openat2`/`RESOLVE_BENEATH` on Linux). Never canonicalize-then-open for security. Wrapped behind `SecureCollectionFs` trait so the backend can be swapped. |
| Book ↔ collection access | policy filters queries by collection | `[Review]` **File-level authorisation.** A book is visible iff ≥1 of its files is in a collection the actor can read. Download/cover-from-file checks are per-file. Metadata provenance rule is a Phase-2 gate (see §13.1), default: merged book metadata is only served when an accessible file exists. |
| Global rating | `books.rating` | `[Review]` Rename to `source_rating` (imported/provider rating). User ratings live only in `user_book_state`. |
| Events | in-process broadcast bus | `[Review]` Durable core wins: **transactional outbox** in SQLite. In-process bus only as a fan-out *after* the outbox commit (SSE/webhooks consume the outbox). |
| Scanner safety | abort if root missing/empty | `[Review]` Explicit scan outcomes: `Completed \| CompletedWithWarnings \| Incomplete \| Aborted \| Failed`. Only `Completed` may mark files missing. Plus per-collection scan lock + scan generation. |
| EPUB parsing | limits, worker tasks | `[Review]` Hard streaming limits (table in §5.2), XML DTD/entities off, never extract to disk. Parser runs in-process with limits in Phase 1; `FormatHandler` is shaped so a subprocess parser (`epub-lib parse-worker`, rlimits, no network) can replace it without domain changes. |
| Reader isolation | sandboxed iframe + CSP | `[Review]` Separate reader origin (`reader-content.example.*`) with **no app cookies**. Same-origin sandbox is a documented degraded dev mode only; never `allow-scripts` + `allow-same-origin` together on the app origin. |
| Webhooks / providers | outbound HTTP | `[Review]` One shared `EgressGuard`: DNS resolve → reject private/reserved/link-local/metadata IPs → pin/check after redirects (redirects off by default) → timeouts + response-size cap. Applies to webhooks *and* metadata providers. |
| Plugins | tier-1 traits = extension points | `[Review]` Tier-1 compile-time plugins are **fully trusted first-party code** (same privileges as server) — documented as such. Capability model applies only to the later WASM tier. Plugin system deferred to Phase 5. |
| Scope / abstractions | many crates/traits up front | `[Review]` Build concrete first. Keep: domain, service layer, `SecureCollectionFs`, `FormatHandler`, jobs, repositories. Defer: plugin registry, generic event bus, Postgres, S3/WebDAV blobstores, multiple auth providers. |
| Calibre importer | v1 | `[Review]` Basic **read-only importer right after the scanner** (Phase 2) — it validates the data model against real libraries early. |
| Bind address | unspecified | `[Review]` Default `127.0.0.1:8080`. Docker/reverse-proxy exposure is explicit opt-in. |
| Frontend Svelte vs React | open | Keep open until Phase 3; default recommendation SvelteKit (SPA mode) — smaller embedded bundle. Decision gate §13.4. |
| Sharing a collection | implicit via `collection_access` rows | **First-class, easy sharing is a core use case (family library).** Collection owner/admin grants read/write to any number of users in a couple of clicks; no per-book sharing. Revocation immediate. See §2.1. |
| Private collections | admin creates collections | Any user may create their own **private** collection (only they + admin can see it) under an admin-configured allowlisted root; shared/family collections are the same mechanism with more `collection_access` rows. See §2.1. |
| Moving books between collections | scan-time file moves only | **First-class operation** (Phase 3 UI/API, semantics §11): physical move (managed→managed), reference transfer (no copy, when the file verifiably lives under the destination root), and copy. Book identity + user state survive. Readonly sources can never be physically moved out of. |

**Non-negotiables before implementation beyond Phase 1 (from the review):**
1. Formal security model (§4, §6–§8 below must be written + reviewed).
2. Formal consistency model (§9–§11 below).
3. Security test plan (§12) wired into CI from Phase 1, not bolted on later.

---

## 1. Crates — recommendations

Pinned at implementation time; versions below are the *families* to use, check
docs.rs/RustSec before locking. Run `cargo audit` + `cargo deny` in CI from day 1.

### 1.1 Core runtime / API

| Crate | Use | Notes |
|---|---|---|
| `tokio` | async runtime | `full` in binary crate only |
| `axum` + `tower` + `tower-http` | HTTP, `TimeoutLayer`, `RequestBodyLimitLayer`, `TraceLayer`, CORS (deny by default) | |
| `utoipa` (+ `utoipa-swagger-ui` behind feature) | OpenAPI 3 from types | Contract for generated TS client |
| `serde`, `serde_json` | DTOs, versioned JSON payloads | Every persisted JSON blob gets a `v` field + typed struct (§10.3) |
| `schemars` | JSON-schema generation/validation for payloads & plugin manifests | |
| `uuid` (v7) | public IDs | Time-ordered; still *not* an authz mechanism |
| `time` | timestamps | Store ISO-8601 UTC text in SQLite; `time::OffsetDateTime` |
| `thiserror` / `anyhow` | errors | Domain errors typed (`thiserror`), binaries use `anyhow` at edges. No `unwrap` across service boundary |
| `tracing` + `tracing-subscriber` | structured logs | Never log secrets/auth headers (§8.4) |
| `secrecy`, `zeroize` | secret handling | Wrap tokens/password hashes; scrub on drop where practical |
| `clap` (derive) | CLI + `parse-worker` hidden subcommand | |

### 1.2 Database / persistence

| Crate | Use | Notes |
|---|---|---|
| `sqlx` (sqlite, tokio) | repositories, migrations (`sqlx migrate`) | **Every connection:** `PRAGMA foreign_keys=ON; PRAGMA journal_mode=WAL; busy_timeout`. Compile-time checked queries against a dev DB in CI |
| `sqlx` FTS5 | search | External-content table + triggers **and** outbox reconciler (§10.4) — defence in depth, plus `reindex` command |

Postgres: deferred. Keep SQL dialect-compatible where free, don't build a DB abstraction layer for it.

### 1.3 Filesystem / scanning

| Crate | Use | Notes |
|---|---|---|
| `cap-std` (+ `cap-std-ext`) | capability-style `Dir` access, sandboxing under a root handle | Primary `SecureCollectionFs` backend: uses `openat2(RESOLVE_BENEATH)` on Linux ≥5.6, falls back internally. **Check RustSec advisories on the exact pinned version** (fallback resolver paths have had advisories) and wrap behind our trait so `rustix` can replace it. |
| `rustix` (`fs` feature) | fallback / explicit `openat2`, `O_NOFOLLOW`, fd-relative ops, `fstat` file-type checks | Only if `cap-std` coverage is insufficient for dir-walk |
| `ignore` | `.gitignore`-style ignore patterns during walk | |
| `notify` + `notify-debouncer-mini` | watcher | Debounce + size/mtime-stability check before ingest; scheduled rescan is the fallback on NFS/SMB |
| `unicode-normalization` | NFC compare-key computation | Store **both** `rel_path_raw` and `rel_path_norm`; collisions are scan errors (§9.2) |
| `blake3` | full content hash | Fast on large files; hex-encoded. Cheap fingerprint stays size+head/tail hash (`sha2`/`blake3` truncated) |
| `infer` | magic-byte sniffing | Extension is never trusted |

### 1.4 Formats / media

| Crate | Use | Notes |
|---|---|---|
| `zip` (zip-rs, deflate only) | EPUB container access, **streaming reads only** | Enforce limits *while* decompressing (§5.2). Never `extract()` to disk |
| `quick-xml` | OPF/NCX/nav parsing | Does not resolve external entities; **additionally** reject `<!DOCTYPE`/`<!ENTITY` outright, cap depth/size/entry counts ourselves. Avoid `roxmltree`-style DOM parsers that resolve DTDs unless configured off — prefer streaming `quick-xml` so limits are enforced incrementally |
| `epub` crate | **test cross-check only**, not production parser | Its convenience APIs hide archive limits; our own OPF parser on `zip`+`quick-xml` is auditable |
| `mobi` crate | MOBI/AZW3 metadata + cover, behind `FormatHandler` | Treat as hostile-input code: same limits, fuzzed. DRM files detected + flagged, not parsed further |
| `image` | cover decode/re-encode, thumbnails | Set `Limits` (max pixels/dimensions/decode memory) *before* decode; re-encode to PNG/WebP, strip metadata. SVG covers: rasterise via a bounded path or reject — never serve raw SVG from uploads |
| `ammonia` | HTML sanitisation of descriptions/provider text | Allowlist builder at ingest; frontend escaping is a second layer, not the only one |
| `unicode-normalization`, `deunicode` (optional) | sort keys / title normalisation for grouping | |

### 1.5 Auth / crypto / HTTP client

| Crate | Use | Notes |
|---|---|---|
| `argon2` (+ `password-hash`) | password hashing | Tunable params, PHC strings, rehash-on-login if params raised |
| `rand` / `getrandom` | ≥256-bit session IDs & API tokens | Session/token values stored **hashed** (`sha2` of the secret part); prefix shown once at creation for identification |
| `subtle` | constant-time compares | |
| `axum-extra` cookies / `tower-cookies` | session cookie | HttpOnly, SameSite=Lax (Strict optional config), Secure when HTTPS, rotation on login. **Own session table** (not `tower-sessions`) so revocation-on-password-change/disable and per-user session listing are trivial SQL deletes — this is the review's requirement, and hand-rolling *opaque, server-side* sessions (no JWT in browser) is the simple safe pattern here |
| `governor` (+ `tower-governor`) | rate limits: login, token endpoints, expensive ops | Per-IP **and** per-account (enumeration/brute-force) |
| `reqwest` (rustls) + `url` + `ipnet` | outbound HTTP via `EgressGuard` | `redirect::Policy::none` (manual, re-validated), connect/read timeouts, streaming body-size cap, DNS result IP checks with `ipnet` private/reserved ranges |

`axum-login`/`tower-sessions` reviewed and **not** chosen for MVP: session revocation semantics + audit needs above are simpler with the own-table model. Revisit if OIDC lands.

### 1.6 Jobs / misc / later

| Crate | Use | Notes |
|---|---|---|
| `tokio-util` (`CancellationToken`) | job cancellation propagation | |
| `figment` (or `config`) | TOML config + env overrides | Plain serde validates at startup; fail fast on bad bind/proxy-trust config |
| `mime_guess` | download MIME, **overridden by sniffed format** for epub/mobi | Always `Content-Disposition: attachment` for downloads, safe filename derivation server-side |
| `rust-embed` | embed built frontend | |
| `wasmtime`, `wasmtime-wasi`, `wit-bindgen` | Phase 5 WASM plugins only | Default-deny capabilities, fuel/memory/time limits, no ambient network/FS |
| `proptest`, `cargo-fuzz`, `wiremock` (dev) | property tests, fuzzing, SSRF/webhook test server | `wiremock` for egress-guard tests (incl. DNS-rebinding style local endpoints) |

### 1.7 Frontend (JS, Phase 3+)

- SvelteKit SPA (static adapter) **or** React+Vite — gate §13.4.
- `openapi-typescript` + `openapi-fetch` for the typed client. Generated client
  is a compile aid, **not** runtime validation: validate API responses at
  trust boundaries, no `dangerouslySetInnerHTML`-equivalent for book content.
- `epubjs` for the reader, served from the isolated reader origin (Phase 4).
- No secrets/tokens in `localStorage`. Cookie session only.

---

## 2. Repository layout (simplified vs Draft v2)

```
core/        domain types, Actor/ExecutionContext, errors, versioned payload types. No I/O.
storage/     sqlx repos + migrations + FTS5. SQLite only (Postgres later, no abstraction now).
collfs/      SecureCollectionFs (cap-std backend). [Review: replaces generic BlobStore]
formats/     FormatHandler trait + epub (zip+quick-xml) + mobi. Limits live here.
scanner/     walk/diff/move-detect/grouping suggestions. Depends on collfs + storage.
jobs/        persistent queue, leases, outbox dispatcher. (folded into app services if simpler)
auth/        users, sessions, tokens, AuthorizationService, EgressGuard helpers.
api/         axum routers, DTOs, OpenAPI, OPDS (Phase 4), SSE (filtered, §7.4).
server/      binary: config, wiring, migrations-on-start, trusted-proxy config.
cli/         admin commands incl. calibre-import (Phase 2), reindex, backup.
frontend/    SPA source; built assets embedded by server.
fuzz/        cargo-fuzz targets.
tests/       integration + security test suites (§12).
```

Dependency rule (hexagonal, clarified per review §12.2):
`server → api/cli/jobs → application services (+ core) → ports (repository, SecureCollectionFs, FormatHandler, EgressGuard) ← infrastructure crates implement them.`
Built-in features use the same service APIs plugins will later use — but no general plugin registry in MVP.

### 2.1 Sharing model — collections are shared, books are not shared individually

The expected common case is a family sharing one library, plus individuals with
private collections. This is just `collection_access`, made explicit and easy:

- Every collection has an **owner** (`collections.owner_user_id`, creator by default;
  admin-created collections can have any owner). Owner always has write.
- **Sharing = adding `collection_access` rows** (`user_id, level read|write,
  granted_by, granted_at`). Sharing UI/API: pick users, pick read/write, done —
  bulk-add supported. No per-book/per-file sharing ACLs (that complexity is rejected).
- **Private collection** = owner only (+ admin, see below). Creating one is allowed
  for normal users under the admin-configured allowlist of roots (§3 config:
  `allowed_roots`); free-form path entry stays admin-only. Default new-collection
  visibility is **private**, sharing is an explicit next step.
- Admins see all collections (support/administration), as in Draft v2 — stated
  plainly in the UI ("admins can access all collections") rather than hidden.
- **Revocation is immediate**: row deleted ⇒ next query/SSE event/download re-checks
  and denies; live SSE connections are dropped/refiltered; in-flight jobs re-check
  at execution (§6.2) so a revoked user's queued job cannot proceed. Books only in
  that collection vanish from the user's library, search, facets, OPDS.
- Sharing a collection that contains a book also present in an unshared collection:
  file-level authz (§0) still applies — the user sees the book via the shared file,
  not via the unshared one, and cannot download the unshared file.
- Groups/roles ("the family" as a group) are **deferred**: multi-select sharing
  covers the family case without group machinery. Revisit only if real usage hurts.
- Audit: every grant/revoke/level-change is audit-logged (who, whom, level, when).

API surface (Phase 3, service-layer logic in Phase 2):
`GET/POST /collections/{id}/members`, `PATCH/DELETE /collections/{id}/members/{user_id}`,
`POST /collections` (owner = caller if non-admin; non-admin roots restricted to allowlist).

### 2.2 Moving books between collections

Three distinct operations (choose per move, UI offers them explicitly — no silent magic):

1. **Physical move** — `managed → managed` only. Requires write on both collections.
   Same-filesystem rename when possible; otherwise copy → verify full hash →
   delete source. `book_files.collection_id` + `rel_path` updated in one transaction
   with outbox event; book id, edits, shelves, progress, ratings all survive.
   Source file is removed from its collection root; the source scan must not
   resurrect it (generation/lease rules §9.1). If the process crashes mid-copy,
   the source remains authoritative until the verify+commit step.
2. **Reference transfer** — no file copy: only valid when the file verifiably exists
   under the destination collection's root (e.g. overlapping/nested roots, or a
   readonly collection re-pointed at a directory already on disk). Verified via
   `SecureCollectionFs` at request time; reassigns the `book_files` row.
   This is also how a book moves *out of* a readonly collection: the file stays
   where it is; its library association moves. (If it doesn't exist under the
   destination root, use copy — §2.2.3 — never fabricate a path.)
3. **Copy** — physical copy into a managed destination (hash-verified), new
   `book_files` row linked to the same logical book if the source copy remains
   (exact-hash duplicate rules, Draft v2 §6). A copy-then-delete-source sequence
   performed by the user is just copy followed by hiding/removing the source book.

Semantics applying to all three:
- **Moving a whole book** = all its present files. **Moving one format/file**
  splits that file off: it joins an existing destination book on exact content-hash
  match, else becomes a new logical book in the destination (user state follows the
  file actually read — same rule as split, §11). UI must say this before confirming.
- Requires read on source + write on destination (+ read on destination book if merging into one).
- Works in bulk (same per-object authz + all-or-nothing default as bulk edit §7).
- Readonly → readonly *physical* moves are impossible by definition; offer
  reference-transfer/copy-to-managed instead. Managed → readonly physical move is
  also not offered (would strand the file where we can't delete the source copy
  safely) — reference-transfer if applicable, else copy.
- Every move is a queued job (kind `move_file(s)`), idempotent, audited, with
  progress in the job monitor; failures leave the book in its source collection.

---

## 3. Phase 0 — Foundations & threat model (before features)

1. Workspace skeleton, CI: build, test, `cargo audit`, `cargo deny`, fmt/clippy `-D warnings`.
2. Config: `bind_addr` default **`127.0.0.1:8080`**, data dir, `reader_base_url` (optional, Phase 4),
   `allowed_roots` (admin-configured roots non-admins may create private collections under, §2.1),
   `trusted_proxies: Vec<IpNet>` (empty = trust nobody's `X-Forwarded-*`/identity headers),
   TLS termination assumed external (documented; Basic auth only over HTTPS — server refuses
   Basic over plain HTTP unless explicitly configured for LAN dev with a loud warning).
3. **Write the security model doc** (`docs/security-model.md`): trust boundaries
   (FS, ebook files, browser/EPUB, multi-user collections, plugins, outbound HTTP),
   assets, attacker models (malicious file, malicious collection contents, authenticated
   low-priv user, malicious EPUB served to browser, SSRF target).
4. **Write the consistency model doc** (`docs/consistency-model.md`): §9–§11 semantics.
5. ADR log (`docs/adr/`) started; first ADRs: file-level authz, outbox, cap-std choice.

**Exit gate:** both docs reviewed; no Phase ≥2 schema work until §13.1 decision is recorded.

---

## 4. Phase 1 — Secure foundation (CLI-only, no HTTP yet)

Goal: prove the hard parts on the command line before any UI/API exists.

1. `core`: `Book`, `BookFile`, `Collection`, `User` types; `Actor`/`ExecutionContext`
   (`initiated_by`, `principal`, `correlation_id` — jobs carry the *initiating* user,
   permissions re-checked at execution, `[Review]` §5.2 fix).
2. `storage`: migrations with **full FKs + uniques + checks on every join table**
   (`book_authors`, `book_tags`, `identifiers`, `book_assets`, `field_values`,
   `collection_access`, `user_book_state`, `shelf_books`, `sessions`, `api_tokens`);
   `ON DELETE` behaviour decided per table in the consistency doc.
   - `books.source_rating` (not `rating`); `book_files.rel_path_raw` + `rel_path_norm`;
     columns for device/inode (informational only, never identity).
   - Sharing (§2.1): `collections.owner_user_id`; `collection_access(user_id, level,
     granted_by, granted_at)` with FKs. Owner row is inserted at creation, cannot be
     revoked except by admin ownership transfer.
   - `PRAGMA foreign_keys=ON` on every pooled connection (test asserts it).
   - JSON columns: typed structs with `schema_version`, size caps, validated on write (§10.3).
3. `collfs`: `SecureCollectionFs` over `cap-std`:
   - open root once as `Dir`; fd-relative open/read/stat per component;
   - regular files only — reject FIFOs/sockets/devices explicitly;
   - symlinks: rejected by default; per-collection opt-in may follow symlinks **only if
     they resolve beneath the root** (`RESOLVE_BENEATH`), never outside;
   - hard-link/mount-point/case-folding/unicode-collision detection → scan warning/error,
     never silent overwrite.
4. `formats` EPUB handler (own parser):
   - magic-byte probe (`infer`), never extension;
   - streaming `zip` reads with the limits table (§5.2) enforced *during* decompression;
   - OPF via `quick-xml`: DTD/ENTITY rejected, depth/size caps, malformed-encoding handling;
   - cover extraction → `image` decode with pixel/memory limits → re-encode;
   - image/metadata field length caps; HTML descriptions sanitised with `ammonia` at ingest.
5. MOBI/AZW3 handler behind same trait (metadata/cover/download scope; DRM flagged).
   Fuzz target from day one.
6. Scanner v1 (CLI `scan`): walk → stat-diff → fingerprint classify → extract →
   sibling grouping (same dir+stem) → commit in batches.
   - Per-collection lock (DB lease row) + `scan_generation`; outcomes enum (§9.1);
     only `Completed` marks missing. Unmounted-root safety rail kept as a special case.
   - Record stat before **and after** extraction; if changed, discard + defer retry
     (network-FS churn, `[Review]` §9.4). Hash the bytes actually parsed when identity matters.
   - Move detection: fingerprint candidates → full `blake3` confirm → update `rel_path` in place.
   - Stash `rel_path_raw`; NFC collisions reported, not merged silently.
7. CLI: `collection add`, `scan (--quick|--deep)`, `inspect <file>`, `reindex`, `backup`.

**Exit gate:** property tests (§12) green on synthetic trees incl. renames, unicode
collisions, symlinks, FIFOs; fuzz smoke runs in CI; scan of a real throwaway Calibre
folder produces sane metadata.

---

## 5. EPUB / hostile-file limits (normative table)

Enforced in `formats`, streaming, config-overridable with safe ceilings:

| Limit | Default (tune in Phase 1 tests) |
|---|---|
| Compressed file size | 2 GB hard cap (reject above) |
| Total decompressed size | min(10× compressed, 5 GB) — ratio tripwire |
| Compression ratio (any entry) | reject > 1000× sustained |
| Entries | ≤ 10,000 |
| Single entry decompressed | ≤ 500 MB |
| Path/filename length | ≤ 1024 bytes per entry, no absolute/`..` entries |
| XML doc size / depth | ≤ 10 MB / depth ≤ 100 |
| Image pixels / dimensions | ≤ 50 MP, ≤ 20000px/edge (cover path tighter) |
| Metadata field length | ≤ 8 KB/plain-text field, ≤ 64 KB/descriptions |
| Scan max depth | ≤ 32 levels (skip deeper subtrees) |
| Per-file parse time | timeout (e.g. 30 s), `spawn_blocking` + cancellation |
| API request body | capped globally (e.g. 10 MB; uploads separate route/limit) |

Timeouts/limits are correctness+security controls, violations are **permanent**
job failures (no infinite retry of a malformed EPUB).

---

## 6. Phase 2 — Consistent backend (services, auth, jobs, Calibre)

1. **AuthorizationService** (`auth`): `can_read_collection`, `can_write_collection`,
   `can_manage_users`, + per-file checks. All repository queries filter by accessible
   collections **in SQL** (`EXISTS` over `book_files ⨝ collection_access`), including:
   book list/details, covers, downloads, **search results, facet counts, duplicate
   groups, suggestions, missing listings, shelves, bulk ops, OPDS, SSE events, job status**.
   Counts/facets computed *after* filtering (no existence leaks). Full matrix in §7.1.
2. **Actor semantics**: `ExecutionContext{initiated_by, principal, correlation_id}`.
   Distinguish initiator vs execution identity. System jobs get narrow scoped
   capabilities per job kind — no universal bypass actor. Permissions re-evaluated
   when a queued job executes.
3. **Users/sessions/tokens**:
   - argon2id, bootstrap admin via CLI/setup token (one-time, expires);
   - opaque server-side sessions: ≥256-bit random ID, hashed at rest, HttpOnly+
     SameSite cookie, rotation on login, idle + absolute expiry (config), revoke-all
     on password change / account disable, per-user session list/revoke in admin UI;
   - login rate-limiting per-IP **and** per-account (`governor`), constant-time-ish
     failure path (dummy hash verify for unknown users — no enumeration);
   - API tokens: ≥256-bit entropy, prefix+hash at rest, shown once, scoped
     (scopes *restrict*, never exceed the owner's current collection rights — checked
     per request), expiry (max lifetime config), revoke immediate, throttled
     `last_used_at` updates;
   - HTTP Basic (OPDS): same password verification path, HTTPS-only guard (§3.2),
     `Authorization` header never logged.
4. **Job queue** (SQLite): `idempotency_key` unique per kind+target, lease +
   heartbeat expiry, atomic claim (`UPDATE … WHERE state='queued'`), attempts +
   max-attempts, transient vs permanent error class, dead-letter state, per-kind
   timeouts and concurrency caps, per-user job-creation quota, cancellation.
   Running jobs re-queued/lease-recovered on startup.
5. **Transactional outbox**: domain write + outbox row in one tx; dispatcher marks
   delivered after consumers (FTS indexer, thumbnailer, SSE fan-out, webhooks) ack.
   Crash between commit and delivery → redelivery, consumers idempotent.
6. **FTS5**: external-content table maintained by triggers **and** reconciled from
   the outbox; `reindex` rebuilds from relational tables (source of truth).
7. **Scan hardening**: watcher (debounced, stability-checked) + scheduled rescan;
   `ScanStarted/Finished` carry generation+outcome; partial-walk/network errors →
   `Incomplete`/`CompletedWithWarnings`, never mass-missing.
8. **Calibre importer (read-only)** `[Review §12.3 — moved earlier]`:
   open `metadata.db` read-only, map books/authors/series/tags/publishers/identifiers/
   comments/`source_rating`/custom columns → `field_definitions`; match to scanned
   files by relative path; never overwrite locked fields. Validates schema vs reality;
   schema changes from importer findings land **now**, not in v1.
9. Sidecar: merge/split semantics written + implemented for services layer
   (state migration rules: shelves/progress/ratings, lock conflicts — §11).
10. **Sharing service** (§2.1): grant/revoke/list members, owner rules, private-collection
    creation under `allowed_roots`, immediate revocation (incl. SSE drop + job re-check).
11. **Move/copy service + jobs** (§2.2): physical move (managed→managed, copy-verify-delete
    across filesystems), reference transfer (verified under destination root), copy;
    bulk, audited, idempotent `move_files` job. Service logic Phase 2, UI Phase 3.

**Exit gate:** authorization-matrix integration tests (§12.2) pass for every endpoint;
kill-9 mid-scan/mid-job fault-injection tests pass (no lost books, no phantom missing).

---

## 7. Authorization matrix (normative — every row gets a test)

Roles: admin · user with read · user with write · user with no access ·
token-holder (scoped, ≤ owner rights) · system job (scoped capability).

| Surface | Rule |
|---|---|
| Book list/detail/search/facets/counts | only books with ≥1 accessible present file; aggregates post-filter |
| Cover | per source-file access (cover derived from an inaccessible file ⇒ deny, even if book visible via another file — unless cover provenance is accessible) |
| Download | per-file read check on the exact `book_files` row; IDOR-safe (IDs are not authz) |
| Metadata edit / bulk edit | write on ≥1 collection of the book **and** per-object checks in bulk; default: reject whole batch if any object unauthorised; max batch size; audit destructive ops |
| Shelves / user state | own rows only; shared shelves: owner + explicit share, access re-checked on read |
| Missing/duplicates/suggestions | filtered like search (no cross-collection existence leaks) |
| Merge/split | write on all affected collections |
| Collections CRUD, users, settings, plugins | admin for system collections/settings; **owner** manages own collection + members (§2.1) |
| Share/unshare collection (add/remove members, set level) | collection owner or admin; grantor audited; never self-grant write via sharing you don't own |
| Create private collection | any authenticated user, rooted under admin allowlist (`allowed_roots`); free-form roots + shared/system roots: admin |
| Move/copy book between collections | read on source + write on destination (§2.2); physical move only managed→managed |
| Scan trigger | write on that collection (or admin) |
| Jobs list/status/cancel | admin, or initiator for own jobs (§13.3 default) |
| SSE `/events` | per-event: resolve affected collections → check subscriber → deliver/discard; re-check on permission change (disconnect or re-filter live); bounded connections/lifetime |
| OPDS | same policy layer as REST — no parallel unauthorised path |
| Webhooks (config/test-fire) | admin; delivery via `EgressGuard` |
| Plugin callbacks (Phase 5) | capability grant per collection:field, default-deny |

**System actor:** no blanket bypass. Each job kind declares the collections/capabilities
it may touch, derived from `initiated_by`'s rights at execution time (except genuine
system maintenance: reindex, purge — admin-equivalent, audited as system).

---

## 8. API + deployment security

1. REST `/api/v1`, utoipa OpenAPI, problem+json errors, cursor pagination, ETag on
   covers/metadata, range downloads. Clients send IDs only — no path-accepting endpoints.
2. Security headers (explicit, tested): CSP (app: `default-src 'self'` etc.; reader
   origin separate §10.5), `X-Content-Type-Options: nosniff`,
   `Referrer-Policy: no-referrer`, `frame-ancestors 'none'` (app), HSTS when HTTPS
   enforced, `Cache-Control: private, no-store` on authenticated/book content,
   CORS deny-by-default (same-origin; explicit allowlist config only).
3. Downloads: MIME from sniffed format (not extension/metadata), server-derived
   `Content-Disposition` filename, `nosniff`.
4. Logging/secrets: never log passwords, session IDs, tokens, `Authorization`,
   full plugin configs with secrets, or sensitive metadata. File perms: DB/config/
   backups/plugin data `0600`-ish (§11.3), container non-root.
5. DoS quotas: per-user job creation, per-collection scan concurrency = 1 (+ queue),
   expensive-op rate limits (deep scan, thumbnail regen, bulk edit, search),
   SSE connection caps, request timeouts/size limits.
6. Backups/restore (documented procedure + tested): consistent SQLite snapshot
   (`VACUUM INTO`), cache dir marked disposable/regenerable, config + plugin data
   included, restore drill in CI on a fixture. Pre-migration automatic backup;
   interrupted-migration recovery = restore pre-migration snapshot + retry (documented).
7. Trusted proxy: only `X-Forwarded-*`/identity headers from configured
   `trusted_proxies`; proxy-header auth is Phase 5+, off by default.

---

## 9. Consistency model essentials

### 9.1 Scanning
- One active scan per collection (lease), monotonic `generation`.
- Outcomes: `Completed` (may mark missing), `CompletedWithWarnings`,
  `Incomplete`, `Aborted` (safety rail / lock contention), `Failed`.
  Only `Completed` transitions present→missing.
- Files changing during parse: discard result, defer (stat-before/after check).

### 9.2 Identity
- Filesystem identity (raw path bytes) ≠ compare key (NFC) ≠ cheap fingerprint
  (size+64KB head/tail) ≠ cryptographic identity (`blake3` full hash).
- NFC collisions, duplicate raw paths → explicit errors/warnings with admin visibility.
- Move detection requires full-hash confirmation; inode/dev recorded for forensics only.

### 9.3 Jobs & events
- Idempotency defined **per job kind** (thumbnail: content-addressed output, safe
  re-run; scan: generation-guarded; webhook: delivery id in payload).
- Lease/heartbeat + atomic claim prevents double-execution; retry budget +
  permanent-failure class prevents poison-job loops.

### 9.4 FTS
- Relational tables are truth; FTS is a derived index (triggers + outbox reconcile);
  `reindex` is the recovery path after crashes/migrations.

---

## 10. Phase 3 — Usable application (API + UI + Docker)

1. API per matrix §7 (books, files, facets, collections, user state/shelves,
   admin users/jobs/settings, `/healthz` `/readyz`, optional `/metrics`).
2. Frontend (gate §13.4): library grid/list, facets, search, detail+metadata editor
   (locked fields), bulk edit, collections admin **including an easy Share dialog**
   (multi-select users, read/write, member list, revoke — §2.1; private by default
   on create), scan/job monitor, missing +
   duplicate/merge-suggestion queues, shelves, user admin, settings.
   **Move between collections** is a first-class action on book detail + bulk
   selection: destination picker shows only collections the user can write to,
   operation type (physical move / reference transfer / copy) shown per §2.2
   applicability, single-file-vs-whole-book choice explicit, queued as a job with
   progress + audit entry.
   - Frontend security requirements: API response validation at boundary, no unsafe
     HTML rendering (descriptions arrive pre-sanitised; still escape by default),
     CSP-compatible (no inline scripts/eval), no tokens in localStorage,
     session-expiry → clean re-auth UX.
3. Embedded binary (`rust-embed`) + Docker image (non-root, read-only collections
   mounted `:ro`, default bind documented — port publishing is the operator's choice).
4. Backup CLI + restore docs (§8.6); structured logs; Prometheus optional.

**Exit gate:** OpenAPI snapshot tests; generated TS client compiles in CI;
authz matrix tests green through the HTTP layer (not just services).

---

## 11. Lifecycle semantics (write + implement in Phase 2, refine here)

Decide and test each (defaults proposed — §13 gates):

- **Delete book:** soft-hide; user state/shelves/progress retained during grace,
  then purged; files untouched in readonly, untouched by default in managed
  (hard-delete = explicit setting + confirmation + audit).
- **Merge:** metadata conflict rule per field (locked wins, else most-recent/manual
  source priority config); ratings/progress: most-recent-wins per user (Draft v2),
  shelves unioned; provenance recorded.
- **Split:** file(s) to new book; user state stays with the file's book (progress
  follows the file actually read), shelves follow book the user interacted with.
- **Move (on-disk rename/reorg detected by scan):** book identity + all user state survive (path update in place). Distinct from **move between collections** (§2.2): physical move / reference transfer / copy, queued as a job, source stays authoritative until hash-verify + transaction commit; moving a single file splits it off (hash-match joins destination book, else new book; user state follows the file read).
- **Upload (managed only):** quarantine until validation (probe+parse+limits) passes;
  rejected uploads are not indexed, admin-visible reason.
- **File changes during download/serve:** stream from opened fd; if stat changed
  since open, serve the opened snapshot (fd semantics) — never re-resolve by path mid-serve.
- **Metadata providers:** never overwrite locked or user-edited fields (plugin/provider
  answers are suggestions until accepted, or fill-empty policy per collection).
- **Job cancel:** initiator or admin (§13.3).

---

## 12. Phase 4 — Reader & v1 features

As-built (2026-12-16, subject to STATUS.md for detail and counts):
1. **Reader with isolated origin** `[Review §4.4]` — LANDED
   (`opencode/reader-1`, `reader-2`): configure `reader_base_url`
   (separate host, no app cookies, no privileged API). epub.js runs there; app origin
   embeds it in a sandboxed iframe with minimal flags. External resources in EPUBs:
   denied by default (CSP `img-src/media-src/font-src` self-only on reader origin);
   scripts in EPUB content: stripped/blocked — reader must work without them.
   Dev fallback (same-origin) prints a warning and is never the shipped default.
2. OPDS 1.2 (token + Basic), same policy layer. Shelves/progress sync (KOReader/Kobo
   later — API-compatible), per-user rating UI. LANDED in stages: OPDS audit
   (`opencode/opds-1`), progress/rating sync (`opencode/progress-1`),
   live shelf topics (`opencode/shelf-sse-1`), KOReader/Kobo-compatible
   progress + rating sync.
3. Metadata providers via `EgressGuard` (SSRF-safe fetch, size/time caps), match-and-merge UI.
   PARTIAL: EgressGuard + Open Library provider + match UI landed; remaining
   providers (Hardcover, ISBNDB, Google) outstanding.
4. Identifier/title-author merge suggestions queue (suggest-only, as Draft v2).
   LANDED (`opencode/suggest-1`).
5. Managed-collection uploads + watched import folder (quarantine flow §11).
   LANDED (`opencode/upload-1`).
6. SSE realtime (filtered per §7) fed from outbox; webhooks (HMAC-signed, retried
   via jobs, `EgressGuard` on every delivery incl. redirect re-validation).
   SSE LANDED (caps, visibility, live views, shelf topics); webhooks ON ICE.
7. MOBI/AZW3: download-only in reader; on-demand epub conversion = later plugin.
   Still deferred (plugin).
8. Optional subprocess parser isolation: promote `formats` behind the
   `parse-worker` process (rlimits: CPU/mem/time, no network, read-only input fd)
   if fuzzing/field experience warrants — interface already allows it.
   Deferred (no fuzzing/field evidence yet).

## Phase 5 — Extensibility

1. Freeze extension traits only after built-ins use them (per Draft v2 rule).
2. WASM tier (wasmtime + WIT component model): manifest validation (hash/signature
   if available, version pinning, capability diff on upgrade — **no silent capability
   expansion**), default-deny fine-grained caps e.g.
   `books.read.metadata`, `books.read.content` (separate!), `books.write.metadata`,
   `collections.read:<uuid>`, `network.connect:<host>` (enforced at connect via
   `EgressGuard`, not URL string checks), `jobs.schedule` (quota'd), `storage.kv.*`.
   Fuel/memory/time limits; uninstall cleans plugin jobs/fields/KV.
3. Tier-1 compile-time plugins explicitly documented **trusted code**.
4. OIDC/LDAP/proxy-header auth providers; Postgres; S3/WebDAV `collfs` backends —
   each behind the existing port interfaces, each with its own security review before merge. (S3: see ADR-0004, docs/adr/adr-0004-s3-storage.md; WebDAV stays deferred.)

---

## 13. Testing strategy (security is a first-class suite)

### 13.1 Unit/property/fuzz
- Scanner property tests: random add/rename/move/delete sequences converge, identity
  survives moves, no phantom missing on incomplete scans.
- Fuzz: OPF/XML, zip entries, EXTH, **path normalisation, archive entry handling,
  metadata normalisation, API deserialisation, search queries, plugin manifests**.
  As built (2026-12-16): format/scanner proptest + hostile-input gate done;
  HTTP-level API fuzzing via Schemathesis against the live server
  (`fuzz/http/`, ~6.5k cases, seed 42) plus libFuzzer `epub`/`mobi` targets
  (`fuzz/`) — both built and smoke-green; stateful (create-then-use) fuzz and
  periodic nightly CI still outstanding (§14 gate 8).
- Unicode normalisation/collision unit tests; sort-key tests.

### 13.2 Integration — authorisation matrix (systematic)
Every row of §7 × {admin, read, write, none, scoped-token, system-job} ×
{single-collection, multi-collection book, direct API, bulk API, OPDS, SSE, jobs}.
Facet/count leakage tested independently of the book-list endpoint.
Sharing-specific: grant read/write → access appears everywhere (list/search/facets/
OPDS/download); revoke → disappears everywhere incl. live SSE + queued jobs re-checked
at execution; non-owner cannot share; owner cannot be revoked by members; private
collection invisible to other users (incl. facet counts) but visible to owner+admin;
non-admin cannot create a collection outside `allowed_roots`.
Move-specific: physical move managed→managed preserves book id/state, source scan
does not resurrect/miss it; crash mid-copy leaves source authoritative; reference
transfer refused when file isn't under destination root; move into a collection the
actor cannot write denied; readonly sources never physically modified.

### 13.3 Security tests (from review, verbatim intent)
Path traversal · symlink swap mid-access (TOCTOU) · special files (FIFO etc.) ·
unicode collisions · malicious zip / decompression bombs within limits ·
XXE payloads (no external resolution) · hostile EPUB XHTML (no app credentials
reachable from reader origin) · malicious SVG covers · cross-collection IDOR ·
unauthorised facets · unauthorised SSE events · revoked tokens/sessions ·
CSRF on state-changing requests · webhook/provider SSRF (localhost, private nets,
cloud metadata IP, redirects, DNS rebinding via `wiremock` + stub resolver) ·
plugin capability escalation (Phase 5) · oversized requests · job flooding quotas.

### 13.4 Fault injection & ops tests
Crash mid-scan/mid-job/mid-migration · disk-full · NFS/SMB disconnect mid-walk ·
partial writes · backup→restore round-trip on a fixture library · 100k-file
synthetic collection perf baseline (first scan, rescan, search latency) tracked in CI.

---

## 14. Open decision gates (defaults chosen; change here, not in code)

1. **§13.1 Metadata visibility across collections** — Default: book metadata served
   only if the actor can read ≥1 of its files; per-file fields (cover source, file
   list) strictly per-file. Alternative (field-provenance views) deferred unless needed.
2. **Ownership on multi-collection books** — Default: no single owner; write requires
   write on the collection(s) of the files being changed; book-level edits require
   write on ≥1 collection containing the book and are audit-logged.
3. **Job cancel rights** — Default: initiator + admin.
4. **Frontend framework** — **Decided: vanilla TypeScript + Vite, no framework**
   (as built; React/Svelte skill collections skipped — repo gates cover
   style). Switch to a framework only if team familiarity outweighs
   bundle/complexity (review §12.4: this is not an architectural risk).
5. **Creating collections** — Default: **any user can create a private collection**
   under the admin-configured `allowed_roots`; admin-only for free-form roots and
   system/shared collections (§2.1). Owner can share it with anyone (read/write);
   admins retain visibility. (Supersedes Draft v2's admin-only default.)
6. **Sharing granularity** — **Decided: whole-collection sharing only, no per-book ACLs,
   no user groups** (confirmed by Manuel). Multi-select sharing covers the family case;
   revisit only if real usage creates friction.
7. **Reader origin in Docker** — Default: `/host` header routing documented for
   reverse proxies; bare-metal single-port installs get the degraded same-origin
   sandbox with an explicit warning (never `allow-scripts`+`allow-same-origin`
   unrestricted on app origin).
8. **OpenAPI canonical spec + API fuzzing policy** — **Decided (2026-12-16):**
   `docs/openapi.json` (auto-exported from utoipa annotations via
   `LGL_WRITE_SPEC=1 cargo test -p lgl-server spec_export`) is the checked-in
   source of truth for SDK generation and Schemathesis; CI fails on drift.
   Schemathesis runs against the live server with fixed seed; triaged
   allowances (400/422 plan boundaries) live in `fuzz/http/schemathesis.toml`
   and replay corpus pins `contract_schemathesis_tests.rs`. libFuzzer targets
   (`fuzz/`) are smoke-run locally; **nightly fuzz CI wiring is deferred** to a
   later slice (workflow change + corpus persistence).

---

## 15. Roadmap summary

| Phase | Deliverable | Exit gate |
|---|---|---|
| 0 Foundations | CI, config defaults, security + consistency docs, ADRs | Docs reviewed; §14.1 decided |
| 1 Secure foundation | `collfs`, EPUB limits/parser, scanner v1, CLI | Property + fuzz green; symlink/FIFO/unicode tests pass |
| 2 Consistent backend | AuthZ service, sessions/tokens, jobs+leases, outbox, FTS reconcile, **Calibre importer**, **sharing service + move/copy jobs** | AuthZ matrix + fault-injection green |
| 3 Usable app | REST/OpenAPI, UI (Share dialog, move-between-collections), Docker, backup/restore | HTTP-layer matrix green; client compiles; restore drill |
| 4 Reader & v1 | Isolated-origin reader, OPDS, providers, webhooks, uploads | Reader-origin isolation tests; SSRF suite green (as built 2026-12-16: reader/OPDS/uploads/suggestions/SSE landed; remaining providers + webhooks outstanding — see §12) |
| 5 Extensibility | WASM plugins, OIDC, Postgres/S3 (each gated) | Capability tests; per-feature security review |

*Merged from Draft v2 + Critical Design Review. The review's three non-negotiables —
formal security model, formal consistency model, security-focused test plan — are
Phases 0/6/12 of this plan, i.e. deliverables, not implementation details.*

Aside on scope control: as of 2026-12-16, the feature queue is
Phase-4 remaining (remaining metadata providers, webhooks, MOBI/AZW3 conversion,
stateful Schemathesis + nightly fuzz CI) ahead of Phase 5; no competitor-format
expansions (comics/PDF/audiobooks/send-to-device) are in this plan yet.
