---
description: Build and verify the Libri gratia librorum SPA with Node 26 (no sudo needed).
---

# lgl-frontend

Node 26 is installed on this box WITHOUT sudo (`node`, `npm`, `npx`
on `PATH` via `~/.local/bin`). Never `sudo`, never `apt install
nodejs`. If `node --version` fails, report it — do not reinstall
around it.

Run from `frontend/`:

```sh
node --version   # must be v26.x — report otherwise, do not downgrade around it
npm ci           # clean install from the lockfile — never `npm install` for builds
npm run build    # tsc --noEmit + vite build; must be green before any commit or report
```

## What green means

- `tsc --noEmit`: silent. Fix type errors at the cause — no `as any`
  escapes, no `@ts-ignore` (either needs a comment justifying why
  the type system is wrong here).
- `vite build`: succeeds, `dist/` contains `index.html` + hashed
  assets. The Rust server embeds `dist/` at COMPILE time
  (`crates/server/build.rs`), so after any frontend change the
  binary must be rebuilt (`cargo build -p lgl-server`) or the
  running server still serves the old bundle.

## Rules

- `npm ci`, not `npm install` — the lockfile is the source of truth.
- No new dependencies without asking in the final report first
  (name the package + why; behaviour changes stay a separate slice).
- `frontend/dist/` is gitignored (build artifact); only `frontend/src`,
  `frontend/public`, `package.json`, `package-lock.json`, and
  `vite.config.ts` are committed.
- Frontend tests, if any, live next to the code they cover per the
  repo `AGENTS.md` 250-line cap — same rule as Rust modules.
