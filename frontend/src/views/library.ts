// Library: browse (/api/v1/books) or search (/api/v1/search) with
// facets. Facets come from the search response; clicking one toggles
// it as a removable chip above the results (it never replaces the
// text query). The text query and the active facet chips combine with
// AND semantics: the effective query is `text + facet values` sent as
// one FTS query (`fts_escape` ANDs every term server-side). Author
// and series chips are precise (those columns are indexed); language
// and format chips are best-effort terms, because the FTS index has
// no language/format columns — searching the code ("en") matches
// books whose indexed text carries that token.
//
// Browse-mode facets: API GAP. `listBooks` returns no facet data and
// the search endpoint rejects an empty `q` (400), so no match-all
// facet fetch exists; the facet rail renders in search mode only.
// Facets in browse need a server change (facet support on /books or
// an empty-q match-all) — deliberately out of slice.
// Layouts: grid, list, and by-author (one row per author, see
// `groupByAuthor`). Clicking an author row header filters the normal
// grid to that author (FTS text search; see `pickAuthor`).
//
// Multi-select: checkboxes on cards/rows feed a session-scoped
// selection (a Set that lives for the view session). It survives
// pagination, layout toggles, facet toggles, and live SSE repaints;
// it clears on a new text search, an author pick, the bar's Clear
// button, and successful bulk actions. The sticky bulk bar
// (count + shelf picker + Add + Actions overflow) is hidden at zero
// selection. With selection > 0 it pins to the viewport bottom and
// holds Add-to-shelf (primary) plus an Actions menu
// (Merge / Edit / Move) in the shell's disclosure pattern; the
// Merge/Move forms render as inline panels just above the bar,
// Edit mounts as an overlay dialog on the view host.
// Upload (views/upload.ts): a secondary "Upload" button in the
// page head opens an inline dialog (EPUB/MOBI, sequential
// single-file requests); disabled until a write collection is
// proven, with the "read-only user" tooltip on its wrapper span.
// The batch endpoint is called exactly once for Add (all-or-nothing,
// so the UI reports a single 204 success or the problem detail —
// partial states cannot happen); Merge (≥2 selected) opens a survivor
// picker and calls mergeBooks(uuids, survivor) once — success clears
// the selection with an info banner, errors banner the problem
// detail and keep the selection (no navigation); Edit (≥1 selected)
// opens a field picker and calls bulkEditBook(uuids, patch) once for
// the whole selection — success ("Updated N books.") clears the
// selection and re-renders the page, errors banner the problem
// detail and keep the selection (no navigation); Move (≥1 selected)
// opens the shared move panel (see `views/move.ts`): admin success
// clears + re-renders, failures / non-admin queued keep the selection.

import type { BookDto, ReadingItemDto, SearchResponse } from "../api.js";
import { describeError } from "../api.js";
import type { BookPatch } from "../api_client.js";
import { subscribeSseRefresh } from "../sse_consume.js";
import type { ViewCtx } from "../view.js";
import { clear, coverImg, displayTitle, emptyState, errorBanner, h, infoBanner, joinNames, languageName, link, loading, progressBar, relativeTime, seriesLabel, wireMenu } from "../ui.js";
import { formatPercent } from "./book.js";
import { mountMovePanel } from "./move.js";
import { createUploadControl } from "./upload.js";

const DEFAULT_PAGE_SIZE = 50;
const PAGE_SIZES = [25, 50, 100];

// Frontend mirrors of the server validation caps (same caps as the
// single-book form in `views/book.ts`): plain fields 8192,
// description 65536, ratings 0..=10, relations at most 100 entries.
// The server stays authoritative; a mismatch surfaces as its 400
// `invalid_input` via the error banner.
const BULK_EDIT_FIELD_MAX = 8192;
const BULK_EDIT_DESCRIPTION_MAX = 65536;
const BULK_EDIT_RELATION_MAX_ENTRIES = 100;
const BULK_EDIT_RATING_MIN = 0;
const BULK_EDIT_RATING_MAX = 10;
// Server batch cap (Phase 3 drive-by): the shelf-batch, bulk-edit
// and move endpoints each accept at most 100 uuids (400 above).
// The session selection can exceed that across pages, so the
// bar disables those three surfaces past 100 with a muted note.
// Merge is NOT capped here: the server allows <=20 and its 422
// stays the feedback.
const BATCH_UUID_CAP = 100;

type BulkEditFieldKey =
  | "title"
  | "authors"
  | "publisher"
  | "pubdate"
  | "language"
  | "source_rating"
  | "series"
  | "series_index"
  | "description"
  | "tags";

/** One row of the bulk-edit field picker (see `createBulkEditRow`). */
interface BulkEditRow {
  key: BulkEditFieldKey;
  apply: HTMLInputElement;
  input: HTMLInputElement | HTMLTextAreaElement;
  clearBtn: HTMLButtonElement | null;
  clearing: boolean;
  el: HTMLElement;
}

/** Split a relation field (authors one per line, tags comma-separated). */
function splitBulkList(raw: string, sep: "\n" | ","): string[] {
  return raw.split(sep).map((part) => part.trim()).filter((part) => part !== "");
}

function bulkRelationTooLarge(list: string[]): boolean {
  return list.length > BULK_EDIT_RELATION_MAX_ENTRIES || list.some((entry) => entry.length > BULK_EDIT_FIELD_MAX);
}

interface BulkFieldDef {
  key: BulkEditFieldKey;
  label: string;
  kind: "text" | "number" | "textarea";
  rows?: number;
  maxLength?: number;
  min?: string;
  max?: string;
  step?: string;
  canClear: boolean;
}

// Same fields, labels, and input shapes as the single-book form in
// `views/book.ts` (identifiers stay out, same as slice 1). `title`
// has no Clear: it cannot be cleared (server treats null like absent).
const BULK_EDIT_FIELDS: BulkFieldDef[] = [
  { key: "title", label: "Title", kind: "text", maxLength: BULK_EDIT_FIELD_MAX, canClear: false },
  { key: "authors", label: "Authors (one per line)", kind: "textarea", rows: 3, canClear: true },
  { key: "publisher", label: "Publisher", kind: "text", maxLength: BULK_EDIT_FIELD_MAX, canClear: true },
  { key: "pubdate", label: "Published", kind: "text", maxLength: BULK_EDIT_FIELD_MAX, canClear: true },
  { key: "language", label: "Language", kind: "text", maxLength: BULK_EDIT_FIELD_MAX, canClear: true },
  { key: "source_rating", label: `Rating (${BULK_EDIT_RATING_MIN}–${BULK_EDIT_RATING_MAX})`, kind: "number", min: String(BULK_EDIT_RATING_MIN), max: String(BULK_EDIT_RATING_MAX), step: "1", canClear: true },
  { key: "series", label: "Series", kind: "text", maxLength: BULK_EDIT_FIELD_MAX, canClear: true },
  { key: "series_index", label: "Series index", kind: "number", step: "any", canClear: true },
  { key: "description", label: "Description", kind: "textarea", rows: 5, maxLength: BULK_EDIT_DESCRIPTION_MAX, canClear: true },
  { key: "tags", label: "Tags (comma-separated)", kind: "text", canClear: true },
];

