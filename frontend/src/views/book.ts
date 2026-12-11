// Book detail: metadata, cover, readable files with download links,
// and "add to shelf" (shelf endpoints only).

import { ApiProblemError, describeError } from "../api.js";
import type { ViewCtx } from "../view.js";
import { clear, coverImg, displayTitle, errorBanner, formatSize, h, infoBanner, loading, seriesLabel } from "../ui.js";

export async function renderBook(host: HTMLElement, ctx: ViewCtx): Promise<void> {
  const uuid = ctx.match.params["uuid"] ?? "";
  clear(host);
  host.append(loading("Loading book…"));
  let detail;
  try {
    detail = await ctx.api.getBook(uuid);
  } catch (error) {
    clear(host);
    const notFound = error instanceof ApiProblemError && error.status === 404;
    host.append(
      h("h1", {}, notFound ? "Book not found" : "Book"),
      errorBanner(notFound ? "This book could not be found." : describeError(error)),
    );
    return;
  }

  clear(host);
  const searchLink = (text: string, query: string): HTMLElement => {
    const a = document.createElement("a");
    a.href = `/books?q=${encodeURIComponent(query)}`;
    a.dataset.route = "";
    a.textContent = text;
    return a;
  };
  const title = displayTitle(detail);
  const meta: Array<[string, string | HTMLElement]> = [];
  meta.push(["Title", title]);
  // Authors arrive as one joined string ("Last, First" form), which
  // cannot be split reliably — link the whole value as one search,
  // exactly like clicking the author facet in the library view.
  if (detail.authors) meta.push(["Authors", searchLink(detail.authors, detail.authors)]);
  const series = seriesLabel(detail.series, detail.series_index);
  // Search the bare series name (without the #index suffix).
  if (series && detail.series) meta.push(["Series", searchLink(series, detail.series)]);
  if (detail.publisher) meta.push(["Publisher", detail.publisher]);
  if (detail.pubdate) meta.push(["Published", detail.pubdate]);
  if (detail.language) meta.push(["Language", detail.language]);
  if (detail.source_rating !== null) meta.push(["Rating", String(detail.source_rating)]);
  const dl = h("dl", { class: "meta-list" });
  for (const [term, value] of meta) {
    dl.append(h("dt", {}, term), h("dd", {}, value));
  }

  const filesSection = h("section", { class: "files" }, h("h2", {}, "Files"));
  if (detail.files.length === 0) {
    filesSection.append(errorBanner("No readable files for this book."));
  } else {
    const table = h("table", { class: "table" });
    const tbody = h("tbody", {});
    for (const file of detail.files) {
      const download = document.createElement("a");
      download.href = `/api/v1/books/${encodeURIComponent(detail.uuid)}/files/${file.id}/download`;
      download.textContent = `Download ${file.filename}`;
      download.setAttribute("download", file.filename);
      tbody.append(
        h(
          "tr",
          {},
          h("td", {}, file.filename),
          h("td", {}, file.format),
          h("td", {}, formatSize(file.size)),
          h("td", {}, download),
        ),
      );
    }
    table.append(
      h("thead", {}, h("tr", {}, h("th", {}, "File"), h("th", {}, "Format"), h("th", {}, "Size"), h("th", {}, ""))),
      tbody,
    );
    filesSection.append(table);
  }

  const shelfSection = h("section", { class: "add-shelf" }, h("h2", {}, "Add to shelf"));
  const shelfStatus = h("div", {});
  shelfSection.append(shelfStatus);
  try {
    const shelves = await ctx.api.listShelves();
    if (shelves.length === 0) {
      shelfSection.append(h("p", { class: "muted" }, "You have no shelves yet."));
    } else {
      const select = document.createElement("select");
      select.setAttribute("aria-label", "Choose a shelf");
      for (const shelf of shelves) {
        const option = document.createElement("option");
        option.value = shelf.uuid;
        option.textContent = shelf.name;
        select.append(option);
      }
      const addBtn = h("button", { type: "button", class: "btn" }, "Add");
      addBtn.addEventListener("click", () => {
        void (async () => {
          clear(shelfStatus);
          try {
            await ctx.api.addShelfBook(select.value, detail.uuid);
            shelfStatus.append(infoBanner("Added to shelf."));
          } catch (error) {
            shelfStatus.append(errorBanner(describeError(error)));
          }
        })();
      });
      shelfSection.append(h("div", { class: "inline-form" }, select, addBtn));
    }
  } catch {
    // Shelves are optional here; the detail page stays usable.
    shelfSection.append(h("p", { class: "muted" }, "Shelf picker unavailable."));
  }

  host.append(
    h("div", { class: "book-head" }, coverImg(detail.uuid, `Cover of ${title}`), h("div", {}, h("h1", {}, title), dl)),
    filesSection,
    shelfSection,
  );
}
