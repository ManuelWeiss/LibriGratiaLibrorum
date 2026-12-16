// Library: browse (/api/v1/books) or search (/api/v1/search) with
// facets. Facets come from the search response; clicking one re-runs
// the search with that value (the API has no separate facet-filter
// parameter). Layouts: grid, list, and by-author (one row per author,
// see `groupByAuthor`). Clicking an author row header filters the
// normal grid to that author (FTS text search; see `pickAuthor`).
//
// Multi-select: checkboxes on cards/rows feed a page-scoped selection
// (cleared on every user-triggered re-render — no cross-page memory;
// live SSE repaints preserve it instead, see the subscription at the
// bottom of `renderLibrary`). The bulk bar
// (count + shelf picker + Add + Merge + Edit + Move) calls the batch
// endpoint exactly once for Add (all-or-nothing, so the UI reports a
// single 204 success or the problem detail — partial states cannot
// happen); Merge (≥2 selected) opens a survivor picker and calls
// mergeBooks(uuids, survivor) once — success clears the selection
// with an info banner, errors banner the problem detail and keep
// the selection (no navigation). Edit (≥1 selected) opens a field
// picker and calls bulkEditBook(uuids, patch) once for the whole
// selection — success ("Updated N books.") clears the selection and
// re-renders the page, errors banner the problem detail and keep
// the selection (no navigation). Move (≥1 selected) opens the shared
// move panel (see `views/move.ts`): admin success clears + re-renders,
// failures / non-admin queued keep the selection.

import type { BookDto, SearchResponse } from "../api.js";
import { describeError } from "../api.js";
import type { BookPatch } from "../api_client.js";
import { subscribeSseRefresh } from "../sse_consume.js";
import type { ViewCtx } from "../view.js";
import { clear, coverImg, displayTitle, emptyState, errorBanner, h, infoBanner, link, loading, seriesLabel } from "../ui.js";
import { formatPercent } from "./book.js";
import { mountMovePanel } from "./move.js";

const PAGE_SIZE = 50;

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
 * One field-picker row: an Apply checkbox (unchecked = the key is
 * omitted from the patch, server keeps each book's own value), a
 * value input, and — except for `title` — a Clear button. Clear is
 * the per-field affordance for the single form's mapping: while
 * active the input is emptied/disabled and the patch carries an
 * explicit `null` (or `[]` for authors/tags), i.e. clear instead of
 * keep. See the patch builder in `buildBulkBar` for the full mapping.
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
    { class: "inline-form" },
    h("label", { class: "check" }, apply, " Apply"),
    h("label", {}, `${def.label} `, input),
    clearBtn,
  );
  return row;
}

type ViewMode = "grid" | "list" | "authors";

/** Pseudo-author for books with no author (never dropped from grouping). */
const UNKNOWN_AUTHOR = "Unknown author";

/** One author row of the by-author layout (see `groupByAuthor`). */
interface AuthorGroup {
  name: string;
  books: BookDto[];
}

/**
 * Authors of one book, split from the legacy ", "-joined DTO string:
 * the server joins with exactly ", " (`GROUP_CONCAT(a.name, ', ')`
 * in storage, `authors.join(", ")` in detail), so split on exactly
 * ", " and trim. A name itself containing ", " cannot be told apart
 * from the join — the same ambiguity the edit form in `views/book.ts`
 * accepts for its authors widget.
 */
function bookAuthors(book: BookDto): string[] {
  if (!book.authors) return [];
  return book.authors
    .split(", ")
    .map((name) => name.trim())
    .filter((name) => name !== "");
}

/**
 * Group one page's books by author: authors alphabetical, books by
 * title within the row. A multi-author book appears in EACH of its
 * authors' rows; a book with no author lands in the trailing
 * "Unknown author" group (last, not alphabetical — it is not a name).
 *
 * Page-scope v1: grouping covers only the current page's retained
 * items (≤ PAGE_SIZE from the list/search call that already ran) —
 * no extra per-row fetches. A library larger than one page therefore
 * groups page-by-page; widening to a full-set fetch is a follow-up.
 */
