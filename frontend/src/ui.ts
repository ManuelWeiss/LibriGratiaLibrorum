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
      } else if (name === "disabled") {
        // Boolean attribute: presence disables. The pagination
        // builders pass `disabled: cond ? "disabled" : ""`; setting
        // the attribute unconditionally made them *always* disabled
        // (a present `disabled` attribute disables regardless of its
        // value). Use the IDL property with explicit empty→false.
        if ("disabled" in el) el.disabled = value !== "";
      } else if (name === "hidden") {
        // Boolean attribute: presence hides, any value (incl. "")
        // means hidden. Panels are created with `hidden: ""`.
        el.hidden = true;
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

/**
 * Thin progress bar (DESIGN.md book-card: progress as a bar,
 * not text). The percent is exposed to assistive tech via
 * role="progressbar" + aria-valuenow (+ aria-label "42% read"
 * by default). Shared by the Library and Shelf card renderers;
 * the upload dialog passes its own label ("42% uploaded").
 * A `null` percent is indeterminate (total unknown): no
 * aria-valuenow (never a made-up number), an animated fill,
 * and the caller's label — never `NaN%`.
 */
export function progressBar(percent: number | null, ariaLabel?: string): HTMLElement {
  const bar = h("div", { class: "progress-bar", role: "progressbar" });
  bar.setAttribute("aria-valuemin", "0");
  bar.setAttribute("aria-valuemax", "100");
  const fill = h("div", { class: "progress-fill" });
  if (percent === null) {
    bar.classList.add("progress-indeterminate");
    bar.setAttribute("aria-label", ariaLabel ?? "Uploading…");
    fill.style.width = "40%";
  } else {
    bar.setAttribute("aria-valuenow", String(Math.round(percent)));
    bar.setAttribute("aria-label", ariaLabel ?? formatPercentText(percent));
    fill.style.width = `${Math.min(100, Math.max(0, percent))}%`;
  }
  bar.append(fill);
  return bar;
}

function formatPercentText(percent: number): string {
  return `${Number.isInteger(percent) ? String(percent) : percent.toFixed(1)}% read`;
}

/**
 * State/status badge (DESIGN.md Components badge-*): a small labeled
 * chip so state is never plain text in a table. `kind` selects the
 * color; the label is the human text (e.g. "Failed"), never the raw
 * state string.
 */
export function badge(kind: "done" | "running" | "failed" | "queued", label: string): HTMLElement {
  return h("span", { class: `badge badge-${kind}` }, label);
}

/**
 * Relative time ("3m ago") with the absolute time as the title
 * attribute. Job/session timestamps are RFC 3339 strings; an
 * unparsable value falls back to the raw string with no title.
 */
export function relativeTime(iso: string): HTMLElement {
  const span = h("span", {});
  const then = Date.parse(iso);
  if (Number.isNaN(then)) {
    span.textContent = iso;
    return span;
  }
  span.title = iso;
  const seconds = Math.max(0, Math.floor((Date.now() - then) / 1000));
  if (seconds < 60) span.textContent = "just now";
  else if (seconds < 3600) span.textContent = `${Math.floor(seconds / 60)}m ago`;
  else if (seconds < 86400) span.textContent = `${Math.floor(seconds / 3600)}h ago`;
  else span.textContent = `${Math.floor(seconds / 86400)}d ago`;
  return span;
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
