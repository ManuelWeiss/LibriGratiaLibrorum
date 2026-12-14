// SSE visibility: the single client (`src/sse.ts`) closes its stream
// in a hidden tab and reconnects on return, resending the last
// received id as `Last-Event-ID` so the server replays the gap.
//
// Playwright on this box cannot truly hide a tab: the headless
// Chromium shell reports every page `visible` (probe: two pages +
// `bringToFront` leaves both visible; CDP
// `Page.setWebLifecycleState` only accepts `active`/`frozen` and
// neither flips `document.hidden`). So the toggle below overrides
// `document.hidden`/`visibilityState` and dispatches the real
// `visibilitychange` event — that drives the real handler, the real
// close/reconnect, and the real server; only the browser's own
// tab-visibility flip is simulated, and it is simulated the same way
// in both specs.

import { expect, test, type Page } from "@playwright/test";

import { BULK_ALPHA_TITLE, BULK_BETA_TITLE, loginAsAlice, uniqueSuffix } from "./helpers.js";

interface CapturedSseEvent {
  id: string | null;
  event: string;
  data: string;
}

interface MockSseState {
  calls: Array<{ lastEventId: string | null }>;
  active: number;
  maxActive: number;
  aborts: number;
  events: CapturedSseEvent[];
}

async function setHidden(page: Page, hidden: boolean): Promise<void> {
  await page.evaluate((h: boolean) => {
    Object.defineProperty(document, "hidden", { configurable: true, get: () => h });
    Object.defineProperty(document, "visibilityState", {
      configurable: true,
      get: () => (h ? "hidden" : "visible"),
    });
    document.dispatchEvent(new Event("visibilitychange"));
  }, hidden);
}

/** Several toggles in one synchronous evaluate, so they land well
 * inside one backoff window — the duplicate-stream guard must
 * collapse them into a single reconnect. */
async function setHiddenRapid(page: Page, sequence: boolean[]): Promise<void> {
  await page.evaluate((seq: boolean[]) => {
    for (const h of seq) {
      Object.defineProperty(document, "hidden", { configurable: true, get: () => h });
      Object.defineProperty(document, "visibilityState", {
        configurable: true,
        get: () => (h ? "hidden" : "visible"),
      });
      document.dispatchEvent(new Event("visibilitychange"));
    }
  }, sequence);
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

async function patchPublisher(page: Page, uuid: string, publisher: string): Promise<void> {
  await page.evaluate(async (args: { uuid: string; publisher: string }) => {
    const res = await fetch(`/api/v1/books/${encodeURIComponent(args.uuid)}`, {
      method: "PATCH",
      credentials: "same-origin",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ publisher: args.publisher }),
    });
    if (!res.ok) throw new Error(`PATCH book failed (${res.status})`);
  }, { uuid, publisher });
}

test("hidden tab closes the stream; visible reconnect replays the gap", async ({ page }) => {
  const sseLastEventIds: Array<string | null> = [];
  let activeSse = 0;
  const isSse = (url: string): boolean => url.includes("/api/v1/events");
  page.on("request", (req) => {
    if (!isSse(req.url())) return;
    activeSse += 1;
    sseLastEventIds.push(req.headers()["last-event-id"] ?? null);
  });
  const done = (url: string): void => {
    if (isSse(url)) activeSse -= 1;
  };
  page.on("requestfinished", (req) => done(req.url()));
  page.on("requestfailed", (req) => done(req.url()));

  await loginAsAlice(page);
  await installEventCollector(page);

  // The authenticated shell holds exactly one live stream.
  await expect.poll(() => activeSse).toBe(1);

  // A live edit delivers an event and moves the client cursor.
  const alphaUuid = await bookUuidByTitle(page, BULK_ALPHA_TITLE);
  const betaUuid = await bookUuidByTitle(page, BULK_BETA_TITLE);
  await patchPublisher(page, alphaUuid, `sse-alpha-${uniqueSuffix()}`);
  await expect
    .poll(async () => (await capturedEvents(page)).some((e) => e.data.includes(alphaUuid)))
    .toBe(true);
  const alphaEvent = (await capturedEvents(page)).find((e) => e.data.includes(alphaUuid));
  expect(alphaEvent?.id).not.toBeNull();
  const cursorBeforeHide = alphaEvent?.id ?? null;

  // Hide: the stream must close (no held server cap slot).
  await setHidden(page, true);
  await expect.poll(() => activeSse).toBe(0);

  // An edit while hidden lands in the outbox during the gap: the
  // closed client cannot have received it yet.
  await patchPublisher(page, betaUuid, `sse-beta-${uniqueSuffix()}`);
  expect((await capturedEvents(page)).some((e) => e.data.includes(betaUuid))).toBe(false);

  // Visible again: one reconnect, carrying the pre-hide cursor.
  await setHidden(page, false);
  await expect.poll(() => activeSse).toBe(1);
  expect(sseLastEventIds.length).toBeGreaterThanOrEqual(2);
  expect(sseLastEventIds[sseLastEventIds.length - 1]).toBe(cursorBeforeHide);

  // And the gap event is replayed by the server (it was committed
  // while no stream was open, so only `Last-Event-ID` replay can
  // deliver it) — no lost events across the hidden gap.
  await expect
    .poll(async () => (await capturedEvents(page)).some((e) => e.data.includes(betaUuid)))
    .toBe(true);
  const betaEvent = (await capturedEvents(page)).find((e) => e.data.includes(betaUuid));
  expect(Number(betaEvent?.id)).toBeGreaterThan(Number(cursorBeforeHide));

  // Rapid hide/show toggles still leave exactly one live stream.
  await setHiddenRapid(page, [true, false, true, false]);
  await expect.poll(() => activeSse).toBe(1);
});

