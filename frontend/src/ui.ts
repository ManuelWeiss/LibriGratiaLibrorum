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
 * image and leaves the placeholder box.
 */
export function coverImg(uuid: string, altText: string): HTMLElement {
  const box = h("div", { class: "cover" });
  const img = document.createElement("img");
  img.src = `/api/v1/books/${encodeURIComponent(uuid)}/cover`;
  img.alt = altText;
  img.loading = "lazy";
  img.addEventListener("error", () => {
    box.classList.add("cover-missing");
    img.remove();
  });
  box.append(img);
  return box;
}