function groupByAuthor(items: BookDto[]): AuthorGroup[] {
  const byAuthor = new Map<string, BookDto[]>();
  const unknown: BookDto[] = [];
  for (const book of items) {
    const authors = bookAuthors(book);
    if (authors.length === 0) {
      unknown.push(book);
      continue;
    }
    for (const name of authors) {
      const books = byAuthor.get(name);
      if (books) books.push(book);
      else byAuthor.set(name, [book]);
    }
  }
  const groups: AuthorGroup[] = [...byAuthor.entries()].map(([name, books]) => ({ name, books }));
  groups.sort((a, b) => a.name.localeCompare(b.name));
  for (const group of groups) {
    group.books.sort((a, b) => displayTitle(a).localeCompare(displayTitle(b)));
  }
  if (unknown.length > 0) {
    unknown.sort((a, b) => displayTitle(a).localeCompare(displayTitle(b)));
    groups.push({ name: UNKNOWN_AUTHOR, books: unknown });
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

function bookCard(book: BookDto, checkbox: HTMLInputElement): HTMLElement {
  const sub: string[] = [];
  if (book.authors) sub.push(book.authors);
  const series = seriesLabel(book.series, book.series_index);
  if (series) sub.push(series);
  if (book.pubdate) sub.push(book.pubdate);
  if (book.language) sub.push(book.language);
  if (book.source_rating !== null) sub.push(`★ ${book.source_rating}`);
  // Per-user progress (Phase 4 progress sync): "42% read" on the
  // card; the user's rating is labelled "Your" so it cannot be
  // confused with the imported source rating's star.
  if (book.progress_percent !== null) sub.push(formatPercent(book.progress_percent));
  if (book.user_rating !== null) sub.push(`Your rating ${book.user_rating}`);

  const title = displayTitle(book);
  const titleLink = document.createElement("a");
  titleLink.href = `/books/${encodeURIComponent(book.uuid)}`;
  titleLink.textContent = title;
  titleLink.dataset.route = "";

  return h(
    "article",
    { class: "book-card card" },
    h("label", { class: "check" }, checkbox, " Select"),
    coverImg(book.uuid, `Cover of ${title}`),
    h("h3", {}, titleLink),
    h("p", { class: "muted" }, sub.join(" · ") || "No metadata"),
  );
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
    h("td", {}, book.authors ?? "—"),
    h("td", {}, series ?? "—"),
    h("td", {}, book.pubdate ?? "—"),
    h("td", {}, book.language ?? "—"),
    h("td", {}, progress),
  );
}

/** Facet column; clicking a value searches for it. */
function facetsColumn(search: SearchResponse, onPick: (value: string) => void): HTMLElement {
  const groups: Array<[string, Array<{ name: string; count: number }>]> = [
    ["Authors", search.facets.authors],
    ["Series", search.facets.series],
    ["Languages", search.facets.languages],
    ["Formats", search.facets.formats],
  ];
  const col = h("aside", { class: "facets" });
  for (const [label, values] of groups) {
    if (values.length === 0) continue;
    const list = h("ul", { class: "facet-list" });
    for (const facet of values.slice(0, 20)) {
      const button = h(
        "button",
        { type: "button", class: "facet-btn" },
        `${facet.name} (${facet.count})`,
      );
      button.addEventListener("click", () => onPick(facet.name));
      list.append(h("li", {}, button));
    }
    col.append(h("h3", {}, label), list);
  }
  return col;
}

function pagination(total: number, limit: number, offset: number, onPage: (offset: number) => void): HTMLElement {
  const from = total === 0 ? 0 : offset + 1;
  const to = Math.min(offset + limit, total);
  const prev = h("button", { type: "button", class: "btn", disabled: offset === 0 ? "disabled" : "" }, "← Previous");
  const next = h("button", { type: "button", class: "btn", disabled: to >= total ? "disabled" : "" }, "Next →");
  prev.addEventListener("click", () => onPage(Math.max(0, offset - limit)));
  next.addEventListener("click", () => onPage(offset + limit));
  return h(
    "div",
    { class: "pagination" },
    prev,
    h("span", { class: "muted" }, `Showing ${from}–${to} of ${total}`),
    next,
  );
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
  let mode: ViewMode = "grid";
  // Author filter (by-author header click, see pickAuthor): set while
  // the full grid shows one author's books; the banner in `render`
  // offers the way back. Mode toggles keep it (grid/list of the same
  // filtered set); a fresh search submit or facet pick clears it.
  let authorFilter: string | null = null;
  // Page-scoped selection: cleared at the top of every render, so it
  // never leaks across pages, queries, or layouts.
  const selected = new Set<string>();
  // One-shot info banner shown by the next render (bulk-edit success
  // re-renders the page, so the banner must survive that re-render).
  let bulkFlash: string | null = null;
  // The bulk panel of the latest render (merge / bulk-edit / move
  // form host). Non-empty means a form is open: live repaints defer
  // until it closes (see the subscription at the bottom).
  let currentPanel: HTMLElement | null = null;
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
    const count = h("span", { class: "muted" }, "0 selected");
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
    const mergeBtn = h("button", { type: "button", class: "btn" }, "Merge");
    mergeBtn.disabled = true;
    const editBtn = h("button", { type: "button", class: "btn" }, "Edit");
    editBtn.disabled = true;
    const moveBtn = h("button", { type: "button", class: "btn" }, "Move");
    moveBtn.disabled = true;

    function sync(): void {
      count.textContent = `${selected.size} selected`;
      const pageSelected = items.filter((book) => selected.has(book.uuid)).length;
      selectAll.checked = items.length > 0 && pageSelected === items.length;
      selectAll.indeterminate = pageSelected > 0 && pageSelected < items.length;
      addBtn.disabled = selected.size === 0 || select.value === "";
      mergeBtn.disabled = selected.size < 2;
      editBtn.disabled = selected.size < 1;
      moveBtn.disabled = selected.size < 1;
    }

    // A checkbox change invalidates any open merge/bulk-edit snapshot.
    function selectionChanged(): void {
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
    select.addEventListener("change", sync);
    addBtn.addEventListener("click", () => {
      void (async () => {
        clear(status);
        // Page order (not click order) keeps shelf order deterministic.
        const uuids = items.filter((book) => selected.has(book.uuid)).map((book) => book.uuid);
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
    mergeBtn.addEventListener("click", () => {
      // Page order (not click order) keeps the default survivor stable.
      const chosen = items.filter((book) => selected.has(book.uuid));
      if (chosen.length < 2) return;
      const first = chosen[0];
      if (!first) return;
      clear(status);
      clear(panel);
      let survivorUuid = first.uuid;
      const text = h("p", {});
      function setText(): void {
        const title = displayTitle(chosen.find((book) => book.uuid === survivorUuid) ?? first);
        text.textContent = `Merge ${chosen.length} books into "${title}"? Authors and files are unioned, locked metadata wins, and the other ${chosen.length - 1} books are hidden into the survivor.`;
      }
      const picker = h("div", {});
      chosen.forEach((book, index) => {
        const radio = document.createElement("input");
        radio.type = "radio";
        radio.name = "merge-survivor";
        radio.value = book.uuid;
        radio.checked = index === 0;
        radio.setAttribute("aria-label", `Keep ${displayTitle(book)}`);
        radio.addEventListener("change", () => {
          survivorUuid = radio.value;
          setText();
        });
        picker.append(h("label", { class: "check" }, radio, ` ${displayTitle(book)}`));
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
          const uuids = chosen.map((book) => book.uuid);
          const survivor = survivorUuid;
          const survivorTitle = displayTitle(chosen.find((book) => book.uuid === survivor) ?? first);
          confirmBtn.disabled = true;
          cancelBtn.disabled = true;
          mergeBtn.disabled = true;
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
            mergeBtn.disabled = selected.size < 2;
          }
        })();
      });
      panel.append(
        h("div", { class: "bulk-bar" }, text, picker, h("div", { class: "inline-form" }, cancelBtn, confirmBtn)),
      );
    });

    editBtn.addEventListener("click", () => {
      // Page order (not click order) keeps the batch deterministic.
      const chosen = items.filter((book) => selected.has(book.uuid));
      if (chosen.length < 1) return;
      clear(status);
      clear(panel);
      const text = h(
        "p",
        {},
        `Edit ${chosen.length} selected book${chosen.length === 1 ? "" : "s"}: the same patch applies to every selected book. Check a field to set it on all of them, or Clear it; unchecked fields are left unchanged. The batch is all-or-nothing — one bad book rejects the whole batch and nothing is written.`,
      );
      const rowsEl = h("div", {});
      const rows: BulkEditRow[] = [];
      for (const def of BULK_EDIT_FIELDS) {
        const row = createBulkEditRow(def);
        rows.push(row);
        rowsEl.append(row.el);
      }
      const cancelBtn = h("button", { type: "button", class: "btn" }, "Cancel");
      const applyBtn = h("button", { type: "button", class: "btn btn-primary" }, "Apply");
      cancelBtn.addEventListener("click", () => {
        clear(panel);
        sync();
        // Form closed: run any repaint deferred while it was open.
        sseRefresh?.flushDeferred();
      });
      applyBtn.addEventListener("click", () => {
        void (async () => {
          clear(status);
          const fail = (message: string): void => {
            status.append(errorBanner(message));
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
          const uuids = chosen.map((book) => book.uuid);
          applyBtn.disabled = true;
          cancelBtn.disabled = true;
          editBtn.disabled = true;
          // No per-book partial reporting: bulk-edit is all-or-nothing
          // by API design (one bad book rejects the whole batch with
          // zero writes), so the UI can only report one success or
          // one problem detail for the whole selection.
          try {
            const result = await ctx.api.bulkEditBook(uuids, patch);
            selected.clear();
            for (const box of boxes) box.checked = false;
            clear(panel);
            bulkFlash = `Updated ${result.updated} books.`;
            // Re-render the page with fresh metadata; the banner
            // survives through `bulkFlash` (shown by `render`).
            await render();
          } catch (error) {
            // Nothing cleared, no navigation: the selection and the
            // open panel stay for a retry; only the banner reports.
            status.append(errorBanner(describeError(error)));
            applyBtn.disabled = false;
            cancelBtn.disabled = false;
            editBtn.disabled = selected.size < 1;
          }
        })();
      });
      panel.append(
        h("div", { class: "bulk-bar" }, text, rowsEl, h("div", { class: "inline-form" }, cancelBtn, applyBtn)),
      );
    });

    moveBtn.addEventListener("click", () => {
      // Page order (not click order) keeps the batch deterministic.
      const chosen = items.filter((book) => selected.has(book.uuid));
      if (chosen.length < 1) return;
      clear(status);
      moveBtn.disabled = true;
      mountMovePanel(
        ctx,
        panel,
        status,
        chosen.map((book) => book.uuid),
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
      { class: "bulk-bar inline-form" },
      h("label", { class: "check" }, selectAll, " Select all on page"),
      count,
      picker,
      addBtn,
      mergeBtn,
      editBtn,
      moveBtn,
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
      h("thead", {}, h("tr", {}, h("th", {}, ""), h("th", {}, "Title"), h("th", {}, "Authors"), h("th", {}, "Series"), h("th", {}, "Year"), h("th", {}, "Lang"), h("th", {}, "Progress"))),
      tbody,
    );
    return table;
  }

  const body = h("div", { class: "library-body" });
  const render = async (options?: { preserveSelection?: boolean; keepInfoBanner?: boolean }): Promise<void> => {
    // Live repaint (`keepInfoBanner`): carry a visible one-shot info
    // banner through the repaint. The actor receives its own event
    // too, and the server's 250ms outbox poll puts that event well
    // after the success render that set the banner — dropping it in
    // the trailing repaint would race the user's read of it.
    // User-triggered renders keep the old behavior (banner consumed).
    const carriedFlash = options?.keepInfoBanner
      ? (body.querySelector(".banner-info")?.textContent ?? null)
      : null;
    // Live repaint (`preserveSelection`): the bulk selection is the
    // user's in-progress state, so only user-triggered renders
    // (search / page / layout / own success) clear it.
    if (!options?.preserveSelection) selected.clear();
    clear(body);
    const loadingEl = loading(query ? "Searching…" : "Loading books…");
    body.append(loadingEl);
    try {
      if (query) {
        const search = await ctx.api.search(query, PAGE_SIZE, offset);
        const container = h("div", { class: "library-main" });
        const bulk = buildBulkBar(search.items);
        currentPanel = bulk.panel;
        const items =
          search.items.length === 0 ? emptyState("No books match your search.") : itemsElement(search.items, bulk);
        if (search.items.length > 0) container.append(bulk.bar, bulk.panel);
        container.append(items, pagination(search.total, search.limit, search.offset, (o) => { offset = o; void render(); }));
        bulk.sync();
        loadingEl.remove();
        body.append(
          facetsColumn(search, (value) => { query = value; authorFilter = null; offset = 0; searchInput.value = value; void render(); }),
          container,
        );
      } else {
        const page = await ctx.api.listBooks(PAGE_SIZE, offset);
        const container = h("div", { class: "library-main" });
        const bulk = buildBulkBar(page.items);
        currentPanel = bulk.panel;
        if (page.items.length === 0) {
          container.append(emptyState("Your library is empty. Scan a collection to add books."));
        } else {
          container.append(bulk.bar, bulk.panel);
          container.append(itemsElement(page.items, bulk));
        }
        container.append(pagination(page.total, page.limit, page.offset, (o) => { offset = o; void render(); }));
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
  };

  form.addEventListener("submit", (event) => {
    event.preventDefault();
    query = searchInput.value.trim();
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

  clear(host);
  host.append(
    h("div", { class: "page-head" }, h("h1", {}, "Library"), modeButtons),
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
  // bulk selection survives via `preserveSelection`; an open bulk
  // panel (merge / bulk-edit / move form) defers the repaint until
  // the panel closes (its close handlers above flush the deferred
  // refresh). The shelf picker choice is the one ephemeral bit —
  // same as on any user-triggered re-render (pagination, search).
  sseRefresh = subscribeSseRefresh({
    prefixes: ["book.", "books.", "file."],
    isAlive: () => host.isConnected,
    isBusy: () => currentPanel !== null && currentPanel.childNodes.length > 0,
    refresh: () => render({ preserveSelection: true, keepInfoBanner: true }),
  });
}
