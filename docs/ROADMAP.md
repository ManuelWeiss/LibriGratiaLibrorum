# Roadmap

What ships today and what is intentionally not yet built. For how
anything works, see [docs/ARCHITECTURE.md](ARCHITECTURE.md).

## Ships today

- Multi-user libraries over existing ebook folders (readonly or managed),
  scanned in place without moving or writing to the source tree.
- EPUB and MOBI/AZW3 parsing with hostile-file limits; EPUB covers
  extracted and cached per book (MOBI covers are not extracted).
- Whole-collection sharing with read or write access, private by default,
  revocation effective immediately.
- Full-text search inside book bodies plus a metadata search view with
  facets; semantic and hybrid search available with local embeddings.
- Library browsing, shelves, book editing (single and bulk),
  move/copy-between-collections jobs, merge/split, missing-file and
  duplicate queues, and progress tracking.
- Uploads with quarantine validation and watched-folder import; OPDS
  catalogs; server-sent live updates; an isolated-origin in-browser
  reader; Open Library metadata matching (providers are suggested,
  never automatic overwrites).
- S3 object storage for collections (AWS S3 and Cloudflare R2), with
  proxy downloads by default and optional short-lived presigned URLs.
- Docker Compose, tarball releases, and from-source installs; SQLite
  backups with a restore drill.

## Known deferred items

- Additional metadata providers (Hardcover, ISBNDB, Google Books);
  only Open Library ships today.
- Outbox webhook delivery — the outbox exists, the delivery consumer
  does not.
- On-demand MOBI/AZW3 conversion (a later plugin); parsing is done,
  conversion is not.
- Scheduled (nightly) fuzz CI for the EPUB/MOBI parsers and the HTTP
  API; one-shot fuzz harnesses ship in `fuzz/`.
- Int8 vector quantization for semantic search; vectors are exact f32.
- Type-ahead (type-to-jump) for the disclosure menus; every menu is
  small enough to pick through with the keyboard.
- Parser subprocess isolation (rlimited parse-worker); parsers run
  in-process behind the `FormatHandler` limits today.

Design history for every shipped decision lives in
[docs/adr/](adr/README.md).
