// Shell / nav: dropdown nav (Browse / Organize / Admin buttons),
// admin-only Admin group, the user dropdown (open, Escape,
// click-outside), and the narrow-viewport "Menu" collapse with
// no horizontal nav scrolling (DESIGN.md Layout). In the mobile
// panel the group dropdown buttons still open their panels, so
// every link stays reachable.

import { expect, test } from "@playwright/test";

import { loginAsAlice, loginAsBob } from "./helpers.js";

test("nav dropdown buttons are visible, links hidden until opened, one open at a time", async ({
  page,
}) => {
  await page.setViewportSize({ width: 1280, height: 800 });
  await loginAsAlice(page);
  await page.goto("/");
  await expect(page.getByRole("heading", { name: "Library" })).toBeVisible();

  const browse = page.getByRole("button", { name: "Browse", exact: true });
  const organize = page.getByRole("button", { name: "Organize", exact: true });
  const admin = page.getByRole("button", { name: "Admin", exact: true });
  await expect(browse).toBeVisible();
  await expect(organize).toBeVisible();
  await expect(admin).toBeVisible();
  await expect(browse).toHaveAttribute("aria-haspopup", "menu");
  await expect(browse).toHaveAttribute("aria-expanded", "false");
  await expect(browse).toHaveAttribute("aria-controls", "nav-panel-browse");

  // Links are hidden until their group button is clicked.
  await expect(page.getByRole("link", { name: "Library", exact: true })).toBeHidden();
  await expect(page.getByRole("link", { name: "Shelves", exact: true })).toBeHidden();
  await expect(page.getByRole("link", { name: "Collections", exact: true })).toBeHidden();
  await expect(page.getByRole("link", { name: "Users", exact: true })).toBeHidden();

  await browse.click();
  await expect(browse).toHaveAttribute("aria-expanded", "true");
  await expect(page.getByRole("menu", { name: "Browse" })).toBeVisible();
  await expect(page.getByRole("link", { name: "Library", exact: true })).toBeVisible();
  await expect(page.getByRole("link", { name: "Shelves", exact: true })).toBeVisible();
  await expect(page.getByRole("link", { name: "Collections", exact: true })).toBeHidden();

  // Opening another group closes the first.
  await organize.click();
  await expect(organize).toHaveAttribute("aria-expanded", "true");
  await expect(browse).toHaveAttribute("aria-expanded", "false");
  await expect(page.getByRole("link", { name: "Collections", exact: true })).toBeVisible();
  await expect(page.getByRole("link", { name: "Missing", exact: true })).toBeVisible();
  await expect(page.getByRole("link", { name: "Duplicates", exact: true })).toBeVisible();
  await expect(page.getByRole("link", { name: "Suggestions", exact: true })).toBeVisible();
  await expect(page.getByRole("link", { name: "Library", exact: true })).toBeHidden();

  // Clicking the open group's button toggles it closed.
  await organize.click();
  await expect(organize).toHaveAttribute("aria-expanded", "false");
  await expect(page.getByRole("link", { name: "Collections", exact: true })).toBeHidden();

  // Click-outside closes an open dropdown.
  await browse.click();
  await expect(page.getByRole("link", { name: "Library", exact: true })).toBeVisible();
  await page.getByRole("heading", { name: "Library" }).click();
  await expect(browse).toHaveAttribute("aria-expanded", "false");
  await expect(page.getByRole("link", { name: "Library", exact: true })).toBeHidden();

  // The nav never scrolls horizontally at 1280px either.
  const overflow = await page.evaluate(() => {
    const nav = document.querySelector(".main-nav");
    return (
      document.documentElement.scrollWidth <= window.innerWidth &&
      nav !== null &&
      nav.scrollWidth <= nav.clientWidth
    );
  });
  expect(overflow).toBe(true);

  await page.screenshot({ path: "test-results/phase1-library-1280.png" });
});

