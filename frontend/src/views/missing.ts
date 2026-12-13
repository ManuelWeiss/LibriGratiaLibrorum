// Missing files: books whose file vanished from disk (read-only
// listing; rescan fixes it server-side via the CLI).

import { describeError } from "../api.js";
import type { ViewCtx } from "../view.js";
import { clear, displayTitle, emptyState, errorBanner, h, loading } from "../ui.js";

const PAGE_SIZE = 50;

export async function renderMissing(host: HTMLElement, ctx: ViewCtx): Promise<void> {
  let offset = 0;
  clear(host);
  host.append(h("h1", {}, "Missing files"), h("div", { id: "missing-body" }));
  const body = host.querySelector("#missing-body") as HTMLElement;

  const render = async (): Promise<void> => {
    clear(body);
    body.append(loading("Loading missing files…"));
    try {
      const page = await ctx.api.listMissing(PAGE_SIZE, offset);
      clear(body);
      if (page.items.length === 0) {
        body.append(emptyState("No missing files. Everything scanned is on disk."));
        return;
      }
      const table = h("table", { class: "table" });
      const tbody = h("tbody", {});
      for (const item of page.items) {
        const titleLink = document.createElement("a");
        titleLink.href = `/books/${encodeURIComponent(item.book_uuid)}`;
        titleLink.textContent = displayTitle({ title: item.title, file_name: item.filename });
        titleLink.dataset.route = "";
        tbody.append(
          h(
            "tr",
            {},
            h("td", {}, titleLink),
            h("td", {}, item.filename),
            h("td", {}, item.collection_name),
            h("td", {}, item.missing_since ?? "—"),
          ),
        );
      }
      table.append(
        h("thead", {}, h("tr", {}, h("th", {}, "Book"), h("th", {}, "File"), h("th", {}, "Collection"), h("th", {}, "Missing since"))),
        tbody,
      );
      body.append(table);
      const total = page.total;
      const from = offset + 1;
      const to = Math.min(offset + page.limit, total);
      const prev = h("button", { type: "button", class: "btn", disabled: offset === 0 ? "disabled" : "" }, "← Previous");
      const next = h("button", { type: "button", class: "btn", disabled: to >= total ? "disabled" : "" }, "Next →");
      prev.addEventListener("click", () => { offset = Math.max(0, offset - PAGE_SIZE); void render(); });
      next.addEventListener("click", () => { offset += PAGE_SIZE; void render(); });
      body.append(
        h("div", { class: "pagination" }, prev, h("span", { class: "muted" }, `Showing ${from}–${to} of ${total}`), next),
      );
    } catch (error) {
      clear(body);
      body.append(errorBanner(describeError(error)));
    }
  };

  await render();
}
