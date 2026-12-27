# Libri gratia librorum — Consistency model

The normative consistency rules for scanning, identity, jobs, events,
FTS, and lifecycle semantics.

## 1. Identity: four levels, never conflated

1. **Filesystem identity**: raw path bytes + stat (device/inode recorded for
   forensics only, never portable identity).
2. **Compare key**: `rel_path_norm` (NFC). Matching/indexing only, never I/O.
3. **Cheap fingerprint**: size + first/last 64 KB hash. Fast pre-filter only.
4. **Cryptographic identity**: full `blake3` content hash. Required for move
   detection, duplicate detection, and any decision that survives renames.

Rules: I/O always uses `rel_path_raw`. NFC collisions (two raw paths, one
norm) are explicit scan errors with admin visibility. Moves require full-hash
confirmation of candidates. Stat is recorded before AND after extraction; on
change the result is discarded and the file deferred (network-FS churn).

## 2. Scanning

- One active scan per collection (lease row), monotonic `ScanGeneration`.
- Outcomes: `Completed | CompletedWithWarnings | Incomplete | Aborted | Failed`.
- ONLY `Completed` may transition present -> missing. `CompletedWithWarnings` /
  `Incomplete` / `Aborted` / `Failed` never mass-mark missing.
- Safety rail: root missing/empty with many present DB records => `Aborted` +
  admin alert, nothing marked missing. Same for partial walks, permission loss,
  mid-scan I/O errors, network-mount disappearance.
- Purging `missing` rows only after grace period or explicit admin action.
- Watcher (debounced, stability-checked) + scheduled rescan fallback.
- `ScanStarted/Finished` carry generation + outcome; `/missing` and duplicate
  queues are filtered by collection access like everything else.

## 3. Jobs and events

- Jobs: `Queued -> Running -> Done | Failed | Cancelled`; plus `Dead`
  (permanent, e.g. hostile file) after retry budget. Idempotency key unique per
  (kind, target). Lease + heartbeat + atomic claim (`UPDATE ... WHERE
  state='queued'`) prevents double execution. Transient vs permanent errors
  distinguished; poison jobs never loop forever. Per-kind timeouts, concurrency
  caps, per-user creation quotas, cancellation (initiator or admin). Running
  jobs are lease-recovered on startup.
- Idempotency defined PER KIND: thumbnails (content-addressed output, safe
  re-run), scans (generation-guarded), moves (verify-then-commit), webhooks
  (delivery id in payload), reindex (rebuild from relational truth).
- Events: transactional OUTBOX in SQLite. Domain write + outbox row commit in
  one transaction; dispatcher marks delivered after consumers (FTS indexer,
  thumbnailer, SSE fan-out, webhooks) ack. Crash between commit and delivery
  => redelivery; consumers idempotent. The in-process bus is fan-out AFTER the
  outbox commit, never the durable record.

## 4. FTS5

- Relational tables are truth; FTS is a derived index. Maintained by triggers
  AND reconciled from the outbox (defence in depth); `reindex` rebuilds from
  relational tables after crashes/migrations. FTS desync is a bug, recovered
  by reconcile/reindex, never by hand-editing the index.

## 5. Multi-collection book identity

- A logical book may have files in several collections. File-level authz
  applies: visible iff >= 1 accessible present file.
- Default metadata rule: merged book metadata is served only
  when an accessible file exists; per-file fields (file list, cover provenance)
  strictly per-file. Field-provenance views deferred unless needed.
- No single owning collection; write requires write on the collection(s) of the
  files changed; book-level edits require write on >= 1 containing collection
  and are audit-logged.

## 6. Lifecycle semantics

- **Delete book**: soft-hide; user state (shelves/progress/ratings) retained
  through grace, then purged. Files untouched in readonly; untouched by default
  in managed (hard delete = explicit setting + confirmation + audit).
- **Merge**: per-field rule (locked wins, else most-recent/manual-source
  priority from config); per-user ratings/progress most-recent-wins; shelves
  unioned; provenance recorded.
- **Split**: file(s) to new book; user state follows the file actually read;
  shelves follow the book the user interacted with.
- **On-disk move/rename (scan-detected)**: path updated in place; book id and
  all user state survive.
- **Move between collections** (three explicit ops, queued as audited jobs):
  1. physical move (managed->managed only; same-filesystem rename else
     copy -> hash-verify -> delete source);
  2. reference transfer (no copy; only if the file verifiably exists under the
     destination root — how books leave readonly collections);
  3. copy (hash-verified new `book_files` row).
  Source stays authoritative until verify+commit; crash mid-copy leaves source
  intact. Moving one file splits it off (hash-match joins destination book,
  else new book; user state follows the file read). Readonly sources are never
  physically modified (transfer/copy-to-managed instead).
- **Upload (managed only)**: quarantined until probe+parse+limits pass; rejected
  uploads are not indexed (admin-visible reason).
- **File changing during download/serve**: serve the opened fd snapshot; never
  re-resolve by path mid-serve.
- **Metadata providers**: never overwrite locked or user-edited fields;
  provider answers are suggestions (or fill-empty per collection policy).
- **Job cancel**: initiator or admin.
- **Migrations**: embedded, run on startup. Back up first (migrations are
  not reversible; see `docs/backup-restore.md`); interrupted migration =>
  restore pre-migration snapshot + retry (documented).
- **Backup/restore**: consistent SQLite snapshot (WAL checkpoint then copy,
  via `lgl backup`), cache disposable/regenerable, config + plugin data
  included, restore drill exercised by `scripts/backup-restore-drill.sh`.
