// Match-metadata panel: Open Library suggestions for one book
// (suggest-only, plan §12 item 4 Draft v2: nothing is applied until
// the user checks fields and clicks Apply). Candidates come from
// `listProviderCandidates` (writer-only server-side, so this panel
// only ever mounts on editable books). No caching: every open
// refetches — provider data is cheap and this avoids staleness.
//
// Pick model: each suggestion row carries one checkbox per
// applicable field (title / authors / year). Apply gathers the
// checked fields into ONE `patchBook` PATCH with the same
// `BookPatch` shape the edit form sends (only picked fields
// present, authors as the list, empty title never sent) —
// all-or-nothing like bulk-edit. If the same field is checked on
// more than one suggestion, the first suggestion in the list wins.
// ISBN renders as a reference-only line: the edit form has no
// identifier inputs, so it is never sent (identifier editing stays
// out of this slice). Candidate `cover_id` is a provider
// identifier with no same-origin URL, so no image is rendered —
// never a broken one (the book's own cover is `coverImg`'s job).
//
// The client only ever asks for `openlibrary`, so the server 422
// `unknown_provider` is unreachable here (plain literal, no
// provider selector; see `api_client.ts`).

import { describeError } from "../api.js";
import type { BookPatch } from "../api_client.js";
import type { ProviderCandidateDto } from "../api_dto.js";
import type { ViewCtx } from "../view.js";
import { clear, errorBanner, h, loading } from "../ui.js";

export interface MatchPanelCallbacks {
  /** Applied: caller re-renders the detail (flash survives). */
  onDone: (message: string) => Promise<void> | void;
  /** Cancelled: caller clears the panel and re-enables its button. */
  onClose: () => void;
}

/** One suggestion row's three "Use" checkboxes + the source row. */
interface CandidatePick {
  source: ProviderCandidateDto;
  titleBox: HTMLInputElement;
  authorsBox: HTMLInputElement;
  yearBox: HTMLInputElement;
}

function usableAuthors(candidate: ProviderCandidateDto): string[] {
  return candidate.authors.map((author) => author.trim()).filter((author) => author !== "");
}

function pickBox(label: string, disabled: boolean): HTMLInputElement {
  const box = document.createElement("input");
  box.type = "checkbox";
  box.setAttribute("aria-label", label);
  box.disabled = disabled;
  return box;
}

/** One suggestion: values shown, applicable fields checkable. */
function candidateRow(pick: CandidatePick): HTMLElement {
  const candidate = pick.source;
  const title = candidate.title.trim();
  const authors = usableAuthors(candidate);
  const year = candidate.first_publish_year;
  const lines: HTMLElement[] = [
    h("h3", {}, title === "" ? "(untitled suggestion)" : title),
    h("p", {}, authors.length === 0 ? "No authors listed." : authors.join(", ")),
    h("p", {}, year === null ? "Year unknown." : `First published ${year}.`),
  ];
  if (candidate.isbn !== null) {
    // Reference only: the edit form has no identifier inputs in
    // this slice, so the ISBN is displayed, never applied.
    lines.push(h("p", { class: "muted" }, `ISBN ${candidate.isbn} (reference only).`));
  }
  lines.push(
    h(
      "div",
      { class: "inline-form" },
      h("label", { class: "check" }, pick.titleBox, " Use title"),
      h("label", { class: "check" }, pick.authorsBox, " Use authors"),
      h("label", { class: "check" }, pick.yearBox, " Use year"),
    ),
  );
  return h("div", { class: "candidate" }, ...lines);
}

