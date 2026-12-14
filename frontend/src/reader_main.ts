// Isolated epub.js reader (Phase 4 slice 2): runs only on the
// isolated reader origin (Host-header routing, see
// `crates/server/src/reader_origin.rs`). It receives the book
// bytes from the cookie-authed parent via `postMessage`
// (`{type: 'lgl:book', mime, title, buffer}` — the Slice 1
// contract, kept whole-file; see `src/views/reader.ts` for the
// size tradeoff note) and renders them with epub.js bundled at
// build time (npm `epubjs` pinned, no CDN). EPUB scripts are
// stripped by epub.js (never `allowScriptedContent`); the reader
// CSP (`script-src 'self'`) is defense in depth. All rendering
// here is text nodes — no `innerHTML` on book content; epub.js
// handles sanitisation of the book itself.
//
// View choice (documented): epub.js `InlineView` (direct DOM
// rendering), not the default iframe views. The outer iframe is
// `sandbox="allow-scripts"` only (opaque origin), and any nested
// iframe epub.js creates (`srcdoc` or blob) gets a *fresh* opaque
// origin that the outer cannot access (`contentDocument` is null,
// `Cannot read properties of null (reading 'body')` in
// `IframeView.onLoad`, rendition stuck hidden at 0x0). Inline
// rendering needs no nested document, so it works under the
// opaque sandbox. Tradeoff: book HTML shares the reader DOM
// (book styles could style reader chrome); epub.js strips
// scripts and the reader CSP (`img/media/font-src 'self'
// blob:`, `script-src 'self'`) still blocks external/scripted
// content. The iframe view would additionally isolate styles,
// but it cannot paginate under the required sandbox.

import ePub from "epubjs";
import type { NavItem, Rendition } from "epubjs";
// Deep import: `InlineView` is not re-exported from `epubjs`
// (index exports only Book/Rendition/…), and it ships no types
// for the deep path — hence `any` + the expect-error below.
// @ts-expect-error - no bundled types for the deep view path
import InlineView from "epubjs/src/managers/views/inline.js";

import "./reader.css";

const EPUB_MIME = "application/epub+zip";

function text(value: string): Text {
  return document.createTextNode(value);
}

function statusEl(): HTMLElement | null {
  return document.querySelector("#reader-status");
}

function tocStatusEl(): HTMLElement | null {
  return document.querySelector("#toc-status");
}

function titleEl(): HTMLElement | null {
  return document.querySelector("#reader-title");
}

function showError(message: string): void {
  const status = statusEl();
  if (status) {
    status.replaceChildren();
    status.append(text(message));
  }
  const tocStatus = tocStatusEl();
  if (tocStatus) {
    tocStatus.replaceChildren();
    tocStatus.append(text(message));
  }
}

let rendition: Rendition | null = null;
let bookTitle = "Reader";

function renderToc(items: NavItem[]): void {
  const list = document.querySelector("#toc-list");
  const tocStatus = tocStatusEl();
  if (!list) return;
  list.replaceChildren();
  if (tocStatus) {
    tocStatus.replaceChildren();
  }
  const flat: NavItem[] = [];
  const walk = (nodes: NavItem[]): void => {
    for (const node of nodes) {
      flat.push(node);
      if (node.subitems) walk(node.subitems);
    }
  };
  walk(items);
  for (const item of flat) {
    const li = document.createElement("li");
    const button = document.createElement("button");
    button.type = "button";
    button.append(text(item.label || item.href));
    button.addEventListener("click", () => {
      void rendition?.display(item.href).catch(() => {
        showError("Could not open this chapter.");
      });
    });
    li.append(button);
    list.append(li);
  }
  if (flat.length === 0 && tocStatus) {
    tocStatus.append(text("No contents."));
  }
}

