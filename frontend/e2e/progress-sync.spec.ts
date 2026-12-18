// Progress sync (Phase 4 §12 item 2, KOReader/Kobo-compatible
// `GET`/`PUT /api/v1/books/{uuid}/progress`): set → reload →
// restored, cross-user isolation (bob never sees alice's row),
// invalid percent / foreign file → 400, book-detail display +
// per-user rating UI, and the epub.js reader reporting position
// back + restoring it on reopen.
//
// Most legs use REAL credentials + REAL backend (direct `fetch` in
// the browser context, same session cookie the UI uses). The
// reader legs additionally capture the parent's `PUT /progress`
// while letting it through to the real backend (`route.continue`),
// so "reported back" and "restored" are both proven against real
// stored state, not a stubbed mirror. The seeded books are
// `BULK_ALPHA` (shared: alice admin + bob read on `e2e-main`).

import { expect, test, type Browser, type Page } from "@playwright/test";

import {
  ALICE_PASSWORD,
  ALICE_USERNAME,
  BOB_PASSWORD,
  BOB_USERNAME,
  BULK_ALPHA_TITLE,
  loginAs,
  loginAsAlice,
  searchLibrary,
} from "./helpers.js";

async function newPage(browser: Browser): Promise<Page> {
  const context = await browser.newContext();
  return context.newPage();
}

type ProgressJson = {
  book_uuid: string;
  file_id: number | null;
  file_uuid: string | null;
  cfi: string | null;
  page: number | null;
  percent: number | null;
  position_hex: string | null;
  rating: number | null;
  updated_at: string | null;
};

async function bookUuidByTitle(page: Page, title: string): Promise<string> {
  return page.evaluate(async (t: string) => {
    const res = await fetch("/api/v1/books?limit=100&offset=0", { credentials: "same-origin" });
    const data = (await res.json()) as { items: Array<{ uuid: string; title: string }> };
    const found = data.items.find((b) => b.title === t);
    if (!found) throw new Error(`seeded book not found: ${t}`);
    return found.uuid;
  }, title);
}

async function fileIdForBook(page: Page, uuid: string): Promise<number> {
  return page.evaluate(async (u: string) => {
    const res = await fetch(`/api/v1/books/${encodeURIComponent(u)}`, { credentials: "same-origin" });
    const data = (await res.json()) as { files: Array<{ id: number }> };
    if (data.files.length === 0) throw new Error("seeded book has no files");
    return data.files[0].id;
  }, uuid);
}

async function getProgress(page: Page, uuid: string): Promise<ProgressJson> {
  return page.evaluate(async (u: string) => {
    const res = await fetch(`/api/v1/books/${encodeURIComponent(u)}/progress`, {
      credentials: "same-origin",
    });
    if (!res.ok) throw new Error(`GET progress ${res.status}`);
    return (await res.json()) as ProgressJson;
  }, uuid);
}

async function putProgress(page: Page, uuid: string, body: unknown): Promise<{ status: number; json: ProgressJson | null; title: string }> {
  return page.evaluate(async (args: { uuid: string; body: unknown }) => {
    const res = await fetch(`/api/v1/books/${encodeURIComponent(args.uuid)}/progress`, {
      method: "PUT",
      credentials: "same-origin",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(args.body),
    });
    const text = await res.text();
    let json: ProgressJson | null = null;
    let title = "";
    try {
      const parsed = JSON.parse(text) as Record<string, unknown>;
      if (res.ok) json = parsed as unknown as ProgressJson;
      if (typeof parsed["title"] === "string") title = parsed["title"];
    } catch {
      // Non-JSON error body: status still asserts.
    }
    return { status: res.status, json, title };
  }, { uuid, body });
}

test("progress PUT to GET roundtrip persists across reload", async ({ page }) => {
  await loginAsAlice(page);
  const uuid = await bookUuidByTitle(page, BULK_ALPHA_TITLE);
  const fileId = await fileIdForBook(page, uuid);
  const put = await putProgress(page, uuid, {
    file_id: fileId,
    cfi: "epubcfi(/6/4!/4/2:0)",
    percent: 42.5,
    page: 7,
    rating: 8,
  });
  expect(put.status).toBe(200);
  expect(put.json?.percent).toBe(42.5);
  expect(put.json?.cfi).toBe("epubcfi(/6/4!/4/2:0)");
  expect(put.json?.page).toBe(7);
  expect(put.json?.rating).toBe(8);
  expect(put.json?.file_id).toBe(fileId);
  expect(put.json?.updated_at).toBeTruthy();

  await page.reload();
  await expect(page.getByRole("heading", { name: "Library" })).toBeVisible();
  const after = await getProgress(page, uuid);
  expect(after.percent).toBe(42.5);
  expect(after.cfi).toBe("epubcfi(/6/4!/4/2:0)");
  expect(after.rating).toBe(8);
});

test("bob never sees alice progress (cross-user isolation)", async ({ browser }) => {
  const pageAlice = await newPage(browser);
  const pageBob = await newPage(browser);
  await loginAs(pageAlice, ALICE_USERNAME, ALICE_PASSWORD);
  await loginAs(pageBob, BOB_USERNAME, BOB_PASSWORD);
  const uuid = await bookUuidByTitle(pageAlice, BULK_ALPHA_TITLE);
  const fileId = await fileIdForBook(pageAlice, uuid);

  // Bob starts empty on the shared book.
  const bobStart = await getProgress(pageBob, uuid);
  expect(bobStart.percent).toBeNull();
  expect(bobStart.rating).toBeNull();

  const alicePut = await putProgress(pageAlice, uuid, { file_id: fileId, percent: 77, rating: 7 });
  expect(alicePut.status).toBe(200);

  // Alice's write is invisible to bob; bob writes his own row
  // without disturbing alice's (user-keyed rows).
  const bobAfter = await getProgress(pageBob, uuid);
  expect(bobAfter.percent).toBeNull();
  expect(bobAfter.rating).toBeNull();
  const bobPut = await putProgress(pageBob, uuid, { percent: 10 });
  expect(bobPut.status).toBe(200);
  const bobOwn = await getProgress(pageBob, uuid);
  expect(bobOwn.percent).toBe(10);
  const aliceOwn = await getProgress(pageAlice, uuid);
  expect(aliceOwn.percent).toBe(77);
  expect(aliceOwn.rating).toBe(7);
});

