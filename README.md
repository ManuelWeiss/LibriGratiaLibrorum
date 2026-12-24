# Libri gratia librorum

A modern ebook library management system.

Self-hosted, multi-user ebook library (EPUB + MOBI/AZW3) that points at
existing ebook collections in place — without moving, renaming, or writing to
any file in read-only collections. Built in Rust (axum + SQLite) as a single
static binary with an embedded web UI.

## Quick start

Prerequisites: Rust toolchain (stable), Node (for the frontend build; the
Docker image uses Node 26), Docker (optional, for the compose variant).

```sh
git clone https://github.com/ManuelWeiss/LibriGratiaLibrorum.git
cd LibriGratiaLibrorum
cd frontend && npm ci && npm run build && cd ..
cargo build --release -p lgl-server -p lgl-cli
```

The Rust binary embeds `frontend/dist/` at compile time (`rust-embed`),
so the frontend build must run BEFORE `cargo build` — rebuild the Rust
binaries after any frontend change, or the server keeps serving the old
bundle (a clean checkout without `dist/` embeds only a placeholder page).

`lgl` is the admin CLI, `lgl-server` the server. Both land in
`target/release/`.

Config — copy the example and set at least `bind_addr` and `data_dir`
(loopback `127.0.0.1:8080` and `./data` by default; `LGL_BIND_ADDR` /
`LGL_DATA_DIR` env vars override the file):

```sh
cp config.example.toml config.toml
./target/release/lgl-server --config config.toml --check-config
```

`--check-config` validates and exits (also what the Docker entrypoint runs).
`uploads_collection` (commented in the example) names the managed collection
that receives uploads + watched imports; leave it unset to use the first
writable managed collection by name.

First admin, then a collection, then a scan (`--password-stdin` reads the
password without echoing it into shell history):

```sh
export LGL_DATA_DIR=~/.lgl-data
echo "secret-password" | ./target/release/lgl user add <name> --admin --password-stdin
./target/release/lgl collection-add /path/to/ebooks --name main --mode readonly
./target/release/lgl scan main
```

There is no default username/password — the first admin is created with
`lgl user add` above (omit `--admin` for a regular user). `--mode readonly`
is the default and fits an existing library: the server never writes into
readonly collections.

Run and log in (same data dir as above):

```sh
LGL_BIND_ADDR=127.0.0.1:8080 LGL_DATA_DIR=~/.lgl-data ./target/release/lgl-server
```

Open `http://127.0.0.1:8080` and log in as the user just created. The
server reads an optional `--config config.toml` (see above); with no
config it serves on `127.0.0.1:8080` with the data dir from `LGL_DATA_DIR`
or `./data`. On start the server prints one clickable URL line
(`LibriGratiaLibrorum: http://.../`), and `lgl scan` shows per-file
progress on stderr while its summary stays on stdout. If a scan was killed and left its lock held, `lgl scan <collection> --force` breaks the lock (with a stderr warning), and Admin → Scans in the web UI shows stuck locks with a Release lock action.

With Docker Compose (see `docker-compose.example.yml` and
`docs/deployment.md`):

```sh
cp config.example.toml config.toml
cp docker-compose.example.yml docker-compose.yml  # adapt the collection path in it
docker compose up -d --build
echo "secret-password" | docker compose run --rm --entrypoint lgl lgl \
  --data-dir /data user add <name> --admin --password-stdin
docker compose run --rm --entrypoint lgl lgl --data-dir /data \
  collection-add /collections/main --name main --mode readonly
docker compose run --rm --entrypoint lgl lgl --data-dir /data scan main
```

Then open the published port (`8080`) and log in as the created user.

### In-browser reader (Docker)

The in-browser reader is served from an isolated origin (no app
cookies there, ever) routed by `Host` header on the same listener —
two distinct hostnames on the same port are two origins. The shipped
`docker-compose.example.yml` therefore sets both of these (no extra
container or proxy needed):

```yaml
LGL_READER_BASE_URL: "http://localhost:8080"
LGL_BASE_URL: "http://127.0.0.1:8080"
```

