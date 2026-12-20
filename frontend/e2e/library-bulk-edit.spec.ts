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

test("library Actions menu keyboard: Enter opens + focuses first, arrows wrap, Home/End, Escape refocuses, Tab leaves, disabled items skipped", async ({
  page,
}) => {
  await loginAsAlice(page);

  await searchLibrary(page, "Bulk");
  await expect(page.getByRole("link", { name: BULK_ALPHA_TITLE })).toBeVisible();
  await expect(page.getByRole("link", { name: BULK_BETA_TITLE })).toBeVisible();

  await page.getByLabel(`Select ${BULK_ALPHA_TITLE}`, { exact: true }).check();
  await page.getByLabel(`Select ${BULK_BETA_TITLE}`, { exact: true }).check();
  await expect(page.getByText("2 selected")).toBeVisible();

  const actions = page.getByRole("button", { name: "Actions", exact: true });
  const merge = page.getByRole("menuitem", { name: "Merge", exact: true });
  const edit = page.getByRole("menuitem", { name: "Edit", exact: true });
  const move = page.getByRole("menuitem", { name: "Move", exact: true });

  // Enter on the closed button opens the menu and focuses the
  // first enabled item (Merge, enabled with 2 selected).
  await actions.focus();
  await page.keyboard.press("Enter");
  await expect(actions).toHaveAttribute("aria-expanded", "true");
  await expect(merge).toBeFocused();

  // ArrowDown steps Merge -> Edit -> Move, then wraps to Merge;
  // ArrowUp wraps back to Move. Home/End jump to first/last.
  await page.keyboard.press("ArrowDown");
  await expect(edit).toBeFocused();
  await page.keyboard.press("ArrowDown");
  await expect(move).toBeFocused();
  await page.keyboard.press("ArrowDown");
  await expect(merge).toBeFocused();
  await page.keyboard.press("ArrowUp");
  await expect(move).toBeFocused();
  await page.keyboard.press("Home");
  await expect(merge).toBeFocused();
  await page.keyboard.press("End");
  await expect(move).toBeFocused();

  // Escape closes and returns focus to the Actions button.
  await page.keyboard.press("Escape");
  await expect(actions).toHaveAttribute("aria-expanded", "false");
  await expect(actions).toBeFocused();

  // ArrowUp opens and focuses the last item; Tab closes without
  // trapping and without returning to the button (focus moves on
  // to Clear, the next control after the menu in the bulk bar).
  await page.keyboard.press("ArrowUp");
  await expect(actions).toHaveAttribute("aria-expanded", "true");
  await expect(move).toBeFocused();
  await page.keyboard.press("Tab");
  await expect(actions).toHaveAttribute("aria-expanded", "false");
  await expect(actions).not.toBeFocused();
  await expect(page.getByRole("button", { name: "Clear", exact: true })).toBeFocused();

  // With a single selection Merge is disabled and skipped:
  // Enter opens on Edit (first enabled), arrows cycle Edit <-> Move.
  await page.getByRole("button", { name: "Clear", exact: true }).click();
  await expect(page.locator(".bulk-bar-sticky")).toBeHidden();
  await page.getByLabel(`Select ${BULK_ALPHA_TITLE}`, { exact: true }).check();
  await expect(page.getByText("1 selected")).toBeVisible();
  await actions.focus();
  await page.keyboard.press("Enter");
  await expect(actions).toHaveAttribute("aria-expanded", "true");
  await expect(edit).toBeFocused();
  await page.keyboard.press("ArrowDown");
  await expect(move).toBeFocused();
  await page.keyboard.press("ArrowDown");
  await expect(edit).toBeFocused();
  await page.keyboard.press("ArrowUp");
  await expect(move).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(actions).toBeFocused();
});
