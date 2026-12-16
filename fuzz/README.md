# Parser fuzz targets (libFuzzer)

Coverage-guided follow-on to the proptest hostile-input round in
`crates/formats/src/fuzz_tests.rs`. Two targets only:

* `epub` — `EpubHandler::{probe, extract_metadata, extract_cover, read_toc}`
* `mobi` — `MobiHandler::{probe, extract_metadata, extract_cover, read_toc}`

All under `ParseLimits::default()`; hostile inputs must never
panic (every `Result` is accepted).

Prereqs (bounded groundwork, not wired into CI):

```sh
rustup toolchain install nightly
cargo install cargo-fuzz --locked
cargo +nightly fuzz build
cargo +nightly fuzz run epub -- -max_total_time=5
cargo +nightly fuzz run mobi -- -max_total_time=5
```

The two `-max_total_time=5` runs are the deterministic
one-shot smoke step (few seconds each) a future CI job could
run. CI wiring is out of scope for this slice.
