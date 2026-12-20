// Upload UI (Library page head): the "Upload" button opens an
// inline dialog, files upload sequentially (one POST per file),
// and per-file results report imported / already-in-library /
// failed. The API-level legs (dedupe, bad type, watched folder)
// are uploads.spec.ts; this spec proves the dialog flow itself.
// Fixtures reuse scripts/make-epub.py (the repo's parseable
// EPUB writer) with unique titles/markers per test, so tests
// never dedupe against each other on the shared scratch server.

import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

import { expect, test, type Page } from "@playwright/test";

import { loginAsAlice, loginAsBob, searchLibrary, uniqueSuffix } from "./helpers.js";

const here = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(here, "../..");
const makeEpub = path.join(repoRoot, "scripts/make-epub.py");

function makeEpubFile(title: string): string {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "lgl-upload-e2e-"));
  const out = path.join(dir, "upload.epub");
  execFileSync("python3", [makeEpub, out, title, "E2E Upload Author", `marker-${uniqueSuffix()}`], {
    stdio: "ignore",
  });
  return out;
}

function makeBadFile(): string {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "lgl-upload-e2e-"));
  const out = path.join(dir, "fake.epub");
  fs.writeFileSync(out, "hello text, not an epub");
  return out;
}

/**
 * A real, parseable EPUB padded to ~`padBytes` with an extra
 * (non-manifest, incompressible) zip entry, so a throttled
 * upload takes seconds and the byte progress is observable.
 * The server parser only reads manifest entries, so the
 * padding is ignored content-wise (verified: it imports).
 */
function makeLargeEpubFile(title: string, padBytes: number): string {
  const epub = makeEpubFile(title);
  const out = path.join(path.dirname(epub), "large.epub");
  fs.copyFileSync(epub, out);
  execFileSync(
    "python3",
    [
      "-c",
      "import os,sys,zipfile; z=zipfile.ZipFile(sys.argv[1],'a'); z.writestr('OEBPS/padding.bin', os.urandom(int(sys.argv[2]))); z.close()",
      out,
      String(padBytes),
    ],
    { stdio: "ignore" },
  );
  return out;
}

/**
 * Slow the network at the browser level (CDP) so an upload of
 * a padded EPUB lasts seconds. Playwright route interception
 * is NOT used for progress: an intercepted request's body is
 * delivered to the handler instantly and `xhr.upload`
 * progress never fires for it (probe: valuenow stayed 0
 * while the handler was gated). Throttling + the real server
 * drives the real XHR progress path.
 */
async function throttleNetwork(page: Page, bytesPerSecond: number) {
  const client = await page.context().newCDPSession(page);
  await client.send("Network.enable");
  await client.send("Network.emulateNetworkConditions", {
    offline: false,
    latency: 0,
    downloadThroughput: bytesPerSecond,
    uploadThroughput: bytesPerSecond,
    connectionType: "cellular3g",
  });
  return client;
}

async function restoreNetwork(client: Awaited<ReturnType<typeof throttleNetwork>>): Promise<void> {
  await client
    .send("Network.emulateNetworkConditions", {
      offline: false,
      latency: 0,
      downloadThroughput: 1_000_000_000,
      uploadThroughput: 1_000_000_000,
      connectionType: "none",
    })
    .catch(() => undefined);
  await client.detach().catch(() => undefined);
}

/**
 * Record every progress-bar value (and the imported line) in
 * order via a MutationObserver, so the test can prove 100%
 * was reached BEFORE "imported" appeared even if that state
 * only exists between frames (polling could miss it).
 */
async function recordUploadEvents(page: Page): Promise<void> {
  await page.evaluate(() => {
    const w = window as unknown as { __uploadEvents: string[] };
    w.__uploadEvents = [];
    const obs = new MutationObserver(() => {
      const bar = document.querySelector(".upload-results .progress-bar");
      const value = bar?.getAttribute("aria-valuenow");
      if (value !== null && value !== undefined) w.__uploadEvents.push(`progress:${value}`);
      const results = document.querySelector(".upload-results")?.textContent ?? "";
      if (results.includes("— imported")) w.__uploadEvents.push("imported");
    });
    obs.observe(document.body, {
      childList: true,
      subtree: true,
      attributes: true,
      attributeFilter: ["aria-valuenow"],
    });
  });
}

