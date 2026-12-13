// Collections: list of what the caller may see, plus a Rescan action
// for collections the caller may write to (the server enforces the
// write check regardless of whether the button is rendered).

import { describeError, type CollectionDto, type ScanResponse } from "../api.js";
import type { ViewCtx } from "../view.js";
import { clear, emptyState, errorBanner, h, infoBanner, loading } from "../ui.js";

function scanMessage(name: string, result: ScanResponse): string {
  return `Scan of "${name}" complete: ${result.added} added, ${result.updated} updated, ${result.moved} moved, ${result.restored} restored, ${result.missing} missing (${result.outcome}, generation ${result.generation}).`;
}

export async function renderCollections(host: HTMLElement, ctx: ViewCtx): Promise<void> {
  clear(host);
  host.append(
    h("div", { class: "page-head" }, h("h1", {}, "Collections")),
    loading("Loading collections…"),
  );
  let collections: CollectionDto[];
  try {
    collections = await ctx.api.listCollections();
  } catch (error) {
    clear(host);
    host.append(
      h("div", { class: "page-head" }, h("h1", {}, "Collections")),
      errorBanner(describeError(error)),
    );
    return;
  }
  clear(host);
  const status = h("div", {});
  if (collections.length === 0) {
    host.append(
      h("div", { class: "page-head" }, h("h1", {}, "Collections")),
      status,
      emptyState("No collections are shared with you."),
    );
    return;
  }
  const table = h("table", { class: "table" });
  // Keep the status banner across table refreshes: rebuilding the
  // tbody only replaces the rows, never the banner above them.
  function buildRows(rows: CollectionDto[]): HTMLTableSectionElement {
    const tbody = h("tbody", {});
    for (const collection of rows) {
      const cells = [
        h("td", {}, collection.name),
        h("td", {}, collection.mode),
        h("td", {}, collection.level),
        h("td", {}, String(collection.book_count)),
      ];
      // The button renders only when the row's level grants write;
      // the server re-checks write on every POST regardless.
      if (collection.level === "write") {
        const button = h("button", { type: "button", class: "btn" }, "Rescan");
        button.addEventListener("click", () => {
          void (async () => {
            clear(status);
            button.disabled = true;
            button.textContent = "Scanning…";
            try {
              const result = await ctx.api.scanCollection(collection.name);
              status.append(infoBanner(scanMessage(collection.name, result)));
              // Refresh the table (counts may have changed); the
              // fresh rows carry fresh buttons, so this button is gone.
              const refreshed = await ctx.api.listCollections();
              const current = table.querySelector("tbody");
              if (current) table.replaceChild(buildRows(refreshed), current);
            } catch (error) {
              status.append(errorBanner(describeError(error)));
              button.disabled = false;
              button.textContent = "Rescan";
            }
          })();
        });
        cells.push(h("td", {}, button));
      } else {
        cells.push(h("td", {}));
      }
      tbody.append(h("tr", {}, ...cells));
    }
    return tbody;
  }
  table.append(
    h(
      "thead",
      {},
      h(
        "tr",
        {},
        h("th", {}, "Name"),
        h("th", {}, "Mode"),
        h("th", {}, "Access"),
        h("th", {}, "Books"),
        h("th", {}, "Actions"),
      ),
    ),
    buildRows(collections),
  );
  host.append(h("div", { class: "page-head" }, h("h1", {}, "Collections")), status, table);
}
