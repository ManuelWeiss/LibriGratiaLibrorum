// Book detail: metadata, cover, readable files with download links,
// "split selected into new book", and "add to shelf".

import { ApiProblemError, describeError } from "../api.js";
import type { ViewCtx } from "../view.js";
import { clear, coverImg, displayTitle, errorBanner, formatSize, h, infoBanner, link, loading, seriesLabel } from "../ui.js";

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
    const totalFiles = detail.files.length;
    const selectedFiles = new Set<number>();
    const splitStatus = h("div", {});
    const splitCount = h("span", { class: "muted" }, "0 selected");
    const splitHint = h("span", { class: "muted" }, "");
    const splitBtn = h("button", { type: "button", class: "btn btn-primary" }, "Split selected into new book");
    splitBtn.disabled = true;

    function syncSplit(): void {
      splitCount.textContent = `${selectedFiles.size} selected`;
      const remaining = totalFiles - selectedFiles.size;
      // Client-side enforcement of the server rule: the split must
      // leave at least one file on the source. Counted over the
      // files this table shows (the present files the caller may
      // read); the server 422 is the backstop.
      splitBtn.disabled = selectedFiles.size === 0 || remaining < 1;
      splitHint.textContent =
        selectedFiles.size > 0 && remaining < 1 ? "At least one file must stay on this book." : "";
    }

    const table = h("table", { class: "table" });
    const tbody = h("tbody", {});
    for (const file of detail.files) {
      const box = document.createElement("input");
      box.type = "checkbox";
      box.setAttribute("aria-label", `Select ${file.filename} to split`);
      box.addEventListener("change", () => {
        if (box.checked) {
          selectedFiles.add(file.id);
        } else {
          selectedFiles.delete(file.id);
        }
        syncSplit();
      });
      const download = document.createElement("a");
      download.href = `/api/v1/books/${encodeURIComponent(detail.uuid)}/files/${file.id}/download`;
      download.textContent = `Download ${file.filename}`;
      download.setAttribute("download", file.filename);
      tbody.append(
        h(
          "tr",
          {},
          h("td", {}, box),
          h("td", {}, file.filename),
          h("td", {}, file.format),
          h("td", {}, formatSize(file.size)),
          h("td", {}, download),
        ),
      );
    }
    table.append(
      h("thead", {}, h("tr", {}, h("th", {}, ""), h("th", {}, "File"), h("th", {}, "Format"), h("th", {}, "Size"), h("th", {}, ""))),
      tbody,
    );
    splitBtn.addEventListener("click", () => {
      const ids = detail.files.filter((file) => selectedFiles.has(file.id)).map((file) => file.id);
      if (ids.length === 0) return;
      if (detail.files.length - ids.length < 1) {
        splitStatus.replaceChildren(errorBanner("At least one file must stay on this book."));
        return;
      }
      void (async () => {
        clear(splitStatus);
        splitBtn.disabled = true;
        try {
          const result = await ctx.api.splitBook(detail.uuid, ids);
          ctx.router.navigate(`/books/${encodeURIComponent(result.new_book_uuid)}`);
        } catch (error) {
          splitStatus.append(errorBanner(describeError(error)));
          syncSplit();
        }
      })();
    });
    filesSection.append(
      table,
      h("div", { class: "bulk-bar inline-form" }, splitCount, splitHint, splitBtn),
      splitStatus,
    );
  }

  const shelfSection = h("section", { class: "add-shelf" }, h("h2", {}, "Add to shelf"));
  const shelfStatus = h("div", {});
  shelfSection.append(shelfStatus);
  try {
    const shelves = await ctx.api.listShelves();
    if (shelves.length === 0) {
      shelfSection.append(
        h(
          "p",
          { class: "help-block" },
          "No shelves yet — ",
          link("/shelves", "create one on the Shelves page"),
          " to file this book here.",
        ),
      );
    } else {
      const select = document.createElement("select");
      select.setAttribute("aria-label", "Choose a shelf");
      const placeholder = document.createElement("option");
      placeholder.value = "";
      placeholder.textContent = "Choose shelf…";
      select.append(placeholder);
      for (const shelf of shelves) {
        const option = document.createElement("option");
        option.value = shelf.uuid;
        option.textContent = shelf.name;
        select.append(option);
      }
      const picker = h("label", { class: "shelf-picker" }, "Shelf", select);
      const addBtn = h("button", { type: "button", class: "btn" }, "Add");
      addBtn.disabled = true;
      select.addEventListener("change", () => {
        addBtn.disabled = select.value === "";
      });
      addBtn.addEventListener("click", () => {
        void (async () => {
          if (select.value === "") return;
          clear(shelfStatus);
          try {
            await ctx.api.addShelfBook(select.value, detail.uuid);
            shelfStatus.append(infoBanner("Added to shelf."));
          } catch (error) {
            shelfStatus.append(errorBanner(describeError(error)));
          }
        })();
      });
      shelfSection.append(h("div", { class: "inline-form" }, picker, addBtn));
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