async function readUploadEvents(page: Page): Promise<string[]> {
  return page.evaluate(() => (window as unknown as { __uploadEvents: string[] }).__uploadEvents);
}

function uploadButton(page: Page) {
  return page.getByRole("button", { name: "Upload", exact: true });
}

function uploadDialog(page: Page) {
  return page.getByRole("dialog", { name: "Upload books" });
}

async function openUploadDialog(page: Page) {
  const button = uploadButton(page);
  await expect(button).toBeEnabled();
  // Focus starts on the button (fail-closed until writable).
  await button.click();
  const dialog = uploadDialog(page);
  await expect(dialog).toBeVisible();
  await expect(dialog.getByText("EPUB/MOBI only, checked by content")).toBeVisible();
  // Focus moves into the dialog on open (the file input).
  await expect(page.getByLabel("Choose EPUB or MOBI files")).toBeFocused();
  return dialog;
}

async function closeUploadDialog(page: Page, dialog: ReturnType<typeof uploadDialog>) {
  await dialog.getByRole("button", { name: "Close", exact: true }).click();
  await expect(dialog).toBeHidden();
  // Escape-path focus return is asserted in the escape test
  // below; Close returns focus to the Upload button too.
  await expect(uploadButton(page)).toBeFocused();
}

async function uploadViaDialog(page: Page, files: string[]) {
  const dialog = await openUploadDialog(page);
  await page.getByLabel("Choose EPUB or MOBI files").setInputFiles(files);
  await dialog.getByRole("button", { name: "Upload files", exact: true }).click();
  return dialog;
}

test("writer uploads an EPUB via the dialog; book appears in the library", async ({ page }) => {
  await loginAsAlice(page);
  const title = `UI Upload ${uniqueSuffix()}`;
  const epub = makeEpubFile(title);

  const dialog = await uploadViaDialog(page, [epub]);
  await expect(dialog.getByText("upload.epub — imported")).toBeVisible();
  const viewLink = dialog.getByRole("link", { name: "View book" });
  await expect(viewLink).toHaveAttribute("href", /\/books\/[0-9a-f-]{36}$/);
  await expect(dialog.getByText(`Uploaded 1 book.`)).toBeVisible();

  await closeUploadDialog(page, dialog);
  // Success banner survives on the Library page (bulkFlash).
  await expect(page.locator(".library-body").getByText("Uploaded 1 book.")).toBeVisible();
  await searchLibrary(page, title);
  await expect(page.getByRole("link", { name: title })).toBeVisible();
});

test("Escape closes the dialog and returns focus to Upload", async ({ page }) => {
  await loginAsAlice(page);
  const dialog = await openUploadDialog(page);
  await page.keyboard.press("Escape");
  await expect(dialog).toBeHidden();
  await expect(uploadButton(page)).toBeFocused();
});

test("re-uploading the same file reports already in library, no duplicate", async ({ page }) => {
  await loginAsAlice(page);
  const title = `UI Upload Dedupe ${uniqueSuffix()}`;
  const epub = makeEpubFile(title);

  const first = await uploadViaDialog(page, [epub]);
  await expect(first.getByText("upload.epub — imported")).toBeVisible();
  await closeUploadDialog(page, first);

  const second = await uploadViaDialog(page, [epub]);
  await expect(second.getByText("upload.epub — already in library")).toBeVisible();
  await expect(second.getByText("upload.epub — imported")).toHaveCount(0);
  await closeUploadDialog(page, second);

  // Exactly one book with that title in the library.
  await searchLibrary(page, title);
  await expect(page.getByRole("link", { name: title })).toHaveCount(1);
});