Browse the app via `http://127.0.0.1:8080`, so the reader iframe's
`localhost` origin is distinct from the app origin. If the reader view
shows a note saying in-browser reading is not configured (no reader
origin), that means `reader_base_url` / `LGL_READER_BASE_URL` was not
set — the reading code is complete, only the second origin is missing.
This `localhost` pair works only while the browser runs on the Docker
host (`localhost` in a browser is that browser's own machine); for
remote/LAN browsers, set both vars to two real hostnames per
`docs/deployment.md`. Verify the routing with `Host` headers against a
running server:

```sh
curl -s -H "Host: localhost:8080" http://127.0.0.1:8080/reader -o /dev/null -w "%{http_code}"  # 200: reader origin
curl -s -H "Host: localhost:8080" http://127.0.0.1:8080/api/v1/auth/me -o /dev/null -w "%{http_code}"  # 404: the reader origin carries no API
```

### Releases

Releases are built only from version tags. Pushing a tag matching
`v*` (for example `git tag v1.2.3` followed by
`git push origin v1.2.3`) triggers `.github/workflows/release.yml`,
which builds the frontend, then `cargo build --release --locked`
(default features — embeddings stay an opt-in rebuild on the
fastembed tarball, see "Optional: semantic embeddings" below),
packages TWO tarballs — `lgl-<tag>-linux-x86_64.tar.gz` (the default
build) and, as a second asset, `lgl-<tag>-linux-x86_64-fastembed.tar.gz`
(the embeddings build, see below) — verifies the extracted trees
(checksums + `--check-config` + a live SPA smoke on the default
tarball, plus a real quantized-model embedding and a missing-`.so`
degrade check on the fastembed tarball),
and publishes a GitHub Release for the tag with auto-generated notes. Each tarball is
a single `x86_64-unknown-linux-gnu` (glibc/Debian) build — there is
no musl variant (see the `Dockerfile` header for why). Pushes to
`main` do not build a release.

Install on a fresh Linux (x86_64, glibc) machine / LXC:

```sh
# Download lgl-<tag>-linux-x86_64.tar.gz from the GitHub Releases page
# (https://github.com/ManuelWeiss/LibriGratiaLibrorum/releases),
# then extract it into an install directory:
mkdir -p ~/lgl
tar -xzf lgl-v1.2.3-linux-x86_64.tar.gz -C ~/lgl
cd ~/lgl
sha256sum -c SHA256SUMS
cp config.example.toml config.toml  # then edit bind_addr / data_dir
./lgl-server --config config.toml --check-config
```

`SHA256SUMS` (inside the tarball) lists the hashes of `lgl`,
`lgl-server`, and `config.example.toml`; `sha256sum -c` must print
`OK` for all three. Then create the first admin, a collection, and
scan — exactly as in Quick start above, with `./lgl` /
`./lgl-server` from the install directory in place of
`./target/release/...` — and run `./lgl-server --config
config.toml` (or with `LGL_BIND_ADDR` / `LGL_DATA_DIR` instead of a
config file, as above).

The fastembed tarball (`lgl-<tag>-linux-x86_64-fastembed.tar.gz`,
the embeddings-enabled build) has the same shape plus a `lib/`
directory next to the binaries holding `libonnxruntime.so` (and its
`libonnxruntime_providers_shared.so` sibling). The binaries locate
it relative to themselves — nothing to install or configure; keep
`lib/` in place, and if it goes missing, embeddings degrade to
fulltext with a warning (the server still starts and scans/indexes
text-only).

Update an existing install:

```sh
# 1. Back up first (see docs/backup-restore.md for the full procedure):
./lgl --data-dir ~/.lgl-data backup ~/.lgl-data/backups/db-$(date +%F).sqlite
chmod 0600 ~/.lgl-data/backups/db-$(date +%F).sqlite
# 2. Stop the server, extract the new tarball over the install dir
#    (re-run sha256sum -c SHA256SUMS + --check-config as above),
#    then start the server again.
```

Migrations run automatically at server startup and are not
reversible, so the backup in step 1 is the rollback path (restore
the snapshot + previous binaries — see `docs/backup-restore.md`,
"Interrupted-migration recovery"). Keep your existing `config.toml`
and data directory; only the two binaries are replaced.

### Optional: semantic embeddings

Off by default (full-text search then behaves exactly as Phase A). To
enable semantic/hybrid search, use the fastembed build — either as
the published `lgl-<tag>-linux-x86_64-fastembed.tar.gz` tarball
(pre-built, below) or by rebuilding with the feature flag at BUILD
time (the flag lives on the `lgl-embed` crate — a bare
`--features fastembed` does not resolve on the binary crates):

```sh
cargo build --release -p lgl-server -p lgl-cli --features lgl-embed/fastembed
```

ONNX Runtime is loaded **dynamically**: the binaries link only ort's
Rust shim (`ort` `load-dynamic` — no ONNX code is baked in), and
`libonnxruntime.so` (ONNX Runtime **1.31.0**, the version that
matches the linked ort API level) is shipped separately as
`lib/libonnxruntime.so` next to the binaries (plus the upstream
`libonnxruntime_providers_shared.so` sibling in the same directory)
and `dlopen`ed on first use. No environment variables are needed:
the binaries find `lib/` relative to themselves (any cwd works) —
set `ORT_DYLIB_PATH` only to point at a system ONNX install or a
dev checkout instead. If the `.so` cannot be loaded, embeddings
become unavailable and search degrades to fulltext with a warning
(the server still starts and scans/indexes text-only; no panic, no
startup failure).

For a from-source build, place the `.so` yourself after building
(e.g. download the official ONNX Runtime release
`onnxruntime-linux-x64-1.31.0.tgz` from
`github.com/microsoft/onnxruntime` and install its `lib/` contents
into `target/release/lib/`):

```sh
curl -L https://github.com/microsoft/onnxruntime/releases/download/v1.31.0/onnxruntime-linux-x64-1.31.0.tgz -o onnx.tgz
tar -xzf onnx.tgz -C /tmp/onnx
mkdir -p target/release/lib
cp -a /tmp/onnx/onnxruntime-linux-x64-1.31.0/lib/libonnxruntime.so* \
      /tmp/onnx/onnxruntime-linux-x64-1.31.0/lib/libonnxruntime_providers_shared.so \
      target/release/lib/
```

Then set in `config.toml`:

```toml
[embeddings]
enabled = true
model = "nomic-embed-text-v1.5-quantized"  # int8, ~137 MB; default fp32 is ~547 MB
dims = 512                                  # Matryoshka width, 64..=768
```

Model weights download on first use into `<data_dir>/fastembed_cache`
(first run needs network; init is lazy, the server never downloads at
startup). Rebuild the chunk index with vectors via
`lgl index --embed-model <model>` (indexed at scan time too, when
embeddings are enabled). Search itself is `GET /api/v1/search/text` with
`mode=fulltext|semantic|hybrid` (defaults to hybrid when vectors exist,
else fulltext; degrades to fulltext when embeddings are off). The SPA
Search page at `/search` (Browse dropdown, third item) consumes
`GET /api/v1/search/text` with a Full-text/Semantic/Hybrid mode selector.
`lgl search` remains the metadata CLI, not this endpoint.

### Development

```sh
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cd frontend && npm run build
```

Playwright e2e: build the frontend and the Rust binaries first, then run
the specs (or just `npm --prefix frontend run test:e2e`, which does all
three — `npm run build` + `cargo build -p lgl-server -p lgl-cli` +
`npx playwright test`):

```sh
cargo build -p lgl-server -p lgl-cli
cd frontend && npx playwright test
```

CI (`.github/workflows/ci.yml`) runs fmt, clippy, build+test, cargo-audit,
cargo-deny, and the OpenAPI drift check. It does not run the Playwright
e2e suite.

Highlights of the design:

- **Collections you already have** — register folders as read-only or managed
  collections; Calibre libraries work as plain collections, and a read-only
  Calibre importer enriches metadata. A file the share refuses to stat (`stat`
  EPERM) is now opened and indexed anyway; only a file that cannot be opened
  is skipped with a warning.
- **Family sharing** — share a whole collection with other users (read or
  write) in a couple of clicks; private collections are the default. No
  per-book ACLs, no user groups — sharing a collection means adding users to it.
- **Move books between collections** — physical move (managed→managed),
  reference transfer, or copy, as audited background jobs that preserve book
  identity, shelves, and reading progress.
- **Security-first boundaries** — descriptor-relative filesystem access
  (no canonicalize-then-open), hard limits on hostile EPUB/ZIP/XML parsing,
  file-level authorisation on every surface (search, facets, OPDS, SSE),
  SSRF-guarded outbound HTTP, and an isolated reader origin.
- **Durable consistency** — transactional outbox, leased persistent jobs,
  scan generations; only a fully completed scan may mark files missing.

## OpenAPI spec

The canonical OpenAPI 3.1 export lives at [`docs/openapi.json`](docs/openapi.json)
(the same document served live at `GET /openapi.json`, pretty-printed with
sorted keys). It is the source of truth for SDK/client generation and for
Schemathesis — never hand-edit it. After changing any `#[utoipa::path]`
annotation, DTO, or route, regenerate it with:

```sh
LGL_WRITE_SPEC=1 cargo test -p lgl-server spec_export
```

CI fails on drift (`docs/openapi.json` must already equal the regenerated
bytes), and the contract suite validates the document against the OpenAPI
3.1 schema and asserts every router operation is documented.

## Status

Shipped well past planning: Phases 0–2 complete, Phase 3 substantially
complete with Phase 4 features landed, plus UI Phases 0–6 (dropdowns,
upload UI + progress, menu keyboard) and full-text search Phases A+B
(FTS5 body search + semantic/hybrid behind the API above). The living
document is [`docs/STATUS.md`](docs/STATUS.md), which carries the dated
current status at the top and the full slice log below it.

## License

Dual-licensed under the MIT License and the Apache License 2.0 —
see [`LICENSE-MIT`](LICENSE-MIT) and [`LICENSE-APACHE`](LICENSE-APACHE)
(`Cargo.toml`: `license = "MIT OR Apache-2.0"`). Copyright (c) 2026
Manuel Weiss.
