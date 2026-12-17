// App bootstrap: history routing + auth gate. Any 401 (from the API
// client hook and the initial /me check) sends the user to /login
// with a safe ?next= target — a clean re-login UX, never a raw 401.

import { createApi, describeError, UnauthorizedError } from "./api.js";
import { AuthSession } from "./auth.js";
import { Router, safeNext } from "./router.js";
import { SSE_EVENT_NAME, SseClient, type SseEvent } from "./sse.js";
import type { ViewCtx } from "./view.js";
import { renderBook } from "./views/book.js";
import { renderCollections } from "./views/collections.js";
import { renderDuplicates } from "./views/duplicates.js";
import { renderSuggestions } from "./views/suggestions.js";
import { renderJobs } from "./views/jobs.js";
import { renderLibrary } from "./views/library.js";
import { renderLogin } from "./views/login.js";
import { renderMissing } from "./views/missing.js";
import { renderReader } from "./views/reader.js";
import { renderShelfDetail, renderShelves } from "./views/shelves.js";
import { renderUsers } from "./views/users.js";
import { clear, errorBanner, h, loading } from "./ui.js";
import "./tokens.css";
import "./style.css";

const router = new Router([
  { name: "login", pattern: "/login" },
  { name: "library", pattern: "/" },
  { name: "library", pattern: "/books" },
  { name: "book", pattern: "/books/:uuid" },
  { name: "reader", pattern: "/reader/:uuid" },
  { name: "collections", pattern: "/collections" },
  { name: "shelves", pattern: "/shelves" },
  { name: "shelf", pattern: "/shelves/:uuid" },
  { name: "missing", pattern: "/missing" },
  { name: "duplicates", pattern: "/duplicates" },
  { name: "suggestions", pattern: "/suggestions" },
  { name: "users", pattern: "/users" },
  { name: "jobs", pattern: "/jobs" },
]);

const auth = new AuthSession();

// Single SSE owner (see `sse.ts`): the stream lives for the whole
// authenticated session, closes while the tab is hidden, and
// reconnects on return. Events are surfaced as a window event; views
// consume them through `sse_consume.ts` (debounced re-fetch of the
// view's normal render path, per-view topic filters).
const sseClient = new SseClient({
  onEvent: (event: SseEvent) => {
    window.dispatchEvent(new CustomEvent(SSE_EVENT_NAME, { detail: event }));
  },
});
auth.subscribe((state) => {
  if (state.status === "authenticated") sseClient.start();
  else sseClient.stop();
});

const api = createApi({
  onUnauthorized: () => {
    auth.markAnonymous();
    const match = router.current();
    if (match.name !== "login") {
      router.navigate(`/login?next=${encodeURIComponent(safeNext(match.fullPath))}`);
    }
  },
});

const NAV: Array<[string, string]> = [
  ["Library", "/"],
  ["Collections", "/collections"],
  ["Shelves", "/shelves"],
  ["Missing", "/missing"],
  ["Duplicates", "/duplicates"],
  ["Suggestions", "/suggestions"],
];

function isAuthed(): boolean {
  return auth.current.status === "authenticated";
}

