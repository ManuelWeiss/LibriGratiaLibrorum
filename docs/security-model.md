# Libri gratia librorum — Security Model (Phase 0, normative for Phase 1+)

Status: Phase 0 gate document. Implementation MUST satisfy this before Phase 2
schema/API work begins. Where this conflicts with older draft text, this wins.

## 1. Assets

1. User ebook files (untrusted bytes on disk; may be hostile).
2. Library metadata DB (SQLite) + derived assets (covers, thumbnails, FTS index).
3. Credentials: password hashes (argon2id), opaque session IDs, API tokens.
4. Server process + data directory (config, plugin data, backups).
5. Users' browsers (sessions, reader content).

## 2. Attackers

- **A. Malicious file**: an EPUB/MOBI crafted to exploit parser, archive, XML,
  image, or metadata handling (zip bombs, XXE, decompression bombs, XSS payloads).
- **B. Malicious collection content**: symlinks, FIFOs/sockets/devices, hard
  links, bind mounts, case-folding tricks, Unicode collisions, TOCTOU races
  during scan/serve.
- **C. Authenticated low-privilege user**: tries IDOR, cross-collection reads
  via search/facets/counts/duplicates/SSE/OPDS/bulk/jobs, privilege escalation,
  quota abuse (scan/job flooding).
- **D. Malicious EPUB in a browser**: script execution, auth-cookie theft,
  navigation to attacker URLs, exfiltration via external resources.
- **E. SSRF target**: attacker-controlled webhook/metadata-provider URL aiming
  at localhost, private nets, cloud metadata endpoints, internal admin UIs.
- **F. Network / deployment**: user accidentally binding `0.0.0.0`, trusting
  attacker `X-Forwarded-*` headers, Basic credentials over HTTP, secrets in logs.

Out of scope for MVP: malicious server operator, compromised build machine
(mitigated later by SBOM/reproducible builds), physical theft (documented
backup encryption guidance only).

## 3. Trust boundaries and contracts

### 3.1 Filesystem boundary (`SecureCollectionFs`)

- Path validation and file opening are a SINGLE operation, descriptor-relative
  to a root `Dir` handle. Canonicalize-then-open is forbidden as a security
  mechanism (TOCTOU).
- Linux backend uses `openat2(RESOLVE_BENEATH)`; other platforms use the
  strongest equivalent, documented per backend.
- Only regular files are opened. FIFOs/sockets/devices/symlink-escapes are
  rejected, never followed silently.
- Symlinks: rejected by default. Opt-in per collection follows ONLY beneath
  the root. No symlink may ever resolve outside the collection.
- I/O uses `rel_path_raw`; matching/indexing uses `rel_path_norm` (NFC).
  Collisions are explicit errors, never silent overwrites.
- `cap-std` is the Phase 1 backend, wrapped behind the `SecureCollectionFs`
  trait so `rustix` direct `openat2` can replace it. Pinned version MUST be
  checked against RustSec (fallback-resolver advisories exist).

### 3.2 File-parsing boundary (`FormatHandler` + limits)

- EPUB = untrusted ZIP + XML + XHTML + CSS + images. MOBI/AZW3 likewise hostile.
- Streaming reads only; limits enforced WHILE decompressing (never from ZIP
  metadata). Never extract to disk. Normative limits table: plan section 5
  (2 GB compressed cap, 5 GB / 10x decompressed cap, 1000x ratio tripwire,
  10k entries, 500 MB single entry, 1024 path length, 10 MB XML / depth 100,
  50 MP images, 64 KB metadata fields, 30 s per-file timeout).
- XML: reject `<!DOCTYPE`/`<!ENTITY` outright, no external entities, no network,
  depth/size caps. Streaming `quick-xml` only.
- Images: pre-decode limits, strip metadata, re-encode; SVG never served raw.
- Metadata/HTML: `ammonia` allowlist at ingest; frontend escaping is a second
  layer, not the only one.
- Violations are PERMANENT job failures (no infinite retry of hostile files).
- Parser runs in-process with limits in Phase 1; the trait is shaped so a
  `parse-worker` subprocess (rlimits, no network, read-only fd) can replace it
  without domain changes (Phase 4 upgrade path).

