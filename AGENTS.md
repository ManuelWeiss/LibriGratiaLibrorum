# Libri gratia librorum — agent instructions

Rust workspace (edition 2024, `unsafe_code = forbid` everywhere).
New dependencies go through the workspace `Cargo.toml`, never a bare
crate version. Read `docs/implementation-plan.md` §7 (authz matrix),
§8 (headers/logging), §11 (lifecycle) before touching the server.

## Non-negotiable workflow

- Work ONLY on the branch named in your task (`opencode/<task>`).
  NEVER touch, merge into, or push `main`. The orchestrator merges.
- Commit + push ONLY your task branch. Set git identity
  (`git config user.name/user.email`) so commits are attributable.
- Housekeeping is your job when asked (`/housekeeping`): sync `main`,
  `git fetch --prune`, delete merged task branches locally + on origin
  after verifying `git branch --merged main`. Never delete a branch
  that is not merged.

## Acceptance gates (every task, no exceptions)

Follow the `lgl-gates` skill. In short:

```sh
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

All three must be green, plus the manual live check from the
`lgl-e2e` skill where your task changes runtime behavior.

## Security invariants (plan §7)

- Invisible and nonexistent are IDENTICAL: 404 `not_found`, never 403.
- Failed auth is identical for every reason: 401 `unauthenticated`
  (login failures: identical shape for unknown user / wrong password /
  disabled; use the dummy-verify path).
- Authorization is enforced in SQL (`EXISTS` over
  `collection_access`), counts/facets computed AFTER filtering.
- Never log secrets, tokens, password hashes, or `Authorization`
  contents. `Authorization: Bearer` takes precedence over the session
  cookie; malformed fails closed to 401.
- Server-derived `Content-Disposition`, MIME sniffed from content
  (never the extension), `nosniff`. Stream downloads from the opened
  fd; if stat changed since open, serve the opened snapshot.
- If a plan requirement is ambiguous, choose the stricter security
  option and note it in your report.

## Work efficiently

- Verify by RUNNING things (test suite, scripted curl), not by
  eyeballing artifact bytes. Never hand-inspect PNG/EPUB/zip bytes —
  reuse the repo's existing fixtures and format parsers as ground
  truth, and write assertions instead of opening binaries.
- Reuse existing test fixtures (two-user alice/bob style) and storage
  repos (`visible_*`, outbox) — do not reinvent them.
- One scripted pass for manual demos (login → … → logout), paste
  outputs, done. No iterative pixel-sniffing.

## Module layout (`crates/server/src`, since `opencode/split-server`)

- **File size guideline (~250 lines, NOT a hard limit):** split
  by cohesive area (one module = one responsibility), not by line
  count. A focused module that reads better whole may exceed 250
  lines — prefer that over fragmenting it into splinters
  (`rows`/`rows2`, a dozen `tx_*`/`exec_*` shards). Never split just
  to satisfy a number; never keep a giant file just because it
  "works". Justify any file over ~400 lines in the final report.
- **Test placement:** tests live in `src/<name>_tests.rs` files,
  declared as `#[cfg(test)] mod <name>_tests;` in `main.rs`. Never an
  inline `#[cfg(test)] mod tests` block over 20 lines, and production
  files hold no test code. Contract tests follow the same rule
  (`contract_*_tests.rs` + `contract_client/spec/fixtures/cases`
  support). Shared router-test helpers live in `test_support.rs` /
  `test_extra.rs` / `test_build.rs` and the `test_library/files/
  matrix.rs` fixture builders.
- **Production split:** `app.rs` is a thin router (`build_router` +
  `/openapi.json` + 404/405 wiring); the spec is `doc.rs` (`ApiDoc`);
  errors are `errors.rs` (`application/problem+json` + pagination);
  shared state/rate-limiting is `state.rs`; auth is `session.rs`
  (cookie/bearer + `authenticated_user`) + `auth.rs` (login/logout/me);
  DTOs are `dto_auth/books/search/shelves/edit.rs`; handlers are by
  domain (`health`, `collections`, `books`, `book_detail`,
  `download`, `cover`, `search`, `listings`, `shelves`, `shelf_books`,
  `edit`, `bulk_edit`, `merge` + `merge_load/resolve/relations`,
  `split`, `opds` + `opds_feeds/acquisition`, `events` +
  `events_filter`, `frontend`, `config`). `pub(crate)` visibility is
  widened only where cross-module use requires it.

## Final report (required)

Commit hash, per-crate test counts, pasted curl/drill outputs, and
the next slice. Update `docs/STATUS.md` in place (same section format
+ counts) unless told otherwise.
