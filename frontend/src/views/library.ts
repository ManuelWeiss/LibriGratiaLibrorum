// Library: browse (/api/v1/books) or search (/api/v1/search) with
// facets. Facets come from the search response; clicking one re-runs
// the search with that value (the API has no separate facet-filter
// parameter).
//
// Multi-select: checkboxes on cards/rows feed a page-scoped selection
// (cleared on every re-render — no cross-page memory). The bulk bar
// (count + shelf picker + Add + Merge) calls the batch endpoint
// exactly once for Add (all-or-nothing, so the UI reports a single
// 204 success or the problem detail — partial states cannot happen);
// Merge (≥2 selected) opens a survivor picker and calls
// mergeBooks(uuids, survivor) once — success clears the selection
// with an info banner, errors banner the problem detail and keep
// the selection (no navigation).

import type { BookDto, SearchResponse } from "../api.js";
import { describeError } from "../api.js";
import type { ViewCtx } from "../view.js";
import { clear, coverImg, displayTitle, emptyState, errorBanner, h, infoBanner, link, loading, seriesLabel } from "../ui.js";

const PAGE_SIZE = 50;

type ViewMode = "grid" | "list";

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
  return h(
    "tr",
    {},
    h("td", {}, checkbox),
    h("td", {}, titleLink),
    h("td", {}, book.authors ?? "—"),
    h("td", {}, series ?? "—"),
    h("td", {}, book.pubdate ?? "—"),
    h("td", {}, book.language ?? "—"),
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
  // Page-scoped selection: cleared at the top of every render, so it
  // never leaks across pages, queries, or layouts.
  const selected = new Set<string>();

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
   * calls the batch endpoint once for every selected book, and a
   * Merge button (≥2 selected) opening a survivor-picker panel.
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

    function sync(): void {
      count.textContent = `${selected.size} selected`;
      const pageSelected = items.filter((book) => selected.has(book.uuid)).length;
      selectAll.checked = items.length > 0 && pageSelected === items.length;
      selectAll.indeterminate = pageSelected > 0 && pageSelected < items.length;
      addBtn.disabled = selected.size === 0 || select.value === "";
      mergeBtn.disabled = selected.size < 2;
    }

    // A checkbox change invalidates any open merge snapshot.
    function selectionChanged(): void {
      clear(panel);
      sync();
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

    const bar = h(
      "div",
      { class: "bulk-bar inline-form" },
      h("label", { class: "check" }, selectAll, " Select all on page"),
      count,
      picker,
      addBtn,
      mergeBtn,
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

  const body = h("div", { class: "library-body" });
  const render = async (): Promise<void> => {
    selected.clear();
    clear(body);
    const loadingEl = loading(query ? "Searching…" : "Loading books…");
    body.append(loadingEl);
    try {
      if (query) {
        const search = await ctx.api.search(query, PAGE_SIZE, offset);
        const container = h("div", { class: "library-main" });
        const bulk = buildBulkBar(search.items);
        const items = h("div", { class: mode === "grid" ? "book-grid" : "book-list" });
        if (search.items.length === 0) {
          items.append(emptyState("No books match your search."));
        } else if (mode === "grid") {
          for (const hit of search.items) items.append(cardFor(hit, bulk));
        } else {
          const table = h("table", { class: "table" });
          const tbody = h("tbody", {});
          for (const hit of search.items) tbody.append(rowFor(hit, bulk));
          table.append(
            h("thead", {}, h("tr", {}, h("th", {}, ""), h("th", {}, "Title"), h("th", {}, "Authors"), h("th", {}, "Series"), h("th", {}, "Year"), h("th", {}, "Lang"))),
            tbody,
          );
          items.append(table);
        }
        if (search.items.length > 0) container.append(bulk.bar, bulk.panel);
        container.append(items, pagination(search.total, search.limit, search.offset, (o) => { offset = o; void render(); }));
        bulk.sync();
        loadingEl.remove();
        body.append(
          facetsColumn(search, (value) => { query = value; offset = 0; searchInput.value = value; void render(); }),
          container,
        );
      } else {
        const page = await ctx.api.listBooks(PAGE_SIZE, offset);
        const container = h("div", { class: "library-main" });
        const bulk = buildBulkBar(page.items);
        if (page.items.length === 0) {
          container.append(emptyState("Your library is empty. Scan a collection to add books."));
        }
        if (page.items.length > 0) container.append(bulk.bar, bulk.panel);
        if (mode === "grid" && page.items.length > 0) {
          const grid = h("div", { class: "book-grid" });
          for (const book of page.items) grid.append(cardFor(book, bulk));
          container.append(grid);
        } else if (page.items.length > 0) {
          const table = h("table", { class: "table" });
          const tbody = h("tbody", {});
          for (const book of page.items) tbody.append(rowFor(book, bulk));
          table.append(
            h("thead", {}, h("tr", {}, h("th", {}, ""), h("th", {}, "Title"), h("th", {}, "Authors"), h("th", {}, "Series"), h("th", {}, "Year"), h("th", {}, "Lang"))),
            tbody,
          );
          container.append(table);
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
  };

  form.addEventListener("submit", (event) => {
    event.preventDefault();
    query = searchInput.value.trim();
    offset = 0;
    void render();
  });

  const modeButtons = h(
    "div",
    { class: "view-toggle", role: "group", "aria-label": "Layout" },
  );
  const gridBtn = h("button", { type: "button", class: "btn" }, "Grid");
  const listBtn = h("button", { type: "button", class: "btn" }, "List");
  gridBtn.addEventListener("click", () => { mode = "grid"; syncToggle(); void render(); });
  listBtn.addEventListener("click", () => { mode = "list"; syncToggle(); void render(); });
  function syncToggle(): void {
    gridBtn.setAttribute("aria-pressed", mode === "grid" ? "true" : "false");
    listBtn.setAttribute("aria-pressed", mode === "list" ? "true" : "false");
  }
  syncToggle();
  modeButtons.append(gridBtn, listBtn);

  clear(host);
  host.append(
    h("div", { class: "page-head" }, h("h1", {}, "Library"), modeButtons),
    form,
    body,
  );
  await render();
}
