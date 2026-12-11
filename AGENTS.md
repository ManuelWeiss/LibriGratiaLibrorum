# LibrisGratiaLibris — agent instructions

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

Follow the `libris-gates` skill. In short:

```sh
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

All three must be green, plus the manual live check from the
`libris-e2e` skill where your task changes runtime behavior.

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

## Final report (required)

Commit hash, per-crate test counts, pasted curl/drill outputs, and
the next slice. Update `docs/STATUS.md` in place (same section format
+ counts) unless told otherwise.
