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
// request per file, via XHR so byte progress is reportable)
// and one failure never aborts the queue — except a user
// CANCEL, which stops the queue (remaining files are not
// attempted, the cancelled file reports "cancelled", not
// "failed", and the dialog stays open with focus returned to
// the file input). Closing the dialog mid-upload (Close or
// Escape) also aborts the in-flight XHR and stops the queue.
// Limitation: this view has no unmount hook (library.ts tears
// down by clearing the host), so navigating away mid-upload
// cannot abort the current file's XHR; it runs to completion
// against detached DOM (harmless no-ops) and the queue does
// not start the next file (checked between files). No client
// timeout anywhere (500 MiB uploads must not be cut off).

import { describeError, UploadCancelledError } from "../api.js";
import type { UploadProgress } from "../api.js";
import type { ViewCtx } from "../view.js";
import { clear, formatSize, h, infoBanner, progressBar } from "../ui.js";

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
  const cancelBtn = h("button", { type: "button", class: "btn", disabled: "disabled" }, "Cancel upload");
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
    h("div", { class: "inline-form" }, uploadFilesBtn, cancelBtn, closeBtn),
    summary,
    results,
  );

  let open = false;
  let busy = false;
  let currentAbort: AbortController | null = null;

  function setOpen(next: boolean): void {
    open = next;
    uploadBtn.setAttribute("aria-expanded", String(next));
    if (next) {
      dialog.removeAttribute("hidden");
      fileInput.focus();
    } else {
      // Closing mid-upload aborts the in-flight XHR; the queue
      // loop observes UploadCancelledError and stops. Close is
      // deliberately NOT disabled while busy (unlike the old
      // status-text version) so this path is reachable.
      if (busy) currentAbort?.abort();
      dialog.setAttribute("hidden", "");
      uploadBtn.focus();
    }
  }

  // Disclosure wiring in the library/book shape (wireActionsMenu /
  // wireFilePicker): Escape closes with focus returned to the
  // button; document listeners self-remove once the button
  // unmounts (no unmount hook in this view). Escape while busy
  // closes too (aborting, via setOpen) instead of being ignored.
  const onKey = (event: KeyboardEvent): void => {
    if (!uploadBtn.isConnected) {
      document.removeEventListener("keydown", onKey);
      return;
    }
    if (event.key === "Escape" && open) {
      event.preventDefault();
      setOpen(false);
    }
  };
  document.addEventListener("keydown", onKey);

  uploadBtn.addEventListener("click", () => setOpen(!open));
  closeBtn.addEventListener("click", () => setOpen(false));
  cancelBtn.addEventListener("click", () => {
    currentAbort?.abort();
  });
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
      cancelBtn.disabled = false;
      // closeBtn stays enabled while busy: Close aborts (setOpen).
      clear(summary);
      clear(results);
      let imported = 0;
      let alreadyPresent = 0;
      let stopped = false;
      // Sequential by contract (one request per file); a failure
      // is reported on its own row and the queue continues, but
      // a cancel (button, Close/Escape, or teardown between
      // files) stops it — remaining files are not attempted.
      for (const file of files) {
        // No unmount hook: if the Library host was cleared while
        // the previous file was in flight, do not start another.
        if (!uploadBtn.isConnected) {
          stopped = true;
          break;
        }
        const controller = new AbortController();
        currentAbort = controller;
        const row = h("li", { class: "upload-result" });
        // Per-file progress: bar (ui.ts helper) + percent and
        // "x of y" text. The initial denominator is the file
        // size; once XHR reports, it is the whole multipart
        // body (file + boundary overhead), which is what the
        // percent is computed from. On finish/fail/cancel the
        // bar is removed and replaced by the result line.
        let bar = progressBar(0, "0% uploaded");
        const progressText = h(
          "span",
          { class: "upload-progress-text" },
          `0% · 0 B of ${formatSize(file.size)}`,
        );
        const showProgress = (progress: UploadProgress): void => {
          if (progress.lengthComputable && progress.total > 0) {
            const percent = Math.min(100, Math.max(0, (progress.loaded / progress.total) * 100));
            const rounded = Math.round(percent);
            const next = progressBar(percent, `${rounded}% uploaded`);
            bar.replaceWith(next);
            bar = next;
            progressText.textContent = `${rounded}% · ${formatSize(progress.loaded)} of ${formatSize(progress.total)}`;
          } else {
            // Unknown total (should not happen for File/
            // FormData same-origin): indeterminate, never NaN%.
            const next = progressBar(null, "Uploading…");
            bar.replaceWith(next);
            bar = next;
            progressText.textContent = `uploading… · ${formatSize(progress.loaded)} sent`;
          }
        };
        row.append(h("span", {}, `${file.name} — `), bar, " ", progressText);
        results.append(row);
        try {
          const res = await ctx.api.uploadBook(file, {
            signal: controller.signal,
            onProgress: showProgress,
          });
          // Bar at 100% (the last progress event normally
          // already landed there; make it explicit), then the
          // result line replaces it.
          const done = progressBar(100, "100% uploaded");
          bar.replaceWith(done);
          bar = done;
          progressText.textContent = `100% · ${formatSize(file.size)} of ${formatSize(file.size)}`;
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
          if (error instanceof UploadCancelledError) {
            stopped = true;
            row.append(h("span", {}, `${file.name} — cancelled`));
            break;
          }
          row.append(h("span", {}, `${file.name} — failed: ${describeError(error)}`));
        } finally {
          if (currentAbort === controller) currentAbort = null;
        }
      }
      busy = false;
      cancelBtn.disabled = true;
      fileInput.disabled = false;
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
      // After a cancel the dialog stays open: return focus to
      // the file input. (After a Close-abort, open is false and
      // setOpen already focused the Upload button — do not
      // steal focus into a hidden dialog.)
      if (stopped && open && uploadBtn.isConnected) fileInput.focus();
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
