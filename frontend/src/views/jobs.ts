// Jobs: newest-first job table with per-row Cancel, a manual
// Refresh button, and a 5s poll while the view is open —
// kept as the fallback: enqueuing a job emits no event, so only the
// poll lists a freshly queued job. Live events (see the subscription
// at the bottom) drive the other refreshes: `scan.*` / `file.*`
// are the completion proxies for scan/move jobs (the server emits
// no `job.*` topic today; a future one will drive this directly).
// The server scopes every route to the caller: admins see all jobs,
// non-admins only their own (NULL-initiator CLI/system jobs are
// admin-only), regardless of this view rendering.
//
// Timer/listener lifecycle: the poll checks `host.isConnected` on
// every tick and clears its own interval once the host is detached
// (navigation replaces the whole shell), so no timer leaks across
// views; the SSE subscription self-removes the same way.

import { describeError, type JobDto } from "../api.js";
import { subscribeSseRefresh } from "../sse_consume.js";
import type { ViewCtx } from "../view.js";
import { badge, clear, emptyState, errorBanner, h, infoBanner, loading, relativeTime } from "../ui.js";

const POLL_MS = 5000;

/** Actual storage state strings (`crates/storage/src/job_queue.rs`):
 * `queued`, `running`, `done`, `dead`, `cancelled`. A claimed job is
 * `running` with a `lease_until` — there is no `leased` state. The
 * Cancel button is offered only while the job can still be
 * transitioned (i.e. it has not finished); the server re-checks
 * nothing here — cancel on any state answers 200 with the current
 * state, so this is purely cosmetic. */
function cancellable(job: JobDto): boolean {
  return job.state === "queued" || job.state === "running";
}

/** State → (badge kind, human label). DESIGN.md: state is never
 * plain text in a table; the raw state string is not rendered. */
function stateBadge(job: JobDto): HTMLElement {
  switch (job.state) {
    case "done":
      return badge("done", "Done");
    case "running":
      return badge("running", "Running");
    case "queued":
      return badge("queued", "Queued");
    case "failed":
    case "dead":
      return badge("failed", "Failed");
    case "cancelled":
      return badge("failed", "Cancelled");
    default:
      return badge("queued", job.state);
  }
}

export async function renderJobs(host: HTMLElement, ctx: ViewCtx): Promise<void> {
  const refreshButton = h(
    "button",
    { type: "button", class: "btn" },
    "Refresh",
  ) as HTMLButtonElement;
  const head = (): HTMLElement =>
    h("div", { class: "page-head" }, h("h1", {}, "Jobs"), refreshButton);
  clear(host);
  host.append(head(), loading("Loading jobs…"));
  let first: JobDto[];
  try {
    first = await ctx.api.listJobs();
  } catch (error) {
    clear(host);
    host.append(head(), errorBanner(describeError(error)));
    return;
  }

  clear(host);
  const status = h("div", {});
  const say = (el: HTMLElement): void => {
    clear(status);
    status.append(el);
  };

  const table = h("table", { class: "table" });
  const tbody = h("tbody", {});
  table.append(
    h(
      "thead",
      {},
      h(
        "tr",
        {},
        h("th", {}, "ID"),
        h("th", {}, "Kind"),
        h("th", {}, "State"),
        h("th", {}, "Attempts"),
        h("th", {}, "Summary"),
        h("th", {}, "Created"),
        h("th", {}, "Started"),
        h("th", {}, "Finished"),
        h("th", {}, "Error"),
        h("th", { class: "col-actions" }, "Actions"),
      ),
    ),
    tbody,
  );
  // Wide tables scroll inside their own container (DESIGN.md
  // Layout): never the page. The Actions column is sticky-right so
  // Cancel stays reachable on narrow viewports.

  const paint = (rows: JobDto[]): void => {
    clear(tbody);
    if (rows.length === 0) {
      tbody.append(
        h(
          "tr",
          {},
          h("td", { colspan: "10" }, emptyState("No jobs yet.")),
        ),
      );
      return;
    }
    for (const job of rows) {
      const cancel = h(
        "button",
        { type: "button", class: "btn" },
        "Cancel",
      ) as HTMLButtonElement;
      cancel.disabled = !cancellable(job);
      if (!cancel.disabled) {
        cancel.addEventListener("click", () => {
          void (async () => {
            cancel.disabled = true;
            try {
              const updated = await ctx.api.cancelJob(job.id);
              say(infoBanner(`Job ${updated.id} is now "${updated.state}".`));
              await reload();
            } catch (error) {
              say(errorBanner(describeError(error)));
              cancel.disabled = false;
            }
          })();
        });
      }
      tbody.append(
        h(
          "tr",
          {},
          h("td", {}, String(job.id)),
          h("td", {}, job.kind),
          h("td", {}, stateBadge(job)),
          h("td", {}, `${job.attempts}/${job.max_attempts}`),
          h("td", {}, job.summary ?? "—"),
          h("td", {}, relativeTime(job.created)),
          h("td", {}, job.started_at === null ? "—" : relativeTime(job.started_at)),
          h("td", {}, job.finished_at === null ? "—" : relativeTime(job.finished_at)),
          h("td", {}, job.error ?? "—"),
          h("td", { class: "col-actions" }, cancel),
        ),
      );
    }
  };

  const reload = async (): Promise<void> => {
    try {
      paint(await ctx.api.listJobs());
    } catch (error) {
      say(errorBanner(describeError(error)));
    }
  };

  refreshButton.addEventListener("click", () => {
    void reload();
  });

  paint(first);
  const scopeNote = h(
    "p",
    { class: "muted" },
    "You see only your own jobs here; admins see all jobs, including CLI/system jobs.",
  );
  host.append(head(), scopeNote, status, h("div", { class: "table-scroll" }, table));

  const timer = window.setInterval(() => {
    if (!host.isConnected) {
      window.clearInterval(timer);
      return;
    }
    void reload();
  }, POLL_MS);

  // Live resync augments the poll (see `sse_consume.ts`): `job.`
  // (future topic), plus the `scan.*` / `file.*` completion proxies
  // for jobs that emit them through their work. No edit state
  // exists here — `paint` only rebuilds rows, while the status
  // banners live outside the table — so no deferral is needed.
  subscribeSseRefresh({
    prefixes: ["job.", "scan.", "file."],
    isAlive: () => host.isConnected,
    refresh: () => reload(),
  });
}
