---
description: Run the Libri gratia librorum acceptance gates and interpret the results.
---

# lgl-gates

Run all three, in this order. All must pass before any commit or
final report.

```sh
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
jscpd crates frontend/src --silent --min-lines 10 --min-tokens 50 --threshold 5
```

## What green means

- `fmt --check`: silent. If it lists files, run `cargo fmt` once,
  then re-run `--check` to confirm — never commit unformatted code.
- `clippy`: finishes with no warnings. `-D warnings` turns every lint
  into a hard error; fix the cause, do not sprinkle `allow`s (an
  `allow` needs a comment justifying why the lint is wrong here).
- `cargo test --workspace`: every suite `ok`, total `failed = 0`.
  Report the grand total as `passed=<N> failed=0` plus the per-crate
  counts your task touched most.
- `jscpd`: duplication at or under 5% (exit 0). `jscpd` is the native
  Rust binary (`cargo install jscpd`, on PATH on this box). If it
  reports over threshold, refactor the clones it names into shared
  helpers — never silence it with a higher threshold or a bigger
  `--min-lines` without saying so in the report. Test helpers and
  fixtures count too, but consolidation must keep every assertion
  executing (same rule as test moves: move, don't weaken).

## On failure

1. Read the FIRST error only; fix it; re-run that suite.
2. If a test fails that you did not touch, `git stash` your changes
   and re-run it on the clean tree. Pre-existing failure → report it
   as such with the failing assertion quoted; do not "fix" unrelated
   code to make your run green.
3. Never weaken a test (no deleting assertions, no `#[ignore]`)
   to get green — fix the code or escalate in the report.
4. Watch-pattern noise: lines like `0 failed`, dependency names
   (`serde_path_to_error`), or the words "error"/"failed" inside
   passing output are NOT failures. Only a non-zero exit or an
   actual `FAILED`/`panicked` test counts.
