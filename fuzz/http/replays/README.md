# Replay corpus

The committed regression corpus is the Rust file
`crates/server/src/contract_schemathesis_tests.rs` (17
deterministic replays, one per ST202 input from the baseline
seed-42 run). The NDJSON/HAR artifacts below are excerpts for
human inspection only; the Rust suite is what `cargo test`
enforces.

Baseline (seed 42, `--max-examples 50`, alice bearer, fresh
pilot DB):

* 1,167–1,183 cases generated per phase (54/55 operations,
  SSE excluded), 16 (alice) / 18 (admin) unique ST202 failures,
  zero `not_a_server_error` (no 500/panic), zero
  `response_schema_conformance` (no response drift), unauthenticated
  225 cases clean.
* Every ST202 input is replayed in
  `contract_schemathesis_tests.rs` as 400 `invalid_input` or 422
  (business rule). Full request bodies are in the pytest
  `tmp_path/report.ndjson`; regenerate with the README
  commands and replay any case by ID (`schemathesis replay`).
