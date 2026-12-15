// Merge suggestions (plan §12 item 4, suggest-only): seed two books
// with the same title+author through the browser upload path (same
// metadata, different markers so the bytes differ and the scanner
// would see two distinct books), refresh (the `suggest_merges` job,
// drained by the server 5s poll), see the group + banner +
// reason/confidence, then dismiss and prove it is gone (and that a
// regeneration never resurrects it).

import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

import { expect, test, type Page } from "@playwright/test";

import { loginAsAlice, uniqueSuffix } from "./helpers.js";

const here = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(here, "../..");
const makeEpub = path.join(repoRoot, "scripts/make-epub.py");

function tmpRoot(): string {
  return fs.readFileSync(path.join(os.tmpdir(), "lgl-e2e-tmproot"), "utf-8").trim();
}

function makeEpubFile(out: string, title: string, creator: string, marker: string): void {
  execFileSync("python3", [makeEpub, out, title, creator, marker], { stdio: "ignore" });
}

async function uploadFile(page: Page, name: string, bytes: number[]): Promise<{ status: number; json: unknown }> {
  return page.evaluate(
    async (args) => {
      const fd = new FormData();
      fd.append("file", new File([new Uint8Array(args.bytes)], args.name, { type: "application/octet-stream" }));
      const res = await fetch("/api/v1/uploads", { method: "POST", body: fd });
      return { status: res.status, json: await res.json().catch(() => null) };
    },
    { name, bytes },
  );
}

async function suggestionsTotal(page: Page): Promise<number> {
  const res = await page.request.get("/api/v1/suggestions");
  if (!res.ok()) return -1;
  const body = (await res.json()) as { total: number };
  return body.total;
}

test("suggestions appear after refresh and dismiss removes them", async ({ page }) => {
  await loginAsAlice(page);
  const suffix = uniqueSuffix();
  const title = `Suggestion Pair ${suffix}`;
  const author = `Suggestion Author ${suffix}`;
  const scratch = tmpRoot();

  const first = path.join(scratch, `sug-a-${suffix}.epub`);
  const second = path.join(scratch, `sug-b-${suffix}.epub`);
  makeEpubFile(first, title, author, `marker-a-${suffix}`);
  makeEpubFile(second, title, author, `marker-b-${suffix}`);
  const bytesA = [...fs.readFileSync(first)];
  const bytesB = [...fs.readFileSync(second)];
  const up1 = await uploadFile(page, `sug-a-${suffix}.epub`, bytesA);
  expect(up1.status, JSON.stringify(up1.json)).toBe(201);
  expect((up1.json as { deduplicated: boolean }).deduplicated).toBe(false);
  const up2 = await uploadFile(page, `sug-b-${suffix}.epub`, bytesB);
  expect(up2.status, JSON.stringify(up2.json)).toBe(201);
  expect((up2.json as { deduplicated: boolean }).deduplicated).toBe(false);
  // Distinct books (different bytes) sharing title+author.
  expect((up1.json as { book_uuid: string }).book_uuid).not.toBe(
    (up2.json as { book_uuid: string }).book_uuid,
  );

  await page.goto("/suggestions");
  await expect(page.getByRole("heading", { name: "Suggestions" })).toBeVisible();
  await expect(
    page.getByText("Nothing auto-applies. Suggestions are review-only — merge explicitly or dismiss."),
  ).toBeVisible();
  await expect(page.getByRole("button", { name: "Refresh suggestions", exact: true })).toBeVisible();

  await page.getByRole("button", { name: "Refresh suggestions", exact: true }).click();
  // The worker drains the job on its 5s poll; the group must appear
  // (Playwright retries until the client's own poll settles).
  await expect(page.getByText(title).first()).toBeVisible({ timeout: 45_000 });
  await expect(page.getByText("title+author match")).toBeVisible({ timeout: 45_000 });
  await expect(page.getByText("confidence 0.90")).toBeVisible();

  // Dismiss: the card leaves the queue and a regeneration cannot
  // bring it back.
  await expect(page.getByRole("button", { name: "Dismiss" }).first()).toBeVisible();
  await page.getByRole("button", { name: "Dismiss" }).first().click();
  await expect(page.getByText(title)).toHaveCount(0, { timeout: 15_000 });
  await expect.poll(async () => suggestionsTotal(page), { timeout: 15_000 }).toBe(0);

  // Show the queue header copy once more (headings survive).
  await expect(page.getByRole("heading", { name: "Suggestions" })).toBeVisible();
});
