# E2E (Playwright)

Critical-path UI tests against a real scratch server (no mocks).
One spec file per path, Chromium headless shell only, serial (`workers: 1`).

## Run

From the repo root, on this box (non-login shell, so export first):

```sh
export PATH="$HOME/.local/bin:$PATH"
export LD_LIBRARY_PATH="$HOME/.local/debroot/usr/lib/x86_64-linux-gnu"
node --version  # v22.24.0 here (not v26); @playwright/test 1.66 needs >=20
npm --prefix frontend ci
npm --prefix frontend run test:e2e
```

`test:e2e` = `npm run build` (tsc + vite) + `cargo build -p lgl-server
-p lgl-cli` (the server embeds `frontend/dist` at compile time) +
`npx playwright test`. `npx playwright test` alone also works once the
frontend + server are built (Playwright's `webServer` then boots
`e2e/boot.mjs`).

Env vars: `E2E_PORT` (default `18123`), `E2E_BASE_URL` (default
derived from `E2E_PORT`), `E2E_KEEP_DATA=1` to keep the scratch dir
for post-mortem (default: removed on shutdown). Browsers are reused
from `~/.cache/ms-playwright` (chromium rev 1259 matches
@playwright/test 1.66); no `playwright install` needed on this box.
If launching fails with "Executable doesn't exist", run
`npx playwright install chromium` (headless shell included).

## Seeded server

`e2e/boot.mjs` seeds fresh per run under `os.tmpdir()` (`mkdtemp`),
the `lgl-e2e` way — nothing else. Data dir is random per run; the
layout below is fixed:

- Users: `alice` admin (`alicepw12345`), `bob` (`bobpw1234567`).
- Collections (CLI `collection-add`, both `managed`): `e2e-main`
  (scanned) and `e2e-dst` (empty move destination). `bob` granted
  `read` on `e2e-main` via `lgl share add`.
- Books (5 EPUBs via `scripts/make-epub.py`, scanned with
  `lgl scan --enqueue` + `lgl worker run --until-idle` so the Jobs
  view has a finished `scan_collection` job before serve):
  `Bulk Alpha E2E` / `Bulk Beta E2E` (author `E2E Bulk Author`),
  `Move Target E2E`, `Shelf Target E2E`, `Provider Target E2E` —
  all in `e2e-main`.
- Server config is `bind_addr = "127.0.0.1:<E2E_PORT>"` +
  `data_dir = <scratch>/data`; the server's background worker
  (5s poll) completes move jobs, matching the UI's 5s job poll.

Specs are independent: each uses dedicated books/users/shelves and
unique random suffixes (`e2e/helpers.ts`), asserting via explicit
`expect` waits (no `waitForTimeout`). Order does not matter; serial
execution only avoids shared-server contention.

## Specs

