// Collections: read-only list of what the caller may see.

import { describeError } from "../api.js";
import type { ViewCtx } from "../view.js";
import { clear, emptyState, errorBanner, h, loading } from "../ui.js";

export async function renderCollections(host: HTMLElement, ctx: ViewCtx): Promise<void> {
  clear(host);
  host.append(
    h("div", { class: "page-head" }, h("h1", {}, "Collections")),
    loading("Loading collections…"),
  );
  try {
    const collections = await ctx.api.listCollections();
    clear(host);
    host.append(h("div", { class: "page-head" }, h("h1", {}, "Collections")));
    if (collections.length === 0) {
      host.append(emptyState("No collections are shared with you."));
      return;
    }
    const table = h("table", { class: "table" });
    const tbody = h("tbody", {});
    for (const collection of collections) {
      tbody.append(
        h(
          "tr",
          {},
          h("td", {}, collection.name),
          h("td", {}, collection.mode),
          h("td", {}, collection.level),
          h("td", {}, String(collection.book_count)),
        ),
      );
    }
    table.append(
      h("thead", {}, h("tr", {}, h("th", {}, "Name"), h("th", {}, "Mode"), h("th", {}, "Access"), h("th", {}, "Books"))),
      tbody,
    );
    host.append(table);
  } catch (error) {
    clear(host);
    host.append(
      h("div", { class: "page-head" }, h("h1", {}, "Collections")),
      errorBanner(describeError(error)),
    );
  }
}
