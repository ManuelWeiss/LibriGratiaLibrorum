// Phase 5 (Shelves, login, reader): Add-a-book above the shelf
// contents, Delete moved to a Shelf settings disclosure with an
// inline confirm, no layout toggle for empty shelves, the login
// form above the fold (two columns on desktop), and the reader
// sub-header (Back to book + title + multi-file switcher) with a
// friendly dev-fallback frame (no raw MIME/byte counts).

import { expect, test } from "@playwright/test";

import { BULK_ALPHA_TITLE, loginAsAlice, searchLibrary } from "./helpers.js";

test("login: form above the fold at laptop heights, two columns", async ({ page }) => {
  await page.goto("/login");
  await expect(page.getByRole("heading", { name: "Log in" })).toBeVisible();
  await page.setViewportSize({ width: 1280, height: 800 });
  const submit = page.getByRole("button", { name: "Log in", exact: true });
  await expect(submit).toBeVisible();
  const box = await submit.boundingBox();
  expect(box).not.toBeNull();
  expect(box!.y + box!.height).toBeLessThanOrEqual(800);

  // Form left, hero right (columns, not a stack).
  const formBox = await page.locator("form.login-form").boundingBox();
  const heroBox = await page.locator(".login-hero").boundingBox();
  expect(formBox).not.toBeNull();
  expect(heroBox).not.toBeNull();
  expect(formBox!.x).toBeLessThan(heroBox!.x);
});

test("shelf detail: Add a book above contents, Delete in settings, empty shelf has no toggle", async ({
  page,
}) => {
  await loginAsAlice(page);
  await page.goto("/shelves");
  const name = `Review Shelf ${Date.now()}`;
  await page.getByLabel("New shelf name", { exact: true }).fill(name);
  await page.getByRole("button", { name: "Create shelf", exact: true }).click();
  await expect(page.getByRole("link", { name })).toBeVisible();
  await page.getByRole("link", { name }).click();
  await expect(page.getByRole("heading", { name })).toBeVisible();

  // Add a book renders BEFORE the shelf contents.
  const addBox = await page.locator(".shelf-add").boundingBox();
  const booksBox = await page.locator(".shelf-books").boundingBox();
  expect(addBox).not.toBeNull();
  expect(booksBox).not.toBeNull();
  expect(addBox!.y).toBeLessThan(booksBox!.y);

  // Empty shelf: no layout toggle, empty state carries the action.
  await expect(page.getByRole("button", { name: "Grid", exact: true })).toHaveCount(0);
  await expect(page.getByRole("button", { name: "Add a book", exact: true })).toBeVisible();

  // Delete is not in the header; it lives behind Shelf settings.
  await expect(page.locator(".page-head").getByRole("button", { name: "Delete shelf" })).toHaveCount(0);
  await page.getByRole("button", { name: "Shelf settings", exact: true }).click();
  await expect(page.getByRole("button", { name: "Delete shelf", exact: true })).toBeVisible();
  await page.getByRole("button", { name: "Delete shelf", exact: true }).click();
  await expect(page.getByText(new RegExp(`Delete "${name}"\\?`))).toBeVisible();
  await page.getByRole("button", { name: "Delete", exact: true }).click();
  // Deleting a shelf navigates back to the shelf list.
  await expect(page).toHaveURL(/\/shelves$/);
});

