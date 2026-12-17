// Library: search finds both bulk books, selecting both feeds the
// bulk bar, and the bulk edit applies the same patch to both (proved
// by searching the unique tag afterwards).

import { expect, test } from "@playwright/test";

import { BULK_ALPHA_TITLE, BULK_BETA_TITLE, loginAsAlice, searchLibrary, uniqueSuffix } from "./helpers.js";

test("library search + select + bulk edit applies to both", async ({ page }) => {
  await loginAsAlice(page);

  await searchLibrary(page, "Bulk");
  await expect(page.getByRole("link", { name: BULK_ALPHA_TITLE })).toBeVisible();
  await expect(page.getByRole("link", { name: BULK_BETA_TITLE })).toBeVisible();
  // The bulk bar is hidden at zero selection (DESIGN.md bulk-bar).
  await expect(page.locator(".bulk-bar-sticky")).toBeHidden();

  await page.getByLabel(`Select ${BULK_ALPHA_TITLE}`, { exact: true }).check();
  await page.getByLabel(`Select ${BULK_BETA_TITLE}`, { exact: true }).check();
  await expect(page.getByText("2 selected")).toBeVisible();

  const tag = `e2ebulk${uniqueSuffix()}`;
  // Edit lives behind the Actions overflow menu.
  await page.getByRole("button", { name: "Actions", exact: true }).click();
  await expect(page.getByRole("menuitem", { name: "Edit", exact: true })).toBeVisible();
  await page.getByRole("menuitem", { name: "Edit", exact: true }).click();
  await expect(page.getByLabel("Apply Tags (comma-separated)", { exact: true })).toBeVisible();
  await page.getByLabel("Apply Tags (comma-separated)", { exact: true }).check();
  await page.getByLabel("Tags (comma-separated)", { exact: true }).fill(tag);
  await page.getByRole("button", { name: "Apply", exact: true }).click();

  // The batch is all-or-nothing: success clears the selection and
  // re-renders with the flash banner.
  await expect(page.getByText("Updated 2 books.")).toBeVisible();
  // The bulk bar is hidden again once the selection clears.
  await expect(page.locator(".bulk-bar-sticky")).toBeHidden();

  await searchLibrary(page, tag);
  await expect(page.getByRole("link", { name: BULK_ALPHA_TITLE })).toBeVisible();
  await expect(page.getByRole("link", { name: BULK_BETA_TITLE })).toBeVisible();
});