function renderShell(root: HTMLElement): HTMLElement {
  clear(root);
  const app = h("div", { id: "shell" });

  if (auth.current.status === "loading") {
    app.append(loading("Loading…"));
    root.append(app);
    return app;
  }

  if (!isAuthed()) {
    const main = h("main", { id: "view", class: "container" });
    app.append(main);
    root.append(app);
    return main;
  }

  const user = auth.user as NonNullable<AuthSession["user"]>;
  const header = h("header", { class: "topbar" });
  const brand = document.createElement("a");
  brand.href = "/";
  brand.textContent = "Libri gratia librorum";
  brand.dataset.route = "";
  brand.className = "brand";
  header.append(brand);

  const nav = h("nav", { class: "main-nav" });
  const match = router.current();
  // "Users" is admin-only (me.role from /me); "Jobs" is shown to
  // every logged-in user because the server scopes the list to the
  // caller's own jobs (admins see all). The server re-checks
  // authorization on every route regardless of these nav links.
  const navItems: Array<[string, string]> =
    user.role === "admin"
      ? [...NAV, ["Users", "/users"], ["Jobs", "/jobs"]]
      : [...NAV, ["Jobs", "/jobs"]];
  for (const [label, href] of navItems) {
    const current =
      href === "/" ? match.name === "library" : match.fullPath.startsWith(href);
    const a = document.createElement("a");
    a.href = href;
    a.textContent = label;
    a.dataset.route = "";
    if (current) a.setAttribute("aria-current", "page");
    nav.append(a);
  }
  header.append(nav);

  const userArea = h(
    "div",
    { class: "user-area" },
    h("span", { class: "muted" }, user.display_name ?? user.username),
    h("button", { type: "button", class: "btn" }, "Log out"),
  );
  const logoutBtn = userArea.querySelector("button") as HTMLButtonElement;
  logoutBtn.addEventListener("click", () => {
    void (async () => {
      await auth.logout(api);
      router.navigate("/login");
    })();
  });
  header.append(userArea);

  const main = h("main", { id: "view", class: "container" });
  app.append(header, main);
  root.append(app);
  return main;
}

async function renderRoute(root: HTMLElement): Promise<void> {
  const match = router.current();

  if (auth.current.status === "loading") {
    await auth.refresh(api);
    // If refresh bounced us to login via the 401 hook, honor it.
    const after = router.current();
    if (after.name !== match.name || after.fullPath !== match.fullPath) {
      return renderRoute(root);
    }
  }

  if (!isAuthed()) {
    const host = renderShell(root);
    if (match.name === "login") {
      await renderLogin(host, { api, auth, router, match });
    } else {
      router.navigate(`/login?next=${encodeURIComponent(safeNext(match.fullPath))}`);
    }
    return;
  }

  const host = renderShell(root);
  const ctx: ViewCtx = { api, auth, router, match };
  try {
    switch (match.name) {
      case "library":
        await renderLibrary(host, ctx);
        break;
      case "book":
        await renderBook(host, ctx);
        break;
      case "reader":
        await renderReader(host, ctx);
        break;
      case "collections":
        await renderCollections(host, ctx);
        break;
      case "shelves":
        await renderShelves(host, ctx);
        break;
      case "shelf":
        await renderShelfDetail(host, ctx);
        break;
      case "missing":
        await renderMissing(host, ctx);
        break;
      case "duplicates":
        await renderDuplicates(host, ctx);
        break;
      case "suggestions":
        await renderSuggestions(host, ctx);
        break;
      case "users":
        await renderUsers(host, ctx);
        break;
      case "jobs":
        await renderJobs(host, ctx);
        break;
      case "login":
        // Already authenticated: login view redirects home itself.
        await renderLogin(host, ctx);
        break;
      default:
        host.append(
          h("h1", {}, "Page not found"),
          h("p", {}, "This page does not exist in the library app."),
          h("p", {}, (() => {
            const a = document.createElement("a");
            a.href = "/";
            a.textContent = "Back to the library";
            a.dataset.route = "";
            return a;
          })()),
        );
        break;
    }
  } catch (error) {
    if (error instanceof UnauthorizedError) return; // 401 hook navigates.
    host.append(errorBanner(describeError(error)));
  }
}

function main(): void {
  const root = document.querySelector("#app");
  if (!root || !(root instanceof HTMLElement)) return;

  document.addEventListener("click", (event) => {
    const target = event.target;
    if (!(target instanceof HTMLElement)) return;
    if (target.tagName !== "A") return;
    const anchor = target as HTMLAnchorElement;
    if (anchor.dataset.route === undefined) return;
    if (event.defaultPrevented || event.button !== 0 || event.metaKey || event.ctrlKey || event.shiftKey || event.altKey) return;
    event.preventDefault();
    const url = new URL(anchor.href, window.location.origin);
    if (url.origin !== window.location.origin) return;
    if (url.pathname.startsWith("/api/")) return;
    router.navigate(url.pathname + url.search);
  });

  window.addEventListener("popstate", () => {
    void renderRoute(root);
  });

  void renderRoute(root);
}

main();
