// Minimal History-API router. The server serves index.html for every
// non-/api/* path, so client-side routes work on refresh and deep
// links without server changes.

export interface RouteMatch {
  /** Route name, e.g. "book". */
  name: string;
  /** Path parameters (decoded), e.g. { uuid: "..." }. */
  params: Record<string, string>;
  /** Query string as key/value pairs (decoded). */
  query: Record<string, string>;
  /** Full path including query (no origin). */
  fullPath: string;
}

export type RoutePattern = { name: string; pattern: string };

function parsePath(fullPath: string): { pathname: string; query: Record<string, string> } {
  const [rawPath, rawQuery] = fullPath.split("?", 2);
  const pathname = rawPath === "" ? "/" : rawPath;
  const query: Record<string, string> = {};
  if (rawQuery) {
    for (const pair of rawQuery.split("&")) {
      if (pair === "") continue;
      const eq = pair.indexOf("=");
      const key = eq === -1 ? pair : pair.slice(0, eq);
      const value = eq === -1 ? "" : pair.slice(eq + 1);
      query[decodeURIComponent(key)] = decodeURIComponent(value);
    }
  }
  return { pathname, query };
}

function matchSegments(pattern: string[], segments: string[]): Record<string, string> | null {
  if (pattern.length !== segments.length) return null;
  const params: Record<string, string> = {};
  for (let i = 0; i < pattern.length; i += 1) {
    const p = pattern[i] as string;
    const s = segments[i] as string;
    if (p.startsWith(":")) {
      params[p.slice(1)] = decodeURIComponent(s);
    } else if (p !== s) {
      return null;
    }
  }
  return params;
}

export class Router {
  constructor(private readonly routes: RoutePattern[]) {}

  current(): RouteMatch {
    const fullPath = window.location.pathname + window.location.search;
    return this.resolve(fullPath);
  }

  resolve(fullPath: string): RouteMatch {
    const { pathname, query } = parsePath(fullPath);
    const segments = pathname.split("/").filter((s) => s !== "");
    for (const route of this.routes) {
      const pattern = route.pattern.split("/").filter((s) => s !== "");
      const params = matchSegments(pattern, segments);
      if (params) return { name: route.name, params, query, fullPath };
    }
    return { name: "not-found", params: {}, query, fullPath };
  }

  navigate(fullPath: string): void {
    if (window.location.pathname + window.location.search === fullPath) return;
    window.history.pushState(null, "", fullPath);
    window.dispatchEvent(new PopStateEvent("popstate"));
  }

  /** Link that intercepts clicks and routes client-side. */
  link(href: string): HTMLAnchorElement {
    const a = document.createElement("a");
    a.href = href;
    a.dataset.route = "";
    a.addEventListener("click", (event) => {
      if (event.defaultPrevented || event.button !== 0 || event.metaKey || event.ctrlKey || event.shiftKey || event.altKey) {
        return;
      }
      event.preventDefault();
      this.navigate(href);
    });
    return a;
  }
}

/** Only local paths are valid "next" targets after login. */
export function safeNext(next: string | null | undefined): string {
  if (!next) return "/";
  if (!next.startsWith("/") || next.startsWith("//")) return "/";
  if (next.startsWith("/api/") || next === "/api") return "/";
  return next;
}
