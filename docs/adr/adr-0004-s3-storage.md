# ADR-0004: S3-backed collections (object-store trait, `aws-sdk-s3`, proxy reads)

Status: accepted (Slice 0 evidence; `docs/s3-storage-plan.md` is normative where this ADR verifies its "verify in Slice 0" gates).
Date: 2026-12-25.

## Context

`crates/collfs/src/lib.rs` (`SecureCollectionFs`) is sync; `OpenedFile` wraps
`std::fs::File`. Collections are rooted at `collections.root_path`
(`TEXT NOT NULL UNIQUE`, migration `0001`). The merged plan
(`docs/implementation-plan.md`) deferred S3/WebDAV `collfs` backends to
Phase 5 (line 26 table row and Phase 5, item 4). The S3 plan
(`docs/s3-storage-plan.md`) proposes an async object-store trait, migration
`0012` with new columns, a `s3` cargo feature (embeddings precedent),
`aws-sdk-s3`, and MinIO as the local test target. This ADR pins decisions
D1–D6, the SDK pick, and the Slices 1–6 contract with measurements taken on
this box on 2026-12-25. Where this ADR contradicts the plan, the ADR wins and
is flagged as a deviation below.

## Decision

- **D1 = proxy reads.** Bytes flow S3 → `lgl-server` → client. No presigned
  URLs in the MVP (deferred to Slice 7). Rationale: preserves
  authz-before-bytes, invisible = 404, MIME sniffed from content, Range/416
  semantics, and immediate revocation. The read seam stays one function in
  `download.rs` so presigning can be a later drop-in.
- **D2 = new async `ObjectStore` trait; `SecureCollectionFs` stays
  local-only.** Async handlers `await` the SDK directly (see async spike
  below). The scanner S3 path is a separate list-based enumeration feeding
  the existing `Read` parse pipeline. `OpenedFile` does not become a
  `File | S3` enum; no blocking HTTP is baked into `SecureCollectionFs`.
- **D3 = migration `0012` with new columns (Slice 1, not this slice).**
  `backend TEXT NOT NULL DEFAULT 'local' CHECK (backend IN ('local','s3'))`,
  `s3_bucket TEXT`, `s3_prefix TEXT`, `s3_region TEXT`, `s3_endpoint TEXT`;
  `root_path` nullable for `s3` rows; partial unique index on
  `(s3_bucket, s3_prefix) WHERE backend = 's3'`. `root_path` keeps its
  `UNIQUE` semantics for local rows (SQLite permits multiple `NULL`s).
- **D4 = env-only credentials.** Standard AWS env chain plus `LGL_S3_*` for
  endpoint/region/force-path-style. Never `config.toml`, never the DB
  (including `settings_json`), never logs. Startup (`--check-config`) fails
  closed if an `s3` collection exists and no credential chain resolves
  (storage is not optional — unlike embeddings, which degrade with a
  warning).
- **D5 = read-only first.** Slices 3–4 (scan + read) before Slice 5 (writes).
- **D6 = `s3` cargo feature, off by default.** Precedent:
  `lgl-embed/fastembed` keeps `cargo test --offline` green and the default
  binary byte-identical in behaviour. `--features s3` builds are green-gated
  separately; Slice 2 must not regress the default graph.
- **SDK = `aws-sdk-s3` + `aws-config` (`behavior-version-latest`), feature
  `s3` only.** See SDK verification below. `aws-config` loads the standard
  env chain; client construction is once at startup (`AppState`, cfg-gated).
- **Layout = one bucket, prefix per collection.** Schema supports both
  (bucket and prefix are independent columns); deployment chooses the
  prefix form. Unregistering a collection is SQL-only and never deletes
  objects.
- **Shipped targets = AWS S3 and Cloudflare R2.** Self-hosted installs change
  nothing: default build identical, no new default compose service, MinIO
  (and any stand-in test backend) is dev/test only, never shipped.
- **Interface pinned for Slice 2 (async per D2-A):**
  `list(bucket, prefix)` → paginated `(key, size, last_modified, etag,
  version_id?)`, `stat(key)`, `get_range(key, range)` → stream,
  `put(key, stream, content_length)`, `delete(key)`. Error enum: `NotFound`
  / `Forbidden` / `Transient` (retryable) / `Permanent`. **ETag is never
  treated as a content hash** (verified below: single PUT ETags happen to
  be MD5s, but multipart ETags are not content hashes). In-memory fake
  mirrors the same trait for Slices 3–5 tests.

### SDK verification (measured, scratch crate `/tmp/s3-sdk-bench`, not committed)

