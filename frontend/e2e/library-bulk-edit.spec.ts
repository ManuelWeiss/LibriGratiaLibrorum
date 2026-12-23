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

test("bulk edit dialog is an overlay with aligned checkbox-only fields", async ({ page }) => {
  await loginAsAlice(page);

  await searchLibrary(page, "Bulk");
  await expect(page.getByRole("link", { name: BULK_ALPHA_TITLE })).toBeVisible();
  await expect(page.getByRole("link", { name: BULK_BETA_TITLE })).toBeVisible();

  await page.getByLabel(`Select ${BULK_ALPHA_TITLE}`, { exact: true }).check();
  await page.getByLabel(`Select ${BULK_BETA_TITLE}`, { exact: true }).check();
  await expect(page.getByText("2 selected")).toBeVisible();

  await page.getByRole("button", { name: "Actions", exact: true }).click();
  await page.getByRole("menuitem", { name: "Edit", exact: true }).click();

  // Overlay dialog contract: role/aria-modal + heading, and a
  // fixed full-viewport backdrop (not in-flow panel content).
  const dialog = page.getByRole("dialog");
  await expect(dialog).toHaveAttribute("aria-modal", "true");
  await expect(dialog).toBeVisible();
  await expect(dialog.getByRole("heading", { name: "Edit 2 selected books" })).toBeVisible();
  await expect(dialog.getByText("Tick the fields to change; unticked fields are left unchanged.")).toBeVisible();

  const viewport = page.viewportSize();
  expect(viewport).not.toBeNull();
  const overlayBox = await page.locator(".bulk-edit-overlay").boundingBox();
  expect(overlayBox).not.toBeNull();
  expect(overlayBox?.x).toBe(0);
  expect(overlayBox?.y).toBe(0);
  expect(overlayBox?.width).toBe(viewport?.width);
  expect(overlayBox?.height).toBe(viewport?.height);

  const dialogBox = await dialog.boundingBox();
  expect(dialogBox).not.toBeNull();
  expect(dialogBox?.x).toBeGreaterThan(0);
  expect(dialogBox?.x ?? 0).toBeLessThan(viewport?.width ?? 0);
  expect((dialogBox?.x ?? 0) + (dialogBox?.width ?? 0)).toBeLessThanOrEqual(viewport?.width ?? 0);
  expect((dialogBox?.y ?? 0) + (dialogBox?.height ?? 0)).toBeLessThanOrEqual(viewport?.height ?? 0);
  // Viewport-centered horizontally (flex `margin: auto` on the card).
  const expectedX = ((viewport?.width ?? 0) - (dialogBox?.width ?? 0)) / 2;
  expect(Math.abs((dialogBox?.x ?? 0) - expectedX)).toBeLessThanOrEqual(2);

  // The backdrop intercepts pointer events over the bulk bar
  // behind it (the list is inert while the dialog is open).
  const hit = await page.evaluate(() => {
    const bar = document.querySelector(".bulk-bar-sticky");
    if (!bar) return null;
    const rect = bar.getBoundingClientRect();
    const el = document.elementFromPoint(rect.x + rect.width / 2, rect.y + rect.height / 2);
    return el?.closest(".bulk-edit-overlay") ? "overlay" : (el?.className ?? null);
  });
  expect(hit).toBe("overlay");

  // Checkbox-only rows: no visible "Apply" word in any row; the
  // only visible "Apply" in the dialog is the footer button.
  const rowTexts = await dialog.locator(".bulk-edit-row").allInnerTexts();
  expect(rowTexts.length).toBeGreaterThan(0);
  for (const rowText of rowTexts) {
    expect(rowText).not.toContain("Apply");
  }
  const dialogText = (await dialog.innerText()) ?? "";
  expect(dialogText.match(/Apply/g) ?? []).toHaveLength(1);

  // Aligned fields: every input/textarea shares the same left
  // (and right) edge regardless of kind or label length.
  const fields = dialog.locator(".bulk-edit-field input, .bulk-edit-field textarea");
  await expect(fields).toHaveCount(10);
  const lefts: number[] = [];
  const rights: number[] = [];
  for (let i = 0; i < (await fields.count()); i += 1) {
    const field = fields.nth(i);
    await field.scrollIntoViewIfNeeded();
    const box = await field.boundingBox();
    expect(box).not.toBeNull();
    lefts.push(box?.x ?? 0);
    rights.push((box?.x ?? 0) + (box?.width ?? 0));
  }
  expect(Math.max(...lefts) - Math.min(...lefts)).toBeLessThanOrEqual(2);
  expect(Math.max(...rights) - Math.min(...rights)).toBeLessThanOrEqual(2);

  // Focus moves into the dialog on open (first checkbox).
  await expect(page.getByLabel("Apply Title", { exact: true })).toBeFocused();

  // Escape closes the overlay and returns focus to Actions.
  await page.keyboard.press("Escape");
  await expect(dialog).toBeHidden();
  await expect(page.getByRole("button", { name: "Actions", exact: true })).toBeFocused();

  // Reopen and drive the happy path through the dialog.
  await page.getByRole("button", { name: "Actions", exact: true }).click();
  await page.getByRole("menuitem", { name: "Edit", exact: true }).click();
  await expect(page.getByRole("dialog")).toBeVisible();

  const tag = `e2ebulkdlg${uniqueSuffix()}`;
  await page.getByLabel("Apply Tags (comma-separated)", { exact: true }).check();
  await page.getByLabel("Tags (comma-separated)", { exact: true }).fill(tag);
  await page.getByRole("button", { name: "Apply", exact: true }).click();

  await expect(page.getByText("Updated 2 books.")).toBeVisible();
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
