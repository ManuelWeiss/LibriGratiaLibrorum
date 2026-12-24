// Phase 3 (Book detail): sticky header with the primary Read
// action above the fold, no duplicated Title row, compact
// progress strip with ONE labeled Source/Your ratings group,
// short Files-table actions, the right rail at wide viewports,
// and the library 100-cap selection guard. Screenshots land in
// frontend/test-results/ (gitignored) with a heights JSON note.
//
// Multi-file and >100-selection legs stub one GET each (the
// detail GET / the list GET) because the 5 seeded books are
// single-file and merging two seeds would destroy shared
// fixtures for later specs; the UI paths under test (picker
// disclosure, sync() disable logic) are the real component
// paths, only the payload shape is widened.

import { mkdirSync, writeFileSync } from "node:fs";

import { expect, test, type Page } from "@playwright/test";

import { BULK_ALPHA_TITLE, loginAsAlice, searchLibrary } from "./helpers.js";

async function openBookDetail(page: Page, title: string): Promise<void> {
  await searchLibrary(page, title);
  await expect(page.getByRole("link", { name: title })).toBeVisible();
  await page.getByRole("link", { name: title }).click();
  await expect(page.getByRole("heading", { name: title })).toBeVisible();
}

test("single-file book: header Read navigates to the reader", async ({ page }) => {
  await loginAsAlice(page);
  await openBookDetail(page, BULK_ALPHA_TITLE);

  const header = page.locator(".book-detail-header");
  const readLink = header.getByRole("link", { name: "Read", exact: true });
  await expect(readLink).toBeVisible();
  const href = await readLink.getAttribute("href");
  expect(href).toMatch(/^\/reader\/.+\?file=\d+$/);

  await readLink.click();
  await expect(page).toHaveURL(/\/reader\/.+\?file=\d+$/);
  await expect(page.locator("iframe")).toBeVisible();
});

test("multi-file book: header Read opens the picker, choice navigates", async ({ page }) => {
  await loginAsAlice(page);

  // Widen the real single-file detail payload to two files.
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
    const data = (await response.json()) as {
      files: Array<{ id: number; filename: string; format: string; size: number }>;
    };
    if (data.files.length === 1 && data.files[0]) {
      data.files = [
        data.files[0],
        { id: 999999, filename: "second-file.epub", format: "EPUB", size: 2048 },
      ];
    }
    await route.fulfill({ response, json: data });
  });

  await openBookDetail(page, BULK_ALPHA_TITLE);

  const header = page.locator(".book-detail-header");
  const readBtn = header.getByRole("button", { name: "Read", exact: true });
  await expect(readBtn).toBeVisible();
  await expect(readBtn).toHaveAttribute("aria-expanded", "false");

  await readBtn.click();
  await expect(readBtn).toHaveAttribute("aria-expanded", "true");
  const panel = header.locator("#read-file-picker");
  await expect(panel).toBeVisible();
  await expect(panel.getByText("second-file.epub")).toBeVisible();

  const secondRead = panel.getByRole("link", { name: "Read", exact: true }).last();
  const href = await secondRead.getAttribute("href");
  expect(href).toContain("file=999999");
  await secondRead.click();
  await expect(page).toHaveURL(/\/reader\/.+\?file=999999$/);
  await page.unroute(DETAIL_RE);
});

