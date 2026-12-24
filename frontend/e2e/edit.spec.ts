// Book edit form: the author widget starts with one row, grows via
// "+ Add additional author(s)" (each extra row removable), and
// saving persists both authors in the re-rendered detail. The
// seeded single author is restored afterwards (PATCH via the API)
// so later specs see the book unchanged.

import { expect, test } from "@playwright/test";

import { SHELF_TARGET_TITLE, loginAsAlice, searchLibrary, uniqueSuffix } from "./helpers.js";

test("edit metadata adds a second author and saves both", async ({ page }) => {
  await loginAsAlice(page);
  await searchLibrary(page, "Shelf Target");
  await expect(page.getByRole("link", { name: SHELF_TARGET_TITLE })).toBeVisible();
  await page.getByRole("link", { name: SHELF_TARGET_TITLE }).click();
  await expect(page.getByRole("heading", { name: "Edit metadata" })).toBeVisible();
  await expect(page.getByRole("button", { name: "Save changes", exact: true })).toBeVisible();

  const firstAuthor = await page.getByLabel("Author 1", { exact: true }).inputValue();
  expect(firstAuthor).not.toBe("");
  // One row by default, no Remove control yet.
  await expect(page.locator(".author-row")).toHaveCount(1);

  const secondName = `E2E Second Author ${uniqueSuffix()}`;
  await page.getByRole("button", { name: "+ Add additional author(s)", exact: true }).click();
  await expect(page.locator(".author-row")).toHaveCount(2);
  await expect(page.getByRole("button", { name: "Remove author 2", exact: true })).toBeVisible();
  await page.getByLabel("Author 2", { exact: true }).fill(secondName);

  // Aligned-form screenshot for the report (two author rows visible).
  await page.locator(".edit-metadata").screenshot({ path: "test-results/edit-form-aligned.png" });

  await page.getByRole("button", { name: "Save changes", exact: true }).click();
  await expect(page.getByText("Metadata saved.")).toBeVisible();

  // The re-rendered detail now seeds one row per author (lossless):
  // row 1 keeps the first author verbatim, row 2 the new author.
  await expect(page.locator(".author-row")).toHaveCount(2);
  const savedFirst = await page.getByLabel("Author 1", { exact: true }).inputValue();
  const savedSecond = await page.getByLabel("Author 2", { exact: true }).inputValue();
  expect(savedFirst).toBe(firstAuthor);
  expect(savedSecond).toBe(secondName);

  // Restore the seeded single author (best-effort, must not mask).
  await page.evaluate(async (args: { title: string; author: string }) => {
    const list = (await (
      await fetch("/api/v1/books?limit=100&offset=0", { credentials: "same-origin" })
    ).json()) as { items: Array<{ uuid: string; title: string }> };
    const found = list.items.find((b) => b.title === args.title);
    if (!found) throw new Error("seeded book not found");
    const res = await fetch(`/api/v1/books/${encodeURIComponent(found.uuid)}`, {
      method: "PATCH",
      credentials: "same-origin",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ authors: [args.author] }),
    });
    if (!res.ok) throw new Error(`restore failed (${res.status})`);
  }, { title: SHELF_TARGET_TITLE, author: firstAuthor });
});
