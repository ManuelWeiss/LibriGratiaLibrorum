# Libri gratia librorum — web UI (frontend)

A small embedded SPA: vanilla TypeScript + Vite, zero runtime dependencies
keep the bundle minimal and auditable, and the History-API router needs no
framework runtime. The server serves `index.html` for every non-`/api/*`
path, so client routes work on refresh and deep links. Design tokens
live in [DESIGN.md](../../DESIGN.md); the component rules there are
normative for this UI.

## What it renders (`frontend/src/main.ts` routes)

- `/login` — session-cookie login (401 anywhere → clean re-login).
- `/` and `/books` (Library) — grid/list browsing, metadata search bar,
  facets, bulk actions, upload dialog (sequential multipart with byte-level
  progress and cancel).
- `/search` — full-text body search (`GET /api/v1/search/text`) with
  Full-text / Semantic / Hybrid modes.
- `/books/:uuid` (book detail) — metadata, files + downloads, cover,
  reading progress, shelves, move/copy, match metadata, edit metadata.
- `/reader/:uuid` — in-browser reader, loaded via `epubjs` from the
  isolated reader origin (see `docs/deployment.md`).
- `/collections`, `/shelves` + `/shelves/:uuid`, `/missing`,
  `/duplicates`, `/suggestions` — organize views with the same page-head
  component and empty-state pattern.
- `/users`, `/jobs`, `/scans` — admin views (the server re-checks
  authorization on every route regardless of nav links).
- One authenticated SSE stream (`GET /api/v1/events`) lives for the whole
  session and debounces view re-fetches on events.

Views are `frontend/src/views/*.ts`; API access, guards, and errors are
`frontend/src/api*.ts`, auth in `frontend/src/auth.ts`, chrome in
`frontend/src/ui.ts` and `frontend/src/style.css`.

## Build (exact two-step)

```sh
npm --prefix frontend ci
npm --prefix frontend run build
```

Then rebuild the server so `rust-embed` picks up the new `frontend/dist`:

```sh
cargo build
```

- `npm run build` = `tsc --noEmit && vite build` (typecheck + bundle).
- `npm run typecheck` = `tsc --noEmit` only.
- `npm run dev` = Vite dev server with `/api`, `/healthz`, `/readyz`
  proxied to `http://127.0.0.1:8080` (run `lgl-server` alongside).

## Clean-checkout `cargo build`

`cargo build` never needs Node. `crates/server/build.rs` only ensures
`frontend/dist/index.html` exists: when `dist/` is missing (fresh
checkout, no frontend build yet) it copies the placeholder page from
`frontend/placeholder/` and prints a `cargo:warning` telling you to run
the two steps above. The placeholder keeps the Rust build and its tests
green with no toolchain beyond Cargo; serving returns the placeholder
page until you run the build. `frontend/dist/` is git-ignored; the
placeholder sources in `frontend/placeholder/` are committed.

## Security

- Boundary validation: every JSON response is checked with a type
  guard (`src/api.ts`) before use; unknown/extra fields are tolerated,
  wrong shapes fail closed.
- Escape by default: rendering uses `textContent`/text nodes only —
  no `innerHTML`, no HTML rendering of book content (descriptions are
  pre-sanitised server-side and still shown as text).
- CSP-compatible: production `index.html` has no inline scripts or
  styles (external module + stylesheet only), no `eval`/`new Function`.
- Session cookie only: the `lgl_session` HttpOnly cookie is the sole
  credential — no tokens in `localStorage`/`sessionStorage`, no
  `Authorization` header from the browser. Client state is in-memory
  and re-fetched (`GET /api/v1/auth/me`) on every load.
- 401 anywhere → clean re-login with a safe `?next=` target.
