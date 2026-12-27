# Libri gratia librorum — contributor guide

Rust workspace (edition 2024, `unsafe_code = forbid` everywhere). New
dependencies go through the workspace `Cargo.toml`, never a bare crate
version. Architecture and module layout: [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

## Build and test

```sh
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cd frontend && npm run build          # before cargo build: dist is embedded
npm --prefix frontend run test:e2e     # e2e (builds frontend + binaries)
```

After changing any route, DTO, or `#[utoipa::path]`, regenerate the spec
with `LGL_WRITE_SPEC=1 cargo test -p lgl-server spec_export` (CI fails on drift).

## Security invariants

Load-bearing — breaking these is a bug, not a refactor.

- Invisible and nonexistent are IDENTICAL: 404 `not_found`, never 403.
- Failed auth is identical for every reason: 401 `unauthenticated`
  (login failures identical for unknown user / wrong password / disabled).
- Authorization is enforced in SQL (`EXISTS` over `collection_access`);
  counts/facets are computed AFTER filtering.
- Never log secrets, tokens, password hashes, or `Authorization`
  contents. Bearer takes precedence over the session cookie; malformed
  fails closed to 401.
- Server-derived `Content-Disposition`, MIME sniffed from content
  (never the extension), `nosniff`. Stream downloads from the opened fd.

Full text: [docs/security-model.md](docs/security-model.md). Ambiguous
requirement → stricter option.

## Tests

Tests live in `src/<name>_tests.rs` declared as `#[cfg(test)] mod
<name>_tests;` in `main.rs` — never an inline `mod tests` over 20 lines;
production files hold no test code. Contract tests follow the same rule
(`contract_*_tests.rs` + `contract_client`/`spec`/`fixtures`/`cases`).

## Change discipline

Verify by running things (suite, scripted curl), not eyeballing bytes;
reuse the alice/bob two-user fixtures and storage repos where they fit.
Split modules by cohesive responsibility, not line count.
