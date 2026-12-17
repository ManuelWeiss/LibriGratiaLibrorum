
// Phase 2 (Library): hidden-at-zero sticky bulk bar + Clear,
// session selection across re-renders, facet chips with text+chip
// AND semantics, display-name languages, page-size select, and the
// segmented view-toggle pressed state. Screenshots land in
// frontend/test-results/ (gitignored).

import { expect, test, type Page } from "@playwright/test";

import {
  BULK_ALPHA_TITLE,
  BULK_BETA_TITLE,
  MOVE_TARGET_TITLE,
  SHELF_TARGET_TITLE,
  loginAsAlice,
  searchLibrary,
} from "./helpers.js";

const BULK_AUTHOR = "E2E Bulk Author";

async function patchLanguage(page: Page, title: string, language: string): Promise<void> {
  await page.evaluate(
    async (args: { title: string; language: string }) => {
      const list = (await (
        await fetch("/api/v1/books?limit=100&offset=0", { credentials: "same-origin" })
      ).json()) as { items: Array<{ uuid: string; title: string }> };
      const found = list.items.find((b) => b.title === args.title);
      if (!found) throw new Error("seeded book not found");
      const res = await fetch("/api/v1/books/" + encodeURIComponent(found.uuid), {
        method: "PATCH",
        credentials: "same-origin",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ language: args.language }),
      });
      if (!res.ok) throw new Error("language patch failed (" + res.status + ")");
    },
    { title, language },
  );
}

test("bulk bar hidden at zero, appears on select, hidden after clear", async ({ page }) => {
  await loginAsAlice(page);
  await expect(page.locator(".bulk-bar-sticky")).toBeHidden();
  await expect(page.getByText("Showing 1–5 of 5")).toBeVisible();

  await page.getByLabel("Select " + BULK_ALPHA_TITLE, { exact: true }).check();
  const bar = page.locator(".bulk-bar-sticky");
  await expect(bar).toBeVisible();
  await expect(page.getByText("1 selected")).toBeVisible();
  await expect(page.getByRole("button", { name: "Clear", exact: true })).toBeVisible();

  await page.setViewportSize({ width: 780, height: 800 });
  await bar.screenshot({ path: "test-results/phase2-bulk-bar-780.png" });

  await page.getByRole("button", { name: "Clear", exact: true }).click();
  await expect(bar).toBeHidden();
  await expect(page.getByLabel("Select " + BULK_ALPHA_TITLE, { exact: true })).not.toBeChecked();
});

test("selection survives page-size changes and layout toggles", async ({ page }) => {
  await loginAsAlice(page);
  await searchLibrary(page, "Bulk");
  await page.getByLabel("Select " + BULK_ALPHA_TITLE, { exact: true }).check();
  await page.getByLabel("Select " + BULK_BETA_TITLE, { exact: true }).check();
  await expect(page.getByText("2 selected")).toBeVisible();

  // Page-size change re-renders (the same render() path pagination
  // uses): the session selection must survive it. With 5 seeded
  // books every page size shows one page, so the offset change
  // itself is not exercisable here — the render-path survival is.
  await page.getByLabel("Page size", { exact: true }).selectOption("25");
  await expect(page.getByText("Showing 1–2 of 2")).toBeVisible();
  await expect(page.getByText("2 selected")).toBeVisible();
  await expect(page.getByLabel("Select " + BULK_ALPHA_TITLE, { exact: true })).toBeChecked();

  await page.getByRole("button", { name: "List", exact: true }).click();
  await expect(page.getByRole("button", { name: "List", exact: true })).toHaveAttribute("aria-pressed", "true");
  await expect(page.getByText("2 selected")).toBeVisible();
  await expect(page.getByLabel("Select " + BULK_BETA_TITLE, { exact: true })).toBeChecked();

  await page.getByRole("button", { name: "Grid", exact: true }).click();
  await expect(page.getByText("2 selected")).toBeVisible();
});

