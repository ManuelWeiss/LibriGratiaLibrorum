# S3 storage layer — implementation plan

> **For Hermes:** scope/dispatch only. Implementation happens in small slices on `opencode/<task>` branches by the OpenCode worker; Hermes scopes, reviews independently, and gates each slice. No PRs — OpenCode merges to local `main`, Hermes pushes (see `lgl-development` skill).

**Goal:** Let a collection's book files live in an S3 (or S3-compatible) bucket instead of a local directory, with scan + download/content working end-to-end (read-only first, writes later).

**Architecture:** Keep the SQLite metadata model unchanged (`book_files` rows keyed by collection + relative path). Add a backend discriminator on `collections`, a new `lgl-s3` crate behind a cargo feature (embeddings-style), and dispatch at the existing seams: `lgl_collfs::open_collection` call sites (download, scanner, upload, physical) and `discover` (which today walks a real directory with `ignore::WalkBuilder`).

**Tech stack:** Rust workspace (edition 2024, `unsafe_code = forbid`), aws-sdk-s3 (official, verify currency in Slice 0), SeaweedFS as the local S3-compatible test backend, SQLite migration `0012`.

---

## 1. Current context (verified in repo, 2026-12-25)

- `crates/collfs` defines `SecureCollectionFs` — a **sync** trait (`open_read`, `stat`, `create_dir_all`, `write_stream`, `remove_file`, `rename_within`), descriptor-relative, no canonicalize-then-open. `OpenedFile` wraps `std::fs::File` (`Read` + `Seek`). This trait is the single filesystem port; 8 `open_collection(root_path, follow_symlinks)` call sites exist outside collfs: `scanner/scan.rs`, `server/download.rs`, `server/upload_import.rs`, `server/physical.rs` (×5), `server/transfer.rs`, `server/watched.rs`, `server/collections.rs` (creation-time existence check).
- `collections` table: `root_path TEXT NOT NULL UNIQUE` (`migrations/0001_initial_schema.sql`). `CollectionRow` mirrors it (`storage/rows.rs`).
- Scanner: `discover()` (`scanner/discover.rs`) enumerates via `ignore::WalkBuilder` over the real `root_path`, then `fs.stat` per file. Fail-closed rule: a whole-walk failure sets `walk_ok = false` and blocks missing-marking; per-file stat failures are rescued via `open` and recorded in `stat_failed`.
- Download/content (`server/download.rs`, `server/content.rs`): one `open_read` per request, sniff MIME from the same fd, `spawn_fd_stream` serves the opened snapshot; Range is served by `Seek` on the opened fd. Invariants from AGENTS.md: invisible = nonexistent (identical 404), authz in SQL before any byte access, 401/404 outrank 416.
- Uploads: quarantine under `<data_dir>/quarantine`, validate, then copy into the managed collection (`upload_import.rs`).
- Physical/copy/transfer (`physical.rs`, `transfer.rs`): hash-verify source, no-clobber copy into destination, re-hash destination, **one** transaction commits, source deleted only after commit. Write-path semantics assume real filesystem atomicity (temp file + rename, `AlreadyExists`).
- Config: `config.example.toml` + `AppConfig` (`server/config.rs`), `[embeddings]` table + `LGL_` env overrides + `--check-config` validation. Credentials pattern to follow: never in DB, never logged.
- `docs/implementation-plan.md` line 26 and §14 item 4 explicitly defer "S3/WebDAV `collfs` backends". This plan is that deferred item.
- CLI: `crates/cli` drives scans via `lgl_scanner::scan_collection(db, collection_name, opts)`.

## 2. Decisions (decision gates for Manuel before Slice 0)

### 2.0 Adopted decisions (Manuel, 2026-12-25)

