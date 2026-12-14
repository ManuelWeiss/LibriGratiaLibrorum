// Jobs: the seeded scan finished (`done`) and is listed with its
// collection summary. Refresh keeps it listed (the view polls
// every 5s on its own).

import { expect, test } from "@playwright/test";

import { MAIN_COLLECTION, loginAsAlice } from "./helpers.js";

test("jobs view lists a finished scan", async ({ page }) => {
  await loginAsAlice(page);

  await page.goto("/jobs");
  await expect(page.getByRole("heading", { name: "Jobs" })).toBeVisible();
  await expect(page.getByRole("button", { name: "Refresh", exact: true })).toBeVisible();

  const scanRow = page.getByRole("row").filter({ hasText: "scan_collection" }).first();
  await expect(scanRow).toBeVisible();
  await expect(scanRow).toContainText("done");
  await expect(scanRow).toContainText(MAIN_COLLECTION);

  await page.getByRole("button", { name: "Refresh", exact: true }).click();
  await expect(scanRow).toContainText("done");
  await expect(scanRow).toContainText(MAIN_COLLECTION);
});
