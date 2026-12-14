// Users (admin): create a user, log in as them to create a session,
// revoke that session (the cookie is then unusable), then disable them.

import { expect, test } from "@playwright/test";

import { loginAsAlice, uniqueSuffix } from "./helpers.js";

test("users admin create + disable + session revoke", async ({ page, browser }) => {
  await loginAsAlice(page);

  await page.goto("/users");
  await expect(page.getByRole("heading", { name: "Users" })).toBeVisible();

  const username = `e2euser${uniqueSuffix()}`;
  const password = `e2epassword${uniqueSuffix()}`;
  await page.getByLabel("New username", { exact: true }).fill(username);
  await page.getByLabel("New password", { exact: true }).fill(password);
  await page.getByRole("button", { name: "Create user", exact: true }).click();
  await expect(page.getByText(`Created user "${username}".`)).toBeVisible();

  const userRow = page.getByRole("row").filter({ hasText: username });
  await expect(userRow).toBeVisible();
  await expect(userRow).toContainText("active");

  // Second context logged in as the new user: the session to revoke.
  const context = await browser.newContext();
  const other = await context.newPage();
  await other.goto("/login");
  await other.getByLabel("Username", { exact: true }).fill(username);
  await other.getByLabel("Password", { exact: true }).fill(password);
  await other.getByRole("button", { name: "Log in", exact: true }).click();
  await expect(other.getByRole("heading", { name: "Library" })).toBeVisible();

  await page.goto("/users");
  await expect(userRow).toBeVisible();
  await userRow.getByRole("button", { name: "Sessions" }).click();
  await expect(page.getByText(/Sessions \(1\):/)).toBeVisible();
  await page.getByRole("button", { name: "Revoke", exact: true }).click();
  await expect(page.getByText(new RegExp(`Revoked session .+ for "${username}"\\.`))).toBeVisible();
  await expect(page.getByText("No active sessions.")).toBeVisible();

  // The revoked cookie is unusable: the next navigation lands on /login.
  await other.goto("/");
  await expect(other).toHaveURL(/\/login/);
  await expect(other.getByRole("heading", { name: "Log in" })).toBeVisible();
  await context.close();

  await expect(userRow).toBeVisible();
  await userRow.getByRole("button", { name: "Disable", exact: true }).click();
  await expect(page.getByText(`Disabled user "${username}".`)).toBeVisible();
  await expect(userRow).toContainText("disabled");
});