test("sticky header, no Title dup, ratings group, short file actions", async ({ page }) => {
  await loginAsAlice(page);
  await openBookDetail(page, BULK_ALPHA_TITLE);

  const header = page.locator(".book-detail-header");
  await expect(header).toBeVisible();
  const position = await header.evaluate((el) => getComputedStyle(el).position);
  expect(position).toBe("sticky");
  const top = await header.evaluate((el) => getComputedStyle(el).top);
  expect(top).toBe("56px");

  // The h1 carries the title; the meta dl must not repeat it.
  await expect(header.getByRole("heading", { name: BULK_ALPHA_TITLE })).toBeVisible();
  const terms = await header.locator("dt").allTextContents();
  expect(terms).not.toContain("Title");
  expect(terms).toContain("Authors");

  // One labeled ratings group: Source vs Your, separately.
  const ratings = page.locator(".ratings-group");
  await expect(ratings.getByText("Source rating")).toBeVisible();
  await expect(ratings.getByText("Imported")).toBeVisible();
  await expect(page.getByLabel("Your rating", { exact: true })).toBeVisible();
  await expect(page.getByRole("button", { name: "Save rating" })).toBeVisible();
  await expect(page.getByRole("button", { name: "Clear rating" })).toBeVisible();

  // Files table: Actions header + short buttons, nowrap size.
  await expect(page.getByRole("columnheader", { name: "Actions" })).toBeVisible();
  const row = page.locator(".files tbody tr").first();
  await expect(row.getByRole("link", { name: "Download", exact: true })).toBeVisible();
  await expect(row.getByRole("link", { name: "Read", exact: true })).toBeVisible();
  expect(await page.getByRole("link", { name: /Download .+\.epub/ }).count()).toBe(0);
  const whiteSpace = await row.locator(".file-size").evaluate((el) => getComputedStyle(el).whiteSpace);
  expect(whiteSpace).toBe("nowrap");

  // Rail order at wide viewport: Edit, Match, Move/Copy.
  await page.setViewportSize({ width: 1280, height: 800 });
  const railText = await page.locator(".book-detail-rail").allTextContents();
  const joined = railText.join(" ");
  expect(joined).toContain("Edit metadata");
  expect(joined).toContain("Match metadata");
  expect(joined).toContain("Move / Copy");
  expect(joined.indexOf("Edit metadata")).toBeLessThan(joined.indexOf("Match metadata"));
  expect(joined.indexOf("Match metadata")).toBeLessThan(joined.indexOf("Move / Copy"));
});

test("selection over 100 disables Add/Edit/Move with the cap note (Merge untouched)", async ({ page }) => {
  await loginAsAlice(page);

  // A real shelf, so the Add-to-shelf surface exists (with no
  // shelves the picker is removed from the bar by design).
  const shelfName = await page.evaluate(async () => {
    const name = "Cap Shelf " + Date.now().toString(36);
    const res = await fetch("/api/v1/shelves", {
      method: "POST",
      credentials: "same-origin",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ name, shared: false }),
    });
    if (!res.ok) throw new Error("shelf create failed (" + res.status + ")");
    return name;
  });

  // Stub the list GET with 101 fake books (limit/offset honored).
  const LIST_RE = /\/api\/v1\/books\?/;
  await page.route(LIST_RE, async (route) => {
    const url = new URL(route.request().url());
    const limit = Number(url.searchParams.get("limit") ?? "50");
    const offset = Number(url.searchParams.get("offset") ?? "0");
    const total = 101;
    const items = [];
    // Return all 101 on the first page even at limit 100: paging
    // to page 2 is impossible (the Next button always renders
    // disabled - a pre-existing pagination bug, reported in
    // STATUS.md, out of scope here), so the >100 selection is
    // assembled on one stubbed page. What is exercised for real
    // is the bulk-bar sync() disable logic + cap note.
    for (let i = 0; i < total; i += 1) {
      items.push({
        uuid: `00000000-0000-7000-8000-${String(i).padStart(12, "0")}`,
        title: `Cap Book ${i}`,
        title_sort: `Cap Book ${i}`,
        series: null,
        series_index: null,
        publisher: null,
        pubdate: null,
        language: "en",
        source_rating: null,
        authors: [{ name: "Cap Author", sort: "Author Cap" }],
        file_name: null,
        user_rating: null,
        progress_percent: null,
        progress_updated_at: null,
      });
    }
    await route.fulfill({ json: { items, total, limit, offset } });
  });

  await page.goto("/");
  await expect(page.getByText("Showing 1\u201350 of 101")).toBeVisible();
  await page.getByLabel("Page size", { exact: true }).selectOption("100");
  await expect(page.getByText("Showing 1\u2013100 of 101")).toBeVisible();

  // The select-all toggle lives inside the bar (hidden at zero
  // selection), so check one card first to reveal the bar.
  await page.getByLabel("Select Cap Book 0", { exact: true }).check();
  await expect(page.getByText("1 selected")).toBeVisible();
  await page.getByLabel("Select all on this page").check();
  await expect(page.getByText("101 selected")).toBeVisible();

  await expect(
    page.getByText("Selection is capped at 100 books for batch actions (server limit)"),
  ).toBeVisible();

  // Add to shelf disabled even with a shelf chosen.
  const shelfSelect = page.getByLabel("Choose a shelf", { exact: true });
  await expect(shelfSelect).toBeEnabled();
  await shelfSelect.selectOption({ label: shelfName });
  await expect(page.getByRole("button", { name: "Add to shelf", exact: true })).toBeDisabled();

  // Actions surfaces: Edit/Move disabled, Merge NOT capped here.
  await page.getByRole("button", { name: "Actions", exact: true }).click();
  await expect(page.getByRole("menuitem", { name: "Edit", exact: true })).toBeDisabled();
  await expect(page.getByRole("menuitem", { name: "Move", exact: true })).toBeDisabled();
  await expect(page.getByRole("menuitem", { name: "Merge", exact: true })).toBeEnabled();
  // Merge keeps its own server rule (>=2) - still enabled at 101.
  await page.keyboard.press("Escape");
  await page.unroute(LIST_RE);
});

