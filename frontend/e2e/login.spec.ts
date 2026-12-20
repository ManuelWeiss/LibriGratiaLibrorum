// Login: happy path lands on the Library; wrong password stays on
// /login with "Invalid credentials." and no authed shell.

import { expect, test } from "@playwright/test";

import { ALICE_PASSWORD, ALICE_USERNAME, fillLoginForm } from "./helpers.js";

test("login happy path lands on library", async ({ page }) => {
  await page.goto("/login");
  await expect(page.getByRole("heading", { name: "Log in" })).toBeVisible();
  await fillLoginForm(page, ALICE_USERNAME, ALICE_PASSWORD);
  await page.getByRole("button", { name: "Log in", exact: true }).click();

  await expect(page).toHaveURL(/\/$/);
  await expect(page.getByRole("heading", { name: "Library" })).toBeVisible();
  // Log out lives inside the user dropdown now: open it first.
  await page.getByRole("button", { name: /^alice/ }).click();
  await expect(page.getByRole("menuitem", { name: "Log out" })).toBeVisible();
  await expect(page.getByText("alice · Admin")).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(page.getByRole("menuitem", { name: "Log out" })).toBeHidden();
  await expect(
    page.getByRole("button", { name: "alice (Admin)", exact: true }),
  ).toBeVisible();
});

test("wrong password stays on login", async ({ page }) => {
  await page.goto("/login");
  await expect(page.getByRole("heading", { name: "Log in" })).toBeVisible();
  await fillLoginForm(page, ALICE_USERNAME, "wrong-password-123");
  await page.getByRole("button", { name: "Log in", exact: true }).click();

  await expect(page.getByRole("alert")).toContainText("Invalid credentials.");
  await expect(page).toHaveURL(/\/login/);
  await expect(page.getByRole("heading", { name: "Log in" })).toBeVisible();
  await expect(page.getByRole("menuitem", { name: "Log out" })).toHaveCount(0);
  await expect(page.getByRole("heading", { name: "Library" })).toHaveCount(0);
});