test("reader: sub-header with Back to book + title, no switcher for one file, friendly fallback", async ({
  page,
}) => {
  // Same stub pattern as reader-view.spec (dev-fallback, stubbed
  // content bytes) — the real epub fetch path is covered by the
  // isolated-mode spec there; this one covers only the chrome.
  await page.route("**/reader-config", (route) =>
    route.fulfill({
      status: 200,
      contentType: "application/json",
      body: JSON.stringify({ reader_base_url: null, mode: "dev-fallback" }),
    }),
  );
  await page.route("**/files/*/content", (route) =>
    route.fulfill({
      status: 200,
      contentType: "application/epub+zip",
      body: "PK-fake-epub-bytes-for-reader-e2e",
    }),
  );
  await loginAsAlice(page);
  await searchLibrary(page, BULK_ALPHA_TITLE);
  await expect(page.getByRole("link", { name: BULK_ALPHA_TITLE })).toBeVisible();
  await page.getByRole("link", { name: BULK_ALPHA_TITLE }).click();
  await expect(page.getByRole("heading", { name: BULK_ALPHA_TITLE })).toBeVisible();

  await page.locator(".book-detail-header").getByRole("link", { name: "Read", exact: true }).click();
  await expect(page.locator(".reader-subhead")).toBeVisible();
  await expect(page.locator(".reader-subhead").getByRole("link", { name: "← Back to book" })).toBeVisible();
  await expect(page.locator(".reader-subhead").getByText(BULK_ALPHA_TITLE)).toBeVisible();
  // Single-file book: no file switcher.
  await expect(page.getByLabel("Choose a file to read")).toHaveCount(0);

  // The dev fallback frame shows the friendly note, never raw
  // MIME types or byte counts.
  const frame = page.locator("iframe");
  await expect(frame).toBeVisible();
  const frameBody = frame.contentFrame()?.locator("body");
  await expect(frameBody?.getByText(/not configured.*reader_base_url.*LGL_READER_BASE_URL/)).toBeVisible();
  await expect(frameBody?.getByText(/application\/epub\+zip/)).toHaveCount(0);
  await expect(frameBody?.getByText(/\d+ bytes/)).toHaveCount(0);

  // Back to book returns to the detail page.
  await page.locator(".reader-subhead").getByRole("link", { name: "← Back to book" }).click();
  await expect(page).toHaveURL(/\/books\/.+/);
});

test("reader: multi-file book shows the file switcher", async ({ page }) => {
  await page.route("**/reader-config", (route) =>
    route.fulfill({
      status: 200,
      contentType: "application/json",
      body: JSON.stringify({ reader_base_url: null, mode: "dev-fallback" }),
    }),
  );
  await page.route("**/files/*/content", (route) =>
    route.fulfill({ status: 200, contentType: "application/epub+zip", body: "PK-x" }),
  );
  // Widen the real single-file detail payload to two files (the
  // Phase 3 stub pattern; seeds are single-file).
  const DETAIL_RE = /\/api\/v1\/books\/[^/]+$/;
  await page.route(DETAIL_RE, async (route) => {
    if (route.request().method() !== "GET") {
      await route.continue();
      return;
    }
    const response = await route.fetch();
    if (!response.ok()) {
      await route.fulfill({ response });
      return;
    }
    const data = JSON.parse(await response.text());
    const first = data.files?.[0];
    if (first) data.files = [first, { ...first, id: 999, filename: "second.epub" }];
    await route.fulfill({ response, json: data });
  });

  await loginAsAlice(page);
  await searchLibrary(page, BULK_ALPHA_TITLE);
  await expect(page.getByRole("link", { name: BULK_ALPHA_TITLE })).toBeVisible();
  await page.getByRole("link", { name: BULK_ALPHA_TITLE }).click();
  await expect(page.getByRole("heading", { name: BULK_ALPHA_TITLE })).toBeVisible();

  // Multi-file Read opens the picker on the detail page; pick the
  // second file there, then the reader sub-header switcher carries
  // both files.
  await page.locator(".book-detail-header").getByRole("button", { name: "Read", exact: true }).click();
  await expect(page.locator(".file-picker")).toBeVisible();
  await page.locator(".file-picker-row", { hasText: "second.epub" }).getByRole("link", { name: "Read" }).click();
  await expect(page.locator(".reader-subhead")).toBeVisible();
  const switcher = page.getByLabel("Choose a file to read", { exact: true });
  await expect(switcher).toBeVisible();
  await expect(switcher.locator("option")).toHaveCount(2);
  await switcher.selectOption("999");
  await expect(page).toHaveURL(/file=999/);
});