test("invalid percent and foreign file are 400 invalid_input", async ({ page }) => {
  await loginAsAlice(page);
  const uuid = await bookUuidByTitle(page, BULK_ALPHA_TITLE);
  for (const body of [{ percent: 150 }, { percent: -1 }, { rating: 11 }, { file_id: 999999999 }]) {
    const res = await putProgress(page, uuid, body);
    expect(res.status, JSON.stringify(body)).toBe(400);
    expect(res.title, JSON.stringify(body)).toBe("invalid_input");
  }
  // Boundary values pass.
  for (const body of [{ percent: 0 }, { percent: 100 }]) {
    const res = await putProgress(page, uuid, body);
    expect(res.status, JSON.stringify(body)).toBe(200);
  }
});

test("book detail shows X% read and Your rating persists across reload", async ({ page }) => {
  await loginAsAlice(page);
  const uuid = await bookUuidByTitle(page, BULK_ALPHA_TITLE);
  const put = await putProgress(page, uuid, { percent: 55, rating: 6 });
  expect(put.status).toBe(200);

  await searchLibrary(page, BULK_ALPHA_TITLE);
  // Scoped to the results grid: since Phase 6 the Continue Reading
  // rail also links this title (deep-link into the reader), and an
  // unscoped name match would hit both.
  await page.locator(".library-main").getByRole("link", { name: BULK_ALPHA_TITLE }).click();
  await expect(page.getByRole("heading", { name: BULK_ALPHA_TITLE })).toBeVisible();
  // "X% read · Last read …" display (progress section).
  await expect(page.getByText(/55% read/)).toBeVisible();
  await expect(page.getByText(/Last read/)).toBeVisible();
  // Library card carries the progress as a thin bar (DESIGN.md
  // book-card), not text; the percent rides the progressbar.
  await page.goto("/");
  await searchLibrary(page, BULK_ALPHA_TITLE);
  const bar = page.locator(".library-main").getByRole("progressbar", { name: "55% read" });
  await expect(bar).toBeVisible();
  await expect(bar).toHaveAttribute("aria-valuenow", "55");

  await page.locator(".library-main").getByRole("link", { name: BULK_ALPHA_TITLE }).click();
  await expect(page.getByRole("heading", { name: BULK_ALPHA_TITLE })).toBeVisible();
  await page.getByLabel("Your rating", { exact: true }).fill("9");
  await page.getByRole("button", { name: "Save rating" }).click();
  await expect(page.getByText("Rating saved.")).toBeVisible();
  // Progress survived the rating save (partial merge).
  await expect(page.getByText(/55% read/)).toBeVisible();
  await page.reload();
  await expect(page.getByRole("heading", { name: BULK_ALPHA_TITLE })).toBeVisible();
  await expect(page.getByLabel("Your rating", { exact: true })).toHaveValue("9");
  await expect(page.getByText(/55% read/)).toBeVisible();
});

test("reader reports position back and restores it on reopen", async ({ page }) => {
  await loginAsAlice(page);
  const uuid = await bookUuidByTitle(page, BULK_ALPHA_TITLE);
  // Start clean for this book so the first open reports a real CFI.
  await putProgress(page, uuid, { cfi: null, percent: null, page: null, position_hex: null });

  const captured: Array<Record<string, unknown>> = [];
  await page.route("**/books/*/progress", async (route) => {
    if (route.request().method() === "PUT") {
      try {
        captured.push(JSON.parse(route.request().postData() ?? "{}") as Record<string, unknown>);
      } catch {
        // Non-JSON capture: ignore, the request still continues.
      }
    }
    await route.continue();
  });

  // First open: epub.js `relocated` reports a real CFI to the
  // parent, which PUTs it (captured + real backend write).
  await searchLibrary(page, BULK_ALPHA_TITLE);
  await page.locator(".library-main").getByRole("link", { name: BULK_ALPHA_TITLE }).click();
  await expect(page.getByRole("heading", { name: BULK_ALPHA_TITLE })).toBeVisible();
  await page.locator(".book-detail-header").getByRole("link", { name: "Read", exact: true }).click();
  await expect(page.frameLocator("iframe").getByRole("heading", { name: BULK_ALPHA_TITLE })).toBeVisible();
  await expect.poll(() => captured.length, { timeout: 10_000 }).toBeGreaterThan(0);
  const reported = captured.find((b) => typeof b["cfi"] === "string" && (b["cfi"] as string) !== "");
  expect(reported, "reader reported a CFI").toBeTruthy();
  expect(typeof reported?.["file_id"]).toBe("number");
  const stored = await getProgress(page, uuid);
  expect(stored.cfi).toBe(reported?.["cfi"]);

  // Close returns to the book page (progress kept), reopen
  // restores the reported position.
  await page.frameLocator("iframe").getByRole("button", { name: "Close reader" }).click();
  await expect(page.getByRole("heading", { name: BULK_ALPHA_TITLE })).toBeVisible();
  await page.locator(".book-detail-header").getByRole("link", { name: "Read", exact: true }).click();
  await expect(page.frameLocator("iframe").locator("#reader-status")).toContainText(/restored/);
  await page.unroute("**/books/*/progress");
});