- **D1 = A** (proxy bytes through lgl; presigned URLs deferred to Slice 7).
- **D2 = A** (new async object-store trait; `SecureCollectionFs` stays local-only).
- **D3 = A** (new columns via migration `0012`; `root_path` nullable for s3 rows).
- **D4 = env-only credentials** (standard AWS env chain + `LGL_S3_*`; never config/DB).
- **D5 = read-only first** (scan + read in Slices 3–4, writes in Slice 5).
- **D6 = `s3` feature gate, off by default** (embeddings precedent).
- **SDK = aws-sdk-s3** (Slice 0 verifies currency, audit, binary cost; rusoto rejected).
- Bucket layout (chosen 2026-12-25): one bucket, prefix per collection (schema supports both since bucket and prefix are independent columns).
- **Target users (Manuel, 2026-12-25):** S3 is *optional-only* for online hosting (AWS, or Cloudflare R2). **Self-hosted installs change nothing:** default build byte-identical in behaviour, no new compose service by default, migration behavior-neutral with the feature off. MinIO is dev/test only, never shipped in default deployment.
- **Deviation D-1 (2026-12-25, ADR-0004 — supersedes "MinIO test target" everywhere below):** MinIO community images/binaries are dead upstream (repo archived 2026-04, Docker Hub image deleted, dl.min.io 410). The hermetic test target is **SeaweedFS 4.59** instead (digest-pinned, runtime capability probes; see ADR-0004 for the measured behaviour table). Shipped targets (AWS, R2) and all other decisions unchanged.

### 2.1 AWS vs MinIO as the production target

Both are served by the same code path (aws-sdk-s3 + configurable `endpoint_url`), so this choice is ops + test-target, not a code fork. What actually differs:

| Dimension | AWS S3 | MinIO (self-hosted) | Build against both |
|---|---|---|---|
| API fidelity | Canonical; versioning, conditional PUT, multipart checksums all documented | S3-*compatible*, not identical: conditional-write and checksum behaviour varies by version; whatever Slice 0 measures is what we design to | Design to the intersection of the two; forgo AWS-only optimizations (S3 Select, Object Lambda, native checksum validation) |
| Cost | Per-request billing — scanner is list + ranged GETs per file per scan (10k-book library ≈ 10k+ requests/scan; cheap but metered) + egress fees out of region | Zero per-request cost; one more container on the host (~100–200 MB RAM) | Same code, cost model depends on deployment only |
| Latency | WAN round-trip per stat — scanner slower, hurts more under D2-A async (honest cost of async trait, but real) | LAN round-trip — scanner near-local speed | Same code; measure scanner wall-time per target in Slice 4's report |
| Privacy / data location | Books leave the house; AWS sees metadata + bytes | Stays home; matches the self-hosted posture of the project | Deployment choice, code identical |
| Durability ops | AWS owns it (11 nines, cross-region replication optional) | You do: erasure-coding config, backups, upgrades, patching | — |
| Credentials model | IAM roles / instance profiles or access keys; env chain covers it | Static access/secret pair (compose env is fine) | D4 env-only covers both |
| Offline / LAN | Needs internet at runtime | Works when internet is down (LAN traffic only) | — |
| Test / CI target | Can't use in CI without real credentials (no secrets in CI) | docker-compose service — free, hermetic | **MinIO is the test target regardless** |
| Migration | — | Objects migrate by copy; IAM/lifecycle policies don't | Code survives the move untouched (endpoint switch only) |

