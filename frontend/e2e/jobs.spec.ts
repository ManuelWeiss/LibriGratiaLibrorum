// Jobs: the seeded scan finished (`done`) and is listed with its
// collection summary. Refresh keeps it listed (the view polls
// every 5s on its own). Non-admin bob also gets the Jobs nav link
// and view, but sees none of the seeded NULL-initiator (CLI) job —
// the server scopes the list to the caller's own jobs.

import { expect, test } from "@playwright/test";

import { MAIN_COLLECTION, loginAsAlice, loginAsBob } from "./helpers.js";

test("jobs view lists a finished scan", async ({ page }) => {
  await loginAsAlice(page);

  await page.goto("/jobs");
  await expect(page.getByRole("heading", { name: "Jobs" })).toBeVisible();
  await expect(page.getByRole("button", { name: "Refresh", exact: true })).toBeVisible();

  const scanRow = page.getByRole("row").filter({ hasText: "scan_collection" }).first();
  await expect(scanRow).toBeVisible();
  // State renders as a human badge ("Done"), never the raw state string.
  await expect(scanRow).toContainText("Done");
  await expect(scanRow).toContainText(MAIN_COLLECTION);

  await page.getByRole("button", { name: "Refresh", exact: true }).click();
  await expect(scanRow).toContainText("Done");
  await expect(scanRow).toContainText(MAIN_COLLECTION);
});

test("non-admin sees the Jobs view but only their own (empty) list", async ({ page }) => {
  await loginAsBob(page);

  // The Admin nav group (Users, Jobs) is admin-only per DESIGN.md
  // Layout: bob gets no Jobs link, but the view itself still
  // serves him at /jobs with his own (empty) list.
  await expect(page.getByRole("menuitem", { name: "Jobs" })).toHaveCount(0);
  await expect(page.getByRole("menuitem", { name: "Users" })).toHaveCount(0);

  await page.goto("/jobs");
  await expect(page.getByRole("heading", { name: "Jobs" })).toBeVisible();
  await expect(page.getByText("You see only your own jobs here")).toBeVisible();
  // The seeded CLI scan job has a NULL initiator: admin-only, so
  // bob's list is empty despite the job existing server-side.
  await expect(page.getByText("No jobs yet.")).toBeVisible();
});