test("screenshots at 1280 and 780: Read above the fold, rail vs stacked", async ({ page }) => {
  await loginAsAlice(page);
  await openBookDetail(page, BULK_ALPHA_TITLE);

  const heights: Record<string, number> = {};

  await page.setViewportSize({ width: 1280, height: 800 });
  const header = page.locator(".book-detail-header");
  const read = header.getByRole("link", { name: "Read", exact: true });
  await expect(read).toBeVisible();
  const box1280 = await read.boundingBox();
  expect(box1280).not.toBeNull();
  expect((box1280?.y ?? 9999) + (box1280?.height ?? 9999)).toBeLessThanOrEqual(800);
  const railBox = await page.locator(".book-detail-rail").boundingBox();
  const mainBox = await page.locator(".book-detail-main").boundingBox();
  expect(railBox).not.toBeNull();
  expect(mainBox).not.toBeNull();
  // Rail sits beside the main column (its left edge is right of the
  // main column left edge, roughly in the right third).
  expect((railBox?.x ?? 0) > (mainBox?.x ?? 0) + 400).toBe(true);
  heights["1280"] = await page.evaluate(() => document.documentElement.scrollHeight);
  await page.screenshot({ path: "test-results/phase3-book-detail-1280.png", fullPage: false });

  await page.setViewportSize({ width: 780, height: 800 });
  await expect(read).toBeVisible();
  const box780 = await read.boundingBox();
  expect(box780).not.toBeNull();
  expect((box780?.y ?? 9999) + (box780?.height ?? 9999)).toBeLessThanOrEqual(800);
  const railBox780 = await page.locator(".book-detail-rail").boundingBox();
  const mainBox780 = await page.locator(".book-detail-main").boundingBox();
  expect(railBox780).not.toBeNull();
  // Stacked: the rail starts below the main column ends.
  expect((railBox780?.y ?? 0) >= (mainBox780?.y ?? 0) + (mainBox780?.height ?? 0) - 2).toBe(true);
  heights["780"] = await page.evaluate(() => document.documentElement.scrollHeight);
  await page.screenshot({ path: "test-results/phase3-book-detail-780.png", fullPage: false });

  mkdirSync("test-results", { recursive: true });
  writeFileSync("test-results/phase3-heights.json", JSON.stringify(heights, null, 2));
});
