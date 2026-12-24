// Reader view (Phase 4 slices 1 + 2): book detail "Read" link →
// /reader/{uuid}?file={id} → parent fetches the inline content
// endpoint and postMessages the bytes to the sandboxed iframe.
//
// Slice 1 placeholder test: the content GET is browser-stubbed
// with deterministic bytes. Why not the real server bytes there:
// the server legs (sniffed MIME, inline disposition, sandboxed
// CSP, IDOR 404s, 401, Range 206/416) are proven Rust-side
// against real on-disk EPUBs (`content_tests`,
// `content_range_tests`, `contract_files_tests` — the server
// mirror). This spec proves only the parent→iframe plumbing
// (fetch → postMessage → placeholder render, sandbox flags, 404
// copy), for which stubbed bytes are exact and offline-safe; the
// seeded book detail itself is still real (no stub on the detail
// GET). The placeholder needs the dev-fallback frame, so the test
// stubs `GET /reader-config` to `dev-fallback` (the boot server
// is configured isolated for the slice-2 tests below).
//
// Slice 2 tests use the REAL server bytes (no content stub): the
// seeded EPUBs are genuine parseable EPUBs (`scripts/make-epub.py`
// shape), the parent fetches them via `/content`, and epub.js
// bundled on the isolated reader origin renders TOC/title. Range
// is also exercised via the real server from the browser context.

import { expect, test } from "@playwright/test";

import { BULK_ALPHA_TITLE, loginAsAlice, searchLibrary } from "./helpers.js";

const CONTENT_URL = "**/files/*/content";
const STUB_BODY = "PK-fake-epub-bytes-for-reader-e2e";
const STUB_SIZE = Buffer.byteLength(STUB_BODY);

test("reader renders placeholder with stubbed mime/size, sandbox is allow-scripts only", async ({ page }) => {
  await page.route("**/reader-config", (route) =>
    route.fulfill({
      status: 200,
      contentType: "application/json",
      body: JSON.stringify({ reader_base_url: null, mode: "dev-fallback" }),
    }),
  );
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

  const readLink = page.locator(".book-detail-header").getByRole("link", { name: "Read", exact: true });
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
  // Phase 5 friendly fallback: no raw MIME/byte counts to users.
  // Actionable copy: names the not-configured reader origin and the
  // config keys an operator must set (the old "isn't switched on"
  // wording no longer matches).
  await expect(frame.getByText(/not configured.*reader_base_url.*LGL_READER_BASE_URL/)).toBeVisible();
  await expect(frame.getByText("application/epub+zip")).toHaveCount(0);
  await expect(frame.getByText(`${STUB_SIZE} bytes`)).toHaveCount(0);
});

test("reader shows Book not found for a nonexistent book", async ({ page }) => {
  await loginAsAlice(page);
  await page.goto("/reader/00000000-0000-7000-8000-000000000000?file=1");
  await expect(page.getByRole("heading", { name: "Book not found" })).toBeVisible();
  await expect(page.getByText("This book could not be found.")).toBeVisible();
});

test("isolated mode renders epub.js TOC/title with real server bytes", async ({ page }) => {
  await loginAsAlice(page);
  await searchLibrary(page, BULK_ALPHA_TITLE);
  await page.getByRole("link", { name: BULK_ALPHA_TITLE }).click();
  await expect(page.getByRole("heading", { name: BULK_ALPHA_TITLE })).toBeVisible();

  const readLink = page.locator(".book-detail-header").getByRole("link", { name: "Read", exact: true });
  await expect(readLink).toBeVisible();
  await readLink.click();

  const iframe = page.locator("iframe");
  await expect(iframe).toBeVisible();
  // Isolated origin: reader_base_url is http://localhost:PORT
  // (boot.mjs), distinct from the app host 127.0.0.1:PORT.
  const src = await iframe.getAttribute("src");
  expect(src).toMatch(/^http:\/\/localhost:\d+\/reader\?book=/);
  const sandbox = await iframe.getAttribute("sandbox");
  expect(sandbox).toBe("allow-scripts");
  expect(sandbox).not.toContain("allow-same-origin");

  const frame = page.frameLocator("iframe");
  // Parent title is stamped immediately; TOC + inline rendition
  // (no nested iframe under the opaque sandbox — see
  // `src/reader_main.ts`) prove epub.js parsed the real bytes.
  await expect(frame.getByRole("heading", { name: BULK_ALPHA_TITLE })).toBeVisible();
  await expect(frame.getByRole("button", { name: "Chapter 1" })).toBeVisible();
  await expect(frame.getByRole("button", { name: "Next page" })).toBeVisible();
  await expect(frame.locator("#rendition")).toContainText("alpha-marker");

  // Close from the reader returns to the book page.
  await frame.getByRole("button", { name: "Close reader" }).click();
  await expect(page.getByRole("heading", { name: BULK_ALPHA_TITLE })).toBeVisible();
});

