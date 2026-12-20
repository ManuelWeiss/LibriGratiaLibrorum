// Search page — full-text + semantic (`GET /api/v1/search/text`)
// UI at the distinct SPA route `/search` (not `/api/v1/search/*`).
// The Library metadata search bar and its `/api/v1/search`
// endpoint are untouched by this page (different purpose).

import { expect, test, type Page } from "@playwright/test";

import { BULK_ALPHA_TITLE, loginAsAlice, loginAsBob } from "./helpers.js";

const SEARCH_TEXT_RE = /\/api\/v1\/search\/text/;

// The seeded EPUB body for Bulk Alpha is the marker `alpha-marker`
// (boot.mjs `scripts/make-epub.py`); `alpha` is its distinct FTS
// token (`alpha-marker` tokenizes to `alpha` + `marker`, so the
// query `alpha` isolates Bulk Alpha from the other four books).
const MARKER_QUERY = "alpha";

async function searchText(page: Page, query: string): Promise<void> {
  await page.getByLabel("Search book text", { exact: true }).fill(query);
  await page.getByRole("button", { name: "Search", exact: true }).click();
}

function stubHit(index: number): Record<string, unknown> {
  return {
    book_uuid: `00000000-0000-4000-8000-0000000000${String(10 + index).padStart(2, "0")}`,
    book_title: `Stub Book ${String(index + 1).padStart(2, "0")}`,
    file_id: index + 1,
    file_uuid: `10000000-0000-4000-8000-0000000000${String(10 + index).padStart(2, "0")}`,
    chapter_title: "Chapter One",
    location: "t.xhtml",
    snippet: "hello world",
    rank: 1.5,
    fts_rank: -2,
    vec_score: null,
  };
}

