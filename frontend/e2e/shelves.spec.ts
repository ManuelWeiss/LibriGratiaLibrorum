// Shelves: create a shelf (unique name), assign the shelf target via
// the library bulk bar, then verify it on the shelf detail page.

import { expect, test } from "@playwright/test";

import { SHELF_TARGET_TITLE, loginAsAlice, searchLibrary, uniqueSuffix } from "./helpers.js";

test("shelves create + assign", async ({ page }) => {
  await loginAsAlice(page);

  await page.goto("/shelves");
  await expect(page.getByRole("heading", { name: "Shelves" })).toBeVisible();

  const shelfName = `E2E Shelf ${uniqueSuffix()}`;
  await page.getByLabel("New shelf name", { exact: true }).fill(shelfName);
  await page.getByRole("button", { name: "Create shelf", exact: true }).click();
  await expect(page.getByRole("link", { name: shelfName, exact: true })).toBeVisible();

  await page.goto("/");
  await expect(page.getByRole("heading", { name: "Library" })).toBeVisible();
  await searchLibrary(page, "Shelf Target");
  await expect(page.getByRole("link", { name: SHELF_TARGET_TITLE })).toBeVisible();
  await page.getByLabel(`Select ${SHELF_TARGET_TITLE}`, { exact: true }).check();
  await expect(page.getByText("1 selected")).toBeVisible();

  const shelfSelect = page.getByLabel("Choose a shelf", { exact: true });
  await expect(shelfSelect).toBeEnabled();
  await shelfSelect.selectOption({ label: shelfName });
  await page.getByRole("button", { name: "Add to shelf", exact: true }).click();
  await expect(page.getByText("Added 1 book to shelf.")).toBeVisible();

  await page.goto("/shelves");
  await page.getByRole("link", { name: shelfName, exact: true }).click();
  await expect(page.getByRole("heading", { name: shelfName, exact: true })).toBeVisible();
  await expect(page.getByText("1 book", { exact: true })).toBeVisible();
  await expect(page.getByRole("link", { name: SHELF_TARGET_TITLE })).toBeVisible();
});