export function mountMatchPanel(
  ctx: ViewCtx,
  panelHost: HTMLElement,
  statusEl: HTMLElement,
  bookUuid: string,
  callbacks: MatchPanelCallbacks,
): void {
  clear(panelHost);
  // `dead` drops late fetch/apply completions once Cancel closes
  // the panel (the caller clears panelHost on close; a late append
  // would otherwise resurrect it).
  let dead = false;
  let busy = false;
  let picks: CandidatePick[] = [];

  const cancelBtn = h("button", { type: "button", class: "btn" }, "Cancel");
  const applyBtn = h("button", { type: "button", class: "btn btn-primary" }, "Apply");
  applyBtn.disabled = true;

  const anyPicked = (): boolean =>
    picks.some((pick) => pick.titleBox.checked || pick.authorsBox.checked || pick.yearBox.checked);

  function syncApply(): void {
    if (!dead) applyBtn.disabled = !anyPicked();
  }

  function setBoxesEnabled(enabled: boolean): void {
    for (const pick of picks) {
      // A box whose source value is unusable was disabled at
      // render; restore exactly that state, never force-enable.
      pick.titleBox.disabled = !enabled || pick.source.title.trim() === "";
      pick.authorsBox.disabled = !enabled || usableAuthors(pick.source).length === 0;
      pick.yearBox.disabled = !enabled || pick.source.first_publish_year === null;
    }
  }

  cancelBtn.addEventListener("click", () => {
    dead = true;
    callbacks.onClose();
  });

  applyBtn.addEventListener("click", () => {
    if (busy) return;
    void (async () => {
      clear(statusEl);
      // One PATCH, whole selection, all-or-nothing (like
      // bulk-edit): iterate in list order and let the first
      // checked suggestion win per field. Only picked fields are
      // present; nothing clears (no nulls — provider values are
      // always set-values, and an empty title is never sent).
      const patch: BookPatch = {};
      for (const pick of picks) {
        if (patch.title === undefined && pick.titleBox.checked) {
          const title = pick.source.title.trim();
          if (title !== "") patch.title = title;
        }
        if (patch.authors === undefined && pick.authorsBox.checked) {
          const authors = usableAuthors(pick.source);
          if (authors.length > 0) patch.authors = authors;
        }
        if (patch.pubdate === undefined && pick.yearBox.checked && pick.source.first_publish_year !== null) {
          patch.pubdate = String(pick.source.first_publish_year);
        }
      }
      if (Object.keys(patch).length === 0) {
        statusEl.append(errorBanner("Pick at least one field to apply."));
        return;
      }
      busy = true;
      setBoxesEnabled(false);
      applyBtn.disabled = true;
      cancelBtn.disabled = true;
      let applied = false;
      try {
        await ctx.api.patchBook(bookUuid, patch);
        applied = true;
      } catch (error) {
        if (dead) return;
        // Panel stays open with the picks kept for a retry.
        statusEl.append(errorBanner(describeError(error)));
      } finally {
        if (applied) {
          await callbacks.onDone("Metadata updated from Open Library.");
        } else if (!dead) {
          busy = false;
          setBoxesEnabled(true);
          cancelBtn.disabled = false;
          syncApply();
        }
      }
    })();
  });

  async function fetchCandidates(): Promise<void> {
    clear(statusEl);
    clear(panelHost);
    picks = [];
    panelHost.append(loading("Loading candidates…"));
    let data;
    try {
      data = await ctx.api.listProviderCandidates(bookUuid);
    } catch (error) {
      if (dead) return;
      clear(panelHost);
      const retryBtn = h("button", { type: "button", class: "btn" }, "Retry");
      retryBtn.addEventListener("click", () => {
        void fetchCandidates();
      });
      panelHost.append(
        h(
          "div",
          { class: "bulk-bar" },
          errorBanner(describeError(error)),
          h("div", { class: "inline-form" }, retryBtn, cancelBtn),
        ),
      );
      return;
    }
    if (dead) return;
    clear(panelHost);
    if (data.candidates.length === 0) {
      panelHost.append(
        h(
          "div",
          { class: "bulk-bar" },
          h("p", { class: "muted" }, "No candidates from this provider."),
          h("div", { class: "inline-form" }, cancelBtn),
        ),
      );
      return;
    }
    picks = data.candidates.map((candidate) => {
      const title = candidate.title.trim();
      const pick: CandidatePick = {
        source: candidate,
        titleBox: pickBox(`Use title from "${title === "" ? candidate.ol_key : title}"`, title === ""),
        authorsBox: pickBox(
          `Use authors from "${title === "" ? candidate.ol_key : title}"`,
          usableAuthors(candidate).length === 0,
        ),
        yearBox: pickBox(
          `Use year from "${title === "" ? candidate.ol_key : title}"`,
          candidate.first_publish_year === null,
        ),
      };
      pick.titleBox.addEventListener("change", syncApply);
      pick.authorsBox.addEventListener("change", syncApply);
      pick.yearBox.addEventListener("change", syncApply);
      return pick;
    });
    applyBtn.disabled = true;
    panelHost.append(
      h(
        "div",
        { class: "bulk-bar" },
        h(
          "p",
          {},
          "Check the fields to take from each suggestion, then Apply. If the same field is checked on more than one suggestion, the first one wins.",
        ),
        h("div", { class: "candidates" }, ...picks.map(candidateRow)),
        h("div", { class: "inline-form" }, cancelBtn, applyBtn),
      ),
    );
  }

  void fetchCandidates();
}
