// Shelves: list + create, and per-shelf detail (add/remove books).
// Shelves are own-only; the `shared` flag is accepted for API
// compatibility but grants nothing server-side (no share table yet).

import { ApiProblemError, describeError } from "../api.js";
import type { ViewCtx } from "../view.js";
import { clear, displayTitle, emptyState, errorBanner, h, infoBanner, loading } from "../ui.js";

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
  const sharedInput = document.createElement("input");
  sharedInput.type = "checkbox";
  const createForm = h(
    "form",
    { class: "inline-form card", method: "post" },
    nameInput,
    h("label", { class: "check" }, sharedInput, "Shared (stored only; no sharing yet)"),
    h("button", { type: "submit", class: "btn btn-primary" }, "Create shelf"),
    errorSlot,
  );

  const list = h("div", { class: "shelf-list" });

  const renderList = async (): Promise<void> => {
    clear(list);
    try {
      const shelves = await ctx.api.listShelves();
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
        await ctx.api.createShelf(name, sharedInput.checked);
        nameInput.value = "";
        sharedInput.checked = false;
        await renderList();
      } catch (error) {
        errorSlot.append(errorBanner(describeError(error)));
      }
    })();
  });

  clear(host);
  host.append(h("h1", {}, "Shelves"), createForm, list);
  await renderList();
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

  const booksHost = h("div", { class: "shelf-books" });
  const renderShelf = async (): Promise<void> => {
    clear(booksHost);
    try {
      const shelf = await ctx.api.getShelf(shelfUuid);
      const head = h(
        "div",
        { class: "page-head" },
        h("h1", {}, shelf.name),
        h("p", { class: "muted" }, `${shelf.book_count} ${shelf.book_count === 1 ? "book" : "books"}`),
      );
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
      head.append(deleteBtn);
      booksHost.append(head);
      if (shelf.books.length === 0) {
        booksHost.append(emptyState("This shelf is empty."));
      } else {
        const table = h("table", { class: "table" });
        const tbody = h("tbody", {});
        for (const book of shelf.books) {
          const titleLink = document.createElement("a");
          titleLink.href = `/books/${encodeURIComponent(book.uuid)}`;
          titleLink.textContent = displayTitle(book);
          titleLink.dataset.route = "";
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
          tbody.append(
            h("tr", {}, h("td", {}, titleLink), h("td", {}, book.authors ?? "—"), h("td", {}, removeBtn)),
          );
        }
        table.append(
          h("thead", {}, h("tr", {}, h("th", {}, "Title"), h("th", {}, "Authors"), h("th", {}, ""))),
          tbody,
        );
        booksHost.append(table);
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
}
