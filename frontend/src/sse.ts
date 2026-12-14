// SSE realtime client — the single owner of the `GET /api/v1/events`
// stream. No other frontend code opens this endpoint (or an
// `EventSource`); views will consume events via the callback /
// `SSE_EVENT_NAME` window event, never by opening their own stream.
//
// Transport is `fetch` + a `ReadableStream` reader, not `EventSource`:
// the browser `EventSource` API cannot set request headers, and a
// manually `close()`d + recreated instance loses the last event id, so
// it cannot send `Last-Event-ID` after a hidden-tab close. A fetch
// stream can send that header explicitly, which is what the server
// parses (`crates/server/src/events.rs`). The server owns replay
// (up to a 1000-event backlog, else head + REST resync); this client
// only tracks the last received `id:` and resends it.
//
// Visibility: `document.visibilitychange` closes the stream while
// hidden (freeing its server cap slot — a hidden tab must not hold a
// per-user SSE slot) and reconnects when visible again through the
// same single `scheduleReconnect` backoff path used for network
// errors and server-side closes, never a second timer shape. The
// server's 30-minute per-connection lifetime still applies: a stream
// closed by the server reconnects via the same path, and a tab hidden
// longer than that simply gets a fresh stream on return (REST resync
// covers anything past the replay backlog).

export const SSE_EVENT_NAME = "lgl:sse-event";
export const SSE_URL = "/api/v1/events";

export interface SseEvent {
  /** Outbox id from the frame's `id:` field, or null when absent. */
  id: string | null;
  /** Frame's `event:` topic (e.g. `book.metadata_edited`). */
  event: string;
  /** Frame's `data:` payload (single-line JSON, as served). */
  data: string;
}

export interface SseClientOptions {
  url?: string;
  onEvent?: (event: SseEvent) => void;
}

const BASE_DELAY_MS = 1000;
const MAX_DELAY_MS = 30_000;

export class SseClient {
  private readonly url: string;
  private readonly onEvent: ((event: SseEvent) => void) | undefined;
  private controller: AbortController | null = null;
  private reconnectTimer: number | null = null;
  private reconnectAttempts = 0;
  private retryAfterMs = 0;
  private lastEventId: string | null = null;
  private running = false;
  /** Bumped on every close/open so a stale read loop cannot schedule
   * a reconnect (or update the cursor) after it was superseded. */
  private generation = 0;

  constructor(options: SseClientOptions = {}) {
    this.url = options.url ?? SSE_URL;
    this.onEvent = options.onEvent;
  }

  /** Idempotent. Opens the stream unless the tab starts hidden. */
  start(): void {
    if (this.running) return;
    this.running = true;
    document.addEventListener("visibilitychange", this.onVisibilityChange);
    if (!document.hidden) this.connect();
  }

  /** Idempotent. Closes the stream, cancels any pending reconnect,
   * and drops the cursor so a later login (possibly as another user)
   * never replays this session's events. */
  stop(): void {
    if (!this.running) return;
    this.running = false;
    document.removeEventListener("visibilitychange", this.onVisibilityChange);
    this.clearTimer();
    this.closeStream();
    this.lastEventId = null;
    this.reconnectAttempts = 0;
  }

  private readonly onVisibilityChange = (): void => {
    if (document.hidden) {
      // Record-then-close: `lastEventId` is already updated on every
      // received frame, so aborting here preserves the cursor for the
      // reconnect header. Cancel any pending reconnect too — hidden
      // tabs must not reconnect (or hold a cap slot) until visible.
      this.clearTimer();
      this.reconnectAttempts = 0;
      this.closeStream();
    } else {
      // Reuse the one reconnect/backoff path (close-before-open and
      // the single-timer guard live there / in `connect`).
      this.scheduleReconnect();
    }
  };

  /** Close-before-open: aborting any previous stream first is the
   * duplicate-stream guard for rapid hide/show toggles. */
  private connect(): void {
    if (!this.running || document.hidden) return;
    this.closeStream();
    const gen = (this.generation += 1);
    const controller = new AbortController();
    this.controller = controller;
    void this.run(gen, controller.signal);
  }