test("read-only user sees a greyed-out Upload with the read-only tooltip; dialog never opens", async ({
  page,
}) => {
  // bob is seeded with read-only access to e2e-main (boot.mjs):
  // no write collection, so the button stays disabled.
  await loginAsBob(page);
  const button = uploadButton(page);
  await expect(button).toBeDisabled();
  const wrap = page.locator(".upload-btn-wrap");
  // Hovering the wrapper shows the tooltip (asserted via the
  // title attribute — native tooltips render no DOM node).
  await wrap.hover();
  await expect(wrap).toHaveAttribute("title", "read-only user");
  await expect(button).toHaveAttribute("aria-describedby", "upload-readonly-desc");
  await wrap.click();
  await expect(uploadDialog(page)).toHaveCount(0);
});

test("invalid file fails per-file with the server detail", async ({ page }) => {
  await loginAsAlice(page);
  const bad = makeBadFile();
  const dialog = await uploadViaDialog(page, [bad]);
  await expect(dialog.getByText(/fake\.epub — failed: unsupported or unrecognized file format/)).toBeVisible();
  await closeUploadDialog(page, dialog);
});

test("multi-file uploads sequentially; one bad file does not abort the queue", async ({ page }) => {
  await loginAsAlice(page);
  const title = `UI Upload Multi ${uniqueSuffix()}`;
  const good = makeEpubFile(title);
  const bad = makeBadFile();
  // Bad first on purpose: the good file must still import.
  const dialog = await uploadViaDialog(page, [bad, good]);
  await expect(dialog.getByText(/fake\.epub — failed:/)).toBeVisible();
  await expect(dialog.getByText("upload.epub — imported")).toBeVisible();
  await expect(dialog.getByText("Uploaded 1 book.")).toBeVisible();
  await closeUploadDialog(page, dialog);
  await searchLibrary(page, title);
  await expect(page.getByRole("link", { name: title })).toBeVisible();
});

test("throttled upload shows byte progress mid-upload and reaches 100% before imported", async ({
  page,
}) => {
  await loginAsAlice(page);
  const title = `UI Upload Progress ${uniqueSuffix()}`;
  const large = makeLargeEpubFile(title, 512 * 1024);
  const client = await throttleNetwork(page, 100 * 1024);
  try {
    await recordUploadEvents(page);
    const dialog = await openUploadDialog(page);
    await page.getByLabel("Choose EPUB or MOBI files").setInputFiles([large]);
    await dialog.getByRole("button", { name: "Upload files", exact: true }).click();

    // Mid-upload: progressbar visible, with a percent and an
    // "x of y" size, and Cancel enabled. Poll (never a fixed
    // sleep) for an intermediate value.
    const bar = dialog.getByRole("progressbar");
    await expect(bar).toBeVisible();
    await expect(dialog.getByRole("button", { name: "Cancel upload", exact: true })).toBeEnabled();
    await expect(dialog.locator(".upload-progress-text")).toHaveText(/\d+% · .* of /);
    await page.waitForFunction(
      () => {
        const el = document.querySelector(".upload-results .progress-bar");
        if (!el) return false;
        const v = Number(el.getAttribute("aria-valuenow"));
        return v > 0 && v < 100;
      },
      undefined,
      { timeout: 30_000, polling: "raf" },
    );

    // The real server imports the padded EPUB; the recorded
    // event order proves 100% preceded the imported line.
    await expect(dialog.getByText("large.epub — imported")).toBeVisible({ timeout: 30_000 });
    const events = await readUploadEvents(page);
    const importedAt = events.indexOf("imported");
    const hundredAt = events.indexOf("progress:100");
    expect(importedAt, `events: ${events.join(",")}`).toBeGreaterThan(-1);
    expect(hundredAt, `events: ${events.join(",")}`).toBeGreaterThan(-1);
    expect(hundredAt).toBeLessThan(importedAt);
    expect(events.some((e) => /^progress:(?!0$|100$)\d+$/.test(e))).toBe(true);

    await closeUploadDialog(page, dialog);
  } finally {
    await restoreNetwork(client);
  }
  await searchLibrary(page, title);
  // `.first()`: the book can render in both the results grid
  // and the Continue Reading rail, so the bare locator is
  // ambiguous (strict-mode violation) — either proves it.
  await expect(page.getByRole("link", { name: title }).first()).toBeVisible();
});