test("writer can search book text and the hit links to the book page", async ({ page }) => {
  await loginAsAlice(page);
  await page.goto("/search");
  await expect(page.getByRole("heading", { name: "Search" })).toBeVisible();
  await expect(page.getByLabel("Search book text", { exact: true })).toBeFocused();
  // Default mode is Hybrid (embeddings are off in e2e, so the
  // server degrades to fulltext — the note below says so).
  await expect(page.getByRole("button", { name: "Hybrid", exact: true })).toHaveAttribute(
    "aria-pressed",
    "true",
  );
  await expect(page.getByRole("group", { name: "Search mode" })).toBeVisible();

  await searchText(page, MARKER_QUERY);
  await expect(page).toHaveURL(/\/search\?q=alpha&mode=hybrid$/);
  const hit = page.locator("#search-body").getByRole("link", { name: BULK_ALPHA_TITLE });
  await expect(hit).toBeVisible();
  await expect(
    page.locator("#search-body b").first().getByText("alpha", { exact: false }),
  ).toBeVisible();

  await hit.click();
  await expect(page).toHaveURL(/\/books\//);
  await expect(page.getByRole("heading", { name: BULK_ALPHA_TITLE })).toBeVisible();
});

test("reader can search book text (read scope, no client-side filter needed)", async ({ page }) => {
  await loginAsBob(page);
  await page.goto("/search?mode=fulltext");
  await expect(page.getByRole("heading", { name: "Search" })).toBeVisible();
  await expect(page.getByRole("button", { name: "Full-text", exact: true })).toHaveAttribute(
    "aria-pressed",
    "true",
  );

  // Leave the text empty: no request, helper text only.
  await expect(
    page.getByText("Type a word or phrase to search inside books. Use Semantic or Hybrid for paraphrases."),
  ).toBeVisible();

  await searchText(page, MARKER_QUERY);
  const hit = page.locator("#search-body").getByRole("link", { name: BULK_ALPHA_TITLE });
  await expect(hit).toBeVisible();
  await expect(page.locator("#search-body b").first()).toContainText("alpha");
});

test("semantic mode degrades honestly when embeddings are off and never fakes a hit", async ({ page }) => {
  await loginAsAlice(page);
  await page.goto("/search");
  // The e2e boot seeds no `[embeddings]` config (boot.mjs writes
  // only bind/data/reader/uploads/watched), and the server is
  // built without `--features fastembed`, so embeddings are OFF:
  // an explicit semantic/hybrid request degrades server-side to
  // fulltext and the response `mode` reports `fulltext`. The page
  // must surface that, never pretend the vectors ran.
  await page.getByRole("button", { name: "Semantic", exact: true }).click();
  await expect(page.getByRole("button", { name: "Semantic", exact: true })).toHaveAttribute(
    "aria-pressed",
    "true",
  );
  await searchText(page, MARKER_QUERY);
  await expect(page).toHaveURL(/\/search\?q=alpha&mode=semantic$/);
  await expect(page.getByText("Embeddings off — showing full-text results")).toBeVisible();
  // The degraded fulltext leg still matches the planted word.
  await expect(
    page.locator("#search-body").getByRole("link", { name: BULK_ALPHA_TITLE }),
  ).toBeVisible();

  // Full-text requested + effective: no degradation note.
  await page.getByRole("button", { name: "Full-text", exact: true }).click();
  await searchText(page, MARKER_QUERY);
  await expect(page.getByText("Embeddings off — showing full-text results")).toHaveCount(0);
  await expect(
    page.locator("#search-body").getByRole("link", { name: BULK_ALPHA_TITLE }),
  ).toBeVisible();
});

test("deep link q + mode auto-runs the search", async ({ page }) => {
  await loginAsAlice(page);
  await page.goto("/search?q=alpha&mode=fulltext");
  await expect(page.getByLabel("Search book text", { exact: true })).toHaveValue("alpha");
  await expect(page.getByRole("button", { name: "Full-text", exact: true })).toHaveAttribute(
    "aria-pressed",
    "true",
  );
  await expect(
    page.locator("#search-body").getByRole("link", { name: BULK_ALPHA_TITLE }),
  ).toBeVisible();
});

test("snippet XSS: only <b> renders as markup, everything else is literal text", async ({ page }) => {
  await loginAsAlice(page);
  await page.route(SEARCH_TEXT_RE, (route) =>
    route.fulfill({
      status: 200,
      contentType: "application/json",
      body: JSON.stringify({
        items: [
          {
            book_uuid: "00000000-0000-4000-8000-000000000099",
            book_title: "XSS Fixture",
            file_id: 1,
            file_uuid: "10000000-0000-4000-8000-000000000099",
            chapter_title: "Chapter One",
            location: "t.xhtml",
            snippet: "<script>alert(1)</script> <b>ok</b>",
            rank: 1.5,
            fts_rank: -2,
            vec_score: null,
          },
        ],
        total: 1,
        limit: 50,
        offset: 0,
        mode: "fulltext",
      }),
    }),
  );
  await page.goto("/search?q=hello&mode=fulltext");
  const hit = page.locator("#search-body article");
  await expect(hit).toContainText("<script>alert(1)</script>");
  await expect(hit.locator("b")).toHaveText("ok");
  await expect(hit.locator("script")).toHaveCount(0);
  const scriptsInResults = await page.locator("#search-body script").count();
  expect(scriptsInResults).toBe(0);
  // Chapter + location carry through muted when present.
  await expect(hit).toContainText("Chapter One");
  await expect(hit).toContainText("t.xhtml");
});

test("pagination pages through stubbed results with an exact count", async ({ page }) => {
  await loginAsAlice(page);
  await page.route(SEARCH_TEXT_RE, (route) => {
    const url = new URL(route.request().url());
    const offset = Number(url.searchParams.get("offset") ?? "0");
    const limit = 50;
    const total = 51;
    const items = Array.from({ length: Math.min(limit, total - offset) }, (_, i) =>
      stubHit(offset + i),
    );
    return route.fulfill({
      status: 200,
      contentType: "application/json",
      body: JSON.stringify({ items, total, limit, offset, mode: "fulltext" }),
    });
  });
  await page.goto("/search?q=hello&mode=fulltext");
  await expect(page.getByText("Showing 1–50 of 51")).toBeVisible();
  await expect(page.locator("#search-body article")).toHaveCount(50);
  await expect(page.getByRole("button", { name: "← Previous" })).toBeDisabled();
  await expect(page.getByRole("button", { name: "Next →" })).toBeEnabled();

  await page.getByRole("button", { name: "Next →" }).click();
  await expect(page.getByText("Showing 51–51 of 51")).toBeVisible();
  await expect(page.locator("#search-body article")).toHaveCount(1);
  await expect(page.getByRole("link", { name: "Stub Book 51" })).toBeVisible();
  await expect(page.getByRole("button", { name: "Next →" })).toBeDisabled();
  await expect(page.getByRole("button", { name: "← Previous" })).toBeEnabled();

  await page.getByRole("button", { name: "← Previous" }).click();
  await expect(page.getByText("Showing 1–50 of 51")).toBeVisible();
  await expect(page.locator("#search-body article")).toHaveCount(50);
});

test("zero results teach and empty query makes no request", async ({ page }) => {
  await loginAsAlice(page);
  let calls = 0;
  await page.route(SEARCH_TEXT_RE, (route) => {
    calls += 1;
    return route.fulfill({
      status: 200,
      contentType: "application/json",
      body: JSON.stringify({ items: [], total: 0, limit: 50, offset: 0, mode: "fulltext" }),
    });
  });
  await page.goto("/search");
  await expect(
    page.getByText("Type a word or phrase to search inside books. Use Semantic or Hybrid for paraphrases."),
  ).toBeVisible();
  expect(calls).toBe(0);

  await searchText(page, "zzzznomatch");
  await expect(
    page.getByText("No matches — try different words, or Semantic mode for paraphrases"),
  ).toBeVisible();
  expect(calls).toBeGreaterThan(0);
});

test("server 400 surfaces the problem detail verbatim", async ({ page }) => {
  await loginAsAlice(page);
  await page.route(SEARCH_TEXT_RE, (route) =>
    route.fulfill({
      status: 400,
      contentType: "application/problem+json",
      body: JSON.stringify({
        type: "about:blank",
        title: "invalid_input",
        status: 400,
        detail: "q is too long",
      }),
    }),
  );
  await page.goto("/search?q=hello&mode=fulltext");
  await expect(page.getByRole("alert")).toContainText("q is too long");
  await expect(page.locator("#search-body article")).toHaveCount(0);
});

test("Browse nav gains Search with aria-current on /search", async ({ page }) => {
  await loginAsAlice(page);
  await page.goto("/");
  await page.getByRole("button", { name: "Browse", exact: true }).click();
  await expect(page.getByRole("menuitem", { name: "Search", exact: true })).toBeVisible();
  await page.getByRole("menuitem", { name: "Search", exact: true }).click();
  await expect(page.getByRole("heading", { name: "Search" })).toBeVisible();
  await expect(page).toHaveURL(/\/search$/);
  await expect(page.getByRole("button", { name: "Browse", exact: true })).toHaveClass(
    /nav-group-btn-active/,
  );
  await page.getByRole("button", { name: "Browse", exact: true }).click();
  await expect(page.getByRole("menuitem", { name: "Search", exact: true })).toHaveAttribute(
    "aria-current",
    "page",
  );
});
