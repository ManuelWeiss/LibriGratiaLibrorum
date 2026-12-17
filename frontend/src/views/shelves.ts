// Shelves: list + create, and per-shelf detail (library-style grid/list
// with covers, page-scoped bulk remove, add/remove books).
// Shelves are own-only; the `shared` flag is accepted for API
// compatibility but grants nothing server-side (no share table yet).

import { ApiProblemError, describeError } from "../api.js";
import type { BookDto } from "../api.js";
import { subscribeSseRefresh } from "../sse_consume.js";
import type { ViewCtx } from "../view.js";
import { clear, coverImg, displayTitle, emptyState, errorBanner, h, infoBanner, loading, seriesLabel } from "../ui.js";

type ViewMode = "grid" | "list";

interface ShelfBulk {
  bar: HTMLElement;
  sync: () => void;
  boxes: HTMLInputElement[];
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

function shelfCard(book: BookDto, checkbox: HTMLInputElement, removeBtn: HTMLButtonElement): HTMLElement {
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
    coverImg(book.uuid, `Cover of ${title}`, [title, book.authors ?? ""]),
    h("h3", {}, titleLink),
    h("p", { class: "muted" }, sub.join(" · ") || "No metadata"),
    removeBtn,
  );
}

function shelfRow(book: BookDto, checkbox: HTMLInputElement, removeBtn: HTMLButtonElement): HTMLElement {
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
    h("td", {}, removeBtn),
  );
}

export async function renderShelves(host: HTMLElement, ctx: ViewCtx): Promise<void> {
  clear(host);
  host.append(h("h1", {}, "Shelves"), loading("Loading shelves…"));

  const errorSlot = h("div", {});
  const nameInput = document.createElement("input");
  nameInput.type = "text";
  nameInput.required = true;
  nameInput.maxLength = 200;
  nameInput.placeholder = "Shelf name";
  nameInput.setAttribute("aria-label", "New shelf name");
  const createForm = h(
    "form",
    { class: "inline-form card", method: "post" },
    nameInput,
    h("button", { type: "submit", class: "btn btn-primary" }, "Create shelf"),
    errorSlot,
  );

  const list = h("div", { class: "shelf-list" });

  const renderList = async (): Promise<void> => {
    clear(list);
    list.append(loading("Loading shelves…"));
    try {
      const shelves = await ctx.api.listShelves();
      clear(list);
      if (shelves.length === 0) {
        list.append(emptyState("You have no shelves yet."));
        return;
      }
      for (const shelf of shelves) {
        const titleLink = document.createElement("a");
        titleLink.href = `/shelves/${encodeURIComponent(shelf.uuid)}`;
        titleLink.textContent = shelf.name;
        titleLink.dataset.route = "";
        list.append(
          h(
            "article",
            { class: "card shelf-card" },
            h("h3", {}, titleLink),
            h(
              "p",
              { class: "muted" },
              `${shelf.book_count} ${shelf.book_count === 1 ? "book" : "books"}${shelf.shared ? " · shared flag set" : ""}`,
            ),
          ),
        );
      }
    } catch (error) {
      clear(list);
      list.append(errorBanner(describeError(error)));
    }
  };

  createForm.addEventListener("submit", (event) => {
    event.preventDefault();
    void (async () => {
      clear(errorSlot);
      const name = nameInput.value.trim();
      if (!name) {
        errorSlot.append(errorBanner("Please give the shelf a name."));
        return;
      }
      try {
        // Sharing is deferred: always create unshared (api_client
        // sends `shared` explicitly; server default is also false).
        await ctx.api.createShelf(name, false);
        nameInput.value = "";
        await renderList();
      } catch (error) {
        errorSlot.append(errorBanner(describeError(error)));
      }
    })();
  });

  clear(host);
  host.append(h("h1", {}, "Shelves"), createForm, list);
  await renderList();

  // Live resync (see `sse_consume.ts`): shelf mutations emit
  // `shelf.created` / `shelf.removed` / `shelf.book_added` /
  // `shelf.book_removed` (owner-filtered server-side), so remote shelf
  // changes repaint the list with no further view work. The create form
  // (name input + errors) lives outside `list`, so an unsent shelf
  // name survives any repaint; there is no selection here.
  subscribeSseRefresh({
    prefixes: ["shelf."],
    isAlive: () => host.isConnected,
    refresh: () => renderList(),
  });
}

