// Reader view (Phase 4 slice 1): book detail "Read" link →
// /reader/{uuid}?file={id} → parent fetches the inline content
// endpoint and postMessages the bytes to the sandboxed iframe,
// whose placeholder shows title / MIME / byte count.
//
// The content GET is browser-stubbed with deterministic bytes.
// Why not the real server bytes here: the server legs (sniffed
// MIME, inline disposition, sandboxed CSP, IDOR 404s, 401) are
// proven Rust-side against real on-disk EPUBs
// (`content_tests` + `contract_files_tests::content_contract` —
// the server mirror). This spec proves only the parent→iframe
// plumbing (fetch → postMessage → placeholder render, sandbox
// flags, 404 copy), for which stubbed bytes are exact and
// offline-safe; a real-bytes e2e would re-prove the server legs
// with non-deterministic scanned sizes. The seeded book detail
// itself is still real (no stub on the detail GET).

import { expect, test } from "@playwright/test";

import { BULK_ALPHA_TITLE, loginAsAlice, searchLibrary } from "./helpers.js";

const CONTENT_URL = "**/files/*/content";
const STUB_BODY = "PK-fake-epub-bytes-for-reader-e2e";
const STUB_SIZE = Buffer.byteLength(STUB_BODY);

test("reader renders placeholder with stubbed mime/size, sandbox is allow-scripts only", async ({ page }) => {
  await page.route(CONTENT_URL, (route) =>
    route.fulfill({
      status: 200,
      contentType: "application/epub+zip",
      headers: {
        "content-disposition": "inline",
        "content-security-policy": "default-src 'none'; sandbox",
        "x-content-type-options": "nosniff",
      },
      body: STUB_BODY,
    }),
  );

  await loginAsAlice(page);
  await searchLibrary(page, BULK_ALPHA_TITLE);
  await expect(page.getByRole("link", { name: BULK_ALPHA_TITLE })).toBeVisible();
  await page.getByRole("link", { name: BULK_ALPHA_TITLE }).click();
  await expect(page.getByRole("heading", { name: BULK_ALPHA_TITLE })).toBeVisible();

  const readLink = page.getByRole("link", { name: /^Read / });
  await expect(readLink).toBeVisible();
  await readLink.click();

  await expect(page.getByRole("heading", { name: "Reader" })).toHaveCount(0);
  const iframe = page.locator("iframe");
  await expect(iframe).toBeVisible();
  const sandbox = await iframe.getAttribute("sandbox");
  expect(sandbox).toBe("allow-scripts");
  expect(sandbox).not.toContain("allow-same-origin");

  const frame = page.frameLocator("iframe");
  await expect(frame.getByRole("heading", { name: BULK_ALPHA_TITLE })).toBeVisible();
  await expect(frame.getByText("application/epub+zip")).toBeVisible();
  await expect(frame.getByText(`${STUB_SIZE} bytes`)).toBeVisible();
  await expect(
    frame.getByText("Reader placeholder — epub.js lands in slice 2"),
  ).toBeVisible();
});

test("reader shows Book not found for a nonexistent book", async ({ page }) => {
  await loginAsAlice(page);
  await page.goto("/reader/00000000-0000-7000-8000-000000000000?file=1");
  await expect(page.getByRole("heading", { name: "Book not found" })).toBeVisible();
  await expect(page.getByText("This book could not be found.")).toBeVisible();
});
