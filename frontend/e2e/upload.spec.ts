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
