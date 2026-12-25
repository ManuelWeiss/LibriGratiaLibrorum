# lgl-s3 — S3 object-store client

ADR-0004, Slices 2+: the async [`ObjectStore`] trait (D2-A) over
`aws-sdk-s3`, plus the in-memory [`FakeObjectStore`] fake for
hermetic tests (Slices 3–5). No user-visible behaviour of its own.

Only linked with the `s3` cargo feature (D6 — embeddings
precedent), on `lgl-server` and `lgl-cli`:

```sh
cargo build -p lgl-server --features s3
cargo test -p lgl-s3    # fake tests only; no network needed
```

Default builds contain no aws/smithy tree and
`cargo test --offline` keeps working.

Shipped targets (config only): AWS S3 (virtual-hosted default)
and Cloudflare R2 (`endpoint_url` + `region = "auto"`).
Credentials are env-only (standard AWS chain + `LGL_S3_*`), never
in config/DB/logs.

## SeaweedFS capability test (opt-in, off by default)

The `seaweedfs_capability_probe` integration test runs only with
`LGL_TEST_S3=1` set (default unset — CI/offline stays green). It
does a trait round-trip (put/stat/get/list/delete) and records
conditional-PUT (`If-None-Match: *`) + version-id outcomes against
the digest-pinned backend (re-verify the digest when you pull —
`latest` drifts):

```sh
docker run -d --name lgl-s3-test -p 18333:8333 \
  chrislusf/seaweedfs@sha256:99e4fa17c0e5e449e75faa67957a6216b4c342f9c5ab868474c25d5f028c3aef \
  server -s3 -dir /data -volume.max=100
AWS_ACCESS_KEY_ID=test AWS_SECRET_ACCESS_KEY=test \
  LGL_TEST_S3=1 cargo test -p lgl-s3 -- seaweedfs --nocapture
docker stop lgl-s3-test && docker rm lgl-s3-test
```

Outcomes are recorded data only: runtime capability probes (and
their fallbacks) belong to Slices 3/5. Point
`LGL_TEST_S3_ENDPOINT` at a non-default endpoint if needed.
