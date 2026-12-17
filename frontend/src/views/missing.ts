// Missing files: books whose file vanished from disk. The fix is a
// rescan of the owning collection (Phase 4): writers/admins get an
// inline Rescan per collection (one consistent blocking behavior,
// the same POST the Collections page's writer path uses); the
// collection name links to the Collections page.

import { describeError } from "../api.js";
import type { ViewCtx } from "../view.js";
import { clear, displayTitle, emptyState, errorBanner, h, infoBanner, link, loading } from "../ui.js";

const PAGE_SIZE = 50;

export async function renderMissing(host: HTMLElement, ctx: ViewCtx): Promise<void> {
  let offset = 0;
  clear(host);
  const head = (): HTMLElement =>
    h("div", { class: "page-head" }, h("h1", {}, "Missing files"));
  const status = h("div", {});
  host.append(head(), status, h("div", { id: "missing-body" }));
  const body = host.querySelector("#missing-body") as HTMLElement;

  // Writable collections for the Rescan affordance (level from the
  // caller's perspective; admins see all as write). Failure degrades
  // to no Rescan buttons — the listing stays usable.
  let writable = new Set<string>();
  try {
    const collections = await ctx.api.listCollections();
    writable = new Set(
      collections.filter((entry) => entry.level === "write").map((entry) => entry.name),
    );
  } catch {
    writable = new Set();
  }
  // (status lives above the body, so re-renders never wipe it.)
  const doRescan = async (name: string, button: HTMLButtonElement): Promise<void> => {
    void (async () => {
      clear(status);
      button.disabled = true;
      button.textContent = "Scanning…";
      try {
        const result = await ctx.api.scanCollection(name);
        status.append(
          infoBanner(
            `Scan of "${name}" complete: ${result.added} added, ${result.updated} updated, ${result.moved} moved, ${result.restored} restored, ${result.missing} missing.`,
          ),
        );
        await render();
      } catch (error) {
        status.append(errorBanner(describeError(error)));
        button.disabled = false;
        button.textContent = "Rescan";
      }
    })();
  };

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
        // Per-collection fix (Phase 4): writers/admins get an inline
        // Rescan right where the missing file is reported; the
        // collection name links to the Collections page.
        const collectionCell: Array<HTMLElement | string> = [link("/collections", item.collection_name)];
        if (writable.has(item.collection_name)) {
          const rescan = h("button", { type: "button", class: "btn" }, "Rescan");
          rescan.setAttribute("aria-label", `Rescan collection ${item.collection_name}`);
          rescan.addEventListener("click", () => {
            void doRescan(item.collection_name, rescan as HTMLButtonElement);
          });
          collectionCell.push(" ", rescan);
        }
        tbody.append(
          h(
            "tr",
            {},
            h("td", {}, titleLink),
            h("td", {}, item.filename),
            h("td", {}, ...collectionCell),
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
