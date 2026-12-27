# lgl-s3 — S3 object-store client

ADR-0004 shipped: the async [`ObjectStore`] trait over `aws-sdk-s3`, the
production [`S3ObjectStore`] client, and the in-memory
[`FakeObjectStore`] fake for hermetic tests. Local collection access
stays on `SecureCollectionFs`; this crate is its S3 counterpart
(scanner enumeration, downloads, uploads, and physical move/copy all
`await` the same operations: `list`, `stat`, `get_range`, `put`,
`put_if_absent`, `delete` — plus `presign_get` for short-lived URLs).

Only linked with the `s3` cargo feature on `lgl-server` and `lgl-cli`
(embeddings precedent), and inside the crate the aws tree compiles
only with the `client` feature:

```sh
cargo build -p lgl-server -p lgl-cli --features s3
cargo test -p lgl-s3    # fake tests only; no network needed
cargo test -p lgl-s3 --features client
```

Default builds contain no aws/smithy tree and
`cargo test --offline` keeps working.

Shipped targets (config only): AWS S3 (virtual-hosted default)
and Cloudflare R2 (`endpoint_url` + `region = "auto"`).
Credentials are env-only (standard AWS chain + `LGL_S3_*`), never
in config/DB/logs. Presigned downloads are opt-in
(`presigned_downloads`); the default proxies bytes through the server.

## SeaweedFS capability test (opt-in, off by default)

The `seaweedfs_capability_probe` and `seaweedfs_presign_get_shape`
integration tests run only with `LGL_TEST_S3=1` set (default unset —
CI/offline stays green). They do a trait round-trip (put/stat/get/list/
delete) and record conditional-PUT (`If-None-Match: *`) + version-id
outcomes against the digest-pinned backend (re-verify the digest when
you pull — `latest` drifts):

```sh
docker run -d --name lgl-s3-test -p 18333:8333 \
  chrislusf/seaweedfs@sha256:99e4fa17c0e5e449e75faa67957a6216b4c342f9c5ab868474c25d5f028c3aef \
  server -s3 -dir /data -volume.max=100
AWS_ACCESS_KEY_ID=test AWS_SECRET_ACCESS_KEY=test \
  LGL_TEST_S3=1 cargo test -p lgl-s3 --features client -- seaweedfs --nocapture
docker stop lgl-s3-test && docker rm lgl-s3-test
```

Outcomes are recorded data only. Point `LGL_TEST_S3_ENDPOINT` at a
non-default endpoint if needed.
