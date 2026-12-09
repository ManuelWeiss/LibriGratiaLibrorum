# ADR-0003: SecureCollectionFs behind cap-std

Status: accepted. Date: 2026-12-09.

## Context

Draft v2's `BlobStore` joined `root + rel_path`, canonicalized, and checked
containment. The review shows this is TOCTOU-unsafe (check-then-open race),
and silent on symlinks, hard links, mounts, FIFOs, case-folding, and Unicode
collisions.

## Decision

- All collection file access goes through the `SecureCollectionFs` port:
  `open_read(RelativePath)` / `stat(RelativePath)` as one security-sensitive
  operation, descriptor-relative to a root handle.
- Phase 1 backend: `cap-std` (`Dir` + `openat2(RESOLVE_BENEATH)` on Linux).
  Only regular files; symlinks rejected by default, opt-in follows beneath
  the root only; I/O on `rel_path_raw`, matching on NFC `rel_path_norm`.
- The pinned `cap-std` version is checked against RustSec (fallback-resolver
  advisories exist); the trait allows swapping to `rustix` direct `openat2`
  without touching callers.

## Consequences

- No generic `BlobStore`/S3/WebDAV abstraction in MVP (deferred to Phase 5).
- Scanner, formats, and serving code take a `SecureCollectionFs`, never raw
  paths — testable with a stub, hardened with the real backend.
- Unicode-collision and special-file cases become explicit scan errors with
  admin visibility instead of silent corruption.