**Recommendation:** MinIO as the dev/test target (already decided for Slice 2's integration test) only — it is *not* part of the shipped deployment. The shipped targets are **AWS S3 and Cloudflare R2** (see §2.2), both served by the same client with endpoint/region config. No AWS-credential requirement in CI either way.

### 2.2 Cloudflare R2 as a production target

"Cloudflare workers" hosting maps to **R2** for storage (S3-compatible API) — the Rust server itself does not run as a Worker (WASM compute is a different deployment architecture, out of scope here; if that was meant, it's a plan of its own).

- **Fit:** R2 speaks the S3 API (SigV4, multipart, list/get/put/delete), so the same client works with `endpoint_url = https://<account>.r2.cloudflarestorage.com` and `region = auto`. Cost model is the attraction for online hosting: zero egress fees (AWS charges egress; R2 doesn't), per-request Class A/B pricing (a 10k-book scan ≈ cents).
- **Frictions to verify in Slice 0:** R2 requires `region = auto`; conditional-write support (`If-None-Match`) and versioning availability must be measured, not assumed — they decide whether the "version-pinned read" (Slice 3) and write no-clobber protocol (Slice 5) work unmodified or need the head+hash fallback. R2 is also not universally POSIX-faithful in edge cases (multipart checksums, `LastModified` precision) — same rule as MinIO: measure, record in the ADR.
- **Interaction with D1 (proxy reads):** proxying makes R2's free egress mostly moot for downloads (bytes flow R2 → lgl → client; R2 egress is free but lgl's egress depends on its own host). The presigned-URL slice (Slice 7) is what actually unlocks R2's cost model for serving — another reason to keep the read seam in one function. For the MVP, proxy stands.
- **Deployment for online installs:** same [s3] config, credentials via env; Cloudflare's API tokens (scoped to the bucket) in place of AWS keys. No compose service added on either target.

### Rejected baseline: mount S3 with s3fs/rclone and point a normal collection at it

Zero code, works today. Rejected as the *supported* path because: FUSE latency turns every `stat`/fingerprint into a network round-trip (the scanner stats every file), there's no atomic rename (physical move's temp+rename and `AlreadyExists` semantics degrade), and the collfs descriptor-relative security model assumes a real local tree. Still fine as a stopgap for a personal instance. The native backend below is worth the slices, but if the need is *your* library on *your* bucket this month, the mount is the honest shortcut — say so and this plan is moot.

### D1 — Read path: proxy bytes through lgl vs presigned-URL redirect

- **A. Server proxies (recommended for MVP):** `GET` with `Range` from S3, stream to client. Preserves every existing invariant unchanged: authz-then-bytes in one request, invisible = 404, MIME sniffed from content, Range/416 never leaks existence, no credential leakage, revocation stops new downloads immediately. Cost: bandwidth flows through lgl (already true for local files), and the sync `SecureCollectionFs` trait must survive network latency (see D2).
- **B. 302 to a short-lived presigned URL:** S3 serves bytes directly, Range handled by S3, zero proxy bandwidth, no sync/async problem for reads. Costs: bytes URL reaches the client (valid until expiry even after logout/revocation — mitigate with ~1–5 min TTL, never long), server never sees bytes so content-sniffing needs a scan-time stored MIME (a real semantic change to the AGENTS.md rule), and a revoked collection could be re-downloaded from a leaked URL until expiry. Much better *later* optimization for large files once the proxy path works.
- **C. Sync trait keeps working because the S3 backend blocks:** combine A with a small blocking HTTP client inside the sync trait. Every `open_read`/`stat` blocks an executor thread on network I/O. Needs explicit timeouts and awareness that the tokio pool is now the HTTP pool. Workable, must be a conscious choice.

**Recommendation:** A (proxy) for the MVP, implemented so B is a later drop-in (the read seam is one function in `download.rs`). Decide C vs async at D2.

### D2 — The sync/async boundary (biggest design risk in this plan)

`SecureCollectionFs` is sync; `OpenedFile` is a `File`. S3 is inherently async HTTP. Three shapes:

- **A. New async `ObjectStore` trait** in a new crate (`lgl-object-store` or fold into `lgl-s3`), used by download/content and the scanner; local collections keep `SecureCollectionFs`. Cleanest long-term, honest about latency. Cost: download/content/scanner grow a second dispatch path (the scanner's `discover` is sync today, so its S3 path is a separate enumeration + the same parse pipeline which is already `Read`-based and reusable).
- **B. Extend `SecureCollectionFs`:** `OpenedFile` becomes an enum (`File | S3 stream`), S3 variant does blocking HTTP inside `Read`/`Seek` (each `Seek` = a Range GET). Minimal call-site churn (all 8 `open_collection` sites keep working), but bakes network blocking and per-seek round-trips into the trait, and `write_stream`'s temp+rename must be emulated.
- **C. Blocking client handle** (`tokio::runtime::Handle`) stored in the S3 backend, `block_on` per call. Same thread-blocking cost as B plus runtime-nesting hazards (panics if called from within a runtime worker without `block_in_place`).

**Recommendation:** A for the read path (download/content are already async handlers; the scanner S3 path is new code anyway). Physical move/copy and uploads (Slice 5) can then be written async over the same trait. B is the fallback if A est. churn turns out larger than expected — measure in Slice 0's spike.

### D3 — Collection schema: new columns vs `root_path = "s3://bucket/prefix"`

- **A. New columns (recommended):** migration `0012` adds `backend TEXT NOT NULL DEFAULT 'local' CHECK (backend IN ('local','s3'))`, `s3_bucket TEXT`, `s3_prefix TEXT`, `s3_region TEXT`, `s3_endpoint TEXT`; `root_path` becomes nullable (NULL for s3 rows). Explicit, queryable, no ambiguity with `allowed_roots` (filesystem-only, stays local-only). Costs: `CollectionRow` + every `SELECT *` consumer must handle NULL `root_path`; SQLite `UNIQUE` allows multiple NULLs so duplicate-s3-bucket/prefix is enforced in app code (or a partial unique index — SQLite supports them, prefer the index).
- **B. Reuse `root_path` as `s3://bucket/prefix`:** zero migration. Costs: `is_under_allowed_root`, lexical normalization, and `open_collection(&Path)` all assume a local path; every consumer must string-parse the scheme first; guaranteed confusion in logs/UI. Rejected.

### D4 — Credentials: env-only (recommended, no real alternative)

`AWS_ACCESS_KEY_ID` / `AWS_SECRET_ACCESS_KEY` / `AWS_SESSION_TOKEN` via the standard env chain, plus `LGL_S3_*` for endpoint/region/force-path-style. Never in `config.toml`, never in the DB (`settings_json` included), never logged. Validation at startup: if any s3 collection exists and no credential chain resolves, `--check-config` fails loudly (embeddings precedent: refuse to start rather than degrade silently — for embeddings it's "degrade with warning" because it was *optional*; for storage it is not optional, fail closed).

### D5 — Read-only first, writes later (recommended)

Slices 3–4 (scan + read) deliver value before Slice 5 (uploads/moves into S3). Writes need S3-specific emulation of no-clobber (head-before-put + hash compare; conditional PUT/`If-None-Match` exists in newer S3 APIs but is *not* universal across S3-compatible stores — design for head+hash, verify in spike) and cross-backend copy (local↔S3 = copy + delete, source stays authoritative until commit — the existing transfer protocol already gives this shape). Putting writes anywhere but last keeps every intermediate slice shippable.

### D6 — Feature gate: `s3` cargo feature, off by default (recommended)

- Precedent: `lgl-embed/fastembed` is deliberately not in the default graph so `cargo test --offline` works and default builds don't fetch ONNX.
- Same here: `lgl-s3` crate gated behind `[features] s3` on `lgl-server`/`lgl-cli`. Default builds stay offline, contract tests stay green, binary size unchanged. Packaged builds (tarball/docker) enable it. Cost: the Slice 3–5 code must compile under both feature states (mark tests `#[cfg(feature = "s3")]`).
- If the SDK turns out to be heavy (measure binary delta in Slice 0, same-target-dir A/B build per the ort precedent — never estimate), this gate is what keeps the cost opt-in.

### SDK pick (verify in Slice 0, per plan-skill rule: never recommend from memory)

- **aws-sdk-s3 (official, ~1.166 as of late 2026):** maintained, supports custom `endpoint_url` (MinIO/etc.) and path-style. Heavy (smithy runtime, hyper, h2) — feature gate contains it.
- **rusoto:** unmaintained since ~2023. Rejected on sight.
- **Hand-rolled SigV4 over the existing rustls stack:** no new HTTP dependency, but hand-rolled request signing is exactly the kind of crypto-adjacent code this repo should not write. Only if the SDK's weight/audit cost proves unacceptable, and then only behind the `ObjectStore` trait (D2) so it can be swapped.

## 3. Slices (each = one `opencode/<task>` branch, one worktree, one gate run)

Branch naming: follow existing style (`opencode/<slice>`). Every slice: `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace` (via `bash -o pipefail`; count tests from suite output), positive control (new tests fail pre-change), `docs/STATUS.md` pure-append, final report with commit hash + per-crate counts + honesty notes. Secrets never in logs, tests, or the DB.

### Slice 0 — ADR + spike (docs only, no code)

**Objective:** Pin D1–D6 with evidence, so every later slice is transcription, not design.

**Files:** create `docs/adr/0001-s3-storage.md` (or the repo's ADR location if one exists — check `docs/` first), update `docs/implementation-plan.md` §14 item 4 pointer to the ADR.

**Steps:**
1. Verify SDK currency: docs.rs `aws-sdk-s3` (latest version, maintenance), RustSec (`cargo audit` on a scratch bench crate that pulls it), binary-size A/B build (default vs `--features s3`) in one target dir, `ls -la` comparison.
2. Spike the sync/async seam (D2): smallest possible read through the real SDK from a tokio handler and from a sync context; record what actually works (block_in_place? spawn_blocking? dedicated cipher thread) with numbers, not opinions.
3. Spike MinIO as the test backend: docker compose profile or standalone binary; record the exact command that gives a working bucket.
4. Spike no-clobber semantics on MinIO: does MinIO honor conditional PUT / `If-None-Match: *`? Record result; this decides Slice 5's write protocol.
5. Write the ADR with the rejected alternatives and the numbers from 1–4.

**Gate:** docs-only diff; Hermes verifies the numbers are real (re-runs the A/B build claim if it matters). No code, no tests. **Manual check:** n/a (state so in report).

### Slice 1 — Schema + config + collection CRUD for s3

**Objective:** A collection can be *registered* as s3 (backend/bucket/prefix/region/endpoint) and validated, with zero S3 I/O. No behavior change for local collections.

**Files:**
- Create `crates/storage/migrations/0012_s3_collections.sql` (D3 shape; partial unique index on `(s3_bucket, s3_prefix)` where `backend = 's3'`)
- Modify `crates/storage/src/rows.rs` (`CollectionRow`: backend + s3 fields, NULL-safe `root_path`), `crates/storage/src/collections.rs` (create/get/list incl. s3), `crates/storage/src/visible.rs` if it selects collection columns
- Modify `crates/server/src/collections.rs` (create endpoint: `backend` param; s3 skips `allowed_roots` and the `open_collection` existence check; non-admins: admins-only for s3 creation — decide + document in the report), `crates/server/src/config.rs` + `config.example.toml` (`[s3]` defaults: region/endpoint/force_path_style + `LGL_S3_*` env; `--check-config` validates shape, not reachability)
- Test: `crates/storage/src/storage_s3_tests.rs` (new; declare `#[cfg(test)] mod storage_s3_tests;` in `storage/lib.rs`), `crates/server/src/config_tests.rs` additions, `crates/server/src/contract_collections_tests.rs` additions

**Tests (positive control — must fail pre-change):** create s3 collection round-trips through DB; duplicate `(bucket, prefix)` → 409; local creation unchanged (full existing suite green); config env overrides parse; `--check-config` rejects malformed `[s3]`.

**Gate:** full `lgl-gates` trio + `libris-server --check-config` on a sample config with `[s3]` (paste output in report).

### Slice 2 — `lgl-s3` crate: client + fake (feature-gated)

**Objective:** A tested S3 client wrapper with the exact operations later slices need, plus an in-memory fake so Slices 3–5 have a hermetic test double.

**Files:**
- Create `crates/s3/Cargo.toml` (new workspace member — **add to root `Cargo.toml` members**, deps only via `workspace.dependencies`), `crates/s3/src/lib.rs`, `crates/s3/src/client.rs`, `crates/s3/src/error.rs`, `crates/s3/src/fake.rs`, `crates/s3/src/s3_tests.rs` (test placement rule)
- Modify root `Cargo.toml` (workspace member + `[workspace.dependencies]` entries; `cargo deny check` must pass — add license allows only with justification)
- Feature wiring: `[features] s3 = ["dep:lgl-s3"]` on `lgl-server` and `lgl-cli` (mirrors `lgl-embed/fastembed`)

**Interface (pin in ADR from Slice 0; async per D2-A):** `list(bucket, prefix) -> paginated (key, size, last_modified, etag, version_id?)`, `stat(key)`, `get_range(key, range) -> stream`, `put(key, stream, content_length)`, `delete(key)`. Error enum with at least: NotFound / Forbidden / Transient (retryable) / Permanent. **ETag is never treated as a content hash.**

**Tests:** fake-backed unit tests for every op incl. pagination across the 1000-key boundary, prefix isolation, range clamping, error mapping; one integration test against local SeaweedFS gated behind `LGL_TEST_S3=1` env (default off so CI/offline stays green; document how to run it in the crate README section).

**Gate:** + `cargo deny check` + `cargo audit --json --file ./Cargo.lock` shows zero warnings (CI audit-check semantics, not plain exit 0; ignores only in `.cargo/audit.toml` with justification) + `--features s3` build of `lgl-server` and `lgl-cli` green.

### Slice 3 — Read path: download + content for s3 collections

**Objective:** `GET .../download` and `GET .../content` serve bytes for s3 collections with identical HTTP semantics to local.

**Files:** modify `crates/server/src/download.rs` (`open_visible_book_file`: dispatch on collection backend; s3 arm reuses the same SQL authz/404 gate, then opens a ranged-get stream), `crates/server/src/content.rs` (Range → forwarded as S3 range; 416 semantics unchanged, authz first), `crates/server/src/state.rs` (client handle in `AppState`, cfg-gated). Snapshot rule: pin `version_id` from the `stat` at open when the object has one (versioned bucket); on unversioned buckets document that the stream is a point-in-time read of a single GET (better than local fd semantics on a mutated file, worse than fd snapshot — state it in the ADR, don't hide it).

**Tests:** contract tests with the fake (authz matrix: invisible s3 book → 404, no S3 call made; Range single/suffix/unsatisfiable → 206/416; MIME sniffed from bytes; download filename sanitization unchanged). Positive control: s3 book URIs 404 pre-change. Manual curl pass against SeaweedFS (login → download → range → logout), paste outputs.

**Non-goal:** presigned URLs (D1-B) — explicitly deferred.

### Slice 4 — Scanner for s3 collections

**Objective:** `lgl scan <s3-collection>` indexes the bucket prefix with the same DB outcomes as a local scan (added/updated/moved/restored/missing).

**Files:** modify `crates/scanner/src/scan.rs` (dispatch: s3 → list-based enumeration, local → `discover`), create `crates/scanner/src/discover_s3.rs` (ListObjectsV2 pagination → `Candidate` list; **any enumeration error sets `walk_ok = false`** so missing-marking is blocked, exactly the local rule), reuse `parse.rs`/`scan_commit.rs` unchanged (they consume `Read` — ranged-GET streams satisfy it; fingerprint via ranged GETs, same function).

**Semantics to pin in the brief:** `LastModified` (second precision) becomes `mtime_ns` — change detection must survive it. The existing fingerprint is content-based (`size + first/last 64 KB hash`), so it is *not* affected; but `size`+`mtime` quick-paths must compare against the stored values from the previous scan — verify what `scan.rs` does today and port the rule, don't invent one. ETag/version_id change = "changed", trigger full fingerprint. Empty-prefix bucket vs missing bucket: missing bucket = whole-scan failure, never "everything is missing".

**Tests:** fake-backed scanner tests (added/updated/moved-by-hash/missing-marking blocked on enumeration error/unicode-collision skip parity); CLI `lgl scan` happy path against SeaweedFS smoke (paste output).

### Slice 5 — Write path: uploads + physical move/copy into s3

**Objective:** Managed s3 collections accept uploads, and local↔s3 / s3↔local / s3↔s3 move/copy follow the existing hash-verify-then-commit protocol.

**Files:** modify `crates/server/src/upload_import.rs` (quarantine stays local; destination PUT + re-hash via ranged GET; no-clobber via head-then-put + hash compare per Slice 0 evidence), `crates/server/src/physical.rs` (`stage_file` gains an s3 arm; cross-backend = stream copy, source authoritative until commit — existing protocol), `crates/server/src/collections.rs` (unregister is SQL-only, never deletes objects — state it, it's the existing rule).

**Tests:** upload→s3 dedupe by hash; move into s3 then source gone, dest hash-verified; failed PUT leaves source untouched and dest clean; retry idempotency (same hash already at dest = keep, no rewrite — existing rule, s3 arm must honor it).

### Slice 6 — CLI, deployment, docs

**Objective:** Documented commands work exactly as printed (repo rule: docs that print commands must be executed).

**Files:** `crates/cli` (`collection create --backend s3 --bucket --prefix ...` + `lgl scan` already works), `docker-compose.example.yml` (SeaweedFS as an *optional dev-only profile* only — the default compose is unchanged, per the "self-hosted installs change nothing" decision), `docs/deployment.md` + `docs/configuration.md` (`[s3]` + `LGL_S3_*`, credential chain for AWS and R2, feature-gated build instructions), `README.md` if it lists backends, `docs/STATUS.md`.

**Gate:** every command printed in the new docs is run verbatim in the report (localstack-style smoke against SeaweedFS: create → scan → download → upload → delete collection → verify objects still in bucket).

### Slice 7 (optional, not scheduled) — presigned downloads

Only after 3–6 are merged and only if bandwidth becomes a real complaint. 302 + short TTL, sniffed-MIME stored at scan time, revocation caveat documented. Do not schedule until asked.

## 4. Risks & mitigations

- **Sync/async seam (D2)** is the critical path — Slice 0 exists to de-risk it before any code. If the spike shows the blocking approach is fine in practice, Slice 3 shrinks considerably.
- **RustSec audit on new deps** (smithy/hyper/h2 are a wide surface for `cargo audit`/`deny`): budget for `.cargo/audit.toml` ignores *with justification*, or the lighter-SDK fallback (hand-rolled SigV4 behind the same trait — only with eyes open about the crypto risk).
- **mtime precision:** `LastModified` is second-precision; storing it as `mtime_ns` is a unit change vs local files. Fingerprint is content-based so correctness holds, but the brief must say what triggers re-hash.
- **S3-compatible test backend vs real AWS drift:** S3-compatible ≠ S3. The hermetic backend is SeaweedFS (deviation D-1); note checksum/conditional-PUT differences found in Slice 0 in the ADR.
- **Offline contract-test workflow:** the `s3` feature gate (D6) protects it; verify `cargo test --offline` still works in Slice 2's gate.
- **Parallel slices:** max 2 on the box, one worktree each (own e2e port); expect `docs/STATUS.md` append conflicts at merge — keep both sections verbatim; re-check in-flight branches for stale claims (e.g. "s3 collections cannot be created" becomes false the day Slice 1 merges — fix on the affected branch before merging it).

## 5. Rollout order + effort shape

**Cross-cutting acceptance criterion (every slice, from Slice 1 on):** self-hosted installs change nothing — with the `s3` feature off, the default build's behaviour and the full existing test suite are identical to `main` (migration `0012` behavior-neutral, no new default compose service, binary-size delta measured in Slice 0/2 and reported). A slice that regresses the default install is not mergeable, even if its feature tests pass.

Slice order is strictly 0 → 1 → 2 → 3 → 4 → 5 → 6 (2 and 1 may overlap on worktrees; 3 and 4 may too, since read and scan both depend only on 2). Each slice is one OpenCode run + one Hermes review + one gate run. No slice touches more than ~6 files of production code except Slice 2 (new crate). Total: 7 slices to read/write parity, presigned downloads explicitly out.

## 6. Open questions for Manuel

Q1–Q5 answered 2026-12-25 (adopted: proxy reads, async trait, read-only first, both targets with MinIO test-only, one bucket — see §2.0–§2.1). The list below is kept as the decision record:

1. **D1:** proxy now (recommended) or presigned from the start (skips proxy bandwidth work, changes sniffing + revocation semantics)?
2. **D2:** async trait (recommended, more churn) or extend the sync trait with a blocking S3 backend (less churn, threads block on network)?
3. **D5:** read-only first (recommended) or full read/write in one pass (larger slices, later first value)?
4. **Target provider:** AWS S3, self-hosted MinIO, or both (config supports both either way; this affects what Slice 0 spikes first and whether MinIO is the test target or just a stand-in)?
5. **Single bucket with per-collection prefixes, or one bucket per collection?** (Prefix layout is a deployment choice; the schema must not paint us into a corner — current proposal: one bucket, prefix per collection, both expressible.)

---

*Plan saved for review. No code, no branches, no changes to the repo have been made.*
