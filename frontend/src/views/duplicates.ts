// Exact-duplicate groups (same full content hash on ≥2 present
// files) with merge: checkbox per book, a per-group "Merge
// selected" bar, an inline confirm step, then navigate to the
// survivor. Selection is page-scoped (cleared on every re-render,
// like the library view).

import { describeError } from "../api.js";
import type { DuplicateFileDto, DuplicateGroupDto } from "../api.js";
import type { ViewCtx } from "../view.js";
import { clear, displayTitle, emptyState, errorBanner, h, loading, shortHash } from "../ui.js";

const PAGE_SIZE = 50;

function duplicateTitle(file: DuplicateFileDto): string {
  return displayTitle({ title: file.title, file_name: file.filename });
}

/** Distinct books in the group, in first-appearance (listed) order. */
function distinctBooks(group: DuplicateGroupDto): Array<{ uuid: string; title: string }> {
  const seen = new Set<string>();
  const books: Array<{ uuid: string; title: string }> = [];
  for (const file of group.files) {
    if (seen.has(file.book_uuid)) continue;
    seen.add(file.book_uuid);
    books.push({ uuid: file.book_uuid, title: duplicateTitle(file) });
  }
  return books;
}

/**
 * One duplicate group card: file table + merge bar.
 *
 * Survivor UX (unified in Phase 4): a radio picker in the confirm
 * step, first listed book as the default — the same control as the
 * Library merge. The survivor is sent explicitly as `into` with the
 * uuids in listed order, so the server default (first listed)
 * agrees. A book with several files in the group shares one
 * checkbox state across all its rows.
 */
