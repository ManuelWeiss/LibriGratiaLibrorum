# LibrisGratiaLibris — read-only web UI (frontend slice 1)

A small embedded SPA over the read-only API (`/api/v1/...`):

- Login (session cookie), library grid/list with search + facets,
  book detail (metadata, files + download links, cover), collections,
  shelves (list/create/add/remove), missing and duplicate views.
- No admin pages, no metadata editing — those are later slices.

**Framework choice (one line):** vanilla TypeScript + Vite — zero runtime
dependencies keep the embedded bundle minimal and auditable, and the
History-API router needs no framework runtime.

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
  proxied to `http://127.0.0.1:8080` (run `libris-server` alongside).

## Clean-checkout `cargo build`

`cargo build` never needs Node. `crates/server/build.rs` only ensures
`frontend/dist/index.html` exists: when `dist/` is missing (fresh
checkout, no frontend build yet) it copies the placeholder page from
`frontend/placeholder/` and prints a `cargo:warning` telling you to run
the two steps above. The placeholder keeps the Rust build and its tests
green with no toolchain beyond Cargo; serving returns the placeholder
page until you run the build. `frontend/dist/` is git-ignored; the
placeholder sources in `frontend/placeholder/` are committed.

## Security (plan §10.2)

- Boundary validation: every JSON response is checked with a type
  guard (`src/api.ts`) before use; unknown/extra fields are tolerated,
  wrong shapes fail closed.
- Escape by default: rendering uses `textContent`/text nodes only —
  no `innerHTML`, no HTML rendering of book content (descriptions are
  pre-sanitised server-side and still shown as text).
- CSP-compatible: production `index.html` has no inline scripts or
  styles (external module + stylesheet only), no `eval`/`new Function`.
- Session cookie only: the `libris_session` HttpOnly cookie is the sole
  credential — no tokens in `localStorage`/`sessionStorage`, no
  `Authorization` header from the browser. Client state is in-memory
  and re-fetched (`GET /api/v1/auth/me`) on every load.
- 401 anywhere → clean re-login with a safe `?next=` target.
