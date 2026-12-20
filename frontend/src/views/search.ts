// Search page (`/search`, distinct from the API path): full-text
// body search (`GET /api/v1/search/text`) with a Full-text /
// Semantic / Hybrid mode control (Hybrid by default). The Library
// metadata search bar (`/api/v1/search`, facets, chips) is
// untouched — different endpoint, different purpose.
//
// Authz lives server-side (invisible books never appear); this
// view adds no client-side filtering. The response `mode` is the
// EFFECTIVE mode: when it differs from the requested mode (the
// server degrades hybrid/semantic to fulltext when embeddings are
// off), a muted note says so — results are never silently
// presented as the requested mode.
//
// Snippet safety (server contract, `dto_search.rs`): the only
// markup in `snippet` is the FTS5 `<b>` highlight and every other
// byte is stored book text. Rendering splits on the literal
// `<b>` / `</b>` markers into text nodes; never `innerHTML`.

import { describeError } from "../api.js";
import type { TextSearchHitDto, TextSearchMode } from "../api.js";
import type { ViewCtx } from "../view.js";
import { clear, emptyState, errorBanner, h, loading, text } from "../ui.js";

// Matches the other list views' page size (Library default,
// Missing, Duplicates, Suggestions all page at 50).
const PAGE_SIZE = 50;

const EMPTY_HELPER =
  "Type a word or phrase to search inside books. Use Semantic or Hybrid for paraphrases.";
const ZERO_MATCH = "No matches — try different words, or Semantic mode for paraphrases";
const DEGRADED_NOTE = "Embeddings off — showing full-text results";

const MODE_OPTIONS: Array<{ value: TextSearchMode; label: string }> = [
  { value: "fulltext", label: "Full-text" },
  { value: "semantic", label: "Semantic" },
  { value: "hybrid", label: "Hybrid" },
];

function parseMode(raw: string | undefined): TextSearchMode {
  const lower = (raw ?? "").toLowerCase();
  if (lower === "fulltext" || lower === "semantic" || lower === "hybrid") return lower;
  return "hybrid";
}

function modeLabel(mode: TextSearchMode): string {
  return MODE_OPTIONS.find((entry) => entry.value === mode)?.label ?? mode;
}

/**
 * Scores are a search-relevance surface: raw `String(value)` with
 * no rounding (so `2` reads `2` and `0.664` reads `0.664`), the
 * mode-dependent `rank` always as the primary "Score", and the
 * `fts_rank` / `vec_score` components only when present.
 */
function scoreText(hit: TextSearchHitDto): string {
  const parts = [`Score ${String(hit.rank)}`];
  if (hit.fts_rank !== null) parts.push(`FTS ${String(hit.fts_rank)}`);
  if (hit.vec_score !== null) parts.push(`Vector ${String(hit.vec_score)}`);
  return parts.join(" · ");
}

/**
 * Render the server snippet: split on the literal `<b>` / `</b>`
 * markers and append text nodes, with only the marked spans as
 * `<b>` elements. Any other sequence (e.g. `<script>`) stays a
 * literal text node — never an element, never `innerHTML`.
 */
function appendSnippet(host: HTMLElement, snippet: string): void {
  let bold = false;
  for (const part of snippet.split(/(<\/?b>)/)) {
    if (part === "<b>") {
      bold = true;
      continue;
    }
    if (part === "</b>") {
      bold = false;
      continue;
    }
    if (part === "") continue;
    host.append(bold ? h("b", {}, text(part)) : text(part));
  }
}

function hitCard(hit: TextSearchHitDto): HTMLElement {
  const titleLink = document.createElement("a");
  titleLink.href = `/books/${encodeURIComponent(hit.book_uuid)}`;
  titleLink.textContent = hit.book_title || "Untitled";
  titleLink.dataset.route = "";
  const card = h("article", { class: "card" }, h("h3", {}, titleLink));
  const place = [hit.chapter_title, hit.location].filter((part) => part !== null && part !== "");
  if (place.length > 0) card.append(h("p", { class: "muted" }, place.join(" · ")));
  const snippetEl = h("p", {});
  appendSnippet(snippetEl, hit.snippet);
  card.append(snippetEl, h("p", { class: "muted" }, scoreText(hit)));
  return card;
}

