// Exact-duplicate groups (same full content hash on ≥2 present
// files). Read-only: merging is a later slice, not this UI.

import { describeError } from "../api.js";
import type { ViewCtx } from "../view.js";
import { clear, displayTitle, emptyState, errorBanner, h, loading, shortHash } from "../ui.js";

const PAGE_SIZE = 50;

export async function renderDuplicates(host: HTMLElement, ctx: ViewCtx): Promise<void> {
  let offset = 0;
  clear(host);
  host.append(h("h1", {}, "Duplicates"), h("div", { id: "duplicates-body" }));
  const body = host.querySelector("#duplicates-body") as HTMLElement;

  const render = async (): Promise<void> => {
    clear(body);
    body.append(loading("Loading duplicate groups…"));
    try {
      const page = await ctx.api.listDuplicates(PAGE_SIZE, offset);
      clear(body);
      if (page.groups.length === 0) {
        body.append(emptyState("No duplicate groups. Every file has a unique content hash."));
        return;
      }
      for (const group of page.groups) {
        const table = h("table", { class: "table" });
        const tbody = h("tbody", {});
        for (const file of group.files) {
          const titleLink = document.createElement("a");
          titleLink.href = `/books/${encodeURIComponent(file.book_uuid)}`;
          titleLink.textContent = displayTitle({ title: file.title, file_name: file.filename });
          titleLink.dataset.route = "";
          tbody.append(
            h(
              "tr",
              {},
              h("td", {}, titleLink),
              h("td", {}, file.filename),
              h("td", {}, file.format),
              h("td", {}, file.collection_name),
            ),
          );
        }
        table.append(
          h("thead", {}, h("tr", {}, h("th", {}, "Book"), h("th", {}, "File"), h("th", {}, "Format"), h("th", {}, "Collection"))),
          tbody,
        );
        body.append(
          h(
            "section",
            { class: "card dup-group" },
            h("h2", {}, `Hash ${shortHash(group.content_hash)}`),
            h("p", { class: "muted" }, `${group.book_count} books · ${group.file_count} files`),
            table,
          ),
        );
      }
      const total = page.total;
      const from = offset + 1;
      const to = Math.min(offset + page.limit, total);
      const prev = h("button", { type: "button", class: "btn", disabled: offset === 0 ? "disabled" : "" }, "← Previous");
      const next = h("button", { type: "button", class: "btn", disabled: to >= total ? "disabled" : "" }, "Next →");
      prev.addEventListener("click", () => { offset = Math.max(0, offset - PAGE_SIZE); void render(); });
      next.addEventListener("click", () => { offset += PAGE_SIZE; void render(); });
      body.append(
        h("div", { class: "pagination" }, prev, h("span", { class: "muted" }, `Showing ${from}–${to} of ${total} groups`), next),
      );
    } catch (error) {
      body.append(errorBanner(describeError(error)));
    }
  };

  await render();
}