test("content Range produces 206 / 416 / 200 via the real server", async ({ page }) => {
  await loginAsAlice(page);
  await searchLibrary(page, BULK_ALPHA_TITLE);
  await page.getByRole("link", { name: BULK_ALPHA_TITLE }).click();
  await expect(page.getByRole("heading", { name: BULK_ALPHA_TITLE })).toBeVisible();
  const readHref = await page.locator(".book-detail-header").getByRole("link", { name: "Read", exact: true }).getAttribute("href");
  expect(readHref).toMatch(/^\/reader\/.+\?file=\d+$/);
  const readUrl = new URL(readHref ?? "", "http://placeholder");
  const uuid = readUrl.pathname.split("/")[2];
  const fileId = readUrl.searchParams.get("file");
  expect(uuid).toBeTruthy();
  expect(fileId).toBeTruthy();

  const out = await page.evaluate(
    async ([bookUuid, file]: [string, string]) => {
      const uri = `/api/v1/books/${bookUuid}/files/${file}/content`;
      const slice = await fetch(uri, {
        credentials: "same-origin",
        headers: { Range: "bytes=0-99" },
      });
      const sliceBytes = new Uint8Array(await slice.arrayBuffer());
      const big = await fetch(uri, {
        credentials: "same-origin",
        headers: { Range: "bytes=999999999-" },
      });
      await big.arrayBuffer().catch(() => new ArrayBuffer(0));
      const whole = await fetch(uri, { credentials: "same-origin" });
      const wholeBuf = await whole.arrayBuffer();
      return {
        sliceStatus: slice.status,
        contentRange: slice.headers.get("content-range"),
        contentLength: slice.headers.get("content-length"),
        acceptRanges: slice.headers.get("accept-ranges"),
        firstTwo: [sliceBytes[0], sliceBytes[1]],
        sliceLen: sliceBytes.byteLength,
        bigStatus: big.status,
        bigRange: big.headers.get("content-range"),
        wholeStatus: whole.status,
        wholeLen: wholeBuf.byteLength,
      };
    },
    [uuid, fileId] as [string, string],
  );

  expect(out.sliceStatus).toBe(206);
  expect(out.contentLength).toBe("100");
  expect(out.acceptRanges).toBe("bytes");
  expect(out.firstTwo).toEqual([80, 75]); // PK zip magic
  expect(out.sliceLen).toBe(100);
  expect(out.contentRange).toMatch(/^bytes 0-99\/\d+$/);
  expect(Number(out.contentRange?.split("/")[1])).toBe(out.wholeLen);
  expect(out.bigStatus).toBe(416);
  expect(out.bigRange).toMatch(/^bytes \*\/\d+$/);
  expect(out.wholeStatus).toBe(200);
  expect(out.wholeLen).toBeGreaterThan(100);
});

test("isolated mode shows a graceful error for an unreadable EPUB", async ({ page }) => {
  // Real isolated origin (boot.mjs), but the content bytes are
  // stubbed to garbage: epub.js `ready` rejects and the reader
  // must say so in text (never blank).
  await page.route(CONTENT_URL, (route) =>
    route.fulfill({
      status: 200,
      contentType: "application/epub+zip",
      headers: {
        "content-disposition": "inline",
        "content-security-policy": "default-src 'none'; sandbox",
        "x-content-type-options": "nosniff",
      },
      body: "this is not an epub at all",
    }),
  );
  await loginAsAlice(page);
  await searchLibrary(page, BULK_ALPHA_TITLE);
  await page.getByRole("link", { name: BULK_ALPHA_TITLE }).click();
  await expect(page.getByRole("heading", { name: BULK_ALPHA_TITLE })).toBeVisible();
  await page.locator(".book-detail-header").getByRole("link", { name: "Read", exact: true }).click();
  const frame = page.frameLocator("iframe");
  await expect(frame.locator("#reader-status")).toContainText("Could not open this EPUB.");
});
