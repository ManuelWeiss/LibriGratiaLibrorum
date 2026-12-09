# LibrisGratiaLibris

A modern ebook library management system.

Self-hosted, multi-user ebook library (EPUB + MOBI/AZW3) that points at
existing ebook collections in place — without moving, renaming, or writing to
any file in read-only collections. Built in Rust (axum + SQLite) as a single
static binary with an embedded web UI.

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

## Status

Planning / Phase 0. See [`docs/implementation-plan.md`](docs/implementation-plan.md)
for the merged design (Draft v2 + critical security review), the phased
roadmap, crate choices, and the security/consistency models that gate
implementation.

## License

To be decided by the project owner.
