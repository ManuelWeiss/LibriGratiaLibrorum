# Libri gratia librorum

A self-hosted, multi-user ebook library that points at your existing EPUB
and MOBI collections in place — without moving, renaming, or writing to any
file in read-only collections. One static Rust binary with an embedded web
UI; Docker Compose is the recommended install.

## Features

- **Point at what you have** — register folders as read-only or managed
  collections; Calibre libraries work as plain collections, and a read-only
  Calibre import fills in missing metadata.
- **Private-by-default family sharing** — share whole collections with read
  or write access in a couple of clicks. No per-book permissions, no groups.
- **Search that understands text** — full-text body search built in, with
  optional local semantic and hybrid search (no API provider, ever).
- **Catalog and reader support** — OPDS feeds for e-readers, live updates
  over SSE, and an in-browser reader served from an isolated origin.
- **Local or cloud collections** — books may live on disk or in an S3/R2
  bucket under the same scans, downloads, and sharing rules.
- **Security-first defaults** — file-level authorization on every surface,
  descriptor-relative filesystem access, hard limits on hostile EPUB/ZIP/XML
  parsing, and SSRF-guarded outbound HTTP.
- **No extra services** — SQLite plus the binary; no broker, queue, or
  search service to run.

## Quick start (Docker Compose)

Prerequisites: Docker with the Compose plugin. The quick start below uses
placeholder paths where you must substitute your own (`/host/path/to/library`
stands for your actual ebook directory).

```sh
cp config.example.toml config.toml
cp docker-compose.example.yml docker-compose.yml
# Edit docker-compose.yml: replace /host/path/to/library with your
# library directory, keeping the :/collections/main:ro mount.
docker compose up -d --build
echo "secret-password" | docker compose run --rm --entrypoint lgl lgl \
  --data-dir /data user add admin --admin --password-stdin
docker compose run --rm --entrypoint lgl lgl --data-dir /data \
  collection-add /collections/main --name main --mode readonly
docker compose run --rm --entrypoint lgl lgl --data-dir /data scan main
```

Then open <http://127.0.0.1:8080> and log in as the user just created. The
app is browsed at `127.0.0.1` so the in-browser reader uses the distinct
`localhost` origin shipped in `docker-compose.example.yml` (see
[docs/deployment.md](docs/deployment.md) for remote/LAN setups).

There is no default username or password — the first admin is created with
the `user add` command above (omit `--admin` for a regular user).
`--password-stdin` keeps the password out of shell history. `--mode
readonly` is the default and fits an existing library: the server never
writes into read-only collections.

With Docker Compose the published port, data volume, config file, and
collection mount are all wired in `docker-compose.example.yml` — see
[docs/deployment.md](docs/deployment.md) for the direct-`docker run`
equivalent and port-exposure options.

## First steps in the app

- **Library** (`/`) — browse the scanned books with facets, shelves, and the
  metadata search bar; select books for bulk actions.
- **Search** (`/search`) — full-text search inside book bodies, with
  Semantic and Hybrid modes when embeddings are enabled.
- **Book pages** (`/books/:uuid`) — metadata, files, and the in-browser
  **Read** view at `/reader/:uuid`.
- **Organize** — collections, missing files, duplicates, and metadata
  suggestions under their own routes; admins also get Users, Jobs, and Scans.

## Data and backups

The database, caches, and backups live on the `lgl-data` volume (`/data` in
the container). Back up the single-file SQLite snapshot with the CLI, keep
config and collections alongside it, and restore onto the same paths — see
[docs/backup-restore.md](docs/backup-restore.md) for the full procedure and
the interrupted-migration recovery steps. Upgrades stop the server, back up
first, then start the new version.

## Docs

- [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) — crates, data model,
  security and consistency summaries, storage backends.
- [docs/deployment.md](docs/deployment.md) — Docker, tarball releases,
  from-source builds, reader origin, S3, CLI admin, health checks.
- [docs/configuration.md](docs/configuration.md) — every config key and
  environment variable, embeddings, S3.
- [docs/backup-restore.md](docs/backup-restore.md) — backup, restore, and
  interrupted-migration recovery.
- [docs/security-model.md](docs/security-model.md) — threat model and the
  non-negotiable security rules.
- [docs/consistency-model.md](docs/consistency-model.md) — scanning, jobs,
  outbox, FTS, and lifecycle semantics.
- [docs/ROADMAP.md](docs/ROADMAP.md) — what ships today and what is deferred.
- [docs/openapi.json](docs/openapi.json) — canonical OpenAPI 3.1 export
  (also served live at `GET /openapi.json`).

## License

Dual-licensed under the MIT License and the Apache License 2.0 — see
[LICENSE-MIT](LICENSE-MIT) and [LICENSE-APACHE](LICENSE-APACHE)
(`Cargo.toml`: `license = "MIT OR Apache-2.0"`). Copyright (c) 2026
Manuel Weiss.