test("cancel mid-upload reports cancelled (not failed) and stops the queue", async ({ page }) => {
  await loginAsAlice(page);
  const title = `UI Upload Cancel ${uniqueSuffix()}`;
  const large = makeLargeEpubFile(title, 512 * 1024);
  const good = makeEpubFile(`UI Upload Cancel Next ${uniqueSuffix()}`);
  const client = await throttleNetwork(page, 100 * 1024);
  try {
    const dialog = await openUploadDialog(page);
    await page.getByLabel("Choose EPUB or MOBI files").setInputFiles([large, good]);
    await dialog.getByRole("button", { name: "Upload files", exact: true }).click();
    const cancel = dialog.getByRole("button", { name: "Cancel upload", exact: true });
    await expect(cancel).toBeEnabled();
    // Cancel while bytes are still flowing, not after the fact.
    await page.waitForFunction(
      () => {
        const el = document.querySelector(".upload-results .progress-bar");
        if (!el) return false;
        const v = Number(el.getAttribute("aria-valuenow"));
        return v > 0 && v < 100;
      },
      undefined,
      { timeout: 30_000, polling: "raf" },
    );
    await cancel.click();

    await expect(dialog.getByText("large.epub — cancelled")).toBeVisible();
    await expect(dialog.getByText(/large\.epub — failed:/)).toHaveCount(0);
    // Cancel disabled again => the queue loop has ended; only
    // then is "second file never attempted" deterministic.
    await expect(cancel).toBeDisabled();
    await expect(dialog.getByText(/upload\.epub/)).toHaveCount(0);
    await expect(dialog.getByText(/Uploaded \d+ book/)).toHaveCount(0);
    // Dialog stays open, focus returned to the file input.
    await expect(dialog).toBeVisible();
    await expect(page.getByLabel("Choose EPUB or MOBI files")).toBeFocused();
    await closeUploadDialog(page, dialog);
  } finally {
    await restoreNetwork(client);
  }
  // The aborted file never reached the server as an import.
  await searchLibrary(page, title);
  await expect(page.getByRole("link", { name: title })).toHaveCount(0);
});

test("error mapping unchanged: stubbed problem+json shows the server detail verbatim", async ({
  page,
}) => {
  await loginAsAlice(page);
  await page.route("**/api/v1/uploads", (route) =>
    route.fulfill({
      status: 400,
      contentType: "application/problem+json",
      body: JSON.stringify({
        type: "https://lgl.example/problems/invalid_input",
        title: "invalid_input",
        status: 400,
        detail: "stubbed invalid file detail",
      }),
    }),
  );
  try {
    const dialog = await uploadViaDialog(page, [makeEpubFile(`UI Upload Err ${uniqueSuffix()}`)]);
    await expect(dialog.getByText("upload.epub — failed: stubbed invalid file detail")).toBeVisible();
    await closeUploadDialog(page, dialog);
  } finally {
    await page.unroute("**/api/v1/uploads");
  }
});

test("error mapping unchanged: stubbed network abort shows could not reach the server", async ({
  page,
}) => {
  await loginAsAlice(page);
  await page.route("**/api/v1/uploads", (route) => route.abort("failed"));
  try {
    const dialog = await uploadViaDialog(page, [makeEpubFile(`UI Upload Net ${uniqueSuffix()}`)]);
    await expect(dialog.getByText("upload.epub — failed: could not reach the server")).toBeVisible();
    await closeUploadDialog(page, dialog);
  } finally {
    await page.unroute("**/api/v1/uploads");
  }
});

test("error mapping unchanged: stubbed 401 sends the user to login (onUnauthorized hook)", async ({
  page,
}) => {
  await loginAsAlice(page);
  await page.route("**/api/v1/uploads", (route) =>
    route.fulfill({
      status: 401,
      contentType: "application/problem+json",
      body: JSON.stringify({
        type: "https://lgl.example/problems/unauthenticated",
        title: "unauthenticated",
        status: 401,
        detail: "authentication required",
      }),
    }),
  );
  try {
    await uploadViaDialog(page, [makeEpubFile(`UI Upload 401 ${uniqueSuffix()}`)]);
    await expect(page.getByRole("heading", { name: "Log in" })).toBeVisible();
  } finally {
    await page.unroute("**/api/v1/uploads");
  }
});
