// Move panel: copy flow queues then finishes with "Moved …" (real
// server worker, no mocks). Admin polls the queued job (5s UI poll
// over a 5s worker poll), so the final banner waits up to 30s.

import { expect, test } from "@playwright/test";

import { DST_COLLECTION, MOVE_TARGET_TITLE, loginAsAlice, searchLibrary } from "./helpers.js";

test("move panel copy flow ends in Moved", async ({ page }) => {
  await loginAsAlice(page);

  await searchLibrary(page, "Move Target");
  await expect(page.getByRole("link", { name: MOVE_TARGET_TITLE })).toBeVisible();
  await page.getByLabel(`Select ${MOVE_TARGET_TITLE}`, { exact: true }).check();
  await expect(page.getByText("1 selected")).toBeVisible();

  // Move lives behind the Actions overflow menu.
  await page.getByRole("button", { name: "Actions", exact: true }).click();
  await page.getByRole("menuitem", { name: "Move", exact: true }).click();
  const dest = page.getByLabel("Destination collection", { exact: true });
  await expect(dest).toBeEnabled({ timeout: 10_000 });
  await expect(dest.getByRole("option", { name: DST_COLLECTION })).toBeAttached();
  await dest.selectOption({ label: DST_COLLECTION });
  await page.getByRole("radio", { name: "Mode copy", exact: true }).check();
  await expect(page.getByText(`Move 1 book to "${DST_COLLECTION}" (copy)?`)).toBeVisible();

  await page.getByRole("button", { name: "Confirm move", exact: true }).click();
  await expect(page.getByText(/Move queued \(job \d+\)/)).toBeVisible({ timeout: 10_000 });
  // The success banner always pluralizes ("Moved 1 books …"), even
  // for a single book — see views/move.ts `Moved ${count} books …`.
  await expect(page.getByText(`Moved 1 books to "${DST_COLLECTION}".`)).toBeVisible({ timeout: 30_000 });
});
