// Grouped-by-author grid ("By author" layout): one row per author
// with the author's books as cards; an author header opens the plain
// grid filtered to that author (FTS text search) with a banner whose
// button returns to the grouped view. Multi-author / no-author
// coverage mutates two seeded books through the API, then restores
// them (try/finally) so later specs see seed state.

import { expect, test, type Page } from "@playwright/test";

import {
  BULK_ALPHA_TITLE,
  BULK_BETA_TITLE,
  MOVE_TARGET_TITLE,
  PROVIDER_TARGET_TITLE,
  loginAsAlice,
} from "./helpers.js";

const BULK_AUTHOR = "E2E Bulk Author";
const MOVE_AUTHOR = "E2E Move Author";
const PROVIDER_AUTHOR = "E2E Provider Author";

/** One author row, matched by its header button (aria-label), never by card text. */
function rowForAuthor(page: Page, author: string) {
  return page
    .locator(".author-group-row")
    .filter({ has: page.getByRole("button", { name: `View books by ${author}` }) });
}

async function patchAuthors(page: Page, title: string, authors: string[]): Promise<void> {
  await page.evaluate(
    async (args: { title: string; authors: string[] }) => {
      const list = (await (
        await fetch("/api/v1/books?limit=100&offset=0", { credentials: "same-origin" })
      ).json()) as { items: Array<{ uuid: string; title: string }> };
      const found = list.items.find((b) => b.title === args.title);
      if (!found) throw new Error("seeded book not found");
      const res = await fetch(`/api/v1/books/${encodeURIComponent(found.uuid)}`, {
        method: "PATCH",
        credentials: "same-origin",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ authors: args.authors }),
      });
      if (!res.ok) throw new Error(`restore failed (${res.status})`);
    },
    { title, authors },
  );
}

test("by-author groups books, header filters, back restores", async ({ page }) => {
  await loginAsAlice(page);
  await page.getByRole("button", { name: "By author", exact: true }).click();
  await expect(page.getByRole("button", { name: "By author", exact: true })).toHaveAttribute("aria-pressed", "true");

  const rows = page.locator(".author-group-row");
  await expect(rows.first()).toBeVisible();
  expect(await rows.count()).toBeGreaterThanOrEqual(2);

  // The seeded same-author pair sits in one row of two cards.
  const bulkRow = rowForAuthor(page, BULK_AUTHOR);
  await expect(bulkRow.locator(".book-card")).toHaveCount(2);
  await expect(bulkRow.getByRole("link", { name: BULK_ALPHA_TITLE })).toBeVisible();
  await expect(bulkRow.getByRole("link", { name: BULK_BETA_TITLE })).toBeVisible();

  await page.locator(".author-groups").screenshot({ path: "/tmp/group-by-author.png" });

  // Header (a button, Enter activates) opens the plain full grid.
  await page.getByRole("button", { name: `View books by ${BULK_AUTHOR}` }).click();
  await expect(page.getByText(`Viewing books by ${BULK_AUTHOR}`)).toBeVisible();
  await expect(page.getByRole("button", { name: "Grid", exact: true })).toHaveAttribute("aria-pressed", "true");
  await expect(page.locator(".book-grid .book-card")).toHaveCount(2);
  await expect(page.getByRole("link", { name: BULK_ALPHA_TITLE })).toBeVisible();
  await expect(page.getByRole("link", { name: BULK_BETA_TITLE })).toBeVisible();

  // Back to all authors: banner gone, grouped rows return.
  await page.getByRole("button", { name: "Back to all authors" }).click();
  await expect(page.locator(".author-group-row").first()).toBeVisible();
  expect(await page.getByText(`Viewing books by ${BULK_AUTHOR}`).count()).toBe(0);
  expect(await page.locator(".author-group-row").count()).toBeGreaterThanOrEqual(2);
  await expect(page.getByRole("button", { name: "By author", exact: true })).toHaveAttribute("aria-pressed", "true");
});