test("nav dropdown: Escape closes and refocuses, link click navigates and closes", async ({
  page,
}) => {
  await loginAsAlice(page);
  await page.goto("/");
  await expect(page.getByRole("heading", { name: "Library" })).toBeVisible();

  const browse = page.getByRole("button", { name: "Browse", exact: true });
  await browse.click();
  await expect(page.getByRole("link", { name: "Shelves", exact: true })).toBeVisible();

  // Escape closes and returns focus to the group button.
  await page.keyboard.press("Escape");
  await expect(browse).toHaveAttribute("aria-expanded", "false");
  await expect(page.getByRole("link", { name: "Shelves", exact: true })).toBeHidden();
  await expect(browse).toBeFocused();

  // Clicking a link navigates (client-side) and the panel closes.
  await browse.click();
  await page.getByRole("link", { name: "Shelves", exact: true }).click();
  await expect(page.getByRole("heading", { name: "Shelves" })).toBeVisible();
  await expect(page).toHaveURL(/\/shelves$/);
  await expect(browse).toHaveAttribute("aria-expanded", "false");
  await expect(page.getByRole("link", { name: "Shelves", exact: true })).toBeHidden();
});

test("active page: link keeps aria-current and its group button is marked active", async ({
  page,
}) => {
  await loginAsAlice(page);
  await page.goto("/");
  await expect(page.getByRole("heading", { name: "Library" })).toBeVisible();

  // On the Library page the Browse button is the active group.
  await expect(page.getByRole("button", { name: "Browse", exact: true })).toHaveClass(
    /nav-group-btn-active/,
  );
  await expect(page.getByRole("button", { name: "Organize", exact: true })).not.toHaveClass(
    /nav-group-btn-active/,
  );
  // The current link lives in the (closed) Browse panel; open
  // it to assert its aria-current (getByRole only sees the
  // accessible tree, so a hidden panel's links are not found).
  await page.getByRole("button", { name: "Browse", exact: true }).click();
  await expect(page.getByRole("link", { name: "Library", exact: true })).toHaveAttribute(
    "aria-current",
    "page",
  );

  // Navigate into Organize: its button becomes the active one.
  await page.getByRole("button", { name: "Organize", exact: true }).click();
  await page.getByRole("link", { name: "Collections", exact: true }).click();
  await expect(page.getByRole("heading", { name: "Collections" })).toBeVisible();
  await expect(page.getByRole("button", { name: "Organize", exact: true })).toHaveClass(
    /nav-group-btn-active/,
  );
  await expect(page.getByRole("button", { name: "Browse", exact: true })).not.toHaveClass(
    /nav-group-btn-active/,
  );
  await page.getByRole("button", { name: "Organize", exact: true }).click();
  await expect(page.getByRole("link", { name: "Collections", exact: true })).toHaveAttribute(
    "aria-current",
    "page",
  );
});

test("Admin group is hidden for a non-admin, visible for an admin", async ({ page }) => {
  await loginAsBob(page);
  await page.goto("/");
  await expect(page.getByRole("button", { name: "Browse", exact: true })).toBeVisible();
  await expect(page.getByRole("button", { name: "Organize", exact: true })).toBeVisible();
  await expect(page.getByRole("button", { name: "Admin", exact: true })).toHaveCount(0);
  await expect(page.getByRole("link", { name: "Users", exact: true })).toHaveCount(0);
  await expect(page.getByRole("link", { name: "Jobs", exact: true })).toHaveCount(0);
});

test("Admin dropdown lists Users and Jobs for an admin", async ({ page }) => {
  await loginAsAlice(page);
  const admin = page.getByRole("button", { name: "Admin", exact: true });
  await expect(admin).toBeVisible();
  await expect(page.getByRole("link", { name: "Users", exact: true })).toBeHidden();
  await expect(page.getByRole("link", { name: "Jobs", exact: true })).toBeHidden();

  await admin.click();
  await expect(admin).toHaveAttribute("aria-expanded", "true");
  await expect(page.getByRole("link", { name: "Users", exact: true })).toBeVisible();
  await expect(page.getByRole("link", { name: "Jobs", exact: true })).toBeVisible();
});

