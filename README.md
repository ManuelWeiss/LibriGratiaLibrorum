# Libri gratia librorum

A modern ebook library management system.

Self-hosted, multi-user ebook library (EPUB + MOBI/AZW3) that points at
existing ebook collections in place — without moving, renaming, or writing to
any file in read-only collections. Built in Rust (axum + SQLite) as a single
static binary with an embedded web UI.

## Quick start

Prerequisites: Rust toolchain (stable), Node 26+ (LTS, frontend build only).

```sh
git clone https://github.com/ManuelWeiss/LibriGratiaLibrorum.git
cd LibriGratiaLibrorum
cd frontend && npm ci && npm run build && cd ..  # real SPA; skip for the placeholder page
cargo build --release
export LGL_DATA_DIR=~/.lgl-data
./target/release/lgl --data-dir $LGL_DATA_DIR user add <name> --admin --password-stdin
./target/release/lgl --data-dir $LGL_DATA_DIR collection-add /path/to/ebooks --name main --mode readonly
./target/release/lgl --data-dir $LGL_DATA_DIR scan main
LGL_BIND_ADDR=127.0.0.1:8080 ./target/release/lgl-server
```

Open `http://127.0.0.1:8080` and log in as the user just created.
There is no default username/password — the first admin is created
with `lgl user add` above (`--password-stdin` reads the password
without echoing it into shell history; omit `--admin` for a regular
user). Point `--mode readonly` (the default) at an existing library:
the server never writes into readonly collections.

With Docker Compose (see `docker-compose.example.yml` and
`docs/deployment.md`):

```sh
cp config.example.toml config.toml  # adjust as needed
docker compose up -d --build
# Create the first admin inside the container's /data:
echo "secret-password" | docker compose run --rm --entrypoint lgl lgl \
  --data-dir /data user add <name> --admin --password-stdin
# Then register + scan a mounted collection the same way:
docker compose run --rm --entrypoint lgl lgl --data-dir /data \
  collection-add /collections/main --name main --mode readonly
docker compose run --rm --entrypoint lgl lgl --data-dir /data scan main
```

Then open the published port and log in as the created user.

Highlights of the design:

- **Collections you already have** — register folders as read-only or managed
  collections; Calibre libraries work as plain collections, and a read-only
  Calibre importer enriches metadata.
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

Planning / Phase 0. See [`docs/implementation-plan.md`](docs/implementation-plan.md)
for the merged design (Draft v2 + critical security review), the phased
roadmap, crate choices, and the security/consistency models that gate
implementation.

## License

To be decided by the project owner.