test("inverted name is one group sorted by surname (Flanagan fix)", async ({ page }) => {
  await loginAsAlice(page);
  const FLANAGAN = "Flanagan, John";
  const ALLEN = "Zara Allen";
  try {
    // Both bulk books under one inverted author; Move Target under a
    // plain "Zara Allen" (sort "Allen Zara" sorts before "Flanagan,
    // John" even though the name "Zara Allen" sorts after it).
    await patchAuthors(page, BULK_ALPHA_TITLE, [FLANAGAN]);
    await patchAuthors(page, BULK_BETA_TITLE, [FLANAGAN]);
    await patchAuthors(page, MOVE_TARGET_TITLE, [ALLEN]);

    await page.goto("/");
    await page.getByRole("button", { name: "By author", exact: true }).click();
    await expect(page.locator(".author-group-row").first()).toBeVisible();

    // ONE header for the inverted name; the split-on-", " ghosts
    // ("Flanagan" / "John" alone) must not exist.
    const flanaganRow = rowForAuthor(page, FLANAGAN);
    await expect(flanaganRow).toHaveCount(1);
    await expect(flanaganRow.locator(".book-card")).toHaveCount(2);
    await expect(flanaganRow.getByRole("link", { name: BULK_ALPHA_TITLE })).toBeVisible();
    await expect(flanaganRow.getByRole("link", { name: BULK_BETA_TITLE })).toBeVisible();
    await expect(
      page.getByRole("button", { name: "View books by Flanagan", exact: true }),
    ).toHaveCount(0);
    await expect(page.getByRole("button", { name: "View books by John", exact: true })).toHaveCount(0);
    // Cards still display the joined display string.
    await expect(flanaganRow.locator(".book-card").first()).toContainText(FLANAGAN);

    // Surname sort: "Allen Zara" (Zara Allen) precedes "Flanagan, John".
    const headers = await page.locator(".author-header").allInnerTexts();
    const allenIdx = headers.findIndex((text) => text.includes(ALLEN));
    const flanaganIdx = headers.findIndex((text) => text.includes(FLANAGAN));
    expect(allenIdx).toBeGreaterThanOrEqual(0);
    expect(flanaganIdx).toBeGreaterThanOrEqual(0);
    expect(allenIdx).toBeLessThan(flanaganIdx);

    // Header click filters exactly like the bulk-author path.
    await page.getByRole("button", { name: `View books by ${FLANAGAN}` }).click();
    await expect(page.getByText(`Viewing books by ${FLANAGAN}`)).toBeVisible();
    await expect(page.locator(".book-grid .book-card")).toHaveCount(2);
  } finally {
    await patchAuthors(page, BULK_ALPHA_TITLE, [BULK_AUTHOR]);
    await patchAuthors(page, BULK_BETA_TITLE, [BULK_AUTHOR]);
    await patchAuthors(page, MOVE_TARGET_TITLE, [MOVE_AUTHOR]);
  }
});

test("multi-author books appear in each row, no-author in Unknown", async ({ page }) => {
  await loginAsAlice(page);
  try {
    // Bulk Beta gains a co-author; Provider Target loses its author.
    await patchAuthors(page, BULK_BETA_TITLE, [BULK_AUTHOR, MOVE_AUTHOR]);
    await patchAuthors(page, PROVIDER_TARGET_TITLE, []);

    await page.goto("/");
    await page.getByRole("button", { name: "By author", exact: true }).click();
    await expect(page.locator(".author-group-row").first()).toBeVisible();

    // Co-authored book is in BOTH rows; the bulk pair count is unchanged.
    const moveRow = rowForAuthor(page, MOVE_AUTHOR);
    await expect(moveRow.locator(".book-card")).toHaveCount(2);
    await expect(moveRow.getByRole("link", { name: MOVE_TARGET_TITLE })).toBeVisible();
    await expect(moveRow.getByRole("link", { name: BULK_BETA_TITLE })).toBeVisible();
    const bulkRow = rowForAuthor(page, BULK_AUTHOR);
    await expect(bulkRow.locator(".book-card")).toHaveCount(2);
    await expect(bulkRow.getByRole("link", { name: BULK_BETA_TITLE })).toBeVisible();

    // Author-less book lands in the Unknown author group, not dropped.
    const unknownRow = rowForAuthor(page, "Unknown author");
    await expect(unknownRow.locator(".book-card")).toHaveCount(1);
    await expect(unknownRow.getByRole("link", { name: PROVIDER_TARGET_TITLE })).toBeVisible();
  } finally {
    // Restore seed authors so later specs see unchanged state.
    await patchAuthors(page, BULK_BETA_TITLE, [BULK_AUTHOR]);
    await patchAuthors(page, PROVIDER_TARGET_TITLE, [PROVIDER_AUTHOR]);
  }
});