export async function renderSearch(host: HTMLElement, ctx: ViewCtx): Promise<void> {
  let query = ctx.match.query["q"] ?? "";
  let mode = parseMode(ctx.match.query["mode"]);
  let offset = 0;

  const searchInput = document.createElement("input");
  searchInput.type = "search";
  searchInput.name = "q";
  searchInput.value = query;
  searchInput.placeholder = "Search inside books…";
  searchInput.setAttribute("aria-label", "Search book text");

  const modeButtons = h("div", { class: "view-toggle", role: "group", "aria-label": "Search mode" });
  const buttons: Array<{ value: TextSearchMode; button: HTMLButtonElement }> = [];
  for (const option of MODE_OPTIONS) {
    const button = h("button", { type: "button", class: "btn" }, option.label) as HTMLButtonElement;
    button.addEventListener("click", () => {
      mode = option.value;
      syncMode();
    });
    buttons.push({ value: option.value, button });
    modeButtons.append(button);
  }
  function syncMode(): void {
    for (const entry of buttons) {
      entry.button.setAttribute("aria-pressed", entry.value === mode ? "true" : "false");
    }
  }

  const form = h(
    "form",
    { class: "searchbar", method: "get" },
    searchInput,
    modeButtons,
    h("button", { type: "submit", class: "btn btn-primary" }, "Search"),
  );

  clear(host);
  host.append(
    h("div", { class: "page-head" }, h("h1", {}, "Search")),
    form,
    h("div", { id: "search-body" }),
  );
  const body = host.querySelector("#search-body") as HTMLElement;

  const render = async (): Promise<void> => {
    const q = query.trim();
    if (q === "") {
      clear(body);
      body.append(h("p", { class: "muted" }, EMPTY_HELPER));
      return;
    }
    const requested: TextSearchMode = mode;
    clear(body);
    body.append(loading("Searching…"));
    try {
      const res = await ctx.api.searchText(q, requested, PAGE_SIZE, offset);
      clear(body);
      if (res.mode !== requested) {
        const note =
          res.mode === "fulltext"
            ? DEGRADED_NOTE
            : `Showing ${modeLabel(res.mode)} results instead of ${modeLabel(requested)}.`;
        body.append(h("p", { class: "muted" }, note));
      }
      if (res.items.length === 0) {
        body.append(emptyState(ZERO_MATCH));
        return;
      }
      const list = h("div", { class: "book-list" });
      for (const hit of res.items) list.append(hitCard(hit));
      body.append(list);
      const total = res.total;
      const from = total === 0 ? 0 : res.offset + 1;
      const to = Math.min(res.offset + res.limit, total);
      const prev = h("button", { type: "button", class: "btn", disabled: offset === 0 ? "disabled" : "" }, "← Previous");
      const next = h("button", { type: "button", class: "btn", disabled: to >= total ? "disabled" : "" }, "Next →");
      prev.addEventListener("click", () => { offset = Math.max(0, offset - PAGE_SIZE); void render(); });
      next.addEventListener("click", () => { offset += PAGE_SIZE; void render(); });
      body.append(
        h("div", { class: "pagination" }, prev, h("span", { class: "muted", role: "status" }, `Showing ${from}–${to} of ${total}`), next),
      );
    } catch (error) {
      clear(body);
      body.append(errorBanner(describeError(error)));
    }
  };

  form.addEventListener("submit", (event) => {
    event.preventDefault();
    query = searchInput.value;
    offset = 0;
    const q = query.trim();
    // Deep-link the search (q + mode) so results are shareable
    // and back-button safe; the router remounts this view on the
    // new URL and auto-runs the query. Same-URL resubmits just
    // reset to the first page.
    const url = q === "" ? "/search" : `/search?q=${encodeURIComponent(q)}&mode=${encodeURIComponent(mode)}`;
    if (window.location.pathname + window.location.search === url) {
      void render();
      return;
    }
    ctx.router.navigate(url);
  });

  syncMode();
  searchInput.focus();
  await render();
}
