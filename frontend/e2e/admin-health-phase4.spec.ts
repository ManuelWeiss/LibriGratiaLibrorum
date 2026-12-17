// Phase 4 (Admin & health): job state badges + relative times +
// sticky Actions, user labels/badges/session redaction/reset
// disclosure, collections list-first + labels + descriptive mode
// options, duplicates title-first heading, missing per-collection
// Rescan, the 780px topbar collapse, and the pagination
// disabled-attribute fix (Next must actually page).
//
// Seed-fixture limits (documented, like library-phase2): the 5
// seeded books fit one page even at size 25, and no duplicate
// group is seeded — the pagination and duplicates legs widen one
// GET each via route stubs (real component paths run unmocked).

import { expect, test } from "@playwright/test";

import { MAIN_COLLECTION, loginAsAlice } from "./helpers.js";

test("jobs: state badge + relative time + sticky actions; table scrolls in-container", async ({
  page,
}) => {
  await loginAsAlice(page);
  await page.goto("/jobs");
  await expect(page.getByRole("heading", { name: "Jobs" })).toBeVisible();

  const scanRow = page.getByRole("row").filter({ hasText: "scan_collection" }).first();
  await expect(scanRow).toBeVisible();
  await expect(scanRow.getByText("Done", { exact: true })).toBeVisible();
  // Relative times replace the raw created timestamp.
  await expect(scanRow).toContainText(/ago|just now/);

  // The Actions column is sticky-right and reachable at 780px.
  await page.setViewportSize({ width: 780, height: 800 });
  await expect(scanRow.getByRole("button", { name: "Cancel" })).toBeVisible();
  const fits = await page.evaluate(() => {
    const scroll = document.querySelector(".table-scroll");
    return scroll !== null && document.documentElement.scrollWidth <= window.innerWidth;
  });
  expect(fits).toBe(true);
});

test("containers with wide tables never overflow the page at 780px", async ({ page }) => {
  await page.setViewportSize({ width: 780, height: 800 });
  await loginAsAlice(page);
  for (const path of ["/users", "/jobs"]) {
    await page.goto(path);
    const overflow = await page.evaluate(
      () => document.documentElement.scrollWidth > window.innerWidth,
    );
    expect(overflow, `page overflow at ${path}`).toBe(false);
  }
});

test("users: labeled create form, role/status badges, relative created, reset disclosure", async ({
  page,
}) => {
  await loginAsAlice(page);
  await page.goto("/users");
  await expect(page.getByRole("heading", { name: "Users" })).toBeVisible();

  // Real labels (not placeholder-only).
  await expect(page.getByLabel("Username", { exact: true })).toBeVisible();
  await expect(page.getByLabel("Password", { exact: true })).toBeVisible();
  await expect(page.getByLabel("Display name (optional)", { exact: true })).toBeVisible();

  // Badges + relative created on the seeded alice row.
  const aliceRow = page.getByRole("row").filter({ hasText: /^alice/ }).first();
  await expect(aliceRow.getByText("Admin", { exact: true })).toBeVisible();
  await expect(aliceRow.getByText("Active", { exact: true })).toBeVisible();
  await expect(aliceRow).toContainText(/ago|just now/);

  // Reset password hides behind its toggle.
  const resetForm = aliceRow.locator("form").last();
  await expect(resetForm).toBeHidden();
  await aliceRow.getByRole("button", { name: "Reset password", exact: true }).click();
  await expect(resetForm).toBeVisible();
});

test("collections: table above the create form, labels, descriptive mode options", async ({
  page,
}) => {
  await loginAsAlice(page);
  await page.goto("/collections");
  const tableBox = await page.locator("table").first().boundingBox();
  const formBox = await page.locator("form").first().boundingBox();
  expect(tableBox).not.toBeNull();
  expect(formBox).not.toBeNull();
  expect(tableBox!.y).toBeLessThan(formBox!.y);

  await expect(page.getByLabel("Name", { exact: true })).toBeVisible();
  await expect(page.getByLabel("Path on the server", { exact: true })).toBeVisible();
  await expect(page.getByLabel("Mode", { exact: true })).toBeVisible();
  const modeText = await page.getByLabel("Mode", { exact: true }).innerText();
  expect(modeText).toContain("Read-only");
  // The seeded collection is managed (see e2e/boot.mjs).
  await expect(page.locator("td", { hasText: /^Managed$/ }).first()).toBeVisible();
});

