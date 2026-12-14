// Reader view (Phase 4 slice 1): cookie-authed parent + sandboxed
// iframe. The parent fetches the book bytes same-origin from the
// inline content endpoint, then postMessages them to the iframe
// (`{type:'lgl:book', mime, title, buffer}`). The iframe carries
// `sandbox="allow-scripts"` ONLY — never `allow-same-origin`
// (plan §12): with both, same-origin script could reach the app
// cookies/DOM. Isolated mode points at the configured reader
// origin (no app cookies there); unset config is the warned
// same-origin dev fallback (`/reader-frame.html`, console.warn).
// epub.js lands in slice 2 on the isolated origin.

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
  try {
    const detail = await ctx.api.getBook(uuid);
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
  host.append(h("h1", {}, title), iframe, status);
  host.append(h("p", {}, link(`/books/${encodeURIComponent(uuid)}`, "Back to book")));

  // postMessage must reach the iframe's own document: queue the
  // payload until its load event, then send exactly once.
  let iframeLoaded = false;
  let pending: { mime: string; buffer: ArrayBuffer } | null = null;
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
    // slice 2's isolated reader must do the same).
    iframe.contentWindow?.postMessage(
      { type: "lgl:book", mime: pending.mime, title, buffer: pending.buffer },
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
    clear(status);
    pending = { mime, buffer };
    sendPending();
  };

  void loadContent();
}

function retryButton(onRetry: () => void): HTMLButtonElement {
  const button = h("button", { type: "button", class: "btn" }, "Retry");
  button.addEventListener("click", onRetry);
  return button;
}