/**
 * One field-picker row: a checkbox-only tick box (unchecked = the
 * key is omitted from the patch, server keeps each book's own
 * value; the accessible name stays `Apply {label}`, the visible
 * word "Apply" is not repeated per row), a label-above-control
 * value input in the 1fr field column, and — except for `title` —
 * a Clear button in the fixed action column. The grid columns are
 * identical on every row (see `.bulk-edit-row` in style.css), so
 * every input shares the same left/right edges. Clear is the
 * per-field affordance for the single form's mapping: while active
 * the input is emptied/disabled and the patch carries an explicit
 * `null` (or `[]` for authors/tags), i.e. clear instead of keep.
 * See the patch builder in `buildBulkBar` for the full mapping.
 */
function createBulkEditRow(def: BulkFieldDef): BulkEditRow {
  const apply = document.createElement("input");
  apply.type = "checkbox";
  apply.setAttribute("aria-label", `Apply ${def.label}`);
  const input: HTMLInputElement | HTMLTextAreaElement =
    def.kind === "textarea" ? document.createElement("textarea") : document.createElement("input");
  if (def.kind === "textarea") {
    (input as HTMLTextAreaElement).rows = def.rows ?? 3;
  } else {
    (input as HTMLInputElement).type = def.kind;
    if (def.min !== undefined) (input as HTMLInputElement).min = def.min;
    if (def.max !== undefined) (input as HTMLInputElement).max = def.max;
    if (def.step !== undefined) (input as HTMLInputElement).step = def.step;
  }
  if (def.maxLength !== undefined) input.maxLength = def.maxLength;
  input.setAttribute("aria-label", def.label);
  // Visible label above the control (DESIGN.md input pattern):
  // the label element points at the input, and the input keeps
  // its exact `aria-label` (which wins the accessible name), so
  // the e2e `getByLabel("{label}")` selectors are unchanged.
  input.id = `bulk-edit-${def.key}`;
  input.disabled = true;
  const clearBtn = def.canClear ? h("button", { type: "button", class: "btn" }, "Clear") : null;
  if (clearBtn) {
    clearBtn.disabled = true;
    clearBtn.setAttribute("aria-label", `Clear ${def.label}`);
    clearBtn.setAttribute("aria-pressed", "false");
  }
  const row: BulkEditRow = { key: def.key, apply, input, clearBtn, clearing: false, el: h("div", {}) };
  apply.addEventListener("change", () => {
    if (!apply.checked) {
      row.clearing = false;
      if (clearBtn) {
        clearBtn.textContent = "Clear";
        clearBtn.setAttribute("aria-pressed", "false");
      }
    }
    input.disabled = !apply.checked || row.clearing;
    if (clearBtn) clearBtn.disabled = !apply.checked;
  });
  clearBtn?.addEventListener("click", () => {
    row.clearing = !row.clearing;
    if (row.clearing) {
      input.value = "";
      input.disabled = true;
      clearBtn.textContent = "Undo clear";
      clearBtn.setAttribute("aria-pressed", "true");
    } else {
      input.disabled = false;
      clearBtn.textContent = "Clear";
      clearBtn.setAttribute("aria-pressed", "false");
    }
  });
  row.el = h(
    "div",
    { class: "bulk-edit-row" },
    h("label", { class: "bulk-edit-check" }, apply),
    h(
      "div",
      { class: "field-row bulk-edit-field" },
      h("label", { class: "field-label", for: input.id }, def.label),
      input,
    ),
    // Always rendered (empty for `title`) so the fixed action
    // column — and therefore every input's right edge — is the
    // same on every row.
    h("div", { class: "bulk-edit-action" }, clearBtn),
  );
  return row;
}

type ViewMode = "grid" | "list" | "authors";

/** Pseudo-author for books with no author (never dropped from grouping). */
const UNKNOWN_AUTHOR = "Unknown author";

/** One author row of the by-author layout (see `groupByAuthor`). */
interface AuthorGroup {
  name: string;
  sort: string;
  books: BookDto[];
}

/**
 * Group one page's books by author: groups ordered by the author's
 * surname-aware `sort` (lowercased; `sort` falls back to `name` when
 * empty, e.g. legacy rows), then by name; books by title within the
 * row. Grouping is by exact stored `name` — "Flanagan, John" is one
 * group, never split on the comma. A multi-author book appears in
 * EACH of its authors' rows; a book with no author lands in the
 * trailing "Unknown author" group (last, not alphabetical).
 *
 * Page-scope v1: grouping covers only the current page's retained
 * items (≤ the page-size from the list/search call that already ran) —
 * no extra per-row fetches. A library larger than one page therefore
 * groups page-by-page; widening to a full-set fetch is a follow-up.
 */
function groupByAuthor(items: BookDto[]): AuthorGroup[] {
  const byAuthor = new Map<string, { sort: string; books: BookDto[] }>();
  const unknown: BookDto[] = [];
  for (const book of items) {
    const authors = book.authors;
    if (authors.length === 0) {
      unknown.push(book);
      continue;
    }
    for (const author of authors) {
      const entry = byAuthor.get(author.name);
      if (entry) entry.books.push(book);
      else byAuthor.set(author.name, { sort: author.sort, books: [book] });
    }
  }
  const groups: AuthorGroup[] = [...byAuthor.entries()].map(([name, entry]) => ({
    name,
    sort: entry.sort,
    books: entry.books,
  }));
  groups.sort((a, b) => {
    const sortA = (a.sort || a.name).toLowerCase();
    const sortB = (b.sort || b.name).toLowerCase();
    const bySort = sortA.localeCompare(sortB);
    if (bySort !== 0) return bySort;
    return a.name.localeCompare(b.name);
  });
  for (const group of groups) {
    group.books.sort((a, b) => displayTitle(a).localeCompare(displayTitle(b)));
  }
  if (unknown.length > 0) {
    unknown.sort((a, b) => displayTitle(a).localeCompare(displayTitle(b)));
    groups.push({ name: UNKNOWN_AUTHOR, sort: UNKNOWN_AUTHOR, books: unknown });
  }
  return groups;
}

/** One page's checkbox for a book; `onChange` resyncs the bulk bar. */
function selectionCheckbox(
  book: BookDto,
  selected: Set<string>,
  onChange: () => void,
): HTMLInputElement {
  const input = document.createElement("input");
  input.type = "checkbox";
  input.checked = selected.has(book.uuid);
  input.setAttribute("aria-label", `Select ${displayTitle(book)}`);
  input.addEventListener("change", () => {
    if (input.checked) {
      selected.add(book.uuid);
    } else {
      selected.delete(book.uuid);
    }
    onChange();
  });
  return input;
}

// progressBar lives in ui.ts (shared with shelves.ts, Phase 5).

