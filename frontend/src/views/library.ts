// Library: browse (/api/v1/books) or search (/api/v1/search) with
// facets. Facets come from the search response; clicking one re-runs
// the search with that value (the API has no separate facet-filter
// parameter).

import type { BookDto, SearchResponse } from "../api.js";
import { describeError } from "../api.js";
import type { ViewCtx } from "../view.js";
import { clear, coverImg, displayTitle, emptyState, errorBanner, h, loading, seriesLabel } from "../ui.js";

const PAGE_SIZE = 50;

type ViewMode = "grid" | "list";

function bookCard(book: BookDto): HTMLElement {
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
    coverImg(book.uuid, `Cover of ${title}`),
    h("h3", {}, titleLink),
    h("p", { class: "muted" }, sub.join(" · ") || "No metadata"),
  );
}

function bookRow(book: BookDto): HTMLElement {
  const titleLink = document.createElement("a");
  titleLink.href = `/books/${encodeURIComponent(book.uuid)}`;
  titleLink.textContent = displayTitle(book);
  titleLink.dataset.route = "";
  const series = seriesLabel(book.series, book.series_index);
  return h(
    "tr",
    {},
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

export async function renderLibrary(host: HTMLElement, ctx: ViewCtx): Promise<void> {
  let query = ctx.match.query["q"] ?? "";
  let offset = 0;
  let mode: ViewMode = "grid";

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

  const body = h("div", { class: "library-body" });
  const render = async (): Promise<void> => {
    clear(body);
    const loadingEl = loading(query ? "Searching…" : "Loading books…");
    body.append(loadingEl);
    try {
      if (query) {
        const search = await ctx.api.search(query, PAGE_SIZE, offset);
        const container = h("div", { class: "library-main" });
        const items = h("div", { class: mode === "grid" ? "book-grid" : "book-list" });
        if (search.items.length === 0) {
          items.append(emptyState("No books match your search."));
        } else if (mode === "grid") {
          for (const hit of search.items) items.append(bookCard(hit));
        } else {
          const table = h("table", { class: "table" });
          const tbody = h("tbody", {});
          for (const hit of search.items) tbody.append(bookRow(hit));
          table.append(
            h("thead", {}, h("tr", {}, h("th", {}, "Title"), h("th", {}, "Authors"), h("th", {}, "Series"), h("th", {}, "Year"), h("th", {}, "Lang"))),
            tbody,
          );
          items.append(table);
        }
        container.append(items, pagination(search.total, search.limit, search.offset, (o) => { offset = o; void render(); }));
        loadingEl.remove();
        body.append(
          facetsColumn(search, (value) => { query = value; offset = 0; searchInput.value = value; void render(); }),
          container,
        );
      } else {
        const page = await ctx.api.listBooks(PAGE_SIZE, offset);
        const container = h("div", { class: "library-main" });
        if (page.items.length === 0) {
          container.append(emptyState("Your library is empty. Scan a collection to add books."));
        }
        if (mode === "grid" && page.items.length > 0) {
          const grid = h("div", { class: "book-grid" });
          for (const book of page.items) grid.append(bookCard(book));
          container.append(grid);
        } else if (page.items.length > 0) {
          const table = h("table", { class: "table" });
          const tbody = h("tbody", {});
          for (const book of page.items) tbody.append(bookRow(book));
          table.append(
            h("thead", {}, h("tr", {}, h("th", {}, "Title"), h("th", {}, "Authors"), h("th", {}, "Series"), h("th", {}, "Year"), h("th", {}, "Lang"))),
            tbody,
          );
          container.append(table);
        }
        container.append(pagination(page.total, page.limit, page.offset, (o) => { offset = o; void render(); }));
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
