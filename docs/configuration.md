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

## S3 object storage (`[s3]`, ADR-0004 Slice 1)

S3-backed collections register a bucket + key prefix (`POST
/api/v1/collections` with `backend: "s3"`, admin-only). The `[s3]`
table (`region`, `endpoint_url`, `force_path_style`) plus the
`LGL_S3_REGION` / `LGL_S3_ENDPOINT_URL` / `LGL_S3_FORCE_PATH_STYLE`
env overrides hold endpoint defaults only. Credentials are NEVER
here: the standard AWS env chain (`AWS_ACCESS_KEY_ID` /
`AWS_SECRET_ACCESS_KEY` / `AWS_SESSION_TOKEN`, or IAM roles)
supplies them at use time; the config file, the database, and the
logs never carry them. Defaults are AWS-sane (no forced endpoint,
no region override, virtual-hosted addressing); Cloudflare R2
overrides both (`region = "auto"`,
`endpoint_url = "https://<account>.r2.cloudflarestorage.com"`).
`--check-config` validates the shape of this table only — in
Slice 1 no bucket is ever reached.
