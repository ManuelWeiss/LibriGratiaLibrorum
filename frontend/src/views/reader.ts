// Reader view (Phase 4 slice 2): cookie-authed parent + sandboxed
// iframe. The parent fetches the book bytes same-origin from the
// inline content endpoint, then postMessages them to the iframe
// (`{type:'lgl:book', mime, title, buffer}`). The iframe carries
// `sandbox="allow-scripts"` ONLY — never `allow-same-origin`
// (plan §12): with both, same-origin script could reach the app
// cookies/DOM. Isolated mode points at the configured reader
// origin (no app cookies there, Host-header routing — see
// `crates/server/src/reader_origin.rs`) and renders with epub.js
// bundled at build time (TOC / prev-next / close); unset config
// is the warned same-origin dev fallback (`/reader-frame.html`
// placeholder, console.warn).
//
// Bytes choice (slice 2, documented): kept whole-file
// `postMessage` over a short-lived single-use token fetch. No token
// table to expire/revoke/log, and the reader origin stays
// credential-free; the parent already holds the session. Tradeoff:
// the whole EPUB is buffered in the parent and cloned into the
// iframe (chunking would add assembly state without removing the
// buffering). `Range` on `/content` (same slice) is the escape
// hatch for a later direct-fetch design. Archive buffer is one
// `ArrayBuffer` (no chunking) for the same reason.
//
// Progress sync (Phase 4 §12 item 2, KOReader/Kobo-compatible):
// the isolated reader origin carries no cookies and `connect-src
// 'none'`, so it cannot PUT `/progress` itself. Instead the epub.js
// reader postMessages `{type:'lgl:progress', cfi, percent?}` on
// every `relocated` (page/chapter change) plus a 30 s heartbeat
// (see `reader_main.ts`), and this parent forwards them to
// `PUT /api/v1/books/{uuid}/progress` (session cookie, partial
// merge — server-side last-writer-wins). The parent throttles to
// one PUT per 3 s with a trailing flush, flushes on `lgl:close`
// and on `beforeunload` (keepalive), and ignores sync failures
// (reading must never break on a sync error). Restore: the parent
// reads `GET /progress` before sending the book and includes the
// saved `cfi` in the `lgl:book` message when it annotates this file
// (`file_id` null = book-level legacy, `file_id === file` = same
// file; a different file's CFI is never applied); the reader then
// `rendition.display(cfi)` and falls back to the start on a stale
// CFI. MOBI/dev-fallback frames never send progress (the
// placeholder has no epub.js rendition).

import { ApiProblemError, describeError, UnauthorizedError } from "../api.js";
import type { ViewCtx } from "../view.js";
import { clear, errorBanner, h, link, loading } from "../ui.js";
import { safeNext } from "../router.js";

const EBOOK_MIMES = new Set(["application/epub+zip", "application/x-mobipocket-ebook"]);

function parseFileId(raw: string | undefined): number | null {
  if (raw === undefined || raw.trim() === "") return null;
  const id = Number(raw);
  return Number.isInteger(id) && id > 0 ? id : null;
}