test("user menu opens, Log out is reachable, Escape and click-outside close it", async ({
  page,
}) => {
  await loginAsAlice(page);

  const userBtn = page.getByRole("button", { name: /^alice/ });
  await expect(userBtn).toHaveAttribute("aria-expanded", "false");
  await expect(page.getByRole("button", { name: "Log out" })).toBeHidden();

  await userBtn.click();
  await expect(userBtn).toHaveAttribute("aria-expanded", "true");
  await expect(page.locator("#user-menu-panel")).toBeVisible();
  await expect(page.getByText("alice · Admin")).toBeVisible();
  await expect(page.getByRole("button", { name: "Log out" })).toBeVisible();

  // Escape closes and returns focus to the button.
  await page.keyboard.press("Escape");
  await expect(userBtn).toHaveAttribute("aria-expanded", "false");
  await expect(page.getByRole("button", { name: "Log out" })).toBeHidden();
  await expect(userBtn).toBeFocused();

  // Click-outside closes it too.
  await userBtn.click();
  await expect(page.getByRole("button", { name: "Log out" })).toBeVisible();
  await page.getByRole("heading", { name: "Library" }).click();
  await expect(userBtn).toHaveAttribute("aria-expanded", "false");
  await expect(page.getByRole("button", { name: "Log out" })).toBeHidden();
});

test("narrow viewport: Menu button opens the panel; group dropdowns expose every link", async ({
  page,
}) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await loginAsAlice(page);
  await page.goto("/");
  await expect(page.getByRole("heading", { name: "Library" })).toBeVisible();

  const menuBtn = page.getByRole("button", { name: "Menu", exact: true });
  await expect(menuBtn).toBeVisible();
  await expect(page.getByRole("link", { name: "Library", exact: true })).toBeHidden();

  await menuBtn.click();
  await expect(menuBtn).toHaveAttribute("aria-expanded", "true");
  const panel = page.locator(".main-nav.nav-open");
  await expect(panel).toBeVisible();

  // Links stay hidden until their group dropdown opens inside
  // the panel; opening one closes the previous.
  await expect(panel.getByRole("link", { name: "Library", exact: true })).toBeHidden();
  await panel.getByRole("button", { name: "Browse", exact: true }).click();
  await expect(panel.getByRole("link", { name: "Library", exact: true })).toBeVisible();
  await expect(panel.getByRole("link", { name: "Shelves", exact: true })).toBeVisible();

  await panel.getByRole("button", { name: "Organize", exact: true }).click();
  await expect(panel.getByRole("link", { name: "Library", exact: true })).toBeHidden();
  await expect(panel.getByRole("link", { name: "Collections", exact: true })).toBeVisible();
  await expect(panel.getByRole("link", { name: "Missing", exact: true })).toBeVisible();
  await expect(panel.getByRole("link", { name: "Duplicates", exact: true })).toBeVisible();
  await expect(panel.getByRole("link", { name: "Suggestions", exact: true })).toBeVisible();

  await panel.getByRole("button", { name: "Admin", exact: true }).click();
  await expect(panel.getByRole("link", { name: "Collections", exact: true })).toBeHidden();
  await expect(panel.getByRole("link", { name: "Users", exact: true })).toBeVisible();
  await expect(panel.getByRole("link", { name: "Jobs", exact: true })).toBeVisible();

  // Close the dropdown, then Escape closes the Menu panel and
  // returns focus to the Menu button.
  await panel.getByRole("button", { name: "Admin", exact: true }).click();
  await page.keyboard.press("Escape");
  await expect(menuBtn).toHaveAttribute("aria-expanded", "false");
  await expect(panel).toBeHidden();
  await expect(menuBtn).toBeFocused();

  // No horizontal scrolling of the nav (or the page) at 390px.
  const overflow = await page.evaluate(() => {
    const nav = document.querySelector(".main-nav");
    return (
      document.documentElement.scrollWidth <= window.innerWidth &&
      nav !== null &&
      nav.scrollWidth <= nav.clientWidth
    );
  });
  expect(overflow).toBe(true);

  await page.screenshot({ path: "test-results/phase1-library-390.png" });
});