test("duplicates: group heading is the book title, hash demoted to detail", async ({
  page,
}) => {
  await loginAsAlice(page);

  // Widen the (empty) seeded duplicates response with a synthesized
  // group over two real seeded books (uuids from the books list).
  await page.route(/\/api\/v1\/duplicates/, async (route) => {
    const response = await route.fetch();
    await route.fulfill({
      response,
      json: {
        groups: [
          {
            content_hash: "a".repeat(64),
            book_count: 2,
            file_count: 2,
            files: [
              {
                book_uuid: "11111111-1111-4111-8111-111111111111",
                title: "Same Book E2E",
                file_id: 1,
                filename: "same-a.epub",
                format: "epub",
                collection_uuid: "22222222-2222-4222-8222-222222222222",
                collection_name: "e2e-main",
              },
              {
                book_uuid: "33333333-3333-4333-8333-333333333333",
                title: "Same Book E2E",
                file_id: 2,
                filename: "same-b.epub",
                format: "epub",
                collection_uuid: "22222222-2222-4222-8222-222222222222",
                collection_name: "e2e-main",
              },
            ],
          },
        ],
        total: 1,
        limit: 50,
        offset: 0,
      },
    });
  });

  await page.goto("/duplicates");
  await expect(page.getByRole("heading", { name: "Duplicates" })).toBeVisible();
  // Title-first heading (no "Hash …" heading), hash as muted detail.
  await expect(page.getByRole("heading", { name: "Same Book E2E" })).toBeVisible();
  await expect(page.getByText(/Content hash aaaa/)).toBeVisible();
});

test("missing: collection links + Rescan action for writers", async ({ page }) => {
  await loginAsAlice(page);
  await page.goto("/missing");
  await expect(page.getByRole("heading", { name: "Missing files" })).toBeVisible();

  // No missing files are seeded: the empty state holds. The Rescan
  // affordance itself is asserted in the stubbed leg below.
  await expect(page.getByText("No missing files.")).toBeVisible();

  await page.route(/\/api\/v1\/books\/missing/, async (route) => {
    const response = await route.fetch();
    await route.fulfill({
      response,
      json: {
        items: [
          {
            book_uuid: "11111111-1111-4111-8111-111111111111",
            title: "Gone Book E2E",
            file_id: 7,
            filename: "gone.epub",
            collection_uuid: "22222222-2222-4222-8222-222222222222",
            collection_name: MAIN_COLLECTION,
            missing_since: null,
          },
        ],
        total: 1,
        limit: 50,
        offset: 0,
      },
    });
  });
  await page.reload();
  await expect(page.getByRole("link", { name: MAIN_COLLECTION })).toBeVisible();
  // Alice is admin (level write): Rescan is offered for the collection.
  await expect(page.getByRole("button", { name: `Rescan collection ${MAIN_COLLECTION}` })).toBeVisible();
  await page.getByRole("button", { name: `Rescan collection ${MAIN_COLLECTION}` }).click();
  // The inline scan resolves and the list re-renders.
  await expect(page.getByText(/Scan of "e2e-main" complete/)).toBeVisible();
});

test("pagination: Next actually pages (disabled-attribute fix)", async ({ page }) => {
  await loginAsAlice(page);

  // Widen the seeded books list total to 75 so a second page exists.
  await page.route(/\/api\/v1\/books\?/, async (route) => {
    const response = await route.fetch();
    const body = JSON.parse(await response.text());
    await route.fulfill({ response, json: { ...body, total: 75 } });
  });

  await page.goto("/");
  await expect(page.getByRole("heading", { name: "Library" })).toBeVisible();
  // Force page size 25 so the widened total of 75 spans 3 pages.
  await page.getByLabel("Page size", { exact: true }).selectOption("25");
  const next = page.getByRole("button", { name: "Next →", exact: true });
  const prev = page.getByRole("button", { name: "← Previous", exact: true });
  // Pre-fix both rendered disabled regardless of offset.
  await expect(prev).toBeDisabled();
  await expect(next).toBeEnabled();
  // Move to the last page: page size 25, total 75 -> 3 pages.
  await next.click();
  await expect(page.getByText("Showing 26–50 of 75")).toBeVisible();
  await expect(prev).toBeEnabled();
  await next.click();
  await expect(page.getByText("Showing 51–75 of 75")).toBeVisible();
  await expect(next).toBeDisabled();
  await prev.click();
  await expect(page.getByText("Showing 26–50 of 75")).toBeVisible();
});

test("topbar: no overflow or clip at 780px / 1000px (Menu collapse)", async ({ page }) => {
  await loginAsAlice(page);
  for (const width of [780, 1000]) {
    await page.setViewportSize({ width, height: 800 });
    await page.goto("/");
    const navFits = await page.evaluate(() => {
      const nav = document.querySelector(".main-nav");
      const menu = document.querySelector("#nav-menu-btn");
      const menuVisible = () => {
        if (menu === null) return false;
        const style = getComputedStyle(menu as HTMLElement);
        return style.display !== "none" && menu.getBoundingClientRect().width > 0;
      };
      const navVisible = nav !== null && nav.getBoundingClientRect().width > 0;
      const pageOk = document.documentElement.scrollWidth <= window.innerWidth;
      // Either the Menu button shows, or the inline nav fits fully.
      const fits = menuVisible() || (navVisible && nav!.scrollWidth <= nav!.clientWidth + 1);
      return { ok: pageOk && fits, debug: { inner: window.innerWidth, scrollW: document.documentElement.scrollWidth, menu: menuVisible(), navFit: navVisible && nav!.scrollWidth <= nav!.clientWidth + 1, navScroll: nav?.scrollWidth, navClient: nav?.clientWidth } };
    });
    if (!navFits.ok) console.log(`topbar@${width}`, JSON.stringify(navFits.debug));
    expect(navFits.ok, `topbar fits at ${width}px`).toBe(true);
  }
});