function buildGroupCard(group: DuplicateGroupDto, ctx: ViewCtx): HTMLElement {
  const books = distinctBooks(group);
  const mergeable = books.length >= 2;
  const selected = new Set<string>();
  const entries: Array<{ uuid: string; box: HTMLInputElement }> = [];
  const status = h("div", {});
  const confirmSlot = h("div", {});
  const count = h("span", { class: "muted" }, "0 selected");
  const survivorLabel = h("span", { class: "muted" }, "");
  const mergeBtn = h("button", { type: "button", class: "btn btn-primary" }, "Merge selected");
  mergeBtn.disabled = true;

  function selectedInOrder(): Array<{ uuid: string; title: string }> {
    return books.filter((book) => selected.has(book.uuid));
  }

  function sync(): void {
    const chosen = selectedInOrder();
    count.textContent = `${chosen.length} selected`;
    const survivor = chosen[0];
    survivorLabel.textContent =
      chosen.length >= 2 && survivor ? `Survivor defaults to ${survivor.title}` : "";
    mergeBtn.disabled = chosen.length < 2;
    // A checkbox change invalidates any open confirm snapshot.
    clear(confirmSlot);
  }

  const table = h("table", { class: "table" });
  const tbody = h("tbody", {});
  for (const file of group.files) {
    const titleLink = document.createElement("a");
    titleLink.href = `/books/${encodeURIComponent(file.book_uuid)}`;
    titleLink.textContent = duplicateTitle(file);
    titleLink.dataset.route = "";
    if (mergeable) {
      const box = document.createElement("input");
      box.type = "checkbox";
      box.setAttribute("aria-label", `Select ${duplicateTitle(file)} for merge`);
      box.addEventListener("change", () => {
        if (box.checked) {
          selected.add(file.book_uuid);
        } else {
          selected.delete(file.book_uuid);
        }
        for (const entry of entries) entry.box.checked = selected.has(entry.uuid);
        sync();
      });
      entries.push({ uuid: file.book_uuid, box });
      tbody.append(
        h(
          "tr",
          {},
          h("td", {}, box),
          h("td", {}, titleLink),
          h("td", {}, file.filename),
          h("td", {}, file.format),
          h("td", {}, file.collection_name),
        ),
      );
    } else {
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
  }
  table.append(
    mergeable
      ? h("thead", {}, h("tr", {}, h("th", {}, ""), h("th", {}, "Book"), h("th", {}, "File"), h("th", {}, "Format"), h("th", {}, "Collection")))
      : h("thead", {}, h("tr", {}, h("th", {}, "Book"), h("th", {}, "File"), h("th", {}, "Format"), h("th", {}, "Collection"))),
    tbody,
  );

  // Group heading (Phase 4): the first book's title leads — the hash
  // is an implementation detail demoted to small muted detail.
  const lead = books[0];
  const section = h(
    "section",
    { class: "card dup-group" },
    h("h2", {}, lead ? lead.title : "Duplicate group"),
    h("p", { class: "muted" }, `${group.book_count} books · ${group.file_count} files`),
    h("p", { class: "muted hash-detail" }, `Content hash ${shortHash(group.content_hash)}`),
    table,
  );

  if (!mergeable) {
    section.append(h("p", { class: "muted" }, "Only one book carries this hash — there is nothing to merge."));
    return section;
  }

  mergeBtn.addEventListener("click", () => {
    const chosen = selectedInOrder();
    if (chosen.length < 2) return;
    const first = chosen[0];
    if (!first) return;
    clear(status);
    clear(confirmSlot);
    let survivorUuid = first.uuid;
    const text = h("p", {});
    function setText(): void {
      const survivorTitle = chosen.find((book) => book.uuid === survivorUuid)?.title ?? first.title;
      text.textContent = `Merge ${chosen.length} books into "${survivorTitle}"? Authors and files are unioned, locked metadata wins, and the other ${chosen.length - 1} books are hidden into the survivor.`;
    }
    // Radio survivor picker — the same control as the Library
    // merge (Phase 4 unification); the first listed book is the
    // default, matching the server's first-listed default.
    const picker = h("div", {});
    chosen.forEach((book, index) => {
      const radio = document.createElement("input");
      radio.type = "radio";
      radio.name = "merge-survivor";
      radio.value = book.uuid;
      radio.checked = index === 0;
      radio.setAttribute("aria-label", `Keep ${book.title}`);
      radio.addEventListener("change", () => {
        survivorUuid = radio.value;
        setText();
      });
      picker.append(h("label", { class: "check" }, radio, ` ${book.title}`));
    });
    setText();
    const cancelBtn = h("button", { type: "button", class: "btn" }, "Cancel");
    const confirmBtn = h("button", { type: "button", class: "btn btn-danger" }, "Confirm merge");
    cancelBtn.addEventListener("click", () => {
      clear(confirmSlot);
    });
    confirmBtn.addEventListener("click", () => {
      void (async () => {
        confirmBtn.disabled = true;
        cancelBtn.disabled = true;
        mergeBtn.disabled = true;
        clear(status);
        try {
          const uuids = chosen.map((book) => book.uuid);
          const result = await ctx.api.mergeBooks(uuids, survivorUuid);
          ctx.router.navigate(`/books/${encodeURIComponent(result.survivor_uuid)}`);
        } catch (error) {
          clear(confirmSlot);
          status.append(errorBanner(describeError(error)));
          sync();
        }
      })();
    });
    confirmSlot.append(
      h("div", { class: "bulk-bar" }, text, picker, h("div", { class: "inline-form" }, cancelBtn, confirmBtn)),
    );
  });

  section.append(
    h("div", { class: "bulk-bar inline-form" }, count, survivorLabel, mergeBtn),
    status,
    confirmSlot,
  );
  return section;
}

export async function renderDuplicates(host: HTMLElement, ctx: ViewCtx): Promise<void> {
  let offset = 0;
  clear(host);
  host.append(
    h("div", { class: "page-head" }, h("h1", {}, "Duplicates")),
    h("div", { id: "duplicates-body" }),
  );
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
        body.append(buildGroupCard(group, ctx));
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
      clear(body);
      body.append(errorBanner(describeError(error)));
    }
  };

  await render();
}