### 3.3 Browser / reader boundary

- Reader content is untrusted web content served from a SEPARATE origin
  (`reader_base_url`) with no app cookies, no privileged API, `frame-ancestors`
  locked, restrictive CSP, sandboxed iframe with minimal flags.
- Never combine `allow-scripts` + `allow-same-origin` on the app origin.
- Same-origin reader is a warned dev fallback only, never the shipped default.
- External EPUB resources denied by default; scripts in EPUB content blocked.
- Security headers on app (explicit, tested): CSP, `nosniff`,
  `Referrer-Policy: no-referrer`, `frame-ancestors 'none'` on app,
  HSTS when HTTPS enforced, `Cache-Control: private, no-store` on
  authenticated/book content, CORS deny-by-default, request size/time limits.
- Downloads: MIME from sniffed format (never extension/metadata), server-derived
  safe filename, `Content-Disposition: attachment`.

### 3.4 Multi-user boundary (file-level authorization)

- A book is visible iff >= 1 of its files is in a collection the actor may read.
- Every surface enforces per-file checks IN SQL (`EXISTS` over
  `book_files JOIN collection_access`): list/detail/search/facets/counts/covers/
  downloads/shelves/bulk/OPDS/SSE/job-status.
- Counts/facets/aggregations computed AFTER filtering (no existence leaks).
- `Actor` = user / scoped system / (later) plugin. Jobs carry `initiated_by`;
  permissions re-evaluated at execution. No universal-bypass system actor.
- IDs (incl. UUIDs) are NOT an authorization mechanism (IDOR tests mandatory).
- Sessions: opaque server-side, >= 256-bit random, hashed at rest, HttpOnly +
  SameSite + Secure-when-HTTPS, rotation on login, idle+absolute expiry,
  revoke-all on password change / account disable.
- API tokens: >= 256-bit entropy, prefix + hash at rest, shown once, scoped
  (scopes RESTRICT, never exceed owner's current collection rights — checked
  per request), max lifetime, immediate revocation, throttled `last_used_at`.
- Login rate limits per-IP AND per-account (enumeration/brute-force); dummy
  hash verify for unknown users. HTTP Basic only over HTTPS (server refuses
  Basic over plain HTTP unless explicit LAN-dev flag with loud warning);
  `Authorization` headers never logged.
- Sharing = `collection_access` rows (owner + admin manage). Revocation is
  immediate everywhere incl. live SSE + queued jobs. Audited.

### 3.5 Outbound HTTP boundary (`EgressGuard`, single chokepoint)

- Applies to webhooks AND metadata providers (and later plugins).
- DNS resolve -> reject private/reserved/loopback/link-local/metadata IPs ->
  connect to validated IP (pin) -> redirects OFF by default (manual, re-validated)
  -> connect/read timeouts -> streaming response-size cap.
- Consider DNS rebinding: re-resolve/re-check where it matters; test with
  `wiremock` + stub-resolver style tests.

### 3.6 Deployment boundary

- Default bind `127.0.0.1:8080`. Docker/reverse-proxy exposure is explicit opt-in.
- `trusted_proxies` empty by default; only configured CIDRs' forwarding/identity
  headers trusted. Proxy-header auth is Phase 5+, off by default.
- Non-root container; read-only collections mounted `:ro`.
- Never log passwords, session IDs, tokens, `Authorization`, full plugin configs
  with secrets, or sensitive metadata. DB/config/backups `0600`-ish.
- Rate limits/quotas: per-user job creation, one scan per collection at a time,
  expensive-op limits, SSE caps, request timeouts/sizes.

## 4. Non-negotiable test gates (before Phase 2+)

Path traversal, symlink-swap mid-access (TOCTOU), special files, Unicode
collisions, hostile ZIP/decompression bombs, XXE, hostile EPUB XHTML (no app
credential reach), SVG covers, cross-collection IDOR, facet/SSE leaks, revoked
token/session rejection, CSRF, webhook/provider SSRF (localhost, private nets,
metadata IP, redirects, DNS rebinding), oversized requests, job flooding.
See plan section 13 + `docs/consistency-model.md`.
