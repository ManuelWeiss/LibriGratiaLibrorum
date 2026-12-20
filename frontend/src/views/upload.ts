// Upload dialog (Library page head): an inline panel in the
// bulk-panel visual language (DESIGN.md: inline, never
// modal-native), opened by the "Upload" button. Read-only
// determination reuses the missing.ts / move.ts precedent
// verbatim — `collections.filter(c => c.level === "write")` via
// `api.listCollections()` — never `user.role` (sessions carry
// full scope rights; the collection grant is the write signal).
//
// Fail-closed while unknown: the button starts DISABLED and is
// only enabled once a write collection is proven, so there is
// no enabled-then-401 flow. A collections-fetch failure leaves
// it disabled (the missing.ts degradation: no writable set is
// proven, the Library list stays usable). The disabled button
// sits in a wrapper span carrying `title="read-only user"`
// (a natively disabled button fires no mouse events, so a
// tooltip on the button itself may never show), with an
// `aria-describedby` visually-hidden explanation for screen
// readers. The file input is `multiple`, but the endpoint is
// single-file: files upload SEQUENTIALLY (one `uploadBook`
// request per file) and one failure never aborts the queue.

import { describeError } from "../api.js";
import type { ViewCtx } from "../view.js";
import { clear, h, infoBanner, loading } from "../ui.js";

export interface UploadControl {
  /** Wrapper (tooltip span) + button for the Library page head. */
  buttonWrap: HTMLElement;
  /** Inline dialog panel (hidden until opened). */
  dialog: HTMLElement;
}

function bookLink(uuid: string): HTMLAnchorElement {
  const a = document.createElement("a");
  a.href = `/books/${encodeURIComponent(uuid)}`;
  a.textContent = "View book";
  a.dataset.route = "";
  return a;
}

