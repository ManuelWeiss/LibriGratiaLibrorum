# Architecture

Current state only. This page describes what the system is; design history
lives in [docs/adr/](adr/README.md).

## Shape

One Rust binary (`lgl-server`, axum + SQLite) serving both the REST API
and the embedded single-page app (`frontend/dist/` embedded at compile
time via `rust-embed`). The admin CLI (`lgl`, native binary or the same
image with `--entrypoint lgl`) operates on the same database. All state
lives in one SQLite file on the data volume; no broker, queue, or search
service is required. See [docs/deployment.md](deployment.md) for installs
and [docs/configuration.md](configuration.md) for every key.

## Crate layout

Thirteen crates in a Cargo workspace (`Cargo.toml` members). Descriptions
below are each crate's own summary, verified against its `Cargo.toml`.

| Crate | Responsibility |
|---|---|
| `core` (`lgl-core`) | Domain types (`Collection`, `Book`, `BookFile`, `User`), the actor model, and shared errors. No I/O; everything else depends on it. |
| `collfs` (`lgl-collfs`) | `SecureCollectionFs`: descriptor-relative collection filesystem access. The Linux backend issues one `openat2(RESOLVE_BENEATH)` per open against the root fd (via `rustix`); the non-Linux fallback does component-wise checks under a lock. Regular files only; symlinks rejected by default, and no path may resolve outside the root. |
| `formats` (`lgl-formats`) | `FormatHandler` implementations for EPUB and MOBI/AZW3, with normative hostile-file limits enforced while streaming. Never extracts to disk; DRM-flagged files are reported, never stripped. |
| `storage` (`lgl-storage`) | SQLite repositories, embedded migrations, and derived indexes: FTS5 full-text chunks, semantic vectors, FTS, jobs, the transactional outbox, and the sharing tables. |
| `scanner` (`lgl-scanner`) | Collection walking, diffing, hash-confirmed move detection, sibling grouping, and scan commits. Only a fully completed scan may mark files missing. |
| `jobs` (`lgl-jobs`) | Persistent job types and the leased job queue used by moves, reindex, and scans. |
| `auth` (`lgl-auth`) | argon2id password hashing, opaque sessions, API tokens, and file-level authorization (`DbAuthz`): a book is visible iff at least one present file sits in a collection the actor may read. |
| `api` (`lgl-api`) | Shared DTOs and the error envelope, plus health types. |
| `server` (`lgl-server`) | The HTTP server binary: routing, handlers, config validation, session/bearer auth, egress guard, OPDS, SSE, and the isolated reader origin. |
| `cli` (`lgl-cli`, binary `lgl`) | The admin CLI: collections, scans, watch, inspect, reindex, backup, users, tokens, sharing, and the job worker. |
| `calibre` (`lgl-calibre`) | Read-only Calibre `metadata.db` importer: fill-empty metadata into already-scanned books, locked fields respected, never writes into Calibre. |
| `embed` (`lgl-embed`) | Local embedding providers for semantic search. The deterministic mock is always available; the real nomic-embed-text-v1.5 provider is feature-gated (`--features lgl-embed/fastembed`) with local inference only. |
| `s3` (`lgl-s3`) | S3 object storage: the async `ObjectStore` trait, the `aws-sdk-s3` client, and an in-memory fake for hermetic tests. Feature-gated behind `s3` on the binaries and `client` inside the crate (see [ADR-0004](adr/adr-0004-s3-storage.md)). |

## Collections and sharing

Collections are the unit of sharing. Every collection has exactly one
owner; membership for reading and writing lives in `collection_access`
rows (migrated by `lgl-storage`), and a new collection is private to its
owner by default. An owner (or an admin) can grant read or write access
to any user; revocation takes effect immediately, including for live
SSE streams and queued jobs. Adding a user to a collection shows them
every visible book in it; removing them hides it again — there is no
per-book access list and no user group.

Two modes: `readonly` collections are never written to (the server reads
through `SecureCollectionFs` only), and `managed` collections receive
uploads, moves, and edits under the collection root. Non-admin users may
create private collections only under the paths allowed by
`allowed_roots`.

Per-file authorization applies on every surface — list, detail, search,
facets, counts, duplicates, suggestions, covers, downloads, shelves,
bulk operations, OPDS, SSE, and job status all filter in SQL
(`EXISTS` over `collection_access`), and counts/facets are computed
after filtering. See [docs/security-model.md](security-model.md) and
[ADR-0001](adr/adr-0001-file-level-authorization.md).

## API surface

The REST API is versioned under `/api/v1/` (`/api/v1/auth/*`,
`/api/v1/books/*`, `/api/v1/collections/*`, `/api/v1/search*`,
`/api/v1/uploads`, `/api/v1/events`, and admin routes). Errors are
`application/problem+json` with stable machine codes. The canonical
OpenAPI 3.1 export is [docs/openapi.json](openapi.json) — the same
document served at `GET /openapi.json`. It is regenerated with
`LGL_WRITE_SPEC=1 cargo test -p lgl-server spec_export`, and CI fails
on drift. OPDS catalogs are served for e-readers, and `GET /api/v1/events`
streams outbox events as server-sent events.