test("mocked fetch: close-before-open, one stream, header on reconnect", async ({ page }) => {
  // Replace only the SSE transport; every other fetch (login, /me,
  // library) delegates to the real one so the real app boots.
  await page.addInitScript(() => {
    const realFetch = window.fetch.bind(window);
    const state: MockSseState = { calls: [], active: 0, maxActive: 0, aborts: 0, events: [] };
    (window as unknown as { __mockSse: MockSseState }).__mockSse = state;
    window.addEventListener("lgl:sse-event", (e) => {
      state.events.push((e as CustomEvent<CapturedSseEvent>).detail);
    });
    window.fetch = (async (input: RequestInfo | URL, init: RequestInit = {}) => {
      const url = typeof input === "string" ? input : input instanceof URL ? input.href : input.url;
      if (!url.includes("/api/v1/events")) return realFetch(input, init);
      const headers = (init.headers ?? {}) as Record<string, string>;
      state.calls.push({ lastEventId: headers["Last-Event-ID"] ?? null });
      state.active += 1;
      state.maxActive = Math.max(state.maxActive, state.active);
      let closed = false;
      const release = (): void => {
        if (closed) return;
        closed = true;
        state.active -= 1;
      };
      const stream = new ReadableStream<Uint8Array>({
        start(controller) {
          controller.enqueue(
            new TextEncoder().encode(
              'id: 41\nevent: book.metadata_edited\ndata: {"book_uuid":"mock-book"}\n\n',
            ),
          );
          const onAbort = (): void => {
            state.aborts += 1;
            release();
            try {
              controller.error(new Error("aborted"));
            } catch {
              // Stream already errored/closed — release() is the count.
            }
          };
          const signal = init.signal;
          if (signal) {
            if (signal.aborted) onAbort();
            else signal.addEventListener("abort", onAbort, { once: true });
          }
        },
        cancel() {
          release();
        },
      });
      return new Response(stream, {
        status: 200,
        headers: { "Content-Type": "text/event-stream" },
      });
    }) as typeof fetch;
  });

  const mock = (): Promise<MockSseState> =>
    page.evaluate(() => (window as unknown as { __mockSse: MockSseState }).__mockSse);

  await loginAsAlice(page);
  await expect.poll(async () => (await mock()).calls.length).toBe(1);
  await expect.poll(async () => (await mock()).events.length).toBeGreaterThanOrEqual(1);
  expect((await mock()).events[0]?.id).toBe("41");
  expect((await mock()).calls[0]?.lastEventId).toBeNull();

  // Hide closes the mocked stream and schedules nothing.
  await setHidden(page, true);
  await expect.poll(async () => (await mock()).active).toBe(0);
  expect((await mock()).aborts).toBeGreaterThanOrEqual(1);
  expect((await mock()).calls.length).toBe(1);

  // Visible reconnects through the backoff path, with the cursor.
  await setHidden(page, false);
  await expect.poll(async () => (await mock()).calls.length).toBe(2);
  expect((await mock()).calls[1]?.lastEventId).toBe("41");
  expect((await mock()).active).toBe(1);

  // Rapid toggles collapse to exactly one more reconnect: no
  // duplicate streams, never two active at once.
  await setHiddenRapid(page, [true, false, true, false]);
  await expect.poll(async () => (await mock()).calls.length).toBe(3);
  expect((await mock()).active).toBe(1);
  expect((await mock()).maxActive).toBe(1);
  expect((await mock()).calls[2]?.lastEventId).toBe("41");
});
