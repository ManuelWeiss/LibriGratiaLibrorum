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
//
// Progress sync (Phase 4 §12 item 2): the reader origin carries no
// cookies and `connect-src 'none'`, so this document cannot PUT
// `/progress` itself. It postMessages `{type:'lgl:progress', cfi,
// percent?}` to the parent on every `relocated` (page change) and
// every `displayed` (chapter change, incl. TOC jumps) plus a 30 s
// heartbeat, plus once more before close; the parent forwards +
// throttles. `percent` is 0..=100 (the server scale: epub.js
// `percentage` 0..=1 × 100, only once `book.locations` is
// generated — before that the field is omitted so the parent's
// partial merge keeps the stored value). The `displayed` leg is
// load-bearing: epub.js 0.3.93's `InlineView` (the unit paged
// under the `allow-scripts`-only sandbox) has no `width()`/
// `height()` methods, so its `reportLocation`/`currentLocation`
// path throws (`s.width is not a function`) and `relocated` never
// fires — chapter positions must come from `displayed`'s spine
// section (`cfiBase`, the same chapter CFI `rendition.display`
// accepts for restore). Restore: `renderBook` scrolls to the
// parent-sent `cfi` after the initial display (a second
// `rendition.display` hangs on this view — see `renderBook`),
// staying at the start on a stale CFI.

import ePub from "epubjs";
import type { Location, NavItem, Rendition } from "epubjs";
// Deep import: `InlineView` is not re-exported from `epubjs`
// (index exports only Book/Rendition/…), and it ships no types
// for the deep path — hence `any` + the expect-error below.
// @ts-expect-error - no bundled types for the deep view path
import InlineView from "epubjs/src/managers/views/inline.js";

import "./tokens.css";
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
// Last relocated position, re-sent by the 30 s heartbeat and once
// before close (module scope so the close handler below flushes).
let lastCfi: string | null = null;
let lastPercent: number | null = null;

function postProgress(): void {
  if (lastCfi === null) return;
  window.parent.postMessage(
    lastPercent === null
      ? { type: "lgl:progress", cfi: lastCfi }
      : { type: "lgl:progress", cfi: lastCfi, percent: lastPercent },
    "*",
  );
}

function formatPercent(percent: number): string {
  return `${Number.isInteger(percent) ? String(percent) : percent.toFixed(1)}%`;
}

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

async function renderBook(mime: string, buffer: ArrayBuffer, savedCfi: string | null, savedPercent: number | null): Promise<void> {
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
  // Attach the `relocated` listener BEFORE the first display: a
  // display emits its own `relocated` (via `reportLocation`), so a
  // late attach would miss the opening position entirely and the
  // heartbeat (nothing to resend) would never fire. Percentages
  // need generated locations (epub.js `percentage` 0..=1);
  // generation is best-effort and never blocks display.
  let locationsReady = false;
  void book.locations
    .generate(1024)
    .then(() => {
      locationsReady = true;
    })
    .catch(() => {
      // Percent stays unreported; the stored value is kept.
    });
  try {
    // Inline rendering (see module comment): no nested iframe,
    // so the opaque outer sandbox does not block layout.
    rendition = book.renderTo(host, { width: "100%", height: "100%", view: InlineView });
    const notePosition = (cfi: string, percent: number | null): void => {
      lastCfi = cfi;
      lastPercent = percent;
      postProgress();
    };
    const percentFromCfi = (cfi: string): number | null => {
      if (!locationsReady) return null;
      try {
        const raw = book.locations.percentageFromCfi(cfi);
        return typeof raw === "number" && Number.isFinite(raw) ? Math.min(100, Math.max(0, raw * 100)) : null;
      } catch {
        return null;
      }
    };
    rendition.on("relocated", (location: Location) => {
      const start = location.start;
      const cfi = typeof start.cfi === "string" && start.cfi !== "" ? start.cfi : null;
      if (cfi === null) return;
      const raw = start.percentage;
      notePosition(
        cfi,
        typeof raw === "number" && Number.isFinite(raw) ? Math.min(100, Math.max(0, raw * 100)) : null,
      );
    });
    // Chapter positions from `displayed` (see module comment: the
    // InlineView `relocated` path throws in epub.js 0.3.93).
    // `section.cfiBase` is a bare spine path (`/6/2`), which
    // `rendition.display` cannot resolve (it is neither a full CFI
    // nor an href) — wrap it as the chapter-start CFI
    // (`epubcfi(<base>!/4/2)`, the html/body start) so restore can
    // `display()` it verbatim.
    rendition.on("displayed", (section: { cfiBase?: unknown }) => {
      const base = typeof section.cfiBase === "string" && section.cfiBase !== "" ? section.cfiBase : null;
      if (base === null) return;
      const cfi = base.startsWith("epubcfi(") ? base : `epubcfi(${base}!/4/2)`;
      notePosition(cfi, percentFromCfi(cfi));
    });
    await rendition.display();
  } catch {
    showError("Could not open this EPUB. The file may be corrupt or not a valid EPUB.");
    return;
  }
  // Restore: scroll to the parent-sent CFI (a stale CFI from
  // another edition stays at the start — progress is best-effort).
  // A second `rendition.display(cfi)` is NOT usable here: the
  // section is already visible, and the embedded manager's
  // re-display path dereferences InlineView `offset()`/`width()`
  // methods that do not exist in epub.js 0.3.93, throwing inside
  // the display queue and hanging the promise forever ("Opening
  // book…" that never settles). `getRange` + `scrollIntoView`
  // reaches the same place without the manager.
  let restored = false;
  if (savedCfi !== null) {
    try {
      const range = rendition.getRange(savedCfi);
      const node = range.startContainer;
      const el = (node.nodeType === Node.ELEMENT_NODE ? node : node.parentElement) as Element | null;
      el?.scrollIntoView({ block: "start" });
      restored = true;
    } catch {
      // Stay at the start.
    }
  }
  // 30 s heartbeat (the parent throttles again before PUT).
  window.setInterval(postProgress, 30_000);
  const ready = statusEl();
  if (ready) {
    ready.replaceChildren();
    if (restored && savedPercent !== null) {
      ready.append(text(`Reading — restored at ${formatPercent(savedPercent)}.`));
    } else if (restored) {
      ready.append(text("Reading — restored."));
    } else {
      ready.append(text("Reading."));
    }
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
  // Final position first (the parent flushes it before navigating),
  // then the sandboxed iframe asks the parent (which checks the
  // message source) to close instead of navigating the top window.
  postProgress();
  window.parent.postMessage({ type: "lgl:close" }, "*");
});

let received = false;
window.addEventListener("message", (event: MessageEvent) => {
  // Sandboxed `allow-scripts` only => opaque origin
  // (`location.origin === "null"`): origin-string checks cannot
  // work here. Accept only messages from the embedding parent
  // window itself; the payload carries book bytes only (plus the
  // saved position for restore), no credentials (see
  // `src/views/reader.ts`).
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
  const savedCfi = typeof record["cfi"] === "string" && record["cfi"] !== "" ? record["cfi"] : null;
  const rawPercent = record["percent"];
  const savedPercent =
    typeof rawPercent === "number" && Number.isFinite(rawPercent) && rawPercent >= 0 && rawPercent <= 100
      ? rawPercent
      : null;
  void renderBook(record["mime"], record["buffer"], savedCfi, savedPercent);
});
