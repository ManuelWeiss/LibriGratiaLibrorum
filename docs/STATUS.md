# Implementation status

Phases 0–1 are complete; the Phase 2 backend is substantially complete.
All code is on `main`, clippy-clean under `-D warnings` (zero warnings),
fmt-clean, with 79 tests passing (verified 2026-12-10:
`cargo test --workspace`, `cargo clippy --workspace --all-targets --
-D warnings`, `cargo fmt --check`, plus a live `libris watch` end-to-end
run: new file picked up, scan converged, SIGTERM exited cleanly).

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

## Next — Phase 3 (per `docs/implementation-plan.md` §10)

First slice (dispatched to OpenCode): HTTP server skeleton — axum-based
bind reusing the validated config, `GET /healthz` + `/readyz` (DB check),
security headers per plan §8.2, problem+json errors, utoipa OpenAPI
scaffold. Later slices: full API per matrix §7, frontend, Docker.

## Deferred

- `cargo-fuzz` harness (needs nightly toolchain); hostile-input unit tests
  cover the same payloads meanwhile.
