// Managed uploads + watched import folder (plan §12 item 5).
// API uploads go through the browser session (FormData carries
// the session cookie); the watched path drops a file into the
// boot scratch watched dir.

import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

import { expect, test, type Page } from "@playwright/test";

import { loginAsAlice } from "./helpers.js";

const here = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(here, "../..");
const makeEpub = path.join(repoRoot, "scripts/make-epub.py");

const UPLOAD_TITLE = "E2E Upload Title";
const WATCHED_TITLE = "E2E Watched Title";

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

test("upload happy path, dedupe, bad type", async ({ page }) => {
  await loginAsAlice(page);
  const scratch = path.join(tmpRoot(), "e2e-upload.epub");
  makeEpubFile(scratch, UPLOAD_TITLE, "E2E Upload Author", "upload-marker");
  const bytes = [...fs.readFileSync(scratch)];
  const first = await uploadFile(page, "e2e-upload.epub", bytes);
  expect(first.status, JSON.stringify(first.json)).toBe(201);
  expect((first.json as { deduplicated: boolean }).deduplicated).toBe(false);
  // Visible in the library.
  await page.goto("/");
  await page.getByLabel("Search the library", { exact: true }).fill("E2E Upload");
  await page.getByRole("button", { name: "Search", exact: true }).click();
  await expect(page.getByRole("link", { name: UPLOAD_TITLE })).toBeVisible();

  // Second upload of the same bytes dedupes.
  const second = await uploadFile(page, "renamed.epub", bytes);
  expect(second.status).toBe(201);
  expect((second.json as { deduplicated: boolean }).deduplicated).toBe(true);
  expect((second.json as { book_uuid: string }).book_uuid).toBe(
    (first.json as { book_uuid: string }).book_uuid,
  );

  // Text bytes wearing an .epub name are rejected (content wins).
  const bad = await uploadFile(page, "fake.epub", [...Buffer.from("hello text")]);
  expect(bad.status).toBe(400);
});

test("watched folder import appears without upload", async ({ page }) => {
  await loginAsAlice(page);
  const watched = path.join(tmpRoot(), "watched");
  makeEpubFile(path.join(watched, "watched-drop.epub"), WATCHED_TITLE, "E2E Watched Author", "watched-marker");
  // Poll interval is 2s in boot config + 2-poll stability ≈ 4s;
  // the search is the assertion (Playwright timeout budget).
  await expect
    .poll(
      async () => {
        const res = await page.request.get("/api/v1/search?q=E2E%20Watched");
        if (!res.ok()) return false;
        const body = (await res.json()) as { total: number };
        return body.total === 1;
      },
      { timeout: 30_000 },
    )
    .toBe(true);
});
