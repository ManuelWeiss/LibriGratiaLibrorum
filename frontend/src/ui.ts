// Tiny DOM helpers. Everything renders through text nodes
// (textContent / append), never innerHTML: book metadata arrives from
// the server and must be escaped by default (plan §10.2).

export type Child = string | Node | null | undefined;

export function text(value: string): Text {
  return document.createTextNode(value);
}

export function h<K extends keyof HTMLElementTagNameMap>(
  tag: K,
  attrs: Record<string, string> | null,
  ...children: Child[]
): HTMLElementTagNameMap[K] {
  const el = document.createElement(tag);
  if (attrs) {
    for (const [name, value] of Object.entries(attrs)) {
      if (name === "class") {
        el.className = value;
      } else if (name.startsWith("data-") && name.length > 5) {
        el.dataset[name.slice(5)] = value;
      } else {
        el.setAttribute(name, value);
      }
    }
  }
  for (const child of children) {
    if (child === null || child === undefined) continue;
    el.append(child instanceof Node ? child : text(String(child)));
  }
  return el;
}

export function link(href: string, label: string, current = false): HTMLAnchorElement {
  const a = document.createElement("a");
  a.href = href;
  a.textContent = label;
  if (current) a.setAttribute("aria-current", "page");
  a.dataset.route = "";
  return a;
}

export function loading(label = "Loading…"): HTMLElement {
  return h("p", { class: "status", role: "status" }, label);
}

export function emptyState(message: string): HTMLElement {
  return h("div", { class: "empty-state" }, h("p", {}, message));
}

/** Error banner. Shows the RFC 9457 detail as plain text. */
export function errorBanner(message: string): HTMLElement {
  return h("div", { class: "banner banner-error", role: "alert" }, message);
}

export function infoBanner(message: string): HTMLElement {
  return h("div", { class: "banner banner-info", role: "status" }, message);
}

export function formatSize(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes < 0) return "unknown size";
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KiB`;
  if (bytes < 1024 * 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(1)} MiB`;
  return `${(bytes / (1024 * 1024 * 1024)).toFixed(1)} GiB`;
}

/**
 * ISO 639 language display names (DESIGN.md: "No raw values").
 * Keys are lowercased primary subtags (scanner EPUB `dc:language`
 * values such as "en"); BCP-47 regions ("en-US") resolve via the
 * primary subtag. `und` (undetermined/missing) renders as
 * "Undetermined". Unknown codes fall back to the raw code.
 */
const LANGUAGE_NAMES: Record<string, string> = {
  en: "English",
  de: "German",
  fr: "French",
  es: "Spanish",
  it: "Italian",
  pt: "Portuguese",
  nl: "Dutch",
  ru: "Russian",
  ja: "Japanese",
  zh: "Chinese",
  ko: "Korean",
  ar: "Arabic",
  cs: "Czech",
  da: "Danish",
  el: "Greek",
  fi: "Finnish",
  he: "Hebrew",
  hi: "Hindi",
  hu: "Hungarian",
  id: "Indonesian",
  no: "Norwegian",
  pl: "Polish",
  sv: "Swedish",
  tr: "Turkish",
  uk: "Ukrainian",
  und: "Undetermined",
};

export function languageName(code: string | null | undefined): string | null {
  if (!code) return null;
  const primary = code.toLowerCase().split("-")[0] ?? code.toLowerCase();
  return LANGUAGE_NAMES[primary] ?? code;
}

/**
 * Display title with the filename fallback: `title || file_name ||
 * "Untitled"`. Empty stored titles (books with no metadata) show the
 * first readable file's basename instead of a blank tile/row.
 */
export function displayTitle(book: { title: string; file_name: string | null }): string {
  return book.title || book.file_name || "Untitled";
}

/** "Series #3" style label. */
export function seriesLabel(series: string | null, seriesIndex: number | null): string | null {
  if (!series) return null;
  if (seriesIndex === null) return series;
  return `${series} #${seriesIndex}`;
}

/** Short content-hash prefix for duplicate group headings. */
export function shortHash(hash: string): string {
  return hash.length > 12 ? `${hash.slice(0, 12)}…` : hash;
}

export function clear(el: HTMLElement): void {
  el.replaceChildren();
}

/**
 * Cover thumbnail. Covers are fetched same-origin from
 * /api/v1/books/{uuid}/cover (session cookie); a 404 simply hides the
 * image and leaves a placeholder carrying the given title + author
 * text on the border color (DESIGN.md Shapes: never a bare grey box).
 */
export function coverImg(uuid: string, altText: string, fallbackLines: string[] = []): HTMLElement {
  const box = h("div", { class: "cover" });
  const img = document.createElement("img");
  img.src = `/api/v1/books/${encodeURIComponent(uuid)}/cover`;
  img.alt = altText;
  img.loading = "lazy";
  img.addEventListener("error", () => {
    box.classList.add("cover-missing");
    img.remove();
    const lines = fallbackLines.filter((line) => line.trim() !== "");
    if (lines.length > 0) {
      const fallback = h("div", { class: "cover-fallback" });
      for (const line of lines) fallback.append(h("div", {}, line));
      box.append(fallback);
    }
  });
  box.append(img);
  return box;
}