- `docs.rs` (fetched 2026-12-25): `aws-sdk-s3 1.167.0`.
- `crates.io/api/v1/crates/aws-sdk-s3` (same day): `max_version 1.167.0`,
  `updated_at 2026-12-23T20:39:10Z`; releases `1.167.0 2026-12-23`,
  `1.166.0 2026-12-14`, `1.165.0 2026-12-09`, `1.164.0 2026-12-08`,
  `1.163.0 2026-11-29`, `1.162.0 2026-11-25`, `1.161.0 2026-11-18`,
  `1.160.0 2026-11-17` — approximately weekly. Lockfile
  (`aws-sdk-s3 = "1"`): `aws-sdk-s3 1.167.0`, `aws-config 1.15.0`,
  `aws-runtime 1.12.0`, `aws-smithy-runtime 1.17.2`, `aws-sigv4 1.7.2`,
  `hyper 1.13.1`, `h2 0.4.21`, `tokio 1.55.0`; 222 packages total.
- `cargo audit` (`cargo-audit-audit 0.23.0`, advisory DB 1691 advisories,
  commit `bc59f0e1a3b483937cc168f612e1fee83e0216ec`,
  `2026-12-24T13:07:25+01:00`):
  `vulnerabilities { found: false, count: 0, list: [] }`,
  `warnings {}` — zero vulnerabilities and zero unmaintained/unsound
  notices on the 222-crate tree. Exit 0.
- `cargo deny` (`cargo-deny 0.22.3`) with the repo `deny.toml` copied to the
  scratch crate: `advisories ok, bans ok, licenses ok, sources ok`, exit 0.
  `bans` reports duplicate-version warnings for `block-buffer`,
  `cpufeatures`, `crypto-common`, `digest`, `sha1`, `syn`, `windows-link`
  (config is `multiple-versions = "warn"`, so these stay warnings). With
  cargo-deny's *default* allowlist the same tree fails licenses
  (`Unicode-3.0`, `Apache-2.0 OR MIT`, `MIT/Apache-2.0` spellings are not
  in the default set) — the repo allowlist must be kept and extended only
  with justification. The repo-tree baseline `cargo deny check` currently
  reports `advisories FAILED` for pre-existing `ammonia 4.2.6`
  `RUSTSEC-2026-0716`; unrelated to the SDK tree.
- `rusoto_s3` confirms rejection: `max_version 0.48.0`,
  `updated_at 2022-04-25` (no releases for ~4.5 years).

### Binary-size A/B (measured, same `CARGO_TARGET_DIR`, release)

Workspace profile (`lto = "thin"`, `codegen-units = 16`) mirrored in the
throwaway crate `/tmp/s3-bin-ab` (two binaries, one package): `ab-base`
(tokio only, SDK unused) vs `ab-s3` (same plus `aws_sdk_s3::Client` and
unawaited `send()` futures for list/head/get/put/delete/create-multipart
so the serializers link). `ls -la` of `release/`:

```
ab-base      863880 bytes
ab-s3       18694616 bytes
delta       17830736 bytes = 17.00 MiB (17.83 MB)
lgl-server 27632992 bytes  (default release build, same target dir)
```

Rebuilt twice; sizes byte-identical. Caveat: the workspace `Cargo.toml`
was not modified (per brief), so the delta is measured on a minimal tokio
binary and is an upper bound for the `lgl-server` feature (the server
already links tokio/hyper-adjacent code, so its feature delta will be
≤ 17.00 MiB). Slice 2 must re-measure the exact `--features s3` delta on
`lgl-server`/`lgl` and report it; the D6 gate is what contains the cost.

### Test-backend behaviour (verified, with one forced deviation)

The plan names **MinIO** as the test target. That target is dead upstream
and could not be verified:

- `docker run minio/minio:latest` →
  `docker: Error response from daemon: pull access denied for minio/minio, repository does not exist or may require 'docker login'`
  (Docker Hub repo deleted 2026-09-11).