function bookCard(book: BookDto, checkbox: HTMLInputElement): HTMLElement {
  // Metadata hierarchy, capped at three facts (DESIGN.md book-card):
  // authors (ink); series · year · language display name (muted);
  // progress as a thin bar. Source rating and your rating are
  // separate labeled components, never one string.
  const meta: string[] = [];
  const series = seriesLabel(book.series, book.series_index);
  if (series) meta.push(series);
  if (book.pubdate) meta.push(book.pubdate);
  if (book.language) meta.push(languageName(book.language) ?? book.language);

  const ratings: HTMLElement[] = [];
  if (book.source_rating !== null) {
    ratings.push(h("span", {}, h("span", { class: "rating-label" }, "Source "), `★ ${book.source_rating}`));
  }
  if (book.user_rating !== null) {
    ratings.push(h("span", {}, h("span", { class: "rating-label" }, "Yours "), `${book.user_rating}`));
  }

  const title = displayTitle(book);
  const titleLink = document.createElement("a");
  titleLink.href = `/books/${encodeURIComponent(book.uuid)}`;
  titleLink.textContent = title;
  titleLink.dataset.route = "";

  const authorsText = joinNames(book.authors);
  const facts: HTMLElement[] = [
    h("label", { class: "check" }, checkbox, " Select"),
    coverImg(book.uuid, `Cover of ${title}`, [title, authorsText]),
    h("h3", {}, titleLink),
  ];
  if (authorsText) facts.push(h("p", { class: "card-authors" }, authorsText));
  if (meta.length > 0) facts.push(h("p", { class: "muted card-meta" }, meta.join(" · ")));
  if (ratings.length > 0) facts.push(h("p", { class: "card-ratings" }, ...ratings));
  if (book.progress_percent !== null) facts.push(progressBar(book.progress_percent));
  return h("article", { class: "book-card card" }, ...facts);
}

function bookRow(book: BookDto, checkbox: HTMLInputElement): HTMLElement {
  const titleLink = document.createElement("a");
  titleLink.href = `/books/${encodeURIComponent(book.uuid)}`;
  titleLink.textContent = displayTitle(book);
  titleLink.dataset.route = "";
  const series = seriesLabel(book.series, book.series_index);
  const progress = book.progress_percent === null ? "—" : formatPercent(book.progress_percent);
  return h(
    "tr",
    {},
    h("td", {}, checkbox),
    h("td", {}, titleLink),
    h("td", {}, joinNames(book.authors) || "—"),
    h("td", {}, series ?? "—"),
    h("td", {}, book.pubdate ?? "—"),
    h("td", {}, languageName(book.language) ?? "—"),
    h("td", {}, progress),
  );
}

/** One active facet chip: the FTS term plus its display label. */
interface ActiveFacet {
  value: string;
  label: string;
}

/**
 * Facet column; clicking a value toggles its chip (never replaces
 * the text query — see the module comment for the AND semantics).
 * Language facet values render as display names; the query keeps the
 * raw code. Active facets carry aria-pressed + the chip accent.
 */
function facetsColumn(
  search: SearchResponse,
  active: Set<string>,
  onToggle: (value: string, label: string) => void,
): HTMLElement {
  const groups: Array<[string, Array<{ name: string; count: number }>, (name: string) => string]> = [
    ["Authors", search.facets.authors, (name) => name],
    ["Series", search.facets.series, (name) => name],
    ["Languages", search.facets.languages, (name) => languageName(name) ?? name],
    ["Formats", search.facets.formats, (name) => name],
  ];
  const col = h("aside", { class: "facets" });
  for (const [label, values, display] of groups) {
    if (values.length === 0) continue;
    const list = h("ul", { class: "facet-list" });
    for (const facet of values.slice(0, 20)) {
      const facetLabel = display(facet.name);
      const button = h(
        "button",
        { type: "button", class: "facet-btn" },
        `${facetLabel} (${facet.count})`,
      );
      button.setAttribute("aria-pressed", active.has(facet.name) ? "true" : "false");
      button.addEventListener("click", () => onToggle(facet.name, facetLabel));
      list.append(h("li", {}, button));
    }
    col.append(h("h3", {}, label), list);
  }
  return col;
}

/** Removable facet chips above the results (DESIGN.md chip). */
function chipsRow(facets: ActiveFacet[], onRemove: (facet: ActiveFacet) => void): HTMLElement | null {
  if (facets.length === 0) return null;
  const row = h("div", { class: "active-chips" });
  for (const facet of facets) {
    const chip = h("button", { type: "button", class: "chip" }, `${facet.label} ×`);
    chip.setAttribute("aria-label", `Remove filter ${facet.label}`);
    chip.addEventListener("click", () => onRemove(facet));
    row.append(chip);
  }
  return row;
}

function pagination(
  total: number,
  limit: number,
  offset: number,
  pageSize: number,
  onPage: (offset: number) => void,
  onPageSize: (size: number) => void,
): HTMLElement {
  const from = total === 0 ? 0 : offset + 1;
  const to = Math.min(offset + limit, total);
  const prev = h("button", { type: "button", class: "btn", disabled: offset === 0 ? "disabled" : "" }, "← Previous");
  const next = h("button", { type: "button", class: "btn", disabled: to >= total ? "disabled" : "" }, "Next →");
  prev.addEventListener("click", () => onPage(Math.max(0, offset - limit)));
  next.addEventListener("click", () => onPage(offset + limit));
  const sizeSelect = document.createElement("select");
  sizeSelect.setAttribute("aria-label", "Page size");
  for (const size of PAGE_SIZES) {
    const option = document.createElement("option");
    option.value = String(size);
    option.textContent = String(size);
    option.selected = size === pageSize;
    sizeSelect.append(option);
  }
  sizeSelect.addEventListener("change", () => onPageSize(Number(sizeSelect.value)));
  return h(
    "div",
    { class: "pagination" },
    prev,
    h("span", { class: "muted" }, `Showing ${from}–${to} of ${total}`),
    sizeSelect,
    next,
  );
}

/**
 * Disclosure wiring for the bulk-bar Actions menu. The menu
 * behavior itself (click toggles, click-outside closes, Escape
 * with focus returned to the button, plus the full arrow/Home/
 * End/Tab keyboard model) lives in the shared ui.ts `wireMenu`;
 * this adapter supplies that menu's visibility `apply` and its
 * liveness predicate (document listeners self-remove once the
 * button unmounts — the isAlive pattern from sse_consume.ts —
 * since this view has no unmount hook). Returns the close used
 * by menu-item click handlers.
 */
function wireActionsMenu(host: HTMLElement, button: HTMLButtonElement, panel: HTMLElement): () => void {
  const disclosure = wireMenu(
    button,
    panel,
    (open) => {
      if (open) panel.removeAttribute("hidden");
      else panel.setAttribute("hidden", "");
    },
    { isAlive: () => host.isConnected && button.isConnected },
  );
  return () => disclosure.close(false);
}

interface BulkBar {
  bar: HTMLElement;
  panel: HTMLElement;
  sync: () => void;
  selectionChanged: () => void;
  boxes: HTMLInputElement[];
}