  private async run(gen: number, signal: AbortSignal): Promise<void> {
    let response: Response;
    try {
      const headers: Record<string, string> = { Accept: "text/event-stream" };
      if (this.lastEventId !== null) headers["Last-Event-ID"] = this.lastEventId;
      response = await fetch(this.url, {
        credentials: "same-origin",
        headers,
        signal,
      });
    } catch {
      // Aborted by a visibility close / superseded open (stale gen)
      // must not schedule; a real network error on the live gen does.
      if (gen === this.generation) this.scheduleReconnect();
      return;
    }
    if (gen !== this.generation) return;
    if (response.status === 401) {
      // Session is gone (expired / revoked / disabled): stop rather
      // than reconnect-loop into 401s. A fresh login restarts us via
      // the auth subscription in `main.ts`.
      this.stop();
      return;
    }
    if (response.status === 429) {
      const retryAfter = Number(response.headers.get("Retry-After"));
      if (Number.isFinite(retryAfter) && retryAfter >= 0) {
        this.retryAfterMs = retryAfter * 1000;
      }
      this.scheduleReconnect();
      return;
    }
    if (!response.ok || !response.body) {
      this.scheduleReconnect();
      return;
    }
    // Successful open: the next failure starts backoff from the base.
    this.reconnectAttempts = 0;
    try {
      await this.readStream(gen, response.body);
    } catch {
      // Reader aborted / errored — fall through to reconnect below.
    }
    // Stream ended (server's 30-minute lifetime, disconnect, or a
    // read error): reconnect via the single backoff path, unless
    // this loop was superseded by a close/open in the meantime.
    if (gen === this.generation) this.scheduleReconnect();
  }

  private async readStream(gen: number, body: ReadableStream<Uint8Array>): Promise<void> {
    const reader = body.getReader();
    const decoder = new TextDecoder();
    let buffer = "";
    for (;;) {
      const { done, value } = await reader.read();
      if (done) break;
      if (gen !== this.generation) break;
      buffer += decoder.decode(value, { stream: true });
      const frames = buffer.split("\n\n");
      buffer = frames.pop() ?? "";
      for (const frame of frames) this.handleFrame(frame.replace(/\r\n/g, "\n"));
    }
  }

  private handleFrame(frame: string): void {
    let id: string | null = null;
    let event = "";
    const dataLines: string[] = [];
    let hasPayload = false;
    for (const line of frame.split("\n")) {
      if (line.startsWith(":")) continue; // heartbeat comment
      const colon = line.indexOf(":");
      const field = colon === -1 ? line : line.slice(0, colon);
      let value = colon === -1 ? "" : line.slice(colon + 1);
      if (value.startsWith(" ")) value = value.slice(1);
      if (field === "id") id = value;
      else if (field === "event") {
        event = value;
        hasPayload = true;
      } else if (field === "data") {
        dataLines.push(value);
        hasPayload = true;
      }
    }
    // Record the cursor first, even for payload-less frames, so a
    // close right after this frame replays from here.
    if (id !== null && id !== "") this.lastEventId = id;
    if (!hasPayload) return;
    this.onEvent?.({ id, event, data: dataLines.join("\n") });
  }

  /** The one reconnect/backoff path: every reconnect (visibility,
   * network error, server close, 429) goes through here, so there
   * is exactly one timer shape and at most one pending timer. */
  private scheduleReconnect(): void {
    if (!this.running || this.reconnectTimer !== null || document.hidden) return;
    const backoff = Math.min(MAX_DELAY_MS, BASE_DELAY_MS * 2 ** this.reconnectAttempts);
    const delay = Math.max(backoff, this.retryAfterMs);
    this.retryAfterMs = 0;
    this.reconnectAttempts += 1;
    this.reconnectTimer = window.setTimeout(() => {
      this.reconnectTimer = null;
      this.connect();
    }, delay);
  }

  private clearTimer(): void {
    if (this.reconnectTimer !== null) {
      window.clearTimeout(this.reconnectTimer);
      this.reconnectTimer = null;
    }
  }

  private closeStream(): void {
    if (this.controller !== null) {
      this.controller.abort();
      this.controller = null;
    }
    // Invalidate any in-flight read loop for the closed stream.
    this.generation += 1;
  }
}
