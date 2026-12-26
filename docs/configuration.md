# Configuration

TOML file + `LGL_` env overrides. See `config.example.toml`.

| Key | Default | Notes |
| --- | --- | --- |
| `bind_addr` | `127.0.0.1:8080` | Loopback. Expose explicitly via reverse proxy / Docker `-p`. |
| `data_dir` | `./data` | Holds `db.sqlite`, `cache/`, `plugins/`, `logs/`. |
| `base_url` | none | Required when `trusted_proxies` is set; used for OPDS links/redirects, and as the reader origin's `frame-ancestors` (set it to the app origin when serving app and reader from distinct hosts). Unset/invalid falls back to `'self'` (documented same-config case). |
| `reader_base_url` | none | Isolated reader origin (Phase 4). No app cookies there; served via Host-header routing on the single listener (see `crates/server/src/reader_origin.rs`). Docker default (`docker-compose.example.yml`): `http://localhost:8080` with the app browsed via `127.0.0.1` (see `docs/deployment.md`). |
| `allowed_roots` | `[]` | Roots under which non-admins may create private collections. |
| `trusted_proxies` | `[]` | Empty = trust no `X-Forwarded-*`/identity headers. |
| `https_enforced` | `true` | HSTS + Secure cookies when serving HTTPS. |
| `allow_basic_over_http_lan` | `false` | DANGER: Basic-over-HTTP, LAN dev only; requires `https_enforced=false`. |
| `max_upload_bytes` | `524288000` (500 MiB) | Single-file upload cap; over-cap is 413 `payload_too_large`. Must be `> 0` and `≤ 2 GB` (formats hard cap). |
| `uploads_collection` | none | Managed collection **name** receiving uploads + watched imports. Unset = first writable managed (alphabetical by name) for uploads, first managed by name for watched. |
| `watched_dir` | none (off) | Drop-folder polled for stable new files into the uploads destination via the quarantine path. |
| `watched_delete_on_import` | `false` | Delete watched sources after a successful import/dedupe only (default is copy, never move). |
| `watched_poll_secs` | `60` | Watched poll interval (1 min per plan §12; lower for tests). Must be `> 0`. |

Validation (fail fast at startup): `trusted_proxies` without `base_url` is an
error; `allow_basic_over_http_lan` with `https_enforced=true` is an error;
`max_upload_bytes` zero or over 2 GB is an error; `watched_poll_secs` zero is
an error; a malformed `[s3]` (`region` not a token, `endpoint_url` not an
`http(s)` URL with a host) is an error (shape only — see below).

Validate without starting: `lgl-server --config config.toml --check-config`.

## Semantic embeddings (`[embeddings]`, Phase B)

Local embeddings are opt-in. The `[embeddings]` table (`enabled`,
`model`, `dims`) plus the `LGL_EMBEDDINGS_ENABLED` / `LGL_EMBED_MODEL` /
`LGL_EMBED_DIMS` env overrides control them. With embeddings off,
`/api/v1/search/text` behaves exactly as Phase A (FTS only).

When `enabled = true`, scanned and `lgl index`ed chunks are embedded
locally with nomic-embed-text-v1.5 via fastembed (local inference only;
there are no API embedding providers). The binaries must have been built
with `cargo build --release -p lgl-server -p lgl-cli --features lgl-embed/fastembed`;
without it, the server still starts
and search degrades to FTS with a startup warning.

ONNX Runtime is loaded dynamically: the fastembed binaries link only
ort's Rust shim, and `libonnxruntime.so` (ONNX Runtime 1.31.0, matching
the linked ort API level) is shipped separately and `dlopen`ed on first
use. Standard layout (the `lgl-<tag>-linux-x86_64-fastembed.tar.gz`
tarball and the recommended from-source install alike): the `.so` lives
in `lib/` next to the binaries (`lib/libonnxruntime.so` plus the
upstream `lib/libonnxruntime_providers_shared.so` sibling) and is
located relative to the binaries themselves — no environment variables,
any cwd. Set `ORT_DYLIB_PATH` (the same override ort documents for
`load-dynamic`) only to point at a system ONNX install or dev checkout
instead. If the `.so` cannot be loaded, embeddings are unavailable and
the server degrades to FTS with a warning — it still starts, scans, and
indexes text-only (no panic, no startup failure). From-source builds
place the `.so` into `target/release/lib/` (the exact download/install
commands are in [`README.md`](../README.md), "Optional: semantic embeddings").

- Model weights download on first use into `<data_dir>/fastembed_cache`
  (first run needs network). Initialization is lazy, so server startup
  never blocks or downloads anything.
- `model` is `nomic-embed-text-v1.5` (fp32, ~547 MB) or
  `nomic-embed-text-v1.5-quantized` (int8, ~137 MB).
