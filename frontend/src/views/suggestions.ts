// Merge suggestions (plan §12 item 4, suggest-only): groups from
// shared identifiers / title+author. A separate /suggestions view
// (not a duplicates extension) because the duplicates view is
// exact-hash only, while suggestions carry a reason + confidence.
//
// Banner contract: "Nothing auto-applies." Queued generation is
// explicit (Refresh enqueues the `suggest_merges` job; the server
// worker runs it on its 5s poll). Accept reuses the same merge
// validation server-side; Dismiss tombstones the group so later
// generations never resurrect it. Selection is page-scoped and
// cleared on every re-render, like duplicates/library.

import { describeError } from "../api.js";
import type {
  SuggestionBookDto,
  SuggestionDto,
  SuggestionsResponse,
} from "../api.js";
import type { ViewCtx } from "../view.js";
import {
  clear,
  displayTitle,
  emptyState,
  errorBanner,
  h,
  infoBanner,
  joinNames,
  loading,
} from "../ui.js";

const PAGE_SIZE = 50;

function suggestionTitle(book: SuggestionBookDto): string {
  return displayTitle({ title: book.title, file_name: book.file_name });
}

function reasonLabel(reason: string): string {
  return reason === "identifier" ? "identifier" : "title+author";
}

function buildGroupCard(
  group: SuggestionDto,
  ctx: ViewCtx,
  onDismissed: () => Promise<void>,
): HTMLElement {
  const selected = new Set<string>();
  const entries: Array<{ uuid: string; box: HTMLInputElement }> = [];
  const status = h("div", {});
  const confirmSlot = h("div", {});
  const count = h("span", { class: "muted" }, "0 selected");
  const survivorLabel = h("span", { class: "muted" }, "");
  const mergeBtn = h("button", { type: "button", class: "btn btn-primary" }, "Merge selected");
  mergeBtn.disabled = true;
  const dismissBtn = h("button", { type: "button", class: "btn" }, "Dismiss");

  function selectedInOrder(): SuggestionBookDto[] {
    return group.books.filter((book) => selected.has(book.book_uuid));
  }

  function sync(): void {
    const chosen = selectedInOrder();
    count.textContent = `${chosen.length} selected`;
    const survivor = chosen[0];
    survivorLabel.textContent =
      chosen.length >= 2 && survivor ? `Survivor defaults to ${suggestionTitle(survivor)}` : "";
    mergeBtn.disabled = chosen.length < 2;
    // A checkbox change invalidates any open confirm snapshot.
    clear(confirmSlot);
  }

  const table = h("table", { class: "table" });
  const tbody = h("tbody", {});
  for (const book of group.books) {
    const titleLink = document.createElement("a");
    titleLink.href = `/books/${encodeURIComponent(book.book_uuid)}`;
    titleLink.textContent = suggestionTitle(book);
    titleLink.dataset.route = "";
    const box = document.createElement("input");
    box.type = "checkbox";
    box.setAttribute("aria-label", `Select ${suggestionTitle(book)} for merge`);
    box.addEventListener("change", () => {
      if (box.checked) {
        selected.add(book.book_uuid);
      } else {
        selected.delete(book.book_uuid);
      }
      for (const entry of entries) entry.box.checked = selected.has(entry.uuid);
      sync();
    });
    entries.push({ uuid: book.book_uuid, box });
    tbody.append(
      h(
        "tr",
        {},
        h("td", {}, box),
        h("td", {}, titleLink),
        h("td", {}, joinNames(book.authors) || "—"),
        h("td", {}, book.file_name ?? "—"),
      ),
    );
  }
  table.append(
    h("thead", {}, h("tr", {}, h("th", {}, ""), h("th", {}, "Book"), h("th", {}, "Authors"), h("th", {}, "File"))),
    tbody,
  );

  const section = h(
    "section",
    { class: "card dup-group" },
    h("h2", {}, `${reasonLabel(group.reason)} match · confidence ${group.score.toFixed(2)}`),
    h("p", { class: "muted" }, group.detail),
    h("p", { class: "muted" }, `${group.books.length} books`),
    table,
  );

  mergeBtn.addEventListener("click", () => {
    const chosen = selectedInOrder();
    if (chosen.length < 2) return;
    const first = chosen[0];
    if (!first) return;
    clear(status);
    clear(confirmSlot);
    let survivorUuid = first.book_uuid;
    const text = h("p", {});
    function setText(): void {
      const survivorTitle =
        suggestionTitle(chosen.find((book) => book.book_uuid === survivorUuid) ?? first);
      text.textContent = `Merge ${chosen.length} books into "${survivorTitle}"? Authors and files are unioned, locked metadata wins, and the other ${chosen.length - 1} books are hidden into the survivor.`;
    }
    // Radio survivor picker — the same control as the Library and
    // Duplicates merges (Phase 4 unification); first listed book is
    // the default.
    const picker = h("div", {});
    chosen.forEach((book, index) => {
      const radio = document.createElement("input");
      radio.type = "radio";
      radio.name = "merge-survivor";
      radio.value = book.book_uuid;
      radio.checked = index === 0;
      radio.setAttribute("aria-label", `Keep ${suggestionTitle(book)}`);
      radio.addEventListener("change", () => {
        survivorUuid = radio.value;
        setText();
      });
      picker.append(h("label", { class: "check" }, radio, ` ${suggestionTitle(book)}`));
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
          const uuids = chosen.map((book) => book.book_uuid);
          const result = await ctx.api.acceptSuggestion(group.id, uuids, survivorUuid);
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

  dismissBtn.addEventListener("click", () => {
    void (async () => {
      dismissBtn.disabled = true;
      clear(status);
      try {
        await ctx.api.dismissSuggestion(group.id);
        // Re-fetch the queue (the dismissed group is gone).
        await onDismissed();
      } catch (error) {
        status.append(errorBanner(describeError(error)));
        dismissBtn.disabled = false;
        sync();
      }
    })();
  });

  section.append(
    h("div", { class: "bulk-bar inline-form" }, count, survivorLabel, mergeBtn, dismissBtn),
    status,
    confirmSlot,
  );
  return section;
}

export async function renderSuggestions(host: HTMLElement, ctx: ViewCtx): Promise<void> {
  let offset = 0;
  clear(host);
  host.append(
    h("div", { class: "page-head" }, h("h1", {}, "Suggestions")),
    h("div", { id: "suggestions-body" }),
  );
  const body = host.querySelector("#suggestions-body") as HTMLElement;

  const render = async (): Promise<void> => {
    clear(body);
    body.append(loading("Loading merge suggestions…"));
    try {
      const page: SuggestionsResponse = await ctx.api.listSuggestions(PAGE_SIZE, offset);
      clear(body);
      body.append(
        h("p", { class: "muted" }, "Nothing auto-applies. Suggestions are review-only — merge explicitly or dismiss."),
      );
      const refreshBtn = h("button", { type: "button", class: "btn" }, "Refresh suggestions");
      const refreshStatus = h("div", {});
      let refreshing = false;
      refreshBtn.addEventListener("click", () => {
        if (refreshing) return;
        refreshing = true;
        refreshBtn.disabled = true;
        clear(refreshStatus);
        void (async () => {
          try {
            await ctx.api.refreshSuggestions();
            // The worker runs on its 5s poll; poll the list until
            // it settles (bounded: this page retries every 1s for
            // up to ~30s, matching the e2e expectation budget).
            refreshStatus.append(infoBanner("Generation queued. Waiting for suggestions…"));
            const deadline = Date.now() + 30_000;
            while (Date.now() < deadline) {
              await new Promise((resolve) => setTimeout(resolve, 1000));
              const next = await ctx.api.listSuggestions(PAGE_SIZE, offset);
              if (next.total !== page.total) {
                await render();
                return;
              }
            }
            refreshStatus.append(infoBanner("Generation finished — the queue may be unchanged."));
          } catch (error) {
            refreshStatus.append(errorBanner(describeError(error)));
          } finally {
            refreshing = false;
            refreshBtn.disabled = false;
          }
        })();
      });
      body.append(
        h("div", { class: "bulk-bar inline-form" }, refreshBtn),
        refreshStatus,
      );
      if (page.items.length === 0) {
        body.append(emptyState("No merge suggestions. Refresh to recompute from identifiers and title+author."));
        return;
      }
      for (const group of page.items) {
        body.append(buildGroupCard(group, ctx, render));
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
