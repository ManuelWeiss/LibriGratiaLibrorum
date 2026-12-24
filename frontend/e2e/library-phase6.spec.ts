// Phase 6 (Continue Reading + per-collection Library filter):
// the reading rail renders the caller's in-progress books above the
// search bar and stays hidden when there are none; `/library?collection=`
// narrows the listing with a banner and a way back; collection rows
// link into the filtered Library.

import { expect, test } from "@playwright/test";

import { BULK_ALPHA_TITLE, loginAsAlice, searchLibrary } from "./helpers.js";

const READING_RE = /\/api\/v1\/reading\b/;

test("continue reading: hidden when empty, renders with file deep-link when stubbed", async ({
  page,
}) => {
  await loginAsAlice(page);

  // The seed user has no in-progress books in this test DB: the rail
  // section stays hidden entirely.
  await page.goto("/");
  await expect(page.locator(".reading-rail")).toBeHidden();

  // Stub the reading endpoint with one in-progress item.
  await page.route(READING_RE, (route) =>
    route.fulfill({
      status: 200,
      contentType: "application/json",
      body: JSON.stringify({
        items: [
          {
            uuid: "00000000-0000-4000-8000-000000000001",
            title: BULK_ALPHA_TITLE,
            title_sort: "bulk alpha e2e",
            series: null,
            series_index: null,
            publisher: null,
            pubdate: null,
            language: null,
            source_rating: null,
            authors: [{ name: "E2E Bulk Author", sort: "Author E2E Bulk" }],
            file_name: "bulk-alpha.epub",
            file_id: 7,
            user_rating: 8,
            progress_percent: 42.5,
            progress_updated_at: "2026-12-14 00:00:00",
          },
        ],
        total: 1,
        limit: 10,
        offset: 0,
      }),
    }),
  );
  await page.goto("/");
  await expect(page.locator(".reading-rail")).toBeVisible();
  await expect(page.locator(".reading-rail-title")).toHaveText("Continue Reading");
  const card = page.locator(".reading-card");
  await expect(card).toHaveCount(1);
  await expect(card).toContainText("43% read");
  // File deep-link straight into the reader.
  await expect(card).toHaveAttribute(
    "href",
    "/reader/00000000-0000-4000-8000-000000000001?file=7",
  );
  // Rail sits ABOVE the search bar (top of the Library page).
  const railBox = await page.locator(".reading-rail").boundingBox();
  const searchBox = await page.locator(".searchbar").boundingBox();
  expect(railBox).not.toBeNull();
  expect(searchBox).not.toBeNull();
  expect(railBox!.y).toBeLessThan(searchBox!.y);
});

test("collection filter: banner, narrowed listing, back clears; collections row links in", async ({
  page,
}) => {
  await loginAsAlice(page);
  await page.goto("/collections");
  await expect(page.getByRole("heading", { name: "Collections" })).toBeVisible();
  // The collection name links into the filtered Library view
  // (`/books?collection=`, the Library's path alias).
  const nameLink = page.getByRole("link", { name: "View e2e-main in the Library" });
  await expect(nameLink).toBeVisible();
  await expect(nameLink).toHaveAttribute("href", "/books?collection=e2e-main");

  await nameLink.click();
  await expect(page).toHaveURL(/\/books\?collection=e2e-main$/);
  await expect(page.getByRole("heading", { name: "Library" })).toBeVisible();
  await expect(
    page.locator(".collection-banner").getByText(/Viewing books in collection /),
  ).toBeVisible();
  // Going back clears the filter and the banner.
  await page.getByRole("button", { name: "Back to all collections" }).click();
  await expect(page.locator(".collection-banner")).toHaveCount(0);
});

test("collection filter narrows search too (chip persists, banner names the collection)", async ({
  page,
}) => {
  await loginAsAlice(page);
  await page.goto("/books?collection=missing-collection-xyz");
  await expect(page.getByRole("heading", { name: "Library" })).toBeVisible();
  await expect(page.locator(".collection-banner")).toContainText("missing-collection-xyz");
  await expect(page.getByRole("button", { name: "Back to all collections" })).toBeVisible();
  // Searching while filtered keeps the filter (banner remains).
  await searchLibrary(page, BULK_ALPHA_TITLE);
  await expect(page.locator(".collection-banner")).toContainText("missing-collection-xyz");
});
