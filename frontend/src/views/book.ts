// Book detail: metadata, cover, readable files with download links,
// "split selected into new book", "add to shelf", the provider
// "Match metadata" panel, and the single-book "Edit metadata" form
// (both the panel and the form render only when `detail.editable`
// is true — the match endpoint is writer-only like PATCH; the
// server enforces the write gate on both regardless).

import { ApiProblemError, describeError } from "../api.js";
import type { BookPatch } from "../api_client.js";
import type { ViewCtx } from "../view.js";
import { clear, coverImg, displayTitle, errorBanner, formatSize, h, infoBanner, languageName, link, loading, seriesLabel } from "../ui.js";
import { mountMatchPanel } from "./match.js";
import { mountMovePanel } from "./move.js";

// Frontend mirrors of the server validation caps (`edit_validate`
// over the `ParseLimits` defaults): plain fields 8192, description
// 65536, ratings 0..=10, relations at most 100 entries. The server
// stays authoritative; a mismatch surfaces as its 400 `invalid_input`
// via the error banner.
const EDIT_FIELD_MAX = 8192;
const EDIT_DESCRIPTION_MAX = 65536;
const EDIT_RELATION_MAX_ENTRIES = 100;
const EDIT_RATING_MIN = 0;
const EDIT_RATING_MAX = 10;
// Per-user rating (progress sync) shares the imported-rating range:
// 0..=10 over `user_book_state.rating` (never `source_rating`).
const USER_RATING_MIN = 0;
const USER_RATING_MAX = 10;

/** "42% read" / "42.5% read" from a 0..=100 server percent. */
export function formatPercent(percent: number): string {
  return `${Number.isInteger(percent) ? String(percent) : percent.toFixed(1)}% read`;
}

function textInput(type: "text" | "number", value: string, maxLength?: number): HTMLInputElement {
  const input = document.createElement("input");
  input.type = type;
  input.value = value;
  if (maxLength !== undefined) input.maxLength = maxLength;
  return input;
}
function textArea(value: string, rows: number, maxLength?: number): HTMLTextAreaElement {
  const area = document.createElement("textarea");
  area.value = value;
  area.rows = rows;
  if (maxLength !== undefined) area.maxLength = maxLength;
  return area;
}
/**
 * One stacked form row: the label sits above its control in a
 * `.field-row` cell of the form's `.field-grid` (see `style.css`).
 */
function fieldRow(label: string, controlId: string, control: HTMLElement): HTMLElement {
  control.id = controlId;
  return h(
    "div",
    { class: "field-row" },
    h("label", { class: "field-label", for: controlId }, label),
    control,
  );
}
/**
 * One nullable-string patch slot: `undefined` = unchanged (key
 * omitted, server leaves it alone), `null` = cleared (explicit null
 * clears), otherwise the new value. Frontend half of the server
 * `Option<Option<T>>` convention; `title` is the exception
 * (`Option<String>`: absent/null both unchanged, empty never sends).
 */
function nullableString(current: string, original: string | null): string | null | undefined {
  const trimmed = current.trim();
  if (trimmed === (original ?? "")) return undefined;
  return trimmed === "" ? null : trimmed;
}
/** Split a relation field (authors one per line, tags comma-separated). */
function splitList(raw: string, sep: "\n" | ","): string[] {
  return raw.split(sep).map((part) => part.trim()).filter((part) => part !== "");
}
function relationTooLarge(list: string[]): boolean {
  return list.length > EDIT_RELATION_MAX_ENTRIES || list.some((entry) => entry.length > EDIT_FIELD_MAX);
}

/**
 * Toggle wiring for the multi-file Read picker, in the shape of the
 * shell/library disclosures (main.ts / library.ts): the button
 * toggles, click-outside closes, Escape closes with focus returned
 * to the button. Document listeners self-remove once the button
 * unmounts (the isConnected pattern from library.ts), since this
 * view has no unmount hook.
 */