export function createUploadControl(
  ctx: ViewCtx,
  onImported: (importedCount: number) => void,
): UploadControl {
  const uploadBtn = h("button", { type: "button", class: "btn", disabled: "disabled" }, "Upload");
  uploadBtn.setAttribute("aria-haspopup", "dialog");
  uploadBtn.setAttribute("aria-expanded", "false");
  uploadBtn.setAttribute("aria-controls", "upload-dialog");
  const readonlyDesc = h("span", { class: "visually-hidden", id: "upload-readonly-desc" }, "read-only user");
  const buttonWrap = h("span", { class: "upload-btn-wrap" }, uploadBtn, readonlyDesc);
  // `aria-describedby` is only meaningful once the explanation
  // applies; it is set when read-only is proven (or fails closed).

  const heading = h("h2", { class: "upload-title", id: "upload-heading" }, "Upload books");
  const help = h(
    "p",
    { class: "muted upload-help" },
    "EPUB/MOBI only, checked by content. Files are uploaded one at a time.",
  );
  const fileInput = document.createElement("input");
  fileInput.type = "file";
  fileInput.multiple = true;
  // Hint only: the server sniffs magic bytes and distrusts the
  // extension (a spoofed file is rejected 400 server-side).
  fileInput.accept = ".epub,.mobi";
  fileInput.id = "upload-files";
  const picker = h(
    "div",
    { class: "field-row upload-picker" },
    h("label", { class: "field-label", for: "upload-files" }, "Choose EPUB or MOBI files"),
    fileInput,
  );
  const uploadFilesBtn = h("button", { type: "button", class: "btn btn-primary", disabled: "disabled" }, "Upload files");
  const closeBtn = h("button", { type: "button", class: "btn" }, "Close");
  const summary = h("div", { class: "upload-summary" });
  const results = h("ol", { class: "upload-results" });
  const dialog = h(
    "section",
    {
      class: "upload-dialog card",
      role: "dialog",
      "aria-labelledby": "upload-heading",
      id: "upload-dialog",
      hidden: "",
    },
    heading,
    help,
    picker,
    h("div", { class: "inline-form" }, uploadFilesBtn, closeBtn),
    summary,
    results,
  );

  let open = false;
  let busy = false;

  function setOpen(next: boolean): void {
    if (busy) return;
    open = next;
    uploadBtn.setAttribute("aria-expanded", String(next));
    if (next) {
      dialog.removeAttribute("hidden");
      fileInput.focus();
    } else {
      dialog.setAttribute("hidden", "");
      uploadBtn.focus();
    }
  }

  // Disclosure wiring in the library/book shape (wireActionsMenu /
  // wireFilePicker): Escape closes with focus returned to the
  // button; document listeners self-remove once the button
  // unmounts (no unmount hook in this view).
  const onKey = (event: KeyboardEvent): void => {
    if (!uploadBtn.isConnected) {
      document.removeEventListener("keydown", onKey);
      return;
    }
    if (event.key === "Escape" && open && !busy) {
      event.preventDefault();
      setOpen(false);
    }
  };
  document.addEventListener("keydown", onKey);

  uploadBtn.addEventListener("click", () => setOpen(!open));
  closeBtn.addEventListener("click", () => setOpen(false));
  fileInput.addEventListener("change", () => {
    uploadFilesBtn.disabled = fileInput.files === null || fileInput.files.length === 0;
  });

  uploadFilesBtn.addEventListener("click", () => {
    void (async () => {
      const files = [...(fileInput.files ?? [])];
      if (files.length === 0 || busy) return;
      busy = true;
      fileInput.disabled = true;
      uploadFilesBtn.disabled = true;
      closeBtn.disabled = true;
      clear(summary);
      clear(results);
      let imported = 0;
      let alreadyPresent = 0;
      // Sequential by contract (one request per file); a failure
      // is reported on its own row and the queue continues.
      for (const file of files) {
        const row = h("li", { class: "upload-result" });
        row.append(h("span", {}, `${file.name} — `), loading("uploading…"));
        results.append(row);
        try {
          const res = await ctx.api.uploadBook(file);
          clear(row);
          if (res.deduplicated) {
            alreadyPresent += 1;
            row.append(h("span", {}, `${file.name} — already in library`), " ", bookLink(res.book_uuid));
          } else {
            imported += 1;
            row.append(h("span", {}, `${file.name} — imported`), " ", bookLink(res.book_uuid));
          }
        } catch (error) {
          clear(row);
          row.append(h("span", {}, `${file.name} — failed: ${describeError(error)}`));
        }
      }
      busy = false;
      fileInput.disabled = false;
      closeBtn.disabled = false;
      uploadFilesBtn.disabled = fileInput.files === null || fileInput.files.length === 0;
      if (imported > 0) {
        summary.append(infoBanner(`Uploaded ${imported} book${imported === 1 ? "" : "s"}.`));
        // The Library re-renders so the new books appear; the
        // dialog (outside the re-rendered body) stays open with
        // the per-file results.
        onImported(imported);
      }
      if (alreadyPresent > 0) {
        summary.append(infoBanner(`Already in library: ${alreadyPresent} file${alreadyPresent === 1 ? "" : "s"}.`));
      }
    })();
  });

  // Read-only determination (see the module comment): disabled
  // until a write collection is proven; failure fails closed.
  void (async () => {
    let writable = false;
    try {
      const collections = await ctx.api.listCollections();
      writable = collections.filter((entry) => entry.level === "write").length > 0;
    } catch {
      writable = false;
    }
    if (!uploadBtn.isConnected) return;
    if (writable) {
      uploadBtn.disabled = false;
      buttonWrap.removeAttribute("title");
      uploadBtn.removeAttribute("aria-describedby");
      readonlyDesc.remove();
    } else {
      uploadBtn.disabled = true;
      buttonWrap.setAttribute("title", "read-only user");
      uploadBtn.setAttribute("aria-describedby", "upload-readonly-desc");
    }
  })();

  return { buttonWrap, dialog };
}