- `https://dl.min.io/server/release/linux-amd64/` → `410 Gone` ("The
  open-source MinIO Server ... are archived and no longer maintained."
  GitHub `minio/minio` latest release `RELEASE.2025-10-15T17-29-55Z` carries
  zero binary assets.
- The successor image `quay.io/minio/aistor/minio:latest`
  (`RELEASE.2026-09-19T17-05-25Z`, digest
  `sha256:107cf2014a9583c74c11e3cdbd6903d89c2244355886b89ce532f4ecae9c23f3`,
  source `miniohq/aistor`) pulls, but on start prints
  `WARN: No valid license found, running in offline mode. All S3 operations are denied.`
  — without a commercial licence it serves no S3 requests. It is unusable
  as the CI/test backend. (Exact commands in the appendix.)

**Deviation D-1 (forced):** Slice 2 must not assume MinIO. Decided: use
**SeaweedFS** (`chrislusf/seaweedfs:latest`, digest
`sha256:99e4fa17c0e5e449e75faa67957a6216b4c342f9c5ab868474c25d5f028c3aef`,
server header `SeaweedFS 30GB 4.59`) as the hermetic S3-compatible test
backend — open, pullable, Docker-available, and it implements the very
semantics under test (conditional writes, versioning, presigned URLs,
multipart, ranged GET). Command used for every row below:

```
docker run -d --name s3-spike-swfs -p 18333:8333 chrislusf/seaweedfs:latest server -s3 -dir /data -volume.max=100
```

(The first unversioned/multipart run used the same command without
`-volume.max=100`; see versioning note.) Credentials for the spike were
`test`/`test` (SeaweedFS also serves anonymous lists). Container was
stopped and removed after; nothing ships. **Every row below is a
SeaweedFS verdict, not a MinIO verdict.** Slice 2 must pin the image
digest (re-verify at that time; `latest` drifts), must set `-volume.max`
high enough for versioned buckets (see below), and must probe
conditional/versioning capability at runtime rather than assuming any
backend — S3-compatible ≠ S3. The plan (`s3-storage-plan.md` §2.1/Slice 2)
is flagged for a follow-up correction; no plan edit in this docs-only
slice.

| Behaviour | Verdict (SeaweedFS 4.59) | Raw evidence (essential lines) |
|---|---|---|
| Conditional PUT `If-None-Match: *` (create-if-absent) | **PASS** (unversioned + versioned) | Existing key → `412 PreconditionFailed` (`At least one of the pre-conditions you specified did not hold`); absent key → `PutObjectOutput` OK. Licence-free, SDK `if_none_match("*")`. This is Slice 5's no-clobber fast path on this backend. |
| Versioning: `PutBucketVersioning=Enabled` + `version_id` on PUT/HEAD/GET | **PASS** (with `-volume.max=100`) | PUT returns `version_id 670ba7a5a35c5da9c987205d1d408f82`, second PUT `670ba7a5a314716368868db1547cf15e`; `HEAD`/`GET` carry latest `version_id`; raw header `X-Amz-Version-Id: 670ba7a5a314716368868db1547cf15e`. With default `-volume.max=5` the same PUTs failed with `500 InternalError` (log: `failed to find writable volumes for collection:spike-ver version:3` — volume exhaustion, not protocol). `ListObjectVersions` returns both versions (`is_latest` true/false); pinned GET (`?versionId=<old>`) returns old bytes (`v1-content` vs `v2-content`). Unversioned buckets: `version_id: None` everywhere. |
| Presigned GET | **PASS** | SDK `presigned` (`expires_in 300s`) → anonymous `curl` of the URL returns `200` with body `hello world` and full headers. (Slice 7 remains deferred per D1.) |
| `LastModified` precision | **Second precision** (no sub-second) | SDK `last_modified 2026-12-25T00:41:36Z`; raw `Last-Modified: Fri, 25 Dec 2026 00:41:36 GMT`; two rapid PUTs (`t1.txt`, `t2.txt`) share the same timestamp. Store as `mtime_ns` with second granularity; change detection must not depend on sub-second differences (content fingerprint is the authority). |
| ETag single PUT | Standard quoted MD5 | `"5eb63bbbe01eeed093cb22bb8f5acdc3"`; `echo -n "hello world" \| md5sum` → `5eb63bbbe01eeed093cb22bb8f5acdc3`. Do not use as content hash anyway (multipart contradicts it). |
| ETag multipart (2×6 MiB parts + complete) | Standard `"<hash>-<count>"` | Complete returns `e_tag "a293070d57a35611b6e5c2d7896435a5-2"`; `HEAD` agrees (`Content-Length 12582912`). |
| Multipart + checksum behaviour | Server-computed CRC32 on PUT; HEAD omits checksums | Plain PUT already returns `checksum_crc32 DUoRhQ==`; explicit `checksum_algorithm(Crc32)` PUT returns `checksum_crc32 CXYUfQ==`; each `UploadPart` returns per-part CRC32; `CompleteMultipart` and `HEAD` return `checksum_* = None`. Never rely on `HEAD` checksums against this backend; verify by re-read hash (existing transfer protocol). |
| Ranged GET (Slice 3/4 fingerprint path) | **PASS** | `curl -r 0-4` → `206 Partial Content`, `Content-Range: bytes 0-4/10`, body `v2-co`; suffix `-7` → `206`, `bytes 3-9/10`. |

### Async seam (measured; tokio 1.55.0, scratch crate, deleted after spike)

The SDK is async-only; all callers are already async except the scanner's
sync `discover` (whose S3 path is new code). Minimal snippets (TCP echo
stand-in for `aws-sdk-s3` futures — the seam is the tokio runtime, not the
wire) measured `100×` sequential and `20×` concurrent with 30 ms simulated
WAN latency, 2 worker threads, release build:

```
sequential per-op (n=100, localhost):   (a) direct await 0.148ms
                                          (b) blocking inline 0.078ms
                                          (c1) spawn_blocking 0.113ms
                                          (c2) block_in_place 0.099ms
                                          (c3) dedicated thread+mpsc 0.109ms
concurrent (n=20, 30ms latency):        (a) 37.5ms   (b) 307.3ms   (c1) 32.8ms
hazards: Handle::block_on inside runtime => panicked=true
         ("Cannot start a runtime from within a runtime...")
         block_in_place on current_thread => panicked=true (same)
```

Notes: sequential raw latency favours (b) because localhost has no WAN
wait; the real cost of (b) is worker starvation — concurrent throughput
shows it (307 ms vs 33–37 ms, i.e. 20 blocking calls serialise on 2
workers). With a shared runtime, blocking-inline can deadlock outright
(server progress needs a worker). Appendix pastes the minimal code +
these outputs.

**Recommendation (normative for Slices 3–5):** (a) direct `.await` in
async handlers and in the scanner S3 path. `spawn_blocking` is the only
sanctioned bridge if a legacy sync caller must be served (cost ≈ 0.1 ms
dispatch, workers stay free). `block_in_place` is acceptable on the
multi-thread runtime but adds nothing over `spawn_blocking` — prefer one
pattern. Dedicated threads duplicate the blocking pool — do not add.
`Handle::block_on` / nested runtimes, and blocking calls inline in
handlers, are forbidden (panic/deadlock, verified above). Explicit
timeouts and bounded concurrency are required regardless (S3 is WAN).

### Cloudflare R2 notes (unverified — no credentials on this box)

R2 behaviour was **not measured** (no R2 credentials, no endpoint test).
Per `s3-storage-plan.md` §2.2 (taken as plan text, not verified fact): R2
speaks the S3 API with `endpoint_url https://<account>.r2.cloudflarestorage.com`
and `region = auto`, zero egress fees, per-request Class A/B pricing; proxy
reads (D1) make egress economics moot until Slice 7. **Not verified and
must not be relied on:** whether R2 honours conditional writes
(`If-None-Match`, `If-Match`), whether buckets support versioning (hence
whether version-pinned reads in Slice 3 work unmodified), multipart
checksum support, and `LastModified` precision. The §2.2 "verify
conditional writes + versioning in Slice 0" gate therefore **cannot be
closed in this slice**; it is carried forward as an explicit open gate:
Slice 3 must probe `version_id` presence and Slice 5 must probe
conditional PUT against the configured R2 bucket (head+hash fallback if
either fails) and record the outcome in its report. No R2 fact above is
claimed from docs alone.

## Rejected alternatives

- **rusoto** — last release `0.48.0` (2022-04-25); unmaintained. Rejected
  on sight (plan §2.0, confirmed by crates.io dates above).
- **Hand-rolled SigV4 over the existing rustls stack** — no new HTTP dep,
  but hand-rolled request signing is crypto-adjacent code this repo must
  not write. Only behind the `ObjectStore` trait as a last resort if the
  SDK's audit/binary cost proves unacceptable (it does not: audit clean,
  cost gated by D6).
