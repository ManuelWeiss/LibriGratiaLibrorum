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
import { renderScans } from "./views/scans.js";
import { renderLibrary } from "./views/library.js";
import { renderLogin } from "./views/login.js";
import { renderMissing } from "./views/missing.js";
import { renderReader } from "./views/reader.js";
import { renderSearch } from "./views/search.js";
import { renderShelfDetail, renderShelves } from "./views/shelves.js";
import { renderUsers } from "./views/users.js";
import { clear, errorBanner, h, loading, wireMenu, type MenuDisclosure } from "./ui.js";
import "./tokens.css";
import "./style.css";

const router = new Router([
  { name: "login", pattern: "/login" },
  { name: "library", pattern: "/" },
  { name: "library", pattern: "/books" },
  { name: "search", pattern: "/search" },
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
  { name: "scans", pattern: "/scans" },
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

interface NavGroup {
  label: string;
  items: Array<[string, string]>;
}

// Dropdown nav (DESIGN.md Layout): Browse / Organize / Admin,
// each a button opening its links as an overlay panel. The
// Admin group is admin-only (me.role); the server re-checks
// authorization on every route regardless of these nav links.
const NAV_GROUPS: NavGroup[] = [
  { label: "Browse", items: [["Library", "/"], ["Shelves", "/shelves"], ["Search", "/search"]] },
  {
    label: "Organize",
    items: [
      ["Collections", "/collections"],
      ["Missing", "/missing"],
      ["Duplicates", "/duplicates"],
      ["Suggestions", "/suggestions"],
    ],
  },
  { label: "Admin", items: [["Users", "/users"], ["Jobs", "/jobs"], ["Scans", "/scans"]] },
];

function isAuthed(): boolean {
  return auth.current.status === "authenticated";
}

// Disclosure helper for the shell's toggle panels. The mobile
// nav panel is a plain disclosure (button click toggles,
// click-outside closes, Escape closes with focus returned to the
// button) and uses this helper. The three real menus (nav-group
// dropdowns, user menu) are WAI-ARIA menus and use the shared
// ui.ts `wireMenu`, which adds the menu keyboard model (arrows /
// Home / End / Tab) on top of the same click / click-outside /
// Escape behavior — no second copy of that logic lives here.
// Document listeners are tied to an AbortController so each shell
// render can dispose the previous shell's listeners.
//
// `options.isInside` scopes click-outside to THIS disclosure
// only: the previous blanket `.main-nav` exemption meant a click
// elsewhere in the nav never closed an open nav dropdown, and
// vice versa for the mobile panel. Callers pass a per-disclosure
// test (their own panel/wrapper); the legacy selector stays as
// the default for any caller that does not pass one.
// `options.onOpen` runs when this disclosure is about to open,
// before its own state flips, so a shared registry callback can
// close siblings (their close is a no-op for the opener, whose
// `open` is not yet true).
interface Disclosure {
  close(refocus: boolean): void;
}

interface DisclosureOptions {
  isInside?: (target: HTMLElement) => boolean;
  onOpen?: () => void;
}

function wireDisclosure(
  button: HTMLElement,
  apply: (open: boolean) => void,
  signal: AbortSignal,
  options?: DisclosureOptions,
): Disclosure {
  let open = false;
  const setOpen = (next: boolean): void => {
    if (next) options?.onOpen?.();
    open = next;
    button.setAttribute("aria-expanded", String(next));
    apply(next);
  };
  const close = (refocus: boolean): void => {
    if (!open) return;
    setOpen(false);
    if (refocus) button.focus();
  };
  button.addEventListener("click", () => setOpen(!open));
  document.addEventListener(
    "click",
    (event) => {
      if (!open) return;
      const target = event.target;
      if (!(target instanceof HTMLElement)) return;
      const inside =
        options?.isInside?.(target) ??
        target.closest(".user-menu-panel, .main-nav") !== null;
      if (button.contains(target) || inside) return;
      close(false);
    },
    { signal },
  );
  document.addEventListener(
    "keydown",
    (event) => {
      if (event.key === "Escape" && open) {
        event.preventDefault();
        close(true);
      }
    },
    { signal },
  );
  return { close };
}

// AbortController owning the current shell's document
// listeners; replaced on every renderShell call.
let shellAbort: AbortController | null = null;

function renderShell(root: HTMLElement): HTMLElement {
  clear(root);
  shellAbort?.abort();
  shellAbort = new AbortController();
  const signal = shellAbort.signal;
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

  // Mobile (<1120px): a single "Menu" button toggles the nav
  // as a panel; the brand and user menu stay visible. Inside
  // the panel the group dropdown buttons still open their
  // links (same disclosures as on desktop). On wider viewports
  // the button hides and the nav renders inline.
  const menuBtn = h(
    "button",
    {
      type: "button",
      class: "btn menu-btn",
      id: "nav-menu-btn",
      "aria-expanded": "false",
      "aria-controls": "main-nav",
    },
    "Menu",
  );
  header.append(menuBtn);

  const nav = h("nav", { class: "main-nav", id: "main-nav", "aria-label": "Primary" });
  const match = router.current();
  // Shared registry for the nav-group dropdowns: opening one
  // closes the others (see DisclosureOptions.onOpen). The
  // per-dropdown isInside exemption below scopes click-outside
  // to each dropdown's own wrapper, so a click on a sibling
  // group also closes the open one.
  const navDisclosures: MenuDisclosure[] = [];
  for (const group of NAV_GROUPS) {
    // The Admin group (Users, Jobs, Scans) renders only for admins.
    if (group.label === "Admin" && user.role !== "admin") continue;
    const slug = group.label.toLowerCase();
    const panelId = `nav-panel-${slug}`;
    const isCurrent = ([, href]: [string, string]): boolean =>
      href === "/" ? match.name === "library" : match.fullPath.startsWith(href);
    const groupActive = group.items.some(isCurrent);
    const groupBtn = h(
      "button",
      {
        type: "button",
        class: groupActive ? "nav-group-btn nav-group-btn-active" : "nav-group-btn",
        id: `nav-btn-${slug}`,
        "aria-haspopup": "menu",
        "aria-expanded": "false",
        "aria-controls": panelId,
      },
      group.label,
    );
    const panel = h(
      "div",
      { class: "nav-panel", role: "menu", id: panelId, hidden: "", "aria-label": group.label },
    );
    for (const [label, href] of group.items) {
      const a = document.createElement("a");
      a.href = href;
      a.textContent = label;
      a.dataset.route = "";
      // role="menuitem" overrides the implicit link role, so
      // Playwright locates these as menuitem (nav-shell spec);
      // the element stays an <a href> so Enter still fires the
      // document-level route interception (e2e-verified).
      a.setAttribute("role", "menuitem");
      if (isCurrent([label, href])) a.setAttribute("aria-current", "page");
      panel.append(a);
    }
    const section = h("div", { class: "nav-dropdown" }, groupBtn, panel);
    nav.append(section);
    const disclosure = wireMenu(
      groupBtn,
      panel,
      (open) => {
        if (open) panel.removeAttribute("hidden");
        else panel.setAttribute("hidden", "");
      },
      {
        signal,
        isInside: (target) => section.contains(target),
        onOpen: () => {
          for (const other of navDisclosures) other.close(false);
        },
      },
    );
    navDisclosures.push(disclosure);
    // Clicking a link navigates via the document-level
    // dataset.route interception (and a route change re-renders
    // the whole shell anyway); close explicitly too so a link
    // to the current page — which the router treats as a no-op —
    // still dismisses the panel.
    panel.addEventListener("click", (event) => {
      const target = event.target;
      if (target instanceof HTMLElement && target.closest("a") !== null) {
        disclosure.close(false);
      }
    });
  }
  header.append(nav);
  wireDisclosure(
    menuBtn,
    (open) => nav.classList.toggle("nav-open", open),
    signal,
    { isInside: (target) => target.closest(".main-nav") !== null },
  );

  // User area: a dropdown button (display name, role hint for
  // admins) whose menu carries the identity + Log out.
  const displayName = user.display_name ?? user.username;
  const roleLabel = user.role === "admin" ? "Admin" : "User";
  const buttonLabel = user.role === "admin" ? `${displayName} (Admin)` : displayName;
  const userBtn = h(
    "button",
    {
      type: "button",
      class: "btn user-menu-btn",
      id: "user-menu-btn",
      "aria-haspopup": "menu",
      "aria-expanded": "false",
      "aria-controls": "user-menu-panel",
    },
    buttonLabel,
  );
  const logoutBtn = h("button", { type: "button", class: "btn", role: "menuitem" }, "Log out");
  logoutBtn.addEventListener("click", () => {
    void (async () => {
      await auth.logout(api);
      router.navigate("/login");
    })();
  });
  const menuPanel = h(
    "div",
    { class: "user-menu-panel", role: "menu", id: "user-menu-panel", hidden: "" },
    h("div", { class: "user-menu-identity" }, displayName),
    h("div", { class: "user-menu-role muted" }, `${user.username} · ${roleLabel}`),
    logoutBtn,
  );
  const userMenu = h("div", { class: "user-menu" }, userBtn, menuPanel);
  wireMenu(
    userBtn,
    menuPanel,
    (open) => {
      if (open) menuPanel.removeAttribute("hidden");
      else menuPanel.setAttribute("hidden", "");
    },
    { signal, isInside: (target) => target.closest(".user-menu-panel") !== null },
  );
  const userArea = h("div", { class: "user-area" }, userMenu);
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
      case "search":
        await renderSearch(host, ctx);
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
      case "scans":
        await renderScans(host, ctx);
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
