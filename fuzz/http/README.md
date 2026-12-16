# HTTP API fuzzing (Schemathesis)

Continuous API fuzzing of the running `lgl-server` driven by the
checked-in canonical spec `docs/openapi.json` (the same document
served at `GET /openapi.json`). Surfaces unhandled 500s, panics,
and contract violations from malformed/hostile inputs.

## Prerequisites

* Rust (stable) + the workspace built (`cargo build`).
* Python 3.13 with pip (the image has no pip/ensurepip):
  ```sh
  curl -sS https://bootstrap.pypa.io/get-pip.py -o /tmp/opencode/get-pip.py
  python3 /tmp/opencode/get-pip.py --user --break-system-packages
  pip install --break-system-packages -r fuzz/http/requirements.txt
  ```
* Verify: `schemathesis --version` (4.36.2), `rustc --version`.

## Run

```sh
python3 -m pytest fuzz/http/test_schemathesis.py -v
```

Each test boots the real `lgl-server` binary against an isolated
temp DB + throwaway collection dirs (never the dev DB `./data`):

* Users admin/alice/bob via `lgl user add --password-stdin`
  (first user admin, mirroring `test_library.rs`), collections
  `fuzz-lib` (readonly, 3 seeded EPUBs via `scripts/make-epub.py`
  + scan) and `fuzz-managed` (managed, for uploads), shares
  alice `write` / bob `read`, bearer tokens via `lgl token mint`
  (alice read+write, bob read, admin read+write).
* Five phases, each a fresh server (fresh login rate limiter +
  fresh DB, so fuzz mutations cannot poison the next phase):
  alice bearer, bob bearer, alice session cookie (covers the
  session-only `/auth/tokens` routes), admin bearer (covers the
  admin 403-before-validation path as alice/bob), unauthenticated.
* One `schemathesis run` per phase:
  ```sh
  schemathesis --config-file fuzz/http/schemathesis.toml run \
    docs/openapi.json -u http://127.0.0.1:<port> \
    --seed 42 --max-examples 50 --workers 4 \
    --phases examples,fuzzing \
    --exclude-path-regex /api/v1/events \
    --header "Authorization: Bearer <token>"
  ```
  Seed is fixed at **42** (deterministic replay); max-examples
  is bounded at **50 per operation** (~1.2k cases per phase,
  thousands across the suite). Checks are the Schemathesis
  defaults (`status_code_conformance`, `response_schema_conformance`,
  `not_a_server_error`, …); exit code is nonzero on any failure.
  `GET /api/v1/events` (SSE) is excluded: the stream never
  terminates, so request/response fuzzing cannot exercise it —
  it is covered by the Rust `sse_*` tests instead.

Manual equivalent (after seeding + booting as above, e.g. via
the pytest fixture or by hand with `lgl` + `lgl-server`):

```sh
# boot: LGL_DATA_DIR=<tmp>/data LGL_BIND_ADDR=127.0.0.1:18099 ./target/debug/lgl-server
schemathesis --config-file fuzz/http/schemathesis.toml run \
  docs/openapi.json -u http://127.0.0.1:18099 \
  --seed 42 --max-examples 50 --workers 4 \
  --phases examples,fuzzing \
  --exclude-path-regex /api/v1/events \
  --header "Authorization: Bearer <minted token>" \
  --report ndjson --report-ndjson-path /tmp/report.ndjson
```

## Failing cases (replay)

* Schemathesis stores every failure with a test-case ID in the
  NDJSON report (`report.ndjson` under `tmp_path` for pytest,
  or the `--report-ndjson-path` you pass by hand) and prints a
  `curl` reproducer. Replay one case:
  ```sh
  schemathesis replay <ndjson> --test-case-id <ID>
  ```
  or re-run the whole seed: seed 42 + the same auth header +
  `--max-examples 50` reproduces the exact same case set.
* Deterministic Rust replays live in
  `crates/server/src/contract_schemathesis_tests.rs`
  (`cargo test -p lgl-server contract_schemathesis`): one test
  per ST202 input, asserting the plan-intended 400/422. That
  file is the committed regression corpus (preferred over
  cassettes); `fuzz/http/replays/` holds the baseline NDJSON
  excerpt for human inspection.
* Per-operation 400/422 allowances for the over-strict
  `positive_data_acceptance` check are documented in
  `fuzz/http/schemathesis.toml` (each entry names its Rust
  replay). No 500/panic and no response-schema drift were found:
  every ST202 is the server correctly rejecting a boundary
  value the spec under-constrains, or a business-rule 422 for
  an invisible id. The one real spec fix was
  `GET /api/v1/search?q` `required: false → true` (the
  annotation disagreed with its own description + handler);
  regenerate with
  `LGL_WRITE_SPEC=1 cargo test -p lgl-server spec_export`.

## Limits (pre-declared, plan-intended)

* Machine-owned data (scanned metadata) is normalized (strip
  controls + truncate); human-typed input is rejected 400.
* `username`/`password` are 64 chars max (identical 401 either
  way; oversized answers 401 before the limiter/dummy-verify).
* Invisible == nonexistent (identical 404, never 403);
  bulk/merge/shelf-batch invisible is the generic 422.
* Login limiter (5 failures/60s per IP + account) means the
  `/auth/login` fuzz cases after the first few are 429
  (declared). Bearer/cookie requests never touch the limiter.

## Not in scope

* `GET /api/v1/events` (SSE): see above.
* `fuzz/` libFuzzer targets for the EPUB/MOBI parsers live
  directly in `fuzz/` (see `fuzz/README.md`); CI wiring for the
  Python suite is intentionally absent (workflow-file change,
  out of scope).