export async function renderShelfDetail(host: HTMLElement, ctx: ViewCtx): Promise<void> {
  const shelfUuid = ctx.match.params["uuid"] ?? "";
  clear(host);
  host.append(loading("Loading shelf…"));

  const message = h("div", {});
  const addError = h("div", {});
  const addSearch = document.createElement("input");
  addSearch.type = "search";
  addSearch.placeholder = "Find a book to add…";
  addSearch.setAttribute("aria-label", "Find a book to add");
  const addResults = h("div", {});

  const renderAddResults = async (): Promise<void> => {
    clear(addResults);
    clear(addError);
    const q = addSearch.value.trim();
    if (!q) return;
    try {
      const hits = await ctx.api.search(q, 10, 0);
      if (hits.items.length === 0) {
        addResults.append(emptyState("No books found."));
        return;
      }
      for (const hit of hits.items) {
        const addBtn = h("button", { type: "button", class: "btn" }, "Add");
        addBtn.addEventListener("click", () => {
          void (async () => {
            clear(addError);
            try {
              await ctx.api.addShelfBook(shelfUuid, hit.uuid);
              message.replaceChildren(infoBanner("Added to shelf."));
              await renderShelf();
            } catch (error) {
              if (error instanceof ApiProblemError && error.status === 404) {
                addError.append(errorBanner("That book is no longer visible or does not exist."));
              } else {
                addError.append(errorBanner(describeError(error)));
              }
            }
          })();
        });
        addResults.append(
          h(
            "div",
            { class: "inline-form" },
            h("span", {}, `${displayTitle(hit)}${hit.authors ? ` — ${hit.authors}` : ""}`),
            addBtn,
          ),
        );
      }
    } catch (error) {
      addResults.append(errorBanner(describeError(error)));
    }
  };

  let mode: ViewMode = "grid";
  // Page-scoped selection (the whole shelf is one page here): cleared
  // at the top of every render, so it never leaks across re-renders.
  const selected = new Set<string>();

  function makeRemoveBtn(book: BookDto): HTMLButtonElement {
    const removeBtn = h("button", { type: "button", class: "btn" }, "Remove");
    removeBtn.addEventListener("click", () => {
      void (async () => {
        clear(message);
        try {
          await ctx.api.removeShelfBook(shelfUuid, book.uuid);
          await renderShelf();
        } catch (error) {
          message.replaceChildren(errorBanner(describeError(error)));
        }
      })();
    });
    return removeBtn;
  }

  function buildModeButtons(): { controls: HTMLElement; sync: () => void } {
    const controls = h("div", { class: "view-toggle", role: "group", "aria-label": "Layout" });
    const gridBtn = h("button", { type: "button", class: "btn" }, "Grid");
    const listBtn = h("button", { type: "button", class: "btn" }, "List");
    gridBtn.addEventListener("click", () => { mode = "grid"; sync(); void renderShelf(); });
    listBtn.addEventListener("click", () => { mode = "list"; sync(); void renderShelf(); });
    function sync(): void {
      gridBtn.setAttribute("aria-pressed", mode === "grid" ? "true" : "false");
      listBtn.setAttribute("aria-pressed", mode === "list" ? "true" : "false");
    }
    sync();
    controls.append(gridBtn, listBtn);
    return { controls, sync };
  }

  function buildShelfBulkBar(items: BookDto[]): ShelfBulk {
    const boxes: HTMLInputElement[] = [];
    const count = h("span", { class: "muted" }, "0 selected");
    const selectAll = document.createElement("input");
    selectAll.type = "checkbox";
    selectAll.setAttribute("aria-label", "Select all on this page");
    const removeBtn = h("button", { type: "button", class: "btn" }, "Remove selected");
    removeBtn.disabled = true;

    function sync(): void {
      count.textContent = `${selected.size} selected`;
      const pageSelected = items.filter((book) => selected.has(book.uuid)).length;
      selectAll.checked = items.length > 0 && pageSelected === items.length;
      selectAll.indeterminate = pageSelected > 0 && pageSelected < items.length;
      removeBtn.disabled = selected.size === 0;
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
      sync();
    });
    removeBtn.addEventListener("click", () => {
      void (async () => {
        const uuids = items.filter((book) => selected.has(book.uuid)).map((book) => book.uuid);
        if (uuids.length === 0) return;
        removeBtn.disabled = true;
        clear(message);
        try {
          // No batch-remove endpoint: sequential single removes.
          for (const uuid of uuids) await ctx.api.removeShelfBook(shelfUuid, uuid);
          selected.clear();
          await renderShelf();
          message.replaceChildren(infoBanner(`Removed ${uuids.length} book${uuids.length === 1 ? "" : "s"} from shelf.`));
        } catch (error) {
          message.replaceChildren(errorBanner(describeError(error)));
          sync();
        }
      })();
    });

    const bar = h(
      "div",
      { class: "bulk-bar inline-form" },
      h("label", { class: "check" }, selectAll, " Select all on page"),
      count,
      removeBtn,
    );
    return { bar, sync, boxes };
  }

  function cardFor(book: BookDto, bulk: ShelfBulk): HTMLElement {
    const box = selectionCheckbox(book, selected, bulk.sync);
    bulk.boxes.push(box);
    return shelfCard(book, box, makeRemoveBtn(book));
  }

  function rowFor(book: BookDto, bulk: ShelfBulk): HTMLElement {
    const box = selectionCheckbox(book, selected, bulk.sync);
    bulk.boxes.push(box);
    return shelfRow(book, box, makeRemoveBtn(book));
  }

  const booksHost = h("div", { class: "shelf-books" });
  // `preserveSelection` is for live SSE repaints only (the bulk
  // selection is in-progress state); user-triggered renders clear
  // it, like the library view.
  const renderShelf = async (preserveSelection = false): Promise<void> => {
    if (!preserveSelection) selected.clear();
    clear(booksHost);
    try {
      const shelf = await ctx.api.getShelf(shelfUuid);
      const deleteBtn = h("button", { type: "button", class: "btn btn-danger" }, "Delete shelf");
      deleteBtn.addEventListener("click", () => {
        void (async () => {
          try {
            await ctx.api.deleteShelf(shelfUuid);
            ctx.router.navigate("/shelves");
          } catch (error) {
            message.replaceChildren(errorBanner(describeError(error)));
          }
        })();
      });
      const { controls: modeButtons } = buildModeButtons();
      const head = h(
        "div",
        { class: "page-head" },
        h("h1", {}, shelf.name),
        h("p", { class: "muted" }, `${shelf.book_count} ${shelf.book_count === 1 ? "book" : "books"}`),
        modeButtons,
        deleteBtn,
      );
      booksHost.append(head);
      if (shelf.books.length === 0) {
        booksHost.append(emptyState("This shelf is empty."));
      } else {
        const bulk = buildShelfBulkBar(shelf.books);
        booksHost.append(bulk.bar);
        if (mode === "grid") {
          const grid = h("div", { class: "book-grid" });
          for (const book of shelf.books) grid.append(cardFor(book, bulk));
          booksHost.append(grid);
        } else {
          const table = h("table", { class: "table" });
          const tbody = h("tbody", {});
          for (const book of shelf.books) tbody.append(rowFor(book, bulk));
          table.append(
            h("thead", {}, h("tr", {}, h("th", {}, ""), h("th", {}, "Title"), h("th", {}, "Authors"), h("th", {}, "Series"), h("th", {}, "Year"), h("th", {}, "Lang"), h("th", {}, ""))),
            tbody,
          );
          booksHost.append(table);
        }
        bulk.sync();
      }
    } catch (error) {
      const notFound = error instanceof ApiProblemError && error.status === 404;
      booksHost.append(errorBanner(notFound ? "Shelf not found." : describeError(error)));
    }
  };

  const addForm = h(
    "form",
    { class: "inline-form", method: "get" },
    addSearch,
    h("button", { type: "submit", class: "btn" }, "Find"),
    addError,
  );
  addForm.addEventListener("submit", (event) => {
    event.preventDefault();
    void renderAddResults();
  });

  clear(host);
  host.append(booksHost, message, h("h2", {}, "Add a book"), addForm, addResults);
  await renderShelf();

  // Live resync (see `sse_consume.ts`): book titles on this shelf
  // change with `book.` / `books.` edits elsewhere (`file.` covers
  // the filename-fallback title), and `shelf.*` (owner-filtered)
  // covers remote filing/removal of books, so every remote shelf
  // change repaints with no further view work. Preservation: the
  // add-book search + results, the message banner, and the add form
  // all live outside `booksHost`, and the bulk selection survives via
  // `renderShelf(true)` — so no deferral is needed.
  subscribeSseRefresh({
    prefixes: ["shelf.", "book.", "books.", "file."],
    isAlive: () => host.isConnected,
    refresh: () => renderShelf(true),
  });
}
