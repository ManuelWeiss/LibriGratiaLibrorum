// Shelf SSE: a shelf created in one tab repaints the shelf list of
// another tab of the SAME user live (owner-filtered server-side), and
// a book filed into it repaints the shelf detail — no reload either
// way. A third tab as ANOTHER user never receives the events: shelves
// are own-only, so a private shelf is no event to everyone else.

import { expect, test, type Browser, type Page } from "@playwright/test";

import { SHELF_TARGET_TITLE, loginAsAlice, loginAsBob, uniqueSuffix } from "./helpers.js";

interface CapturedSseEvent {
  id: string | null;
  event: string;
  data: string;
}

async function newPage(browser: Browser): Promise<Page> {
  const context = await browser.newContext();
  return context.newPage();
}

async function installEventCollector(page: Page): Promise<void> {
  await page.evaluate(() => {
    const w = window as unknown as { __sseEvents: CapturedSseEvent[] };
    w.__sseEvents = [];
    window.addEventListener("lgl:sse-event", (e) => {
      w.__sseEvents.push((e as CustomEvent<CapturedSseEvent>).detail);
    });
  });
}

async function capturedEvents(page: Page): Promise<CapturedSseEvent[]> {
  return page.evaluate(() => (window as unknown as { __sseEvents: CapturedSseEvent[] }).__sseEvents);
}

async function bookUuidByTitle(page: Page, title: string): Promise<string> {
  return page.evaluate(async (t: string) => {
    const res = await fetch("/api/v1/books?limit=100&offset=0", { credentials: "same-origin" });
    const data = (await res.json()) as { items: Array<{ uuid: string; title: string }> };
    const found = data.items.find((b) => b.title === t);
    if (!found) throw new Error(`seeded book not found: ${t}`);
    return found.uuid;
  }, title);
}

async function addShelfBook(page: Page, shelfUuid: string, bookUuid: string): Promise<void> {
  await page.evaluate(async (args: { shelfUuid: string; bookUuid: string }) => {
    const res = await fetch(`/api/v1/shelves/${encodeURIComponent(args.shelfUuid)}/books`, {
      method: "POST",
      credentials: "same-origin",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ book_uuid: args.bookUuid }),
    });
    if (!res.ok) throw new Error(`add shelf book failed (${res.status})`);
  }, { shelfUuid, bookUuid });
}

test("shelf create + book add resync list and detail live; other user gets no event", async ({ browser }) => {
  const pageA = await newPage(browser);
  const pageB = await newPage(browser);
  const pageC = await newPage(browser);
  const shelfName = `SSE Shelf ${uniqueSuffix()}`;

  // B (alice) watches the list; C (bob) watches his own list. The
  // collector is installed after navigation (a `goto` replaces the
  // window the collector lives on).
  await loginAsAlice(pageB);
  await pageB.goto("/shelves");
  await expect(pageB.getByRole("heading", { name: "Shelves" })).toBeVisible();
  await installEventCollector(pageB);
  await loginAsBob(pageC);
  await pageC.goto("/shelves");
  await expect(pageC.getByRole("heading", { name: "Shelves" })).toBeVisible();
  await installEventCollector(pageC);
  await expect(pageC.getByRole("link", { name: shelfName, exact: true })).not.toBeVisible();

  // A (alice) creates the shelf through the UI.
  await loginAsAlice(pageA);
  await pageA.goto("/shelves");
  await pageA.getByLabel("New shelf name", { exact: true }).fill(shelfName);
  await pageA.getByRole("button", { name: "Create shelf", exact: true }).click();
  await expect(pageA.getByRole("link", { name: shelfName, exact: true })).toBeVisible();
  const shelfHref = await pageA.getByRole("link", { name: shelfName, exact: true }).getAttribute("href");
  const shelfUuid = shelfHref?.split("/").pop() ?? "";
  expect(shelfUuid).toBeTruthy();

  // B's list repaints live (no reload): the name appears and the
  // `shelf.created` frame was delivered to the owner.
  await expect(pageB.getByRole("link", { name: shelfName, exact: true })).toBeVisible();
  await expect
    .poll(async () =>
      (await capturedEvents(pageB)).some(
        (e) => e.event === "shelf.created" && e.data.includes(shelfUuid),
      ),
    )
    .toBe(true);

  // B opens the shelf detail (empty), then A files the shelf-target
  // book via the API; B's detail repaints live with the book.
  await pageB.getByRole("link", { name: shelfName, exact: true }).click();
  await expect(pageB.getByRole("heading", { name: shelfName, exact: true })).toBeVisible();
  await expect(pageB.getByText("This shelf is empty. Find a book to file here.", { exact: true })).toBeVisible();
  const bookUuid = await bookUuidByTitle(pageA, SHELF_TARGET_TITLE);
  await addShelfBook(pageA, shelfUuid, bookUuid);
  await expect(pageB.getByRole("link", { name: SHELF_TARGET_TITLE })).toBeVisible();
  await expect
    .poll(async () =>
      (await capturedEvents(pageB)).some(
        (e) => e.event === "shelf.book_added" && e.data.includes(shelfUuid),
      ),
    )
    .toBe(true);

  // Bob never receives either event (a private shelf is no event to
  // anyone else — the server suppresses it, nothing arrives).
  await pageC.waitForTimeout(2000);
  const bobEvents = await capturedEvents(pageC);
  expect(bobEvents.some((e) => e.data.includes(shelfUuid))).toBe(false);
});
