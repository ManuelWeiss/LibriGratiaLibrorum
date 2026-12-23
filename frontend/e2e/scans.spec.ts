// Scans: a stranded scan lock (a scan that never released, e.g. a
// cancelled `lgl scan`) shows as Running in Admin → Scans, and an
// admin can release it from there; the row then reads Idle.
//
// The stale lock is seeded by a direct DB `scanner_state` UPDATE in
// the harness (python sqlite3, the boot.mjs seeding style): there
// is deliberately no API to claim a lock, and the seeded e2e-main
// scan already finished (released), so the harness strands a new
// lease the way a killed scan would.

import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { expect, test } from "@playwright/test";

import { MAIN_COLLECTION, loginAsAlice } from "./helpers.js";

function tmpRoot(): string {
  return fs.readFileSync(path.join(os.tmpdir(), "lgl-e2e-tmproot"), "utf-8").trim();
}

function seedStaleLock(): void {
  const dbPath = path.join(tmpRoot(), "data", "db.sqlite");
  const script = [
    "import sqlite3, sys",
    "db = sqlite3.connect(sys.argv[1])",
    "db.execute(\"INSERT INTO scanner_state (collection_id, generation, locked_until, updated_at) VALUES ((SELECT id FROM collections WHERE name=?), 1, datetime('now', '+15 minutes'), datetime('now')) ON CONFLICT (collection_id) DO UPDATE SET locked_until=excluded.locked_until, generation=generation+1, updated_at=datetime('now')\", (sys.argv[2],))",
    "db.commit()",
    "db.close()",
  ].join("\n");
  execFileSync("python3", ["-c", script, dbPath, MAIN_COLLECTION], { stdio: "inherit" });
}

test("scans view shows a held lock and releases it", async ({ page }) => {
  await loginAsAlice(page);
  seedStaleLock();

  await page.goto("/scans");
  await expect(page.getByRole("heading", { name: "Scans" })).toBeVisible();
  await expect(
    page.getByText("An unfinished scan (e.g. a cancelled `lgl scan`) stays visible here"),
  ).toBeVisible();
  await expect(page.getByRole("button", { name: "Refresh", exact: true })).toBeVisible();

  const heldRow = page.getByRole("row").filter({ hasText: MAIN_COLLECTION }).first();
  await expect(heldRow).toBeVisible();
  await expect(heldRow).toContainText("Running");
  const release = heldRow.getByRole("button", { name: "Release lock" });
  await expect(release).toBeVisible();

  page.once("dialog", (dialog) => dialog.accept());
  await release.click();

  // After release the banner confirms and the row reads Idle with
  // no Release button (the poll/refresh repaint is the assertion).
  await expect(page.getByText(`Scan lock for "${MAIN_COLLECTION}" released.`)).toBeVisible();
  await expect(heldRow).toContainText("Idle");
  await expect(heldRow.getByRole("button", { name: "Release lock" })).toHaveCount(0);
});