| File | Proves |
|---|---|
| `login.spec.ts` | Happy login lands on Library; wrong password stays on `/login` with `Invalid credentials.` |
| `library-bulk-edit.spec.ts` | Search + select both bulk books + bulk edit (unique tag) applies to both (re-search finds both) |
| `provider-match.spec.ts` | "Match metadata" panel: apply picked fields (first suggestion wins per field) with re-render banner, 502 `provider_unavailable` retry, empty-list copy, PATCH-failure keep-picks (candidates GET browser-stubbed, PATCH real) |
| `move-copy.spec.ts` | Copy via the shared move panel queues (`Move queued (job N)`) then `Moved 1 book to "e2e-dst".` |
| `shelves.spec.ts` | Create uniquely-named shelf + assign via library bulk bar + book on shelf detail |
| `users-admin.spec.ts` | Admin creates unique user, revokes its session (cookie then lands on `/login`), disables it |
| `jobs.spec.ts` | Jobs view lists the seeded `scan_collection` job as `done` with summary `e2e-main`; non-admin bob gets the Jobs nav link + view but an empty list (the seeded CLI job's NULL initiator is admin-only) |
| `sse-visibility.spec.ts` | Hidden tab closes the SSE stream; visible reconnect resends `Last-Event-ID` and the server replays the gap event (plus a mocked-fetch pass for close-before-open / single-stream / rapid toggles) |
| `sse-consume.spec.ts` | Two contexts: admin edits a book title in context B (API); context A repaints with the new title without a reload, preserving a bulk selection; an open bulk-edit panel (draft intact) defers the repaint until Cancel flushes it |
| `reader-view.spec.ts` | Book detail "Read" link → reader in a `sandbox="allow-scripts"`-only iframe: placeholder with stubbed content GET (title/MIME/byte count), the 404 "Book not found" path, isolated mode rendering epub.js TOC/title from real server bytes, content `Range` 206/416/200 via the real server, and a graceful error for an unreadable EPUB |
| `library-phase2.spec.ts` | Library: bulk bar hidden at 0 / visible on select / hidden after Clear (780px); session selection across page-size + layout re-renders; facet chip add/remove with text+chip AND semantics; "English"/"Undetermined" display names (incl. a patched `und` book); pressed-segment computed background + page-size select; screenshots to `test-results/phase2-*.png` |
| `book-detail-phase3.spec.ts` | Book detail: single-file header Read navigates to the reader; multi-file Read opens the picker and the chosen file navigates (detail GET stub-widened to 2 files - seeds are single-file and merging would destroy shared fixtures); sticky header (computed position/top) + no Title row in the meta dl + one Source/Your ratings group + short Files actions with nowrap size; >100 selection disables Add/Edit/Move with the cap note (list GET stubbed to 101 books on one page - paging to page 2 is impossible in that stub); screenshots at 1280/780 with Read above the fold + rail-vs-stacked geometry and heights JSON (screenshots to `test-results/phase3-*.png`) |
| `admin-health-phase4.spec.ts` | Admin & health: job state badges + relative times + sticky Actions + in-container table scroll; no page overflow on Users/Jobs at 780px; labeled create form + role/status badges + relative created + reset disclosure hidden until toggled; collections table-above-form (bounding-box order) + labels + descriptive mode options (table shows the managed seed); duplicates title-first heading + hash detail (group payload stubbed); missing collection link + Rescan + inline scan banner (row stubbed); pagination Next/Previous actually paging over 3 stub-widened pages (the `h()` disabled fix); topbar fit at 780/1000 via the measured 1120px Menu breakpoint |
| `shelves-login-reader-phase5.spec.ts` | Login, shelves, and reader: login submit above the fold at 1280x800 with form-left/hero-right geometry; shelf detail with Add-a-book above contents (bounding-box order), empty shelf with no layout toggle + empty-state action, Delete behind Shelf settings with the inline confirm; reader sub-header (Back + title, no switcher for one file), friendly fallback (no MIME/bytes), multi-file switcher via a stub-widened detail payload |
| `library-phase6.spec.ts` | Continue Reading + per-collection Library filter: rail hidden when empty; stubbed reading list renders above the search bar with the file deep-link (`/reader/{uuid}?file=7`); collection row name links to `/books?collection=<name>`; the filter banner names the collection with a clear button; the filter persists through a search submit |
| `nav-shell.spec.ts` | Grouped nav labels (Browse / Organize / Admin) on Library; Users/Jobs hidden for non-admin bob, visible for admin alice; user dropdown opens, Log out reachable, Escape + click-outside close it; at 390px the "Menu" button opens the full grouped nav panel with no horizontal scroll (screenshots to `test-results/phase1-library-*.png`) |
| `upload.spec.ts` | Upload UI: writer (alice) uploads a real EPUB via the Library dialog (imported + View-book link + `Uploaded 1 book.` banner, book searchable), Escape closes with focus back on Upload, re-upload → "already in library" with no duplicate, read-only bob sees the disabled Upload with the wrapper `title="read-only user"` + `aria-describedby` and no dialog, invalid `.epub` fails per-file with the server detail, multi-file (bad first) uploads sequentially and both files are reported, CDP-throttled upload shows byte progress (intermediate percent, 100% recorded before "imported"), cancel mid-upload → "cancelled" (not "failed") with the queue stopped, and stubbed error parity (problem+json detail verbatim, network abort → "could not reach the server", 401 → login) |
| `edit.spec.ts` | Book edit form: author widget starts with one row, grows via "+ Add additional author(s)" (each extra row removable), and saving persists both authors in the re-rendered detail; the seeded single author is restored via PATCH afterwards |
| `library-grouped.spec.ts` | Grouped-by-author grid ("By author" layout): one row per author with the author's books as cards; an author header opens the plain grid filtered to that author with a banner whose button returns to the grouped view; inverted names are one group sorted by surname, multi-author books appear in each row, no-author books in Unknown |
| `progress-sync.spec.ts` | Progress sync (`GET`/`PUT /api/v1/books/{uuid}/progress`, KOReader/Kobo-compatible): set → reload → restored, cross-user isolation (bob never sees alice's row), invalid percent / foreign file → 400, book-detail display + per-user rating UI, and the epub.js reader reporting position back + restoring it on reopen |
| `scans.spec.ts` | Scans view: a stranded scan lock (seeded by direct DB `scanner_state` update) shows as Running in Admin → Scans, and an admin can release it from there; the row then reads Idle |
| `search-ui.spec.ts` | Search page (`/search`, `GET /api/v1/search/text`): writer and reader text search with hit linking to the book, semantic mode degrading honestly when embeddings are off, deep-link `q` + `mode` auto-running, snippet XSS (only `<b>` renders as markup), pagination over stubbed results, zero-result/empty-query behaviour, server 400 surfacing verbatim, and Browse nav gaining Search with `aria-current` |
| `shelf-sse.spec.ts` | Shelf SSE: a shelf created in one tab repaints the shelf list of another tab of the same user live, and a book filed into it repaints the shelf detail — no reload; a third tab as another user receives no events (shelves are own-only) |
| `suggestions.spec.ts` | Merge suggestions (suggest-only): seed two same-title+author books via browser upload, refresh (the `suggest_merges` job, drained by the server 5s poll), see the group + banner + reason/confidence, then dismiss and prove it is gone and regeneration never resurrects it |
| `uploads.spec.ts` | Managed uploads API + watched import folder: API upload happy path, dedupe, bad type; watched-folder import appears without an upload |

Merge/Edit/Move now live behind the bulk-bar "Actions" menu (`menuitem` roles), so specs open Actions first (library-bulk-edit, move-copy, sse-consume); card progress is a `progressbar` role, not text (progress-sync). Book-detail Read/Download are short buttons now (filename lives in the File cell), so specs scope the header primary to `.book-detail-header` (`link` "Read" exact) instead of the old `Read <filename>` links (reader-view, progress-sync).

Selectors are `getByRole`/`getByLabel`/`getByText` against the
existing markup (every input already carries an `aria-label` or a
`label for=` association) — no `data-testid` was needed and none
were added.

Headless Chromium on this box cannot truly hide a tab (every page
reports `visible`, even with `bringToFront` / CDP lifecycle states),
so `sse-visibility.spec.ts` overrides `document.hidden` and
dispatches the real `visibilitychange` event to drive the real
close/reconnect/replay path; only the browser visibility flip is
simulated.

`test-results/` and `playwright-report/` are gitignored. Do not
commit them.
