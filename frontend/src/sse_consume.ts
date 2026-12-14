// SSE consume: subscribe one mounted view to the global
// `lgl:sse-event` window event (see `sse.ts` / `main.ts`) and turn
// the events that matter to that view into a debounced re-fetch
// through the view's normal render path. This is the ONLY place
// views learn about live events — no per-view timers, no per-view
// listeners, no view ever opens its own stream.
//
// Contract (mirrors the poll lifecycle elsewhere, e.g. `views/jobs.ts`):
// - Filtering is client-side by topic prefix (`book.`, `job.`,
//   `scan.`, …). A topic that matches no prefix is IGNORED — the
//   default for unknown future topics (never a crash, never a
//   repaint of an unrelated view) — with a debug log so client-side
//   filtering stays visible while debugging.
// - Matches coalesce: each relevant event restarts a single 300ms
//   debounce timer, so a burst (a scan emitting one `file.*` event
//   per file) becomes one re-fetch, not one per file.
// - Never clobber in-progress state: when `isBusy()` (an edit form
//   is open, a scan poll is mid-flight, …) the repaint is DEFERRED
//   (remembered, not dropped) until the view calls
//   `flushDeferred()` after the form closes / the operation ends.
//   Views whose render path already leaves inputs outside the
//   repainted region need no deferral at all (see each view).
// - Lifecycle: the view passes `isAlive` (its `host.isConnected`).
//   On the first event after the host detaches (navigation replaces
//   the whole shell), the listener removes itself and any pending
//   timer is dropped — the event-driven twin of the polls' self-
//   clearing ticks. A detached view therefore leaks at most one
//   listener until the next stream event anywhere, and never
//   repaints detached DOM.
//
// The view's own actions emit events too (the actor receives its own
// `book.*` events): the repaint that follows is idempotent — same
// query, same render path — and each view documents how its one-shot
// banners survive it.

import { SSE_EVENT_NAME, type SseEvent } from "./sse.js";

/** Debounce window for live resyncs: bursts coalesce into one fetch. */
export const SSE_RESYNC_DEBOUNCE_MS = 300;

export interface SseRefreshOptions {
  /** Topic prefixes relevant to the view (e.g. `["book.", "books."]`). */
  prefixes: readonly string[];
  /** False once the view's host is detached (navigation). */
  isAlive: () => boolean;
  /** True while the user has in-progress state a repaint must not touch. */
  isBusy?: () => boolean;
  /** The view's existing re-fetch + render path. */
  refresh: () => Promise<void> | void;
}

export interface SseRefreshHandle {
  /** Remove the listener and drop any pending timer. Idempotent. */
  stop: () => void;
  /**
   * Run a deferred repaint now (the form just closed). Returns true
   * when a repaint was started; a no-op when nothing was deferred,
   * the view is still busy, or it has detached.
   */
  flushDeferred: () => boolean;
}

export function subscribeSseRefresh(options: SseRefreshOptions): SseRefreshHandle {
  let timer: number | null = null;
  let deferred = false;
  let stopped = false;

  const clearTimer = (): void => {
    if (timer !== null) {
      window.clearTimeout(timer);
      timer = null;
    }
  };

  const runRefresh = (): void => {
    if (stopped) return;
    if (!options.isAlive()) {
      stop();
      return;
    }
    if (options.isBusy?.()) {
      // Remember, don't drop: the view flushes when its form closes.
      deferred = true;
      return;
    }
    deferred = false;
    // Views handle their own refresh errors (banner via their own
    // render path); this catch is only the never-crash guard for
    // the event loop, so failures stay silent-but-debug-logged.
    Promise.resolve()
      .then(() => options.refresh())
      .catch((error: unknown) => {
        console.debug("lgl: SSE-triggered refresh failed", error);
      });
  };

  const onEvent = (event: Event): void => {
    if (stopped) return;
    if (!options.isAlive()) {
      stop();
      return;
    }
    const detail = (event as CustomEvent<SseEvent>).detail;
    const topic = typeof detail?.event === "string" ? detail.event : "";
    if (!options.prefixes.some((prefix) => topic.startsWith(prefix))) {
      // Default-ignore: events for other views and unknown future
      // topics both land here. Debug-logged, never repainted.
      console.debug(`lgl: ignoring SSE event for this view: ${topic || "(missing topic)"}`);
      return;
    }
    clearTimer();
    timer = window.setTimeout(() => {
      timer = null;
      runRefresh();
    }, SSE_RESYNC_DEBOUNCE_MS);
  };

  window.addEventListener(SSE_EVENT_NAME, onEvent);

  function stop(): void {
    if (stopped) return;
    stopped = true;
    clearTimer();
    window.removeEventListener(SSE_EVENT_NAME, onEvent);
  }

  return {
    stop,
    flushDeferred: () => {
      if (!deferred || stopped) return false;
      if (!options.isAlive()) {
        stop();
        return false;
      }
      if (options.isBusy?.()) return false;
      runRefresh();
      return true;
    },
  };
}