function wireFilePicker(button: HTMLButtonElement, panel: HTMLElement): void {
  let open = false;
  const setOpen = (next: boolean): void => {
    open = next;
    button.setAttribute("aria-expanded", String(next));
    if (next) panel.removeAttribute("hidden");
    else panel.setAttribute("hidden", "");
  };
  const onDocClick = (event: MouseEvent): void => {
    if (!button.isConnected) {
      document.removeEventListener("click", onDocClick);
      return;
    }
    if (!open) return;
    const target = event.target;
    if (target instanceof HTMLElement && (button.contains(target) || panel.contains(target))) return;
    setOpen(false);
  };
  const onKey = (event: KeyboardEvent): void => {
    if (!button.isConnected) {
      document.removeEventListener("keydown", onKey);
      return;
    }
    if (event.key === "Escape" && open) {
      event.preventDefault();
      setOpen(false);
      button.focus();
    }
  };
  button.addEventListener("click", () => setOpen(!open));
  document.addEventListener("click", onDocClick);
  document.addEventListener("keydown", onKey);
}

export async function renderBook(host: HTMLElement, ctx: ViewCtx, flash?: string): Promise<void> {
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
  // Authors arrive as one joined string ("Last, First" form), which
  // cannot be split reliably — link the whole value as one search,
  // exactly like clicking the author facet in the library view.
  if (detail.authors) meta.push(["Authors", searchLink(detail.authors, detail.authors)]);
  const series = seriesLabel(detail.series, detail.series_index);
  // Search the bare series name (without the #index suffix).
  if (series && detail.series) meta.push(["Series", searchLink(series, detail.series)]);
  if (detail.publisher) meta.push(["Publisher", detail.publisher]);
  if (detail.pubdate) meta.push(["Published", detail.pubdate]);
  if (detail.language) meta.push(["Language", languageName(detail.language) ?? detail.language]);
  // No Title row (the h1 carries it) and no Rating row: the source
  // rating lives in the merged ratings group below (Phase 3).
  const dl = h("dl", { class: "meta-list" });
  for (const [term, value] of meta) {
    dl.append(h("dt", {}, term), h("dd", {}, value));
  }

  // Your progress + rating (Phase 4 progress sync, `user_book_state`):
  // "X% read · Last read …" from the detail DTO's display fields,
  // and a per-user rating (0..=10, the imported `source_rating`
  // range) saved through the partial PUT — the save never erases
  // the reading position and vice versa (server-side merge).
  const progressStatus = h("div", {});
  const progressParts: string[] = [];
  if (detail.progress_percent !== null) progressParts.push(formatPercent(detail.progress_percent));
  if (detail.progress_updated_at !== null) progressParts.push(`Last read ${detail.progress_updated_at}`);
  const progressInfo = h(
    "p",
    { class: "muted" },
    progressParts.length > 0 ? progressParts.join(" · ") : "Not started yet.",
  );
  const ratingInput = textInput("number", detail.user_rating === null ? "" : String(detail.user_rating));
  ratingInput.min = String(USER_RATING_MIN);
  ratingInput.max = String(USER_RATING_MAX);
  ratingInput.step = "1";
  ratingInput.setAttribute("aria-label", "Your rating");
  const saveRatingBtn = h("button", { type: "button", class: "btn btn-primary" }, "Save rating");
  const clearRatingBtn = h("button", { type: "button", class: "btn" }, "Clear rating");
  saveRatingBtn.addEventListener("click", () => {
    void (async () => {
      clear(progressStatus);
      const raw = ratingInput.value.trim();
      const rating = Number(raw);
      if (raw === "" || !Number.isInteger(rating) || rating < USER_RATING_MIN || rating > USER_RATING_MAX) {
        progressStatus.append(errorBanner(`Your rating must be a whole number from ${USER_RATING_MIN} to ${USER_RATING_MAX}.`));
        return;
      }
      if (rating === detail.user_rating) {
        progressStatus.append(infoBanner("Already saved."));
        return;
      }
      try {
        await ctx.api.putProgress(detail.uuid, { rating });
      } catch (error) {
        progressStatus.append(errorBanner(describeError(error)));
        return;
      }
      await renderBook(host, ctx, "Rating saved.");
    })();
  });
  clearRatingBtn.addEventListener("click", () => {
    void (async () => {
      clear(progressStatus);
      if (detail.user_rating === null) {
        progressStatus.append(infoBanner("Already unrated."));
        return;
      }
      try {
        await ctx.api.putProgress(detail.uuid, { rating: null });
      } catch (error) {
        progressStatus.append(errorBanner(describeError(error)));
        return;
      }
      await renderBook(host, ctx, "Rating cleared.");
    })();
  });
  // ONE labeled ratings group (Phase 3): "Source rating" is the
  // imported value (editable via the Edit metadata form below,
  // unchanged); "Your rating" is the per-user value saved through
  // putProgress with the same save/clear behavior + validation.
  const ratingsGroup = h(
    "div",
    { class: "ratings-group" },
    h(
      "div",
      { class: "rating-row" },
      h("span", { class: "rating-label" }, "Source rating"),
      h(
        "span",
        { class: "rating-value" },
        detail.source_rating === null ? "Not set" : String(detail.source_rating),
      ),
      h("span", { class: "muted" }, "Imported \u2014 edit in Edit metadata"),
    ),
    h(
      "div",
      { class: "rating-row" },
      h("label", { class: "shelf-picker" }, `Your rating (${USER_RATING_MIN}–${USER_RATING_MAX})`, ratingInput),
      saveRatingBtn,
      clearRatingBtn,
    ),
  );
  const progressSection = h(
    "section",
    { class: "progress-strip card" },
    h("h2", {}, "Your progress"),
    progressInfo,
    ratingsGroup,
    progressStatus,
  );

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
      // Short action buttons (Phase 3): the filename already sits
      // in the File cell, so the full-filename links were noise.
      const download = document.createElement("a");
      download.href = `/api/v1/books/${encodeURIComponent(detail.uuid)}/files/${file.id}/download`;
      download.textContent = "Download";
      download.className = "btn";
      download.setAttribute("download", file.filename);
      const read = document.createElement("a");
      read.href = `/reader/${encodeURIComponent(detail.uuid)}?file=${encodeURIComponent(String(file.id))}`;
      read.textContent = "Read";
      read.className = "btn";
      read.dataset.route = "";
      tbody.append(
        h(
          "tr",
          {},
          h("td", {}, box),
          h("td", {}, file.filename),
          h("td", {}, file.format),
          h("td", { class: "file-size" }, formatSize(file.size)),
          h("td", {}, download, " ", read),
        ),
      );
    }
    table.append(
      h("thead", {}, h("tr", {}, h("th", {}, ""), h("th", {}, "File"), h("th", {}, "Format"), h("th", {}, "Size"), h("th", {}, "Actions"))),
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

  // Add to shelf: the existing picker, relocated into the sticky
  // header actions (Phase 3) - no longer a standalone section.
  const shelfSection = h("section", { class: "book-detail-shelf" }, h("h2", {}, "Add to shelf"));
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

  // Edit-metadata section (single-book slice; bulk edit is a later
  // slice). No form at all when the server says the caller cannot
  // write — the PATCH gate stays server-side regardless.
  let editSection: HTMLElement | null = null;
  if (detail.editable) {
    const editStatus = h("div", {});
    const titleInput = textInput("text", detail.title, EDIT_FIELD_MAX);
    titleInput.required = true;
    // Stored authors arrive as the legacy ", "-joined string, shown
    // verbatim in the first row (it cannot be split back reliably);
    // each row is one author and "+ Add additional author(s)"
    // reveals another. Leaving every row untouched omits `authors`
    // from the patch; clearing every row sends [] (server: empty
    // list clears).
    const originalAuthors = detail.authors ?? "";
    interface AuthorRow {
      input: HTMLInputElement;
      removeBtn: HTMLButtonElement | null;
      el: HTMLElement;
    }
    const authorRows: AuthorRow[] = [];
    const authorsBox = h("div", { class: "author-rows" });
    const renumberAuthors = (): void => {
      authorRows.forEach((row, index) => {
        row.input.setAttribute("aria-label", `Author ${index + 1}`);
        if (row.removeBtn) row.removeBtn.setAttribute("aria-label", `Remove author ${index + 1}`);
      });
    };
    const addAuthorBtn = h("button", { type: "button", class: "btn" }, "+ Add additional author(s)");
    const spawnAuthorRow = (value: string): void => {
      const input = textInput("text", value, EDIT_FIELD_MAX);
      const row: AuthorRow = { input, removeBtn: null, el: h("div", { class: "author-row" }) };
      // Only extra rows get a Remove control: one row always remains.
      if (authorRows.length > 0) {
        const removeBtn = h("button", { type: "button", class: "btn btn-danger" }, "×");
        removeBtn.setAttribute("aria-label", `Remove author ${authorRows.length + 1}`);
        removeBtn.addEventListener("click", () => {
          const at = authorRows.indexOf(row);
          if (at < 0) return;
          authorRows.splice(at, 1);
          row.el.remove();
          renumberAuthors();
        });
        row.removeBtn = removeBtn;
        row.el.append(input, removeBtn);
      } else {
        row.el.append(input);
      }
      authorRows.push(row);
      authorsBox.append(row.el);
      renumberAuthors();
    };
    spawnAuthorRow(originalAuthors);
    addAuthorBtn.addEventListener("click", () => {
      spawnAuthorRow("");
      authorRows[authorRows.length - 1].input.focus();
    });
    const publisherInput = textInput("text", detail.publisher ?? "", EDIT_FIELD_MAX);
    const pubdateInput = textInput("text", detail.pubdate ?? "", EDIT_FIELD_MAX);
    const languageInput = textInput("text", detail.language ?? "", EDIT_FIELD_MAX);
    const ratingInput = textInput("number", detail.source_rating === null ? "" : String(detail.source_rating));
    ratingInput.min = String(EDIT_RATING_MIN);
    ratingInput.max = String(EDIT_RATING_MAX);
    ratingInput.step = "1";
    const seriesInput = textInput("text", detail.series ?? "", EDIT_FIELD_MAX);
    const seriesIndexInput = textInput("number", detail.series_index === null ? "" : String(detail.series_index));
    seriesIndexInput.step = "any";
    // Description is write-only: the detail never carries the stored
    // value, so the textarea starts empty, a non-empty value sets it,
    // and an empty one is omitted (never a blind clear).
    const descriptionInput = textArea("", 5, EDIT_DESCRIPTION_MAX);
    const tagsInput = textInput("text", detail.tags.join(", "));
    const saveBtn = h("button", { type: "submit", class: "btn btn-primary" }, "Save changes");
    const controls: Array<HTMLInputElement | HTMLTextAreaElement | HTMLButtonElement> = [
      titleInput, publisherInput, pubdateInput, languageInput,
      ratingInput, seriesInput, seriesIndexInput, descriptionInput, tagsInput, saveBtn,
    ];
    const authorsField = h(
      "div",
      { class: "field-row" },
      h("span", { class: "field-label" }, "Authors"),
      authorsBox,
      h("div", { class: "field-actions" }, addAuthorBtn),
    );
    const form = h(
      "form",
      { class: "field-grid" },
      fieldRow("Title", "edit-title", titleInput),
      authorsField,
      fieldRow("Publisher", "edit-publisher", publisherInput),
      fieldRow("Published", "edit-pubdate", pubdateInput),
      fieldRow("Language", "edit-language", languageInput),
      fieldRow(`Rating (${EDIT_RATING_MIN}–${EDIT_RATING_MAX})`, "edit-rating", ratingInput),
      fieldRow("Series", "edit-series", seriesInput),
      fieldRow("Series index", "edit-series-index", seriesIndexInput),
      fieldRow("Description", "edit-description", descriptionInput),
      fieldRow("Tags (comma-separated)", "edit-tags", tagsInput),
      h("div", { class: "field-actions" }, saveBtn),
      editStatus,
    );
    const setSaving = (saving: boolean): void => {
      for (const control of controls) control.disabled = saving;
      for (const row of authorRows) {
        row.input.disabled = saving;
        if (row.removeBtn) row.removeBtn.disabled = saving;
      }
      addAuthorBtn.disabled = saving;
    };

    form.addEventListener("submit", (event) => {
      event.preventDefault();
      void (async () => {
        clear(editStatus);
        const fail = (message: string): void => {
          editStatus.append(errorBanner(message));
        };
        // Option<Option<T>> mapping (dto_edit.rs + BookPatch docs):
        // unchanged fields are omitted (server: absent = keep), an
        // emptied nullable field sends explicit null (server: null =
        // clears), and an emptied author/tag list sends [] (server:
        // empty list = clears). Identifiers have no inputs here (view-
        // only this slice) and are never sent.
        const patch: BookPatch = {};
        const newTitle = titleInput.value.trim();
        if (newTitle === "") {
          fail("Title is required.");
          return;
        }
        if (newTitle !== detail.title) patch.title = newTitle;
        const nullableFields = [
          ["series", seriesInput, detail.series],
          ["publisher", publisherInput, detail.publisher],
          ["pubdate", pubdateInput, detail.pubdate],
          ["language", languageInput, detail.language],
        ] as const;
        for (const [key, input, original] of nullableFields) {
          const value = nullableString(input.value, original);
          if (value !== undefined) patch[key] = value;
        }
        const ratingRaw = ratingInput.value.trim();
        if (ratingRaw === "") {
          if (detail.source_rating !== null) patch.source_rating = null;
        } else {
          const rating = Number(ratingRaw);
          if (!Number.isInteger(rating) || rating < EDIT_RATING_MIN || rating > EDIT_RATING_MAX) {
            fail(`Rating must be a whole number from ${EDIT_RATING_MIN} to ${EDIT_RATING_MAX}.`);
            return;
          }
          if (rating !== detail.source_rating) patch.source_rating = rating;
        }
        const indexRaw = seriesIndexInput.value.trim();
        if (indexRaw === "") {
          if (detail.series_index !== null) patch.series_index = null;
        } else {
          const index = Number(indexRaw);
          if (!Number.isFinite(index)) {
            fail("Series index must be a number.");
            return;
          }
          if (index !== detail.series_index) patch.series_index = index;
        }
        const description = descriptionInput.value;
        if (description !== "") {
          if (description.trim() === "") {
            fail("Description cannot be blank.");
            return;
          }
          patch.description = description;
        }
        // Byte-compatible with the old textarea: the trimmed,
        // non-empty rows joined by "\n" reproduce its string, so an
        // untouched widget compares equal to the stored string and
        // omits `authors`; a changed set sends the list and
        // all-empty sends [] (clears).
        const authors = authorRows.map((row) => row.input.value.trim()).filter((name) => name !== "");
        if (authors.join("\n") !== originalAuthors) {
          if (relationTooLarge(authors)) {
            fail(`At most ${EDIT_RELATION_MAX_ENTRIES} authors, each at most ${EDIT_FIELD_MAX} characters.`);
            return;
          }
          patch.authors = authors;
        }
        if (tagsInput.value !== detail.tags.join(", ")) {
          const tags = splitList(tagsInput.value, ",");
          if (relationTooLarge(tags)) {
            fail(`At most ${EDIT_RELATION_MAX_ENTRIES} tags, each at most ${EDIT_FIELD_MAX} characters.`);
            return;
          }
          patch.tags = tags;
        }
        // The server rejects a field-less patch 400, so never send one.
        if (Object.keys(patch).length === 0) {
          fail("No changes to save.");
          return;
        }
        setSaving(true);
        try {
          await ctx.api.patchBook(detail.uuid, patch);
        } catch (error) {
          // Server matrix verbatim: 403 read-only, 422 locked field,
          // 400 invalid, 404 gone — all as the problem detail.
          editStatus.append(errorBanner(describeError(error)));
          setSaving(false);
          return;
        }
        // Re-rendered detail with fresh values; the banner survives
        // the re-render through the `flash` parameter.
        await renderBook(host, ctx, "Metadata saved.");
      })();
    });
    editSection = h("section", { class: "edit-metadata card" }, h("h2", {}, "Edit metadata"), form);
  }

  // Move / Copy section (mirrors the Edit section placement): a
  // button opens the shared panel (see `views/move.ts`) and submits
  // one `moveBooks` POST for this book. Admin success re-renders with
  // the banner surviving through `flash`; non-admin queued / cancel
  // just close the panel (selection is a single book, nothing to keep).
  const moveStatus = h("div", {});
  const movePanel = h("div", {});
  const moveBtn = h("button", { type: "button", class: "btn" }, "Move / Copy");
  moveBtn.addEventListener("click", () => {
    clear(moveStatus);
    moveBtn.disabled = true;
    mountMovePanel(ctx, movePanel, moveStatus, [detail.uuid], {
      onDone: (message) => renderBook(host, ctx, message),
      onClose: () => {
        clear(movePanel);
        moveBtn.disabled = false;
      },
    });
  });
  const moveSection = h(
    "section",
    { class: "move card" },
    h("h2", {}, "Move / Copy"),
    moveBtn,
    movePanel,
    moveStatus,
  );

  // Match metadata (provider suggestions): a button next to the
  // edit affordance, gated on the same `editable` flag (the
  // candidates endpoint is writer-only like PATCH). Opens the
  // shared panel (see `views/match.ts`); apply re-renders the
  // detail with the banner surviving through `flash`; cancel just
  // closes the panel.
  let matchSection: HTMLElement | null = null;
  if (detail.editable) {
    const matchStatus = h("div", {});
    const matchPanel = h("div", {});
    const matchBtn = h("button", { type: "button", class: "btn" }, "Match metadata");
    matchBtn.addEventListener("click", () => {
      clear(matchStatus);
      matchBtn.disabled = true;
      mountMatchPanel(ctx, matchPanel, matchStatus, detail.uuid, {
        onDone: (message) => renderBook(host, ctx, message),
        onClose: () => {
          clear(matchPanel);
          matchBtn.disabled = false;
        },
      });
    });
    matchSection = h(
      "section",
      { class: "match card" },
      h("h2", {}, "Match metadata"),
      matchBtn,
      matchPanel,
      matchStatus,
    );
  }

  // Sticky header primary actions (Phase 3, DESIGN.md Layout
  // book-detail): Read above the fold. A single readable file
  // links straight to the reader; multiple files open a small
  // picker panel (one Read per file). Download takes the first
  // file. The full Files section below stays for management.
  const headerActions = h("div", { class: "book-detail-actions" });
  if (detail.files.length === 1) {
    const only = detail.files[0];
    if (only) {
      const readLink = document.createElement("a");
      readLink.href = `/reader/${encodeURIComponent(detail.uuid)}?file=${encodeURIComponent(String(only.id))}`;
      readLink.textContent = "Read";
      readLink.className = "btn btn-primary";
      readLink.dataset.route = "";
      headerActions.append(readLink);
    }
  } else if (detail.files.length > 1) {
    const pickerPanel = h("div", { class: "file-picker", id: "read-file-picker", hidden: "" });
    for (const file of detail.files) {
      const readLink = document.createElement("a");
      readLink.href = `/reader/${encodeURIComponent(detail.uuid)}?file=${encodeURIComponent(String(file.id))}`;
      readLink.textContent = "Read";
      readLink.className = "btn";
      readLink.dataset.route = "";
      pickerPanel.append(h("div", { class: "file-picker-row" }, h("span", {}, file.filename), readLink));
    }
    const readBtn = h(
      "button",
      { type: "button", class: "btn btn-primary", "aria-expanded": "false", "aria-controls": "read-file-picker" },
      "Read",
    );
    wireFilePicker(readBtn, pickerPanel);
    headerActions.append(readBtn, pickerPanel);
  }
  if (detail.files.length > 0) {
    const first = detail.files[0];
    if (first) {
      const downloadLink = document.createElement("a");
      downloadLink.href = `/api/v1/books/${encodeURIComponent(detail.uuid)}/files/${first.id}/download`;
      downloadLink.textContent = "Download";
      downloadLink.className = "btn";
      downloadLink.setAttribute("download", first.filename);
      headerActions.append(downloadLink);
    }
  }
  headerActions.append(shelfSection);

  const bookHeader = h(
    "div",
    { class: "book-detail-header" },
    coverImg(detail.uuid, `Cover of ${title}`, [title, detail.authors ?? ""]),
    h("div", { class: "book-detail-title" }, h("h1", {}, title), dl),
    headerActions,
  );

  // Main column (header / progress / files) plus right rail on
  // wide viewports (Edit, Match, Move/Copy - curator frequency
  // order); the rail stacks below the main column on narrow
  // ones. Internal section content/behavior is unchanged.
  host.append(
    ...(flash === undefined ? [] : [infoBanner(flash)]),
    h(
      "div",
      { class: "book-detail-layout" },
      h("div", { class: "book-detail-main" }, bookHeader, progressSection, filesSection),
      h(
        "div",
        { class: "book-detail-rail" },
        ...(editSection === null ? [] : [editSection]),
        ...(matchSection === null ? [] : [matchSection]),
        moveSection,
      ),
    ),
  );
}