- `dims` is the Matryoshka width (64..=768, default 512), applied as
  truncate + L2-renormalize per the model's documented convention
  (`search_document: ` / `search_query: ` prefixes are applied to
  documents/queries). Changing `model` or `dims` re-embeds on the next
  scan/`lgl index` (the stored identity invalidates).

## S3 object storage (`[s3]`, ADR-0004 Slices 1–6)

S3-backed collections register a bucket + key prefix (`POST
/api/v1/collections` with `backend: "s3"`, admin-only; or at the CLI,
`lgl collection-add --backend s3 --bucket NAME --prefix PREFIX
[--region R] [--endpoint URL] --name NAME --mode readonly|managed` —
creation is registration-only, no S3 I/O, duplicate `(bucket, prefix)`
conflicts).

| Key (`[s3]` / env) | Default | Notes |
|---|---|---|
| `region` / `LGL_S3_REGION` | none (AWS chain default) | Cloudflare R2: `auto`. |
| `endpoint_url` / `LGL_S3_ENDPOINT_URL` | none (AWS endpoint) | R2: `https://<account>.r2.cloudflarestorage.com`. |
| `force_path_style` / `LGL_S3_FORCE_PATH_STYLE` | `false` | Path-style addressing (`1`/`true`/`yes`/`on` accept). Dev/test backends (SeaweedFS) set `true`; AWS virtual-hosted is `false`. Empty/whitespace env = unset. |
| `presigned_downloads` / `LGL_S3_PRESIGNED_DOWNLOADS` | `false` | Opt-in (Slice 7): s3-collection downloads answer `302` to a short-lived presigned S3 URL and S3 serves the bytes (incl. `Range`); default `false` proxies bytes through lgl, byte-identical to Slices 3–5. Local collections NEVER redirect; inline `.../content` stays proxied either way. |
| `presigned_ttl_secs` / `LGL_S3_PRESIGNED_TTL_SECS` | `300` (5 min) | Presigned-URL lifetime, `1..=604800` enforced (SigV4's week is the outer limit). A captured URL replays until expiry even after logout/revocation — 5 minutes bounds that window. |

**Presigned downloads (Slice 7).** With `presigned_downloads = true`,
the download handler runs the same SQL authz/404 gate + `stat` as the
proxy path, validates any `Range` against the stat total (invalid or
unsatisfiable = `416` from lgl, before minting; a valid range rides to
S3 on the redirected request), then answers `302` with the signed URL
in `Location`. `Content-Type` (from the stored `format`, which is
content-derived at scan time — no `mime` column needed) and the
sanitized `Content-Disposition` filename are baked into the signature.
The URL carries a credential-derived signature and is never logged
(error tokens hold only `<op>: <code>`; there is no access-log layer).
Turning the flag off restores the Slice 3 proxy byte-for-byte.

**Credentials are NEVER in config.** The standard AWS chain resolves
them at use time (env first — `AWS_ACCESS_KEY_ID` /
`AWS_SECRET_ACCESS_KEY` / `AWS_SESSION_TOKEN`; then shared files
(`~/.aws/.credentials`); then IMDS/ECS instance credentials). `LGL_S3_*` carries
endpoint defaults only; the database and logs never carry keys.
Fail-closed (D4): when an s3 collection exists and no credential
resolves, the server refuses to start and the CLI scan exits 1 —
storage is not optional. `--check-config` validates only the table
shape (it never reaches a bucket, by design — no credential check
there). Build flag: the binaries need `--features s3` for the server
or CLI to use S3 at all (off by default, D6 — same as embeddings):

```sh
cargo build -p lgl-server -p lgl-cli --features s3
```

**Collection behaviour.** `lgl scan` indexes the prefix (async list
path; `lgl index` SKIPS s3 collections — `warning: s3 collection
… skipped (no local files)`, exit 0 — and `lgl watch` on an s3
collection fails fast with `s3 collection cannot be watched locally
(backend s3)`, exit 1 — no polling watcher was built). Managed s3
collections receive uploads (explicit names) and local↔s3/s3↔local/
s3↔s3 move/copy. Unregister (`DELETE /api/v1/collections/{name}`)
is SQL-only and never deletes objects — the objects stay in the bucket.
HTTP `POST /api/v1/collections` with `backend: "s3"` follows the same
validation (admin-only, no `allowed_roots` — that is filesystem-only).

**R2 shape (deployment `docker-compose.example.yml` documents the env
pass-through):** `[s3]` `region = "auto"`,
`endpoint_url = "https://<account>.r2.cloudflarestorage.com"`, keys
via the standard AWS env chain (scoped R2 tokens).
