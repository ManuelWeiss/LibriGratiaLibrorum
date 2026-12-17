// SSE consume: a remote edit re-renders the library in another tab
// WITHOUT a reload. Two browser contexts: A watches the library, B
// edits via the API (the same PATCH the edit UI sends; the bulk-edit
// suite covers the UI edit path). Titles are patched back in
// `finally` (best-effort) so later specs see the seeded books
// unchanged.
//
// Test 1 proves the live repaint + bulk-selection preservation.
// Test 2 proves an open bulk-edit panel (with a draft in it) defers
// the repaint until Cancel flushes it.

import { expect, test, type Browser, type Page } from "@playwright/test";

import { BULK_ALPHA_TITLE, BULK_BETA_TITLE, loginAsAlice, searchLibrary, uniqueSuffix } from "./helpers.js";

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

async function patchTitle(page: Page, uuid: string, title: string): Promise<void> {
  await page.evaluate(async (args: { uuid: string; title: string }) => {
    const res = await fetch(`/api/v1/books/${encodeURIComponent(args.uuid)}`, {
      method: "PATCH",
      credentials: "same-origin",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ title: args.title }),
    });
    if (!res.ok) throw new Error(`PATCH book failed (${res.status})`);
  }, { uuid, title });
}

/** Best-effort restore of a seeded title (must never mask the test). */
async function restoreTitle(page: Page, uuid: string | null, title: string): Promise<void> {
  if (uuid === null) return;
  try {
    await patchTitle(page, uuid, title);
  } catch {
    // The test already failed (or the server went away); a failed
    // restore must not replace that failure.
  }
}

test("remote edit updates the library without a reload, keeping the selection", async ({ browser }) => {
  const pageA = await newPage(browser);
  const pageB = await newPage(browser);
  const newTitle = `Bulk Alpha Live ${uniqueSuffix()}`;
  let alphaUuid: string | null = null;
  try {
    await loginAsAlice(pageA);
    await loginAsAlice(pageB);

    // No-reload marker: a reload/navigation of A would wipe it.
    await pageA.evaluate(() => {
      (window as unknown as { __sseNoReload?: number }).__sseNoReload = 42;
    });
    await searchLibrary(pageA, "Bulk");
    await expect(pageA.getByRole("link", { name: BULK_ALPHA_TITLE })).toBeVisible();
    await pageA.getByLabel(`Select ${BULK_ALPHA_TITLE}`, { exact: true }).check();
    await expect(pageA.getByText("1 selected")).toBeVisible();

    alphaUuid = await bookUuidByTitle(pageB, BULK_ALPHA_TITLE);
    await patchTitle(pageB, alphaUuid, newTitle);

    // A repaints with the new title off the live event (300ms
    // debounce + REST re-fetch) — the checkbox is still checked
    // (selection preserved) and the marker survived (no reload).
    await expect(pageA.getByRole("link", { name: newTitle })).toBeVisible();
    await expect(pageA.getByLabel(`Select ${newTitle}`, { exact: true })).toBeChecked();
    await expect(pageA.getByText("1 selected")).toBeVisible();
    expect(await pageA.evaluate(() => (window as unknown as { __sseNoReload?: number }).__sseNoReload)).toBe(42);
  } finally {
    await restoreTitle(pageB, alphaUuid, BULK_ALPHA_TITLE);
  }
});

test("open bulk-edit panel defers the live repaint until it closes", async ({ browser }) => {
  const pageA = await newPage(browser);
  const pageB = await newPage(browser);
  const newTitle = `Bulk Beta Live ${uniqueSuffix()}`;
  let betaUuid: string | null = null;
  try {
    await loginAsAlice(pageA);
    await loginAsAlice(pageB);
    await installEventCollector(pageA);

    await searchLibrary(pageA, "Bulk");
    await expect(pageA.getByRole("link", { name: BULK_ALPHA_TITLE })).toBeVisible();
    await pageA.getByLabel(`Select ${BULK_ALPHA_TITLE}`, { exact: true }).check();
    // Edit lives behind the Actions overflow menu.
    await pageA.getByRole("button", { name: "Actions", exact: true }).click();
    await pageA.getByRole("menuitem", { name: "Edit", exact: true }).click();
    const draft = `draft ${uniqueSuffix()}`;
    await pageA.getByLabel("Apply Title", { exact: true }).check();
    await pageA.getByLabel("Title", { exact: true }).fill(draft);

    const betaId = await bookUuidByTitle(pageB, BULK_BETA_TITLE);
    betaUuid = betaId;
    await patchTitle(pageB, betaId, newTitle);

    // A received the event, but the open panel (draft intact) and
    // the old row are untouched — the repaint deferred.
    await expect
      .poll(async () => (await capturedEvents(pageA)).some((e) => e.data.includes(betaId)))
      .toBe(true);
    await expect(pageA.getByLabel("Title", { exact: true })).toHaveValue(draft);
    await expect(pageA.getByRole("link", { name: BULK_BETA_TITLE })).toBeVisible();

    // Cancel closes the panel: the deferred repaint now runs and
    // the grid shows the remotely edited title.
    await pageA.getByRole("button", { name: "Cancel", exact: true }).click();
    await expect(pageA.getByRole("link", { name: newTitle })).toBeVisible();
  } finally {
    await restoreTitle(pageB, betaUuid, BULK_BETA_TITLE);
  }
});