- **FUSE mount (s3fs/rclone) + normal collection at the mount** — zero
  code, but FUSE latency hits every `stat`/fingerprint, no atomic rename
  (physical move semantics degrade), and the descriptor-relative collfs
  security model assumes a real local tree. Stopgap only; not the
  supported path.
- **Presigned-URL redirect from the start (D1-B)** — skips proxy work but
  leaks bytes past revocation until TTL, needs scan-time stored MIME
  (breaks "sniff from content"), and 302s a credential-bearing URL to the
  client. Correct as Slice 7, wrong as the MVP.
- **Extend `SecureCollectionFs` with a blocking S3 backend (D2-B/C)** —
  blocking HTTP inside `Read`/`Seek` (each `Seek` = a Range GET) bakes
  network waits and per-seek round-trips into the sync trait; the
  blocking-inline spike shows worker starvation/deadlock. Keep as fallback
  only if async churn proves larger than estimated; the spike shows it
  should not be needed.
- **Garage as the test backend** — pullable (`dxflrs/garage:v2.1.0`), but
  per upstream docs it does not support bucket versioning (planned 2027)
  and conditional writes are unsupported (issue #1052). It cannot test
  Slices 3/5's version/conditional paths. Considered and ruled out for
  the integration gate (not measured, on upstream status alone).

## Consequences

- Slices 1–6 are transcription of D1–D6 + the interface above; Slices 3
  and 5 carry explicit runtime capability probes (conditional PUT,
  `version_id`) with head+hash fallback — never assume any
  S3-compatible backend on either point (MinIO/AWS/R2 differ; SeaweedFS
  measurements above are one data point).
- The `s3` feature gate is load-bearing: default builds must stay
  offline/`cargo test --offline`-green and binary-unchanged; `--features s3`
  must re-measure the binary delta and `cargo deny`/`audit` in Slice 2.
- `implementation-plan.md` pointers (line 26 table row + Phase 5 item 4)
  are updated to this ADR; the plan's separate "§14 item 4" wording refers
  to numbering that no longer holds (current §14 item 4 is the Frontend
  decision and is untouched) — flagged here rather than silently
  renumbered.
- No production code, no migration, no config, no compose service changes
  in this slice. No `docs/STATUS.md` entry (nothing shipped).

## Appendix: exact spike commands + minimal evidence code

Scratch work lived only in `/tmp` (`s3-sdk-bench`, `s3-bin-ab`,
`s3-minio-spike`, `s3-ver-spike`, `s3-async-spike`) and
`CARGO_TARGET_DIR`s on `/home/opencode` (never committed). `ls -la`
binary evidence (§ Binary-size) and the audit JSON
(`vulnerabilities.count 0`, `warnings {}`) are quoted above. Docker
commands (exact):

```
# plan's MinIO target (fails — see deviation note)
docker run --rm minio/minio:latest --help
# AIStor successor (pulls; S3 denied without licence — see deviation note)
docker run -d --name s3-spike-minio -p 19000:9000 -e MINIO_ROOT_USER=minioadmin -e MINIO_ROOT_PASSWORD=minioadmin123 quay.io/minio/aistor/minio:latest server /data
# workaround backend actually measured
docker run -d --name s3-spike-swfs -p 18333:8333 chrislusf/seaweedfs:latest server -s3 -dir /data -volume.max=100
docker stop s3-spike-swfs && docker rm s3-spike-swfs   # after measurements; no containers left running
```

SDK calls were the standard `aws-sdk-s3 1.167.0` fluent builders
(`create_bucket`, `put_bucket_versioning`, `put_object().if_none_match("*")`,
`head_object`, `get_object().presigned(...)`, `create_multipart_upload` /
`upload_part` / `complete_multipart_upload`, `list_object_versions`) with
`endpoint_url http://127.0.0.1:18333`, `force_path_style(true)`,
`region us-east-1`, static `test`/`test` credentials; raw checks used
anonymous `curl -I/-r` (headers) — outputs in the table above.

Minimal async-spike core (pattern representatives; full scratch file was
deleted after measurement; outputs pasted in § Async seam):

```rust
async fn async_roundtrip(addr: std::net::SocketAddr) -> String {
    let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
    s.write_all(b"ping").await.unwrap();
    let mut buf = [0u8; 4];
    s.read_exact(&mut buf).await.unwrap();
    String::from_utf8(buf.to_vec()).unwrap()
}
fn sync_roundtrip_blocking(addr: std::net::SocketAddr) -> String {
    let mut s = std::net::TcpStream::connect(addr).unwrap();
    s.write_all(b"ping").unwrap();
    let mut buf = [0u8; 4];
    s.read_exact(&mut buf).unwrap();
    String::from_utf8(buf.to_vec()).unwrap()
}
// (a) async_roundtrip(addr).await                       -- recommended
// (b) sync_roundtrip_blocking(addr)                     -- forbidden inline (starves)
// (c1) spawn_blocking(move || sync_roundtrip_blocking(addr)).await
// (c2) block_in_place(|| sync_roundtrip_blocking(addr))  -- multi_thread only
// (c3) dedicated std::thread + mpsc channel             -- unnecessary
// Handle::block_on(...) inside a runtime -> panics (verified)
```
