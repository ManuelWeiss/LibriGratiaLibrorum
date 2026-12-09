# ADR-0001: File-level authorization

Status: accepted. Date: 2026-12-09.

## Context

A logical book can have files in several collections with different member
sets (e.g. a family collection + a private collection holding another format
of the same book). Collection-level-only checks would either leak the
unshared file or hide the whole book. The critical review requires explicit
per-file rules plus no leakage through search/facets/counts/SSE/OPDS.

## Decision

- A book is visible iff >= 1 of its present files is in a collection the actor
  may read.
- Downloads and file-derived covers check the exact `book_files` row.
- Counts, facets, duplicate groups, suggestions, SSE events, OPDS feeds, bulk
  results and job status are filtered by the same rule IN SQL, with
  aggregation AFTER filtering.
- IDs (incl. UUIDs) are never an authorization mechanism.
- Jobs carry `initiated_by`; permissions are re-evaluated at execution time.
  No universal-bypass system actor; each job kind declares scoped capabilities.

## Consequences

- Repository queries join `book_files`/`collection_access`; slightly more
  complex SQL everywhere, but one policy, tested by the authorization matrix.
- Merged-metadata visibility needs a rule (default: served when an accessible
  file exists; per-file fields strictly per-file). Field-provenance views are
  deferred.
- Sharing UI stays simple (whole-collection grants) while the enforcement is
  precise.