## Inside the server binary

The server is one module per concern under `crates/server/src/`:

- Wiring: `app.rs` (thin router: `build_router`, `/openapi.json`, 404/405
  handling), `doc.rs` (the `ApiDoc` spec), `errors.rs`
  (`application/problem+json` + pagination), `state.rs` (shared state and
  rate limiting), `startup.rs`.
- Auth: `session.rs` (cookie/bearer + `authenticated_user`), `auth.rs`
  (login/logout/me), `tokens.rs`.
- HTTP surface: handlers grouped by domain — `health`, `collections`,
  `books` + `book_detail`, `download` + `content`, `cover`, `search` +
  `search_text`, `listings`, `shelves` + `shelf_books`, `edit` +
  `bulk_edit` (with `edit_model`, `edit_validate`), `merge` (+ `merge_load`,
  `merge_resolve`, `merge_relations`, `merge_exec`), `split`, `book_move` +
  `transfer` + `physical`, `opds` (+ `opds_feeds`, `opds_acquisition`),
  `events` (+ `events_filter`), `uploads` + `watched` + `upload_import`,
  `scan` + `scan_admin`, `users`, `jobs` + `worker`, `frontend`
  (embedded SPA) and `config` — with `dto_*` DTO modules per domain.
  Outbound HTTP goes through `egress.rs`; the reader route through
  `reader_origin.rs` and `reader.rs`.

## Security invariants

Summary; the normative text is [docs/security-model.md](security-model.md).

- Invisible and nonexistent are identical: out-of-scope objects answer
  404 `not_found`, never 403.
- Failed authentication is identical for every reason (401
  `unauthenticated`); logins use a dummy-verify path so unknown user,
  wrong password, and disabled account are indistinguishable.
- Authorization is enforced in SQL over `collection_access`; IDs are
  never an authorization mechanism.
- All collection file access is descriptor-relative (no
  canonicalize-then-open); only regular files are opened.
- EPUB/ZIP/XML parsing runs streaming with hard limits enforced while
  decompressing; violations are permanent job failures.
- Downloads derive MIME from sniffed content (never the extension) and
  a server-generated safe filename; streaming starts from the opened fd.
- Outbound HTTP goes through a single SSRF guard (resolve, reject
  private/loopback/link-local/metadata addresses, pin the validated IP,
  redirects off by default, read timeouts and size caps).
- Secrets are never logged; sessions and tokens are stored hashed.

## Consistency summary

Summary; the normative text is [docs/consistency-model.md](consistency-model.md).

- One active scan per collection, tracked by monotonic scan generations
  with outcomes `Completed | CompletedWithWarnings | Incomplete |
  Aborted | Failed`. Only `Completed` may mark files missing; a missing
  or empty root aborts instead of mass-hiding records.
- Work runs as leased persistent jobs (`Queued -> Running -> Done |
  Failed | Cancelled | Dead`) with atomic claims and heartbeats.
- Every state change commits its outbox row in the same transaction;
  after commit, a dispatcher delivers it idempotently to SSE fan-out,
  the FTS indexer, and thumbnail generation. The outbox row is the
  durable record; the in-process bus is only fan-out after commit.
- Relational tables are truth; FTS is a derived index rebuilt by
  `reindex` from relational data after crashes or migrations.

## Storage backends

- **Local (default).** Collections are directories read through
  `SecureCollectionFs`. The default build needs no network and no extra
  dependencies.
- **S3 object storage (feature-gated).** Collections may instead point
  at a bucket and key prefix, with the same scan/download/upload/move
  semantics ([ADR-0004](adr/adr-0004-s3-storage.md)). The binaries
  enable it with `--features s3`; without the feature, default builds
  carry no AWS dependency tree. Credentials come only from the standard
  AWS environment chain (never config, database, or logs); shipped
  targets are AWS S3 and Cloudflare R2. Downloads proxy through the
  server by default, or answer 302 to a short-lived presigned URL when
  `presigned_downloads` is enabled.
- **Semantic embeddings (feature-gated).** Local embeddings power the
  Semantic/Hybrid modes of full-text search; off by default, with
  FTS-only behavior then. Enable with `--features lgl-embed/fastembed`
  or the published fastembed tarball (see
  [docs/deployment.md](deployment.md), "Optional: semantic embeddings").
  ONNX Runtime is loaded dynamically from `lib/` next to the binaries;
  model weights download on first use into `<data_dir>/fastembed_cache`.
- **In-browser reader (isolated origin).** The reader is served from a
  host distinct from the app origin (no app cookies there, ever),
  routed by `Host` header on the same listener. Without
  `reader_base_url` the app falls back to a same-origin placeholder and
  says so in the reader view. Setup and verification are in
  [docs/deployment.md](deployment.md), "In-browser reader".