export async function renderLibrary(host: HTMLElement, ctx: ViewCtx): Promise<void> {
  let query = ctx.match.query["q"] ?? "";
  let offset = 0;
  let pageSize = DEFAULT_PAGE_SIZE;
  let mode: ViewMode = "grid";
  // Active facet chips (see module comment): each chip ANDs its raw
  // value into the FTS query alongside the text query.
  const activeFacets: ActiveFacet[] = [];
  // Author filter (by-author header click, see pickAuthor): set while
  // the full grid shows one author's books; the banner in `render`
  // offers the way back. Mode toggles keep it (grid/list of the same
  // filtered set); a fresh search submit or facet pick clears it.
  let authorFilter: string | null = null;
  // Collection filter (Phase 6, `/library?collection=<name>`): narrows
  // both browse and search to one collection by name (the Collections
  // page links here, per-collection). Like the author filter, the
  // banner in `render` offers the way back.
  let collectionFilter: string | null = ctx.match.query["collection"] ?? null;
  // Session-scoped selection (see module comment): survives
  // pagination, layout, facet toggles, and live repaints.
  const selected = new Set<string>();
  // One-shot info banner shown by the next render (bulk-edit success
  // re-renders the page, so the banner must survive that re-render).
  let bulkFlash: string | null = null;
  // The bulk panel of the latest render (merge / move form host;
  // bulk-edit mounts its overlay on `host` instead, see below).
  // Non-empty means a form is open: live repaints defer until it
  // closes (see the subscription at the bottom).
  let currentPanel: HTMLElement | null = null;
  // True while the bulk-edit overlay dialog is mounted on `host`:
  // like a non-empty panel it defers live repaints (the overlay
  // lives outside `body`, so a repaint would otherwise wipe the
  // list under it and strand the dialog over fresh content).
  let bulkEditOpen = false;
  // Live-resync handle, assigned at the bottom of this function.
  // Bulk-bar close handlers reference it (they only run after it is
  // assigned) to flush a repaint deferred while their form was open.
  let sseRefresh: ReturnType<typeof subscribeSseRefresh> | null = null;

  const searchInput = document.createElement("input");
  searchInput.type = "search";
  searchInput.name = "q";
  searchInput.value = query;
  searchInput.placeholder = "Search title, author, series…";
  searchInput.setAttribute("aria-label", "Search the library");

  const form = h(
    "form",
    { class: "searchbar", method: "get" },
    searchInput,
    h("button", { type: "submit", class: "btn btn-primary" }, "Search"),
  );

  // Upload (views/upload.ts): the button lives in the page head;
  // its dialog panel is mounted below the head (outside `body`,
  // so live repaints never wipe open results). A successful
  // import re-renders the list through the one-shot `bulkFlash`
  // banner, exactly like bulk-edit success.
  const upload = createUploadControl(ctx, (imported) => {
    bulkFlash = `Uploaded ${imported} book${imported === 1 ? "" : "s"}.`;
    void render();
  });

  /**
   * Bulk bar for one rendered page: select-all-on-page toggle, live
   * count, shelf picker (the caller's shelves), one Add button that
   * calls the batch endpoint once for every selected book, a Merge
   * button (≥2 selected) opening a survivor-picker panel, and an
   * Edit button (≥1 selected) opening the bulk-edit field picker.
   */
  function buildBulkBar(items: BookDto[]): BulkBar {
    const boxes: HTMLInputElement[] = [];
    const status = h("div", {});
    const panel = h("div", {});
    const count = h("span", { class: "bulk-count" }, "0 selected");
    const selectAll = document.createElement("input");
    selectAll.type = "checkbox";
    selectAll.setAttribute("aria-label", "Select all on this page");
    const select = document.createElement("select");
    select.setAttribute("aria-label", "Choose a shelf");
    select.disabled = true;
    const placeholder = document.createElement("option");
    placeholder.value = "";
    placeholder.textContent = "Choose shelf…";
    select.append(placeholder);
    const picker = h("label", { class: "shelf-picker" }, "Shelf", select);
    const addBtn = h("button", { type: "button", class: "btn btn-primary" }, "Add to shelf");
    addBtn.disabled = true;
    const clearBtn = h("button", { type: "button", class: "btn" }, "Clear");
    const actionsBtn = h(
      "button",
      { type: "button", class: "btn", "aria-haspopup": "menu", "aria-expanded": "false", "aria-controls": "actions-menu" },
      "Actions",
    );
    actionsBtn.disabled = true;
    const mergeItem = h("button", { type: "button", class: "btn actions-item", role: "menuitem" }, "Merge");
    mergeItem.disabled = true;
    const editItem = h("button", { type: "button", class: "btn actions-item", role: "menuitem" }, "Edit");
    editItem.disabled = true;
    const moveItem = h("button", { type: "button", class: "btn actions-item", role: "menuitem" }, "Move");
    moveItem.disabled = true;
    const actionsMenu = h(
      "div",
      { class: "actions-menu", role: "menu", id: "actions-menu", hidden: "" },
      mergeItem,
      editItem,
      moveItem,
    );
    const actionsWrap = h("div", { class: "actions-wrap" }, actionsBtn, actionsMenu);
    const closeMenu = wireActionsMenu(host, actionsBtn, actionsMenu);
    const capNote = h(
      "p",
      { class: "muted", hidden: "" },
      "Selection is capped at 100 books for batch actions (server limit)",
    );

    function sync(): void {
      count.textContent = `${selected.size} selected`;
      // Hidden at zero selection (DESIGN.md bulk-bar): the bar shows
      // only while a selection exists; result totals live in the
      // pagination row, which is always visible. Exception: a status
      // banner (add-to-shelf / merge success) renders inside the bar
      // right after clearing the selection, so the bar stays visible
      // while it has content.
      bar.hidden = selected.size === 0 && status.childNodes.length === 0;
      const pageSelected = items.filter((book) => selected.has(book.uuid)).length;
      selectAll.checked = items.length > 0 && pageSelected === items.length;
      selectAll.indeterminate = pageSelected > 0 && pageSelected < items.length;
      const overCap = selected.size > BATCH_UUID_CAP;
      if (overCap) capNote.removeAttribute("hidden");
      else capNote.setAttribute("hidden", "");
      addBtn.disabled = selected.size === 0 || select.value === "" || overCap;
      actionsBtn.disabled = selected.size === 0;
      mergeItem.disabled = selected.size < 2;
      editItem.disabled = selected.size < 1 || overCap;
      moveItem.disabled = selected.size < 1 || overCap;
    }

    // Assigned by the Edit handler while its overlay is open, so
    // a selection change (unreachable behind the backdrop, but
    // kept for the old snapshot-invalidating contract) dismisses
    // the dialog too.
    let closeBulkEditDialog: ((returnFocus: boolean) => void) | null = null;

    // A checkbox change invalidates any open merge/bulk-edit snapshot.
    function selectionChanged(): void {
      closeBulkEditDialog?.(false);
      clear(panel);
      sync();
      // Closing the panel this way ends the deferral too: run the
      // repaint that waited for the form (selection preserved).
      sseRefresh?.flushDeferred();
    }

    selectAll.addEventListener("change", () => {
      for (const book of items) {
        if (selectAll.checked) {
          selected.add(book.uuid);
        } else {
          selected.delete(book.uuid);
        }
      }
      for (const box of boxes) box.checked = selectAll.checked;
      selectionChanged();
    });
    clearBtn.addEventListener("click", () => {
      selected.clear();
      for (const box of boxes) box.checked = false;
      selectionChanged();
    });
    select.addEventListener("change", sync);
    addBtn.addEventListener("click", () => {
      void (async () => {
        clear(status);
        // Whole (possibly cross-page) selection, in click order.
        const uuids = [...selected];
        if (uuids.length === 0 || select.value === "") return;
        addBtn.disabled = true;
        try {
          await ctx.api.addShelfBooks(select.value, uuids);
          selected.clear();
          for (const box of boxes) box.checked = false;
          clear(panel);
          status.append(infoBanner(`Added ${uuids.length} book${uuids.length === 1 ? "" : "s"} to shelf.`));
        } catch (error) {
          status.append(errorBanner(describeError(error)));
        }
        sync();
      })();
    });
    mergeItem.addEventListener("click", () => {
      closeMenu();
      // Whole (possibly cross-page) selection, in click order. Titles
      // resolve from the current page; off-page books have no client
      // metadata, so they read "Another selected book" (never a raw id).
      const chosen = [...selected];
      if (chosen.length < 2) return;
      const first = chosen[0];
      if (!first) return;
      clear(status);
      clear(panel);
      let survivorUuid = first;
      function titleFor(uuid: string): string {
        const found = items.find((book) => book.uuid === uuid);
        return found ? displayTitle(found) : "Another selected book";
      }
      const text = h("p", {});
      function setText(): void {
        const title = titleFor(survivorUuid);
        text.textContent = `Merge ${chosen.length} books into "${title}"? Authors and files are unioned, locked metadata wins, and the other ${chosen.length - 1} books are hidden into the survivor.`;
      }
      const picker = h("div", {});
      chosen.forEach((uuid, index) => {
        const radio = document.createElement("input");
        radio.type = "radio";
        radio.name = "merge-survivor";
        radio.value = uuid;
        radio.checked = index === 0;
        radio.setAttribute("aria-label", `Keep ${titleFor(uuid)}`);
        radio.addEventListener("change", () => {
          survivorUuid = radio.value;
          setText();
        });
        picker.append(h("label", { class: "check" }, radio, ` ${titleFor(uuid)}`));
      });
      setText();
      const cancelBtn = h("button", { type: "button", class: "btn" }, "Cancel");
      const confirmBtn = h("button", { type: "button", class: "btn btn-danger" }, "Confirm merge");
      cancelBtn.addEventListener("click", () => {
        clear(panel);
        sync();
        // Form closed: run any repaint deferred while it was open.
        sseRefresh?.flushDeferred();
      });
      confirmBtn.addEventListener("click", () => {
        void (async () => {
          const uuids = chosen;
          const survivor = survivorUuid;
          const survivorTitle = titleFor(survivor);
          confirmBtn.disabled = true;
          cancelBtn.disabled = true;
          mergeItem.disabled = true;
          clear(status);
          try {
            await ctx.api.mergeBooks(uuids, survivor);
            selected.clear();
            for (const box of boxes) box.checked = false;
            clear(panel);
            status.append(infoBanner(`Merged ${uuids.length} books into "${survivorTitle}".`));
            sync();
          } catch (error) {
            // Nothing cleared, no navigation: the selection and the
            // open panel stay for a retry; only the banner reports.
            status.append(errorBanner(describeError(error)));
            confirmBtn.disabled = false;
            cancelBtn.disabled = false;
            mergeItem.disabled = selected.size < 2;
          }
        })();
      });
      panel.append(
        h("div", { class: "bulk-bar" }, text, picker, h("div", { class: "inline-form" }, cancelBtn, confirmBtn)),
      );
    });

    editItem.addEventListener("click", () => {
      closeMenu();
      // Whole (possibly cross-page) selection, in click order.
      const uuids = [...selected];
      if (uuids.length < 1) return;
      clear(status);
      clear(panel);
      // Overlay dialog (DESIGN.md Elevation): the heading names
      // the dialog (`aria-labelledby`), the intro carries the
      // tick-the-fields note plus the all-or-nothing sentence
      // verbatim. The status slot lives inside the dialog so a
      // validation / server banner is visible over the backdrop.
      const heading = h(
        "h2",
        { class: "bulk-edit-title", id: "bulk-edit-heading" },
        `Edit ${uuids.length} selected book${uuids.length === 1 ? "" : "s"}`,
      );
      const text = h(
        "p",
        { class: "bulk-edit-intro" },
        "Tick the fields to change; unticked fields are left unchanged. The batch is all-or-nothing — one bad book rejects the whole batch and nothing is written.",
      );
      const dialogStatus = h("div", { class: "bulk-edit-status" });
      const rowsEl = h("div", { class: "bulk-edit-grid" });
      const rows: BulkEditRow[] = [];
      for (const def of BULK_EDIT_FIELDS) {
        const row = createBulkEditRow(def);
        rows.push(row);
        rowsEl.append(row.el);
      }
      const cancelBtn = h("button", { type: "button", class: "btn" }, "Cancel");
      const applyBtn = h("button", { type: "button", class: "btn btn-primary" }, "Apply");
      // Overlay shell: a fixed backdrop on `host` (outside the
      // re-rendered `body`, like the upload dialog) holding the
      // card. Merge/Move keep the in-flow `panel`; only Edit
      // mounts here.
      const card = h(
        "div",
        {
          class: "bulk-edit-dialog card",
          role: "dialog",
          "aria-modal": "true",
          "aria-labelledby": "bulk-edit-heading",
        },
      );
      const overlay = h("div", { class: "bulk-edit-overlay" }, card);
      // `applying` mirrors the old disabled-Cancel window: while
      // the batch request is in flight no close path (Cancel is
      // disabled, Escape/backdrop are inert) can strand a failure
      // banner in a detached dialog.
      let applying = false;
      let closed = false;
      function dismissOverlay(): void {
        if (closed) return;
        closed = true;
        bulkEditOpen = false;
        closeBulkEditDialog = null;
        overlay.remove();
      }
      function closeDialog(returnFocus: boolean): void {
        if (closed || applying) return;
        dismissOverlay();
        clear(panel);
        sync();
        if (returnFocus && actionsBtn.isConnected) actionsBtn.focus();
        // Form closed: run any repaint deferred while it was open.
        sseRefresh?.flushDeferred();
      }
      closeBulkEditDialog = closeDialog;
      cancelBtn.addEventListener("click", () => closeDialog(true));
      // Backdrop click: only a click on the backdrop itself, not
      // one inside the card (which bubbles with a card target).
      overlay.addEventListener("click", (event) => {
        if (event.target === overlay) closeDialog(true);
      });
      overlay.addEventListener("keydown", (event) => {
        if (event.key === "Escape") {
          event.preventDefault();
          closeDialog(true);
          return;
        }
        if (event.key !== "Tab") return;
        // Minimal focus loop: ui.ts has a menu disclosure
        // (`wireMenu`) but no dialog trap util, and the upload
        // dialog documents the same gap, so the loop lives here
        // rather than as a parallel focus system. Queried fresh
        // on every Tab so disabled states (unchecked fields,
        // Clear buttons, in-flight Apply) are honoured.
        const focusables = Array.from(
          card.querySelectorAll<HTMLElement>(
            'a[href], button:not([disabled]), input:not([disabled]), textarea:not([disabled]), select:not([disabled]), [tabindex]:not([tabindex="-1"])',
          ),
        ).filter((el) => el.getClientRects().length > 0);
        if (focusables.length === 0) return;
        const first = focusables[0];
        const last = focusables[focusables.length - 1];
        const active = document.activeElement as HTMLElement | null;
        if (event.shiftKey && (active === first || !card.contains(active))) {
          event.preventDefault();
          last?.focus();
        } else if (!event.shiftKey && (active === last || !card.contains(active))) {
          event.preventDefault();
          first?.focus();
        }
      });
      applyBtn.addEventListener("click", () => {
        void (async () => {
          clear(status);
          clear(dialogStatus);
          const fail = (message: string): void => {
            dialogStatus.append(errorBanner(message));
          };
          // Option<Option<T>> mapping (dto_edit.rs + BookPatch docs,
          // mirrored exactly from the single-book form in
          // `views/book.ts`): an unchecked field is omitted (server:
          // absent = keep each book's own value), a checked field
          // with an emptied input or an active Clear sends explicit
          // null (server: null = clears), and an emptied author/tag
          // list sends [] (server: empty list = clears). Exceptions
          // inherited from the single form: `title` cannot be cleared
          // (empty never sends — validation error instead) and
          // `description` never blind-clears on an empty input (only
          // an explicit Clear sends null). Identifiers have no inputs
          // here and are never sent.
          const patch: BookPatch = {};
          let checked = 0;
          for (const row of rows) {
            if (!row.apply.checked) continue;
            checked += 1;
            const raw = row.input.value;
            switch (row.key) {
              case "title": {
                const value = raw.trim();
                if (value === "") {
                  fail("Title is required.");
                  return;
                }
                patch.title = value;
                break;
              }
              case "authors": {
                const list = row.clearing ? [] : splitBulkList(raw, "\n");
                if (bulkRelationTooLarge(list)) {
                  fail(`At most ${BULK_EDIT_RELATION_MAX_ENTRIES} authors, each at most ${BULK_EDIT_FIELD_MAX} characters.`);
                  return;
                }
                patch.authors = list;
                break;
              }
              case "tags": {
                const list = row.clearing ? [] : splitBulkList(raw, ",");
                if (bulkRelationTooLarge(list)) {
                  fail(`At most ${BULK_EDIT_RELATION_MAX_ENTRIES} tags, each at most ${BULK_EDIT_FIELD_MAX} characters.`);
                  return;
                }
                patch.tags = list;
                break;
              }
              case "publisher":
              case "pubdate":
              case "language":
              case "series": {
                const value = raw.trim();
                patch[row.key] = row.clearing || value === "" ? null : value;
                break;
              }
              case "source_rating": {
                const trimmed = raw.trim();
                if (row.clearing || trimmed === "") {
                  patch.source_rating = null;
                  break;
                }
                const rating = Number(trimmed);
                if (!Number.isInteger(rating) || rating < BULK_EDIT_RATING_MIN || rating > BULK_EDIT_RATING_MAX) {
                  fail(`Rating must be a whole number from ${BULK_EDIT_RATING_MIN} to ${BULK_EDIT_RATING_MAX}.`);
                  return;
                }
                patch.source_rating = rating;
                break;
              }
              case "series_index": {
                const trimmed = raw.trim();
                if (row.clearing || trimmed === "") {
                  patch.series_index = null;
                  break;
                }
                const index = Number(trimmed);
                if (!Number.isFinite(index)) {
                  fail("Series index must be a number.");
                  return;
                }
                patch.series_index = index;
                break;
              }
              case "description": {
                if (row.clearing) {
                  patch.description = null;
                  break;
                }
                if (raw.trim() === "") {
                  fail("Description cannot be blank.");
                  return;
                }
                patch.description = raw;
                break;
              }
            }
          }
          // The server rejects a field-less patch 400, so never send one.
          if (checked === 0 || Object.keys(patch).length === 0) {
            fail("No fields selected to edit.");
            return;
          }
          applying = true;
          applyBtn.disabled = true;
          cancelBtn.disabled = true;
          editItem.disabled = true;
          // No per-book partial reporting: bulk-edit is all-or-nothing
          // by API design (one bad book rejects the whole batch with
          // zero writes), so the UI can only report one success or
          // one problem detail for the whole selection.
          try {
            const result = await ctx.api.bulkEditBook(uuids, patch);
            selected.clear();
            for (const box of boxes) box.checked = false;
            // Success dismisses the overlay without a focus
            // return: `render()` rebuilds the bar (hidden at zero
            // selection), so there is no Actions button to return
            // to — exactly the old success path.
            applying = false;
            dismissOverlay();
            clear(panel);
            bulkFlash = `Updated ${result.updated} books.`;
            // Re-render the page with fresh metadata; the banner
            // survives through `bulkFlash` (shown by `render`).
            await render();
          } catch (error) {
            // Nothing cleared, no navigation: the selection and the
            // open dialog stay for a retry; only the banner reports.
            applying = false;
            dialogStatus.append(errorBanner(describeError(error)));
            applyBtn.disabled = false;
            cancelBtn.disabled = false;
            editItem.disabled = selected.size < 1;
          }
        })();
      });
      card.append(
        heading,
        text,
        dialogStatus,
        rowsEl,
        h("div", { class: "bulk-edit-actions inline-form" }, cancelBtn, applyBtn),
      );
      host.append(overlay);
      bulkEditOpen = true;
      // Focus moves into the dialog on open (first checkbox).
      rows[0]?.apply.focus();
    });

    moveItem.addEventListener("click", () => {
      closeMenu();
      // Whole (possibly cross-page) selection, in click order.
      const uuids = [...selected];
      if (uuids.length < 1) return;
      clear(status);
      moveItem.disabled = true;
      mountMovePanel(
        ctx,
        panel,
        status,
        uuids,
        {
          // Admin success: clear + re-render; the banner survives
          // through `bulkFlash` (shown by `render`). Failures and
          // non-admin queued keep the selection (no clear here).
          onDone: async (message) => {
            bulkFlash = message;
            await render();
          },
          onClose: () => {
            clear(panel);
            sync();
            // Form closed: run any repaint deferred while it was open.
            sseRefresh?.flushDeferred();
          },
        },
      );
    });

    const bar = h(
      "div",
      { class: "bulk-bar bulk-bar-sticky inline-form", hidden: "" },
      h("label", { class: "check" }, selectAll, " Select all on page"),
      count,
      picker,
      addBtn,
      actionsWrap,
      clearBtn,
      capNote,
      status,
    );

    // Shelves are optional decoration on this view: with no shelves at
    // all the picker leaves the bar and a help block points at Shelves;
    // a picker failure leaves the disabled picker in place.
    void (async () => {
      try {
        const shelves = await ctx.api.listShelves();
        if (shelves.length === 0) {
          picker.remove();
          addBtn.remove();
          bar.after(
            h(
              "p",
              { class: "help-block" },
              "No shelves yet — ",
              link("/shelves", "create one on the Shelves page"),
              " to file books here.",
            ),
          );
          return;
        }
        for (const shelf of shelves) {
          const option = document.createElement("option");
          option.value = shelf.uuid;
          option.textContent = shelf.name;
          select.append(option);
        }
        select.disabled = false;
        sync();
      } catch {
        status.append(h("p", { class: "muted" }, "Shelf picker unavailable."));
      }
    })();

    return { bar, panel, sync, selectionChanged, boxes };
  }

  /** Checkbox wired to `bulk`, registered for select-all/success clears. */
  function cardFor(book: BookDto, bulk: BulkBar): HTMLElement {
    const box = selectionCheckbox(book, selected, bulk.selectionChanged);
    bulk.boxes.push(box);
    return bookCard(book, box);
  }

  /** Row wired to `bulk`, registered for select-all/success clears. */
  function rowFor(book: BookDto, bulk: BulkBar): HTMLElement {
    const box = selectionCheckbox(book, selected, bulk.selectionChanged);
    bulk.boxes.push(box);
    return bookRow(book, box);
  }

  /**
   * Author-header click: show the normal full grid filtered to this
   * author. Approximate on purpose — the author name becomes the
   * search query (FTS AND-over-tokens, no exact-author API), so the
   * grid may carry near matches; the "Viewing books by …" banner in
   * `render` carries the way back. "Unknown author" filters with the
   * literal string too (uniform behavior; typically an empty grid).
   */
  function pickAuthor(author: string): void {
    query = author;
    searchInput.value = author;
    // A fresh filter context: chips and selection do not carry over.
    activeFacets.splice(0);
    selected.clear();
    authorFilter = author;
    offset = 0;
    mode = "grid";
    syncToggle();
    void render();
  }

  /**
   * By-author layout for the current page (see `groupByAuthor` for
   * the page-scope v1 note): one row per author, a sticky header
   * button leading a horizontally scrolling strip of the SAME
   * `bookCard` components the grid uses — bulk checkboxes, title
   * clicks, and SSE repaint keep working unchanged. A multi-author
   * book renders one card per author row, all wired to the same page
   * selection (select-all updates every instance). Empty strips are
   * impossible: groups are only built from books, so every row has
   * at least one card.
   */
  function groupedGrid(items: BookDto[], bulk: BulkBar, onPick: (author: string) => void): HTMLElement {
    const root = h("div", { class: "author-groups" });
    for (const group of groupByAuthor(items)) {
      const header = h("button", { type: "button", class: "author-header" }, `${group.name} (${group.books.length})`);
      header.setAttribute("aria-label", `View books by ${group.name}`);
      header.addEventListener("click", () => onPick(group.name));
      const strip = h("div", { class: "author-strip", tabindex: "0", role: "region" });
      strip.setAttribute("aria-label", `Books by ${group.name}; horizontally scrollable`);
      for (const book of group.books) strip.append(cardFor(book, bulk));
      root.append(h("div", { class: "author-group-row" }, header, strip));
    }
    return root;
  }

  /** Items node for the current mode over one page's results. */
  function itemsElement(items: BookDto[], bulk: BulkBar): HTMLElement {
    if (mode === "authors") return groupedGrid(items, bulk, pickAuthor);
    if (mode === "grid") {
      const grid = h("div", { class: "book-grid" });
      for (const book of items) grid.append(cardFor(book, bulk));
      return grid;
    }
    const table = h("table", { class: "table" });
    const tbody = h("tbody", {});
    for (const book of items) tbody.append(rowFor(book, bulk));
    table.append(
      h("thead", {}, h("tr", {}, h("th", {}, ""), h("th", {}, "Title"), h("th", {}, "Authors"), h("th", {}, "Series"), h("th", {}, "Year"), h("th", {}, "Language"), h("th", {}, "Progress"))),
      tbody,
    );
    return table;
  }

  const body = h("div", { class: "library-body" });
  const render = async (options?: { keepInfoBanner?: boolean }): Promise<void> => {
    // Live repaint (`keepInfoBanner`): carry a visible one-shot info
    // banner through the repaint. The actor receives its own event
    // too, and the server's 250ms outbox poll puts that event well
    // after the success render that set the banner — dropping it in
    // the trailing repaint would race the user's read of it.
    // User-triggered renders keep the old behavior (banner consumed).
    const carriedFlash = options?.keepInfoBanner
      ? (body.querySelector(".banner-info")?.textContent ?? null)
      : null;
    // Session selection (see module comment): renders never clear
    // it — only a new text search, an author pick, Clear, and
    // successful bulk actions do.
    clear(body);
    const loadingEl = loading(query ? "Searching…" : "Loading books…");
    body.append(loadingEl);
    try {
      // Effective query: text + facet chips, ANDed (module comment).
      // An empty effective query is browse mode (listBooks); facets
      // render in search mode only (browse-facet API gap).
      const effectiveQuery = [query, ...activeFacets.map((facet) => facet.value)]
        .filter((part) => part !== "")
        .join(" ");
      const pageEl = (total: number, limit: number, off: number): HTMLElement =>
        pagination(
          total,
          limit,
          off,
          pageSize,
          (o) => { offset = o; void render(); },
          (size) => { pageSize = size; offset = 0; void render(); },
        );
      if (effectiveQuery !== "") {
        const search = await ctx.api.search(
          effectiveQuery,
          pageSize,
          offset,
          collectionFilter ?? undefined,
        );
        const container = h("div", { class: "library-main" });
        const bulk = buildBulkBar(search.items);
        currentPanel = bulk.panel;
        const items =
          search.items.length === 0 ? emptyState("No books match your search.") : itemsElement(search.items, bulk);
        const chips = chipsRow(activeFacets, (facet) => {
          const index = activeFacets.indexOf(facet);
          if (index >= 0) activeFacets.splice(index, 1);
          offset = 0;
          void render();
        });
        if (chips) container.append(chips);
        container.append(items, pageEl(search.total, search.limit, search.offset));
        // Merge/Move panels render inline above the sticky bar
        // (Edit mounts its overlay on `host`, not in `panel`).
        if (search.items.length > 0) container.append(bulk.panel, bulk.bar);
        bulk.sync();
        loadingEl.remove();
        body.append(
          facetsColumn(
            search,
            new Set(activeFacets.map((facet) => facet.value)),
            (value, label) => {
              const index = activeFacets.findIndex((facet) => facet.value === value);
              if (index >= 0) activeFacets.splice(index, 1);
              else activeFacets.push({ value, label });
              offset = 0;
              void render();
            },
          ),
          container,
        );
      } else {
        const page = await ctx.api.listBooks(
          pageSize,
          offset,
          collectionFilter ?? undefined,
        );
        const container = h("div", { class: "library-main" });
        const bulk = buildBulkBar(page.items);
        currentPanel = bulk.panel;
        if (page.items.length === 0) {
          container.append(emptyState("Your library is empty. Scan a collection to add books."));
        } else {
          container.append(itemsElement(page.items, bulk));
        }
        container.append(pageEl(page.total, page.limit, page.offset));
        if (page.items.length > 0) container.append(bulk.panel, bulk.bar);
        bulk.sync();
        loadingEl.remove();
        body.append(container);
      }
    } catch (error) {
      loadingEl.remove();
      body.append(errorBanner(describeError(error)));
    }
    if (bulkFlash !== null) {
      body.prepend(infoBanner(bulkFlash));
      bulkFlash = null;
    } else if (carriedFlash !== null && carriedFlash !== "") {
      body.prepend(infoBanner(carriedFlash));
    }
    // Author-filter banner (set by pickAuthor): names the author and
    // offers the way back to the grouped, unfiltered view. The live
    // repaint carries it through because it prepends afresh on every
    // render while `authorFilter` is set.
    if (authorFilter !== null) {
      const back = h("button", { type: "button", class: "btn" }, "← All authors");
      back.setAttribute("aria-label", "Back to all authors");
      back.addEventListener("click", () => {
        authorFilter = null;
        query = "";
        searchInput.value = "";
        offset = 0;
        mode = "authors";
        syncToggle();
        void render();
      });
      body.prepend(h("div", { class: "author-banner banner banner-info" }, `Viewing books by ${authorFilter}`, back));
    }
    // Collection-filter banner (same pattern): names the collection
    // and offers the way back to the unfiltered library.
    if (collectionFilter !== null) {
      const back = h("button", { type: "button", class: "btn" }, "← All collections");
      back.setAttribute("aria-label", "Back to all collections");
      back.addEventListener("click", () => {
        collectionFilter = null;
        offset = 0;
        void render();
      });
      body.prepend(h("div", { class: "collection-banner banner banner-info" }, `Viewing books in collection ${collectionFilter}`, back));
    }
  };

  form.addEventListener("submit", (event) => {
    event.preventDefault();
    query = searchInput.value.trim();
    // A new text search is a new result-set context: the session
    // selection clears (facet chips persist — they AND in).
    selected.clear();
    authorFilter = null;
    offset = 0;
    void render();
  });

  const modeButtons = h(
    "div",
    { class: "view-toggle", role: "group", "aria-label": "Layout" },
  );
  const gridBtn = h("button", { type: "button", class: "btn" }, "Grid");
  const listBtn = h("button", { type: "button", class: "btn" }, "List");
  const authorsBtn = h("button", { type: "button", class: "btn" }, "By author");
  gridBtn.addEventListener("click", () => { mode = "grid"; syncToggle(); void render(); });
  listBtn.addEventListener("click", () => { mode = "list"; syncToggle(); void render(); });
  authorsBtn.addEventListener("click", () => { mode = "authors"; syncToggle(); void render(); });
  function syncToggle(): void {
    gridBtn.setAttribute("aria-pressed", mode === "grid" ? "true" : "false");
    listBtn.setAttribute("aria-pressed", mode === "list" ? "true" : "false");
    authorsBtn.setAttribute("aria-pressed", mode === "authors" ? "true" : "false");
  }
  syncToggle();
  modeButtons.append(gridBtn, listBtn, authorsBtn);

  // Continue Reading rail (Phase 6): the caller's in-progress books,
  // most recently read first. Built once at mount (not per-render) so
  // live repaints never re-fetch it; a fetch failure hides the rail
  // rather than blocking the library list (the server stays source
  // of truth for the empty state — an empty rail IS the hidden rail).
  // Each card links into the reader at the stored file when the
  // position carries one, else to the book page.
  const rail = h("section", { class: "reading-rail", hidden: "" });
  void (async () => {
    let items: ReadingItemDto[] = [];
    try {
      items = (await ctx.api.listReading(10, 0)).items;
    } catch {
      return;
    }
    if (items.length === 0) return;
    const railList = h("div", { class: "reading-rail-list" });
    for (const item of items) {
      const href =
        item.file_id !== null
          ? `/reader/${item.uuid}?file=${item.file_id}`
          : `/books/${item.uuid}`;
      const itemAuthors = joinNames(item.authors);
      const card = h(
        "a",
        { class: "reading-card", href },
        coverImg(item.uuid, item.title, [displayTitle(item), itemAuthors]),
        h("div", { class: "reading-card-body" },
          h("div", { class: "reading-card-title" }, displayTitle(item)),
          itemAuthors ? h("div", { class: "muted reading-card-authors" }, itemAuthors) : null,
          item.progress_percent !== null ? progressBar(item.progress_percent) : null,
          h("div", { class: "muted reading-card-meta" },
            item.progress_percent !== null
              ? `${Math.round(item.progress_percent)}% read`
              : "Started",
            item.progress_updated_at !== null
              ? ` · Last read ${relativeTime(item.progress_updated_at).textContent}`
              : "",
          ),
        ),
      );
      railList.append(card);
    }
    rail.hidden = false;
    rail.append(
      h("h2", { class: "reading-rail-title" }, "Continue Reading"),
      railList,
    );
  })();

  clear(host);
  host.append(
    h(
      "div",
      { class: "page-head" },
      h("h1", {}, "Library"),
      h("div", { class: "page-head-actions" }, upload.buttonWrap, modeButtons),
    ),
    rail,
    upload.dialog,
    form,
    body,
  );
  await render();

  // Live resync (see `sse_consume.ts`): book/file events repaint
  // the grid with the same query (`render`). Prefixes: `book.` /
  // `books.` cover edited / merged / split / created / bulk-edited;
  // `file.` covers moved / added / missing (the server has no
  // book-deleted topic — a moved book's files and a scan's imports
  // surface as file events). Preservation: the search box lives
  // outside `body`, so unsent search text survives any repaint; the
  // the session selection survives (renders never clear it); an open bulk
  // panel (merge / move form) or the bulk-edit overlay dialog
  // defers the repaint until it closes (its close handlers above
  // flush the deferred refresh). The shelf picker choice is the
  // one ephemeral bit — same as on any user-triggered re-render
  // (pagination, search).
  sseRefresh = subscribeSseRefresh({
    prefixes: ["book.", "books.", "file."],
    isAlive: () => host.isConnected,
    isBusy: () =>
      bulkEditOpen || (currentPanel !== null && currentPanel.childNodes.length > 0),
    refresh: () => render({ keepInfoBanner: true }),
  });
}