export async function renderReader(host: HTMLElement, ctx: ViewCtx): Promise<void> {
  const uuid = ctx.match.params["uuid"] ?? "";
  const fileId = parseFileId(ctx.match.query["file"]);

  clear(host);
  host.append(h("h1", {}, "Reader"), loading("Loading reader…"));

  if (fileId === null) {
    clear(host);
    host.append(
      h("h1", {}, "Reader"),
      errorBanner("Missing or invalid file parameter. Pick a file on the book page."),
      h("p", {}, link(`/books/${encodeURIComponent(uuid)}`, "Back to book")),
    );
    return;
  }

  let title: string;
  let detail: Awaited<ReturnType<typeof ctx.api.getBook>>;
  try {
    detail = await ctx.api.getBook(uuid);
    title = detail.title || detail.file_name || "Untitled";
  } catch (error) {
    if (error instanceof UnauthorizedError) return; // 401 hook navigates to login.
    clear(host);
    const notFound = error instanceof ApiProblemError && error.status === 404;
    host.append(
      h("h1", {}, notFound ? "Book not found" : "Reader"),
      errorBanner(notFound ? "This book could not be found." : describeError(error)),
      h("p", {}, link("/", "Back to the library")),
    );
    return;
  }

  let readerBaseUrl: string | null;
  try {
    readerBaseUrl = (await ctx.api.getReaderConfig()).reader_base_url;
  } catch (error) {
    if (error instanceof UnauthorizedError) return;
    clear(host);
    host.append(
      h("h1", {}, "Reader"),
      errorBanner(describeError(error)),
      retryButton(() => {
        void renderReader(host, ctx);
      }),
    );
    return;
  }

  clear(host);
  // Sticky sub-header (Phase 5): Back to book + title + file
  // switcher (when the book has >1 file), always reachable.
  const header = h("div", { class: "reader-subhead" });
  header.append(
    link(`/books/${encodeURIComponent(uuid)}`, "← Back to book"),
    h("span", { class: "reader-title" }, title),
  );
  if (detail.files.length > 1) {
    const switcher = document.createElement("select");
    switcher.setAttribute("aria-label", "Choose a file to read");
    for (const file of detail.files) {
      const option = document.createElement("option");
      option.value = String(file.id);
      option.textContent = `${file.filename} (${file.format})`;
      option.selected = file.id === fileId;
      switcher.append(option);
    }
    switcher.addEventListener("change", () => {
      ctx.router.navigate(`/reader/${encodeURIComponent(uuid)}?file=${encodeURIComponent(switcher.value)}`);
    });
    header.append(h("label", { class: "shelf-picker" }, "File", switcher));
  }
  host.append(header);
  // Defence in depth (the server already fails closed): only an
  // http(s) reader origin may become an iframe src; anything else
  // falls back to the same-origin dev frame.
  const isolatedBase = (() => {
    if (readerBaseUrl === null) return null;
    try {
      const url = new URL(readerBaseUrl);
      return url.protocol === "http:" || url.protocol === "https:"
        ? readerBaseUrl.replace(/\/+$/, "")
        : null;
    } catch {
      return null;
    }
  })();
  const iframe = document.createElement("iframe");
  // allow-scripts ONLY (see module comment). Never allow-same-origin.
  iframe.setAttribute("sandbox", "allow-scripts");
  iframe.setAttribute("title", "Reader");
  iframe.className = "reader-frame";
  if (isolatedBase !== null) {
    iframe.src = `${isolatedBase}/reader?book=${encodeURIComponent(uuid)}&file=${encodeURIComponent(String(fileId))}`;
  } else {
    console.warn(
      "[lgl] reader_base_url is not configured: using the same-origin dev fallback " +
        "(/reader-frame.html). This degraded mode is deprecated and is never the shipped default.",
    );
    iframe.src = "/reader-frame.html";
  }

  const status = h("div", {});
  // The sub-header carries the title and the way back; the iframe
  // follows directly (the old h1 + bottom Back-to-book link are gone).
  host.append(iframe, status);

  // Progress reports from the reader (see module comment): the
  // parent throttles to one PUT per 3 s (trailing flush keeps the
  // final position), best-effort fire-and-forget — failures are
  // ignored here (the next relocated/heartbeat retries).
  const PROGRESS_THROTTLE_MS = 3000;
  let lastProgressPutAt = 0;
  let pendingProgress: { cfi: string; percent?: number } | null = null;
  let progressFlushTimer: number | undefined;
  const progressUrl = `/api/v1/books/${encodeURIComponent(uuid)}/progress`;
  const reportProgress = (payload: { cfi: string; percent?: number }, keepalive: boolean): void => {
    void fetch(progressUrl, {
      method: "PUT",
      credentials: "same-origin",
      headers: { "Content-Type": "application/json", Accept: "application/json" },
      body: JSON.stringify({ file_id: fileId, cfi: payload.cfi, ...(payload.percent === undefined ? {} : { percent: payload.percent }) }),
      keepalive,
    }).catch(() => {
      // Best-effort sync: the reader keeps working offline.
    });
  };
  const flushPendingProgress = (keepalive: boolean): void => {
    if (pendingProgress === null) return;
    const payload = pendingProgress;
    pendingProgress = null;
    lastProgressPutAt = Date.now();
    reportProgress(payload, keepalive);
  };
  const onProgressMessage = (record: Record<string, unknown>): void => {
    const cfi = record["cfi"];
    if (typeof cfi !== "string" || cfi === "") return;
    const rawPercent = record["percent"];
    const percent =
      typeof rawPercent === "number" && Number.isFinite(rawPercent) && rawPercent >= 0 && rawPercent <= 100
        ? rawPercent
        : undefined;
    const payload = percent === undefined ? { cfi } : { cfi, percent };
    const now = Date.now();
    if (now - lastProgressPutAt >= PROGRESS_THROTTLE_MS) {
      lastProgressPutAt = now;
      pendingProgress = null;
      reportProgress(payload, false);
      return;
    }
    pendingProgress = payload;
    if (progressFlushTimer === undefined) {
      progressFlushTimer = window.setTimeout(() => {
        progressFlushTimer = undefined;
        flushPendingProgress(false);
      }, Math.max(0, PROGRESS_THROTTLE_MS - (now - lastProgressPutAt)));
    }
  };
  window.addEventListener("beforeunload", () => {
    flushPendingProgress(true);
  });

  // Close-from-reader: the epub.js reader's "Close reader" button
  // postMessages `{type:'lgl:close'}` (under the allow-scripts
  // sandbox it cannot navigate the top window). Accept only this
  // iframe's own window as source, then return to the book page.
  // Stale listeners (from a previous render) no-op: their iframe
  // is no longer in the document. The final position flushes
  // before navigating (same-document SPA nav keeps the fetch alive).
  window.addEventListener("message", (event: MessageEvent) => {
    if (event.source !== iframe.contentWindow) return;
    if (!document.contains(iframe)) return;
    const data = event.data as unknown;
    if (!data || typeof data !== "object") return;
    const type = (data as Record<string, unknown>)["type"];
    if (type === "lgl:progress") {
      onProgressMessage(data as Record<string, unknown>);
      return;
    }
    if (type !== "lgl:close") return;
    if (progressFlushTimer !== undefined) {
      window.clearTimeout(progressFlushTimer);
      progressFlushTimer = undefined;
    }
    flushPendingProgress(false);
    ctx.router.navigate(`/books/${encodeURIComponent(uuid)}`);
  });

  // postMessage must reach the iframe's own document: queue the
  // payload until its load event, then send exactly once.
  let iframeLoaded = false;
  let pending: { mime: string; buffer: ArrayBuffer; cfi: string | null; percent: number | null } | null = null;
  let sent = false;
  const sendPending = (): void => {
    if (!iframeLoaded || pending === null || sent) return;
    sent = true;
    // "*" is required here, not a shortcut: a sandbox="allow-scripts"
    // iframe has an opaque origin, so a specific targetOrigin never
    // matches and the message would be dropped. The payload is book
    // bytes the parent just fetched for this authorised user (no
    // credentials), the iframe src is operator-configured (isolated)
    // or same-origin (dev fallback), and the frame accepts only
    // messages whose source is its parent window (reader-frame.js;
    // the isolated epub.js reader does the same). `cfi`/`percent`
    // carry the saved position for `rendition.display(cfi)` restore
    // (null when never read or annotated for a different file).
    iframe.contentWindow?.postMessage(
      { type: "lgl:book", mime: pending.mime, title, buffer: pending.buffer, cfi: pending.cfi, percent: pending.percent },
      "*",
    );
  };
  iframe.addEventListener("load", () => {
    iframeLoaded = true;
    sendPending();
  });

  const loadContent = async (): Promise<void> => {
    clear(status);
    status.append(loading("Loading book…"));
    let response: Response;
    try {
      response = await fetch(
        `/api/v1/books/${encodeURIComponent(uuid)}/files/${fileId}/content`,
        { credentials: "same-origin" },
      );
    } catch {
      clear(status);
      status.append(
        errorBanner("Could not reach the server."),
        retryButton(() => {
          void loadContent();
        }),
      );
      return;
    }
    if (response.status === 401) {
      ctx.router.navigate(
        `/login?next=${encodeURIComponent(safeNext(ctx.match.fullPath))}`,
      );
      return;
    }
    if (response.status === 404) {
      clear(host);
      host.append(
        h("h1", {}, "Book not found"),
        errorBanner("This book could not be found."),
        h("p", {}, link("/", "Back to the library")),
      );
      return;
    }
    if (!response.ok) {
      clear(status);
      status.append(
        errorBanner(`Could not load this book (${response.status}).`),
        retryButton(() => {
          void loadContent();
        }),
      );
      return;
    }
    const mime = (response.headers.get("content-type") ?? "").split(";")[0]?.trim().toLowerCase() ?? "";
    if (!EBOOK_MIMES.has(mime)) {
      clear(status);
      status.append(
        errorBanner("This file is not a readable ebook (EPUB/MOBI)."),
        retryButton(() => {
          void loadContent();
        }),
      );
      return;
    }
    let buffer: ArrayBuffer;
    try {
      buffer = await response.arrayBuffer();
    } catch {
      clear(status);
      status.append(
        errorBanner("Could not read this book."),
        retryButton(() => {
          void loadContent();
        }),
      );
      return;
    }
    // Saved position for restore: best-effort (a sync failure must
    // not block reading). A CFI annotated for a different file is
    // never applied — only `file_id` null (book-level) or this file.
    let savedCfi: string | null = null;
    let savedPercent: number | null = null;
    try {
      const saved = await ctx.api.getProgress(uuid);
      if (saved.file_id === null || saved.file_id === fileId) {
        savedCfi = saved.cfi;
        savedPercent = saved.percent;
      }
    } catch (error) {
      if (error instanceof UnauthorizedError) return; // 401 hook navigates to login.
    }
    clear(status);
    pending = { mime, buffer, cfi: savedCfi, percent: savedPercent };
    sendPending();
  };

  void loadContent();
}

function retryButton(onRetry: () => void): HTMLButtonElement {
  const button = h("button", { type: "button", class: "btn" }, "Retry");
  button.addEventListener("click", onRetry);
  return button;
}
