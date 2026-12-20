// Shared e2e helpers: seeded credentials/collections and the login
// flow every spec except login.spec.ts needs. Specs assert states
// explicitly; these helpers only navigate + fill.

import type { Page } from "@playwright/test";
import { expect } from "@playwright/test";

export const ALICE_USERNAME = "alice";
export const ALICE_PASSWORD = "alicepw12345";
export const BOB_USERNAME = "bob";
export const BOB_PASSWORD = "bobpw1234567";

export const MAIN_COLLECTION = "e2e-main";
export const DST_COLLECTION = "e2e-dst";

export const BULK_ALPHA_TITLE = "Bulk Alpha E2E";
export const BULK_BETA_TITLE = "Bulk Beta E2E";
export const MOVE_TARGET_TITLE = "Move Target E2E";
export const SHELF_TARGET_TITLE = "Shelf Target E2E";
export const PROVIDER_TARGET_TITLE = "Provider Target E2E";

export async function fillLoginForm(page: Page, username: string, password: string): Promise<void> {
  await page.getByLabel("Username", { exact: true }).fill(username);
  await page.getByLabel("Password", { exact: true }).fill(password);
}

export async function loginAs(page: Page, username: string, password: string): Promise<void> {
  await page.goto("/login");
  await expect(page.getByRole("heading", { name: "Log in" })).toBeVisible();
  await fillLoginForm(page, username, password);
  await page.getByRole("button", { name: "Log in", exact: true }).click();
  await expect(page.getByRole("heading", { name: "Library" })).toBeVisible();
  // Log out now lives inside the user dropdown: open it first.
  await page.getByRole("button", { name: new RegExp(`^${username}`) }).click();
  await expect(page.getByRole("menuitem", { name: "Log out" })).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(page.getByRole("menuitem", { name: "Log out" })).toBeHidden();
}

export async function loginAsAlice(page: Page): Promise<void> {
  await loginAs(page, ALICE_USERNAME, ALICE_PASSWORD);
}

export async function loginAsBob(page: Page): Promise<void> {
  await loginAs(page, BOB_USERNAME, BOB_PASSWORD);
}

/** Short lowercase-alphanumeric suffix for unique names/tags. */
export function uniqueSuffix(): string {
  return `${Date.now().toString(36)}${Math.random().toString(36).slice(2, 6)}`;
}

export async function searchLibrary(page: Page, query: string): Promise<void> {
  const search = page.getByLabel("Search the library", { exact: true });
  await search.fill(query);
  await page.getByRole("button", { name: "Search", exact: true }).click();
}