async function renderBook(mime: string, buffer: ArrayBuffer): Promise<void> {
  const status = statusEl();
  if (status) {
    status.replaceChildren();
    status.append(text("Opening book…"));
  }
  if (mime !== EPUB_MIME) {
    // epub.js parses EPUB only. MOBI is download-only in the
    // reader (plan §12 item 7): fail gracefully, never blank.
    showError("This file is not a readable EPUB (MOBI files are download-only).");
    return;
  }
  let book;
  try {
    book = ePub(buffer);
  } catch {
    showError("Could not open this EPUB. The file may be corrupt or not a valid EPUB.");
    return;
  }
  const host = document.querySelector("#rendition");
  if (!host) return;
  // Title: the parent title (book detail) wins; epub metadata
  // fills in only when the parent sent none.
  book.loaded.metadata
    .then((meta) => {
      if (!bookTitle || bookTitle === "Reader") {
        const el = titleEl();
        if (el && meta && typeof meta.title === "string" && meta.title !== "") {
          el.replaceChildren();
          el.append(text(meta.title));
        }
      }
    })
    .catch(() => {
      // Metadata is best-effort; the parent title already shows.
    });
  book.loaded.navigation
    .then((nav) => {
      renderToc(nav.toc);
    })
    .catch(() => {
      const tocStatus = tocStatusEl();
      if (tocStatus) {
        tocStatus.replaceChildren();
        tocStatus.append(text("No contents."));
      }
    });
  // epub.js quirk: a corrupt archive rejects `open()` only via
  // the `openFailed` event — the `ready` deferreds never settle,
  // so awaiting `ready` alone hangs forever ("Opening book…" with
  // no error). Race it against the event plus a generous timeout
  // (large books on slow devices) so every unreadable file ends
  // in the same graceful error.
  try {
    await Promise.race([
      book.ready,
      new Promise<never>((_resolve, reject) => {
        book.on("openFailed", (error: unknown) => {
          reject(error instanceof Error ? error : new Error("open failed"));
        });
      }),
      new Promise<never>((_resolve, reject) => {
        setTimeout(() => {
          reject(new Error("open timed out"));
        }, 15000);
      }),
    ]);
  } catch {
    showError("Could not open this EPUB. The file may be corrupt or not a valid EPUB.");
    return;
  }
  try {
    // Inline rendering (see module comment): no nested iframe,
    // so the opaque outer sandbox does not block layout.
    rendition = book.renderTo(host, { width: "100%", height: "100%", view: InlineView });
    await rendition.display();
  } catch {
    showError("Could not open this EPUB. The file may be corrupt or not a valid EPUB.");
    return;
  }
  const ready = statusEl();
  if (ready) {
    ready.replaceChildren();
    ready.append(text("Reading."));
  }
}

document.querySelector("#reader-prev")?.addEventListener("click", () => {
  void rendition?.prev().catch(() => {
    showError("Could not turn back a page.");
  });
});
document.querySelector("#reader-next")?.addEventListener("click", () => {
  void rendition?.next().catch(() => {
    showError("Could not turn forward a page.");
  });
});
document.querySelector("#reader-close")?.addEventListener("click", () => {
  // The sandboxed iframe cannot navigate the top window; ask the
  // parent (which checks the message source) to close instead.
  window.parent.postMessage({ type: "lgl:close" }, "*");
});

let received = false;
window.addEventListener("message", (event: MessageEvent) => {
  // Sandboxed `allow-scripts` only => opaque origin
  // (`location.origin === "null"`): origin-string checks cannot
  // work here. Accept only messages from the embedding parent
  // window itself; the payload carries book bytes only, no
  // credentials (see `src/views/reader.ts`).
  if (event.source !== window.parent) return;
  if (received) return;
  const data = event.data as unknown;
  if (!data || typeof data !== "object") return;
  const record = data as Record<string, unknown>;
  if (record["type"] !== "lgl:book") return;
  if (typeof record["mime"] !== "string") return;
  if (!(record["buffer"] instanceof ArrayBuffer)) return;
  received = true;
  const title = typeof record["title"] === "string" ? record["title"] : "";
  bookTitle = title || "Reader";
  const el = titleEl();
  if (el && bookTitle) {
    el.replaceChildren();
    el.append(text(bookTitle));
  }
  void renderBook(record["mime"], record["buffer"]);
});
