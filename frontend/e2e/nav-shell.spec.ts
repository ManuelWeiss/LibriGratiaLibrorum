// Shell / nav: grouped nav labels (Browse / Organize / Admin),
// admin-only Users link, the user dropdown (open, Escape,
// click-outside), and the narrow-viewport "Menu" collapse with
// no horizontal nav scrolling (DESIGN.md Layout).

import { expect, test } from "@playwright/test";

import { loginAsAlice, loginAsBob } from "./helpers.js";

test("nav groups are labeled Browse / Organize / Admin on the Library page", async ({
  page,
}) => {
  await page.setViewportSize({ width: 1280, height: 800 });
  await loginAsAlice(page);
  await page.goto("/");
  await expect(page.getByRole("heading", { name: "Library" })).toBeVisible();

  const browse = page.getByRole("group", { name: "Browse" });
  const organize = page.getByRole("group", { name: "Organize" });
  const admin = page.getByRole("group", { name: "Admin" });
  await expect(browse).toBeVisible();
  await expect(organize).toBeVisible();
  await expect(admin).toBeVisible();

  await expect(browse.getByRole("link", { name: "Library" })).toBeVisible();
  await expect(browse.getByRole("link", { name: "Shelves" })).toBeVisible();
  await expect(organize.getByRole("link", { name: "Collections" })).toBeVisible();
  await expect(organize.getByRole("link", { name: "Missing" })).toBeVisible();
  await expect(organize.getByRole("link", { name: "Duplicates" })).toBeVisible();
  await expect(organize.getByRole("link", { name: "Suggestions" })).toBeVisible();
  await expect(admin.getByRole("link", { name: "Users" })).toBeVisible();
  await expect(admin.getByRole("link", { name: "Jobs" })).toBeVisible();

  // The active page keeps aria-current + underline (never restyled).
  await expect(page.getByRole("link", { name: "Library" })).toHaveAttribute(
    "aria-current",
    "page",
  );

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

test("Users link is hidden for a non-admin, visible for an admin", async ({ page }) => {
  await loginAsBob(page);
  await page.goto("/");
  await expect(page.getByRole("group", { name: "Browse" })).toBeVisible();
  await expect(page.getByRole("group", { name: "Organize" })).toBeVisible();
  await expect(page.getByRole("group", { name: "Admin" })).toHaveCount(0);
  await expect(page.getByRole("link", { name: "Users" })).toHaveCount(0);
  await expect(page.getByRole("link", { name: "Jobs" })).toHaveCount(0);
});

test("Users and Jobs links are visible for an admin", async ({ page }) => {
  await loginAsAlice(page);
  await expect(page.getByRole("link", { name: "Users" })).toBeVisible();
  await expect(page.getByRole("link", { name: "Jobs" })).toBeVisible();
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
  await expect(page.getByRole("menu")).toBeVisible();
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

test("narrow viewport: Menu button opens the full grouped nav without horizontal scroll", async ({
  page,
}) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await loginAsAlice(page);
  await page.goto("/");
  await expect(page.getByRole("heading", { name: "Library" })).toBeVisible();

  const menuBtn = page.getByRole("button", { name: "Menu", exact: true });
  await expect(menuBtn).toBeVisible();
  await expect(page.getByRole("link", { name: "Library" })).toBeHidden();

  await menuBtn.click();
  await expect(menuBtn).toHaveAttribute("aria-expanded", "true");
  const panel = page.locator(".main-nav.nav-open");
  await expect(panel).toBeVisible();
  await expect(panel.getByRole("link", { name: "Library" })).toBeVisible();
  await expect(panel.getByRole("link", { name: "Shelves" })).toBeVisible();
  await expect(panel.getByRole("link", { name: "Collections" })).toBeVisible();
  await expect(panel.getByRole("link", { name: "Missing" })).toBeVisible();
  await expect(panel.getByRole("link", { name: "Duplicates" })).toBeVisible();
  await expect(panel.getByRole("link", { name: "Suggestions" })).toBeVisible();
  await expect(panel.getByRole("link", { name: "Users" })).toBeVisible();
  await expect(panel.getByRole("link", { name: "Jobs" })).toBeVisible();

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