test("facet chip add/remove narrows/widens; text+chip is AND", async ({ page }) => {
  await loginAsAlice(page);
  await searchLibrary(page, "E2E");
  await expect(page.getByText("Showing 1–5 of 5")).toBeVisible();

  // Languages facet renders the display name, never the raw code.
  await expect(page.getByRole("button", { name: "English (5)" })).toBeVisible();

  await page.getByRole("button", { name: BULK_AUTHOR + " (2)" }).click();
  await expect(page.getByRole("button", { name: "Remove filter " + BULK_AUTHOR })).toBeVisible();
  await expect(page.getByRole("button", { name: BULK_AUTHOR + " (2)" })).toHaveAttribute("aria-pressed", "true");
  await expect(page.getByText("Showing 1–2 of 2")).toBeVisible();
  await expect(page.getByRole("link", { name: BULK_ALPHA_TITLE })).toBeVisible();
  expect(await page.getByRole("link", { name: MOVE_TARGET_TITLE }).count()).toBe(0);
  await page.locator(".library-main").screenshot({ path: "test-results/phase2-chip-filtered.png" });

  // Removing the chip widens back.
  await page.getByRole("button", { name: "Remove filter " + BULK_AUTHOR }).click();
  await expect(page.getByText("Showing 1–5 of 5")).toBeVisible();

  // Chip + text AND: re-add the facet, then narrow the text to
  // "Alpha" — only Bulk Alpha survives (not an OR union).
  await page.getByRole("button", { name: BULK_AUTHOR + " (2)" }).click();
  await expect(page.getByText("Showing 1–2 of 2")).toBeVisible();
  await searchLibrary(page, "Alpha");
  await expect(page.getByText("Showing 1–1 of 1")).toBeVisible();
  await expect(page.getByRole("link", { name: BULK_ALPHA_TITLE })).toBeVisible();
  expect(await page.getByRole("link", { name: BULK_BETA_TITLE }).count()).toBe(0);

  // Toggling the facet button again removes the chip. The count is
  // post-filter over the ANDed match set, so it reads (1) now.
  await page.getByRole("button", { name: /E2E Bulk Author \(1\)/ }).click();
  await expect(page.getByRole("button", { name: "Remove filter " + BULK_AUTHOR })).toHaveCount(0);
  await expect(page.getByText("Showing 1–1 of 1")).toBeVisible();
});

test("languages render as display names, never raw codes", async ({ page }) => {
  await loginAsAlice(page);
  try {
    await patchLanguage(page, SHELF_TARGET_TITLE, "und");
    await page.goto("/");

    // Grid card meta line: Undetermined (muted), English for the rest.
    const shelfCard = page
      .locator(".book-card")
      .filter({ has: page.getByRole("link", { name: SHELF_TARGET_TITLE }) });
    await expect(shelfCard.getByText("Undetermined")).toBeVisible();
    expect(await shelfCard.getByText("und", { exact: true }).count()).toBe(0);

    // List view: Language header + display names.
    await page.getByRole("button", { name: "List", exact: true }).click();
    await expect(page.getByRole("columnheader", { name: "Language" })).toBeVisible();
    await expect(page.getByText("Undetermined")).toBeVisible();
    await expect(page.getByText("English").first()).toBeVisible();
    expect(await page.getByText("und", { exact: true }).count()).toBe(0);
  } finally {
    await patchLanguage(page, SHELF_TARGET_TITLE, "en");
  }
});

test("view-toggle pressed state + page-size select", async ({ page }) => {
  await loginAsAlice(page);
  await page.setViewportSize({ width: 1280, height: 800 });

  // Segmented control: pressed segment filled (checked via computed
  // background against the primary token, not just aria-pressed).
  const gridBtn = page.getByRole("button", { name: "Grid", exact: true });
  await expect(gridBtn).toHaveAttribute("aria-pressed", "true");
  const pressedBg = await gridBtn.evaluate((el) => getComputedStyle(el).backgroundColor);
  expect(pressedBg).toBe("rgb(37, 99, 235)");
  const listBtn = page.getByRole("button", { name: "List", exact: true });
  const restBg = await listBtn.evaluate((el) => getComputedStyle(el).backgroundColor);
  expect(restBg).not.toBe(pressedBg);

  await page.locator(".library-body").screenshot({ path: "test-results/phase2-library-grid-1280.png" });

  await listBtn.click();
  await expect(listBtn).toHaveAttribute("aria-pressed", "true");
  await page.locator(".library-body").screenshot({ path: "test-results/phase2-library-list-1280.png" });

  // Page size: options 25/50/100, default 50, total stays visible.
  const size = page.getByLabel("Page size", { exact: true });
  await expect(size).toHaveValue("50");
  await expect(page.getByText("Showing 1–5 of 5")).toBeVisible();
  await size.selectOption("25");
  await expect(size).toHaveValue("25");
  await expect(page.getByText("Showing 1–5 of 5")).toBeVisible();
  await expect(page.getByRole("button", { name: "Next →" })).toBeDisabled();
  await expect(page.getByRole("button", { name: "← Previous" })).toBeDisabled();
});
