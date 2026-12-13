// Collections: list of what the caller may see, plus a Rescan action
// for collections the caller may write to (the server enforces the
// write check regardless of whether the button is rendered).
//
// Rescan split (admin vs non-admin writer):
// - Admins (`me.role === "admin"`): Rescan enqueues (`mode=enqueue`)
//   and polls the admin-only `GET /api/v1/admin/jobs/{id}` every 2s
//   until a terminal state.
// - Non-admin writers: Rescan keeps the INLINE path (blocking, the
//   existing counts banner). They cannot poll the admin-only jobs
//   endpoint, and inventing a non-admin job read would bypass the
//   plan §7 rule — non-admin progress needs initiator-scoped job
//   reads, which require an `initiator_user_id` migration (queued
//   follow-up, not approximated here).

import { describeError, type CollectionDto, type ScanResponse } from "../api.js";
import type { ViewCtx } from "../view.js";
import { clear, emptyState, errorBanner, h, infoBanner, loading } from "../ui.js";

const POLL_MS = 2000;

function scanMessage(name: string, result: ScanResponse): string {
  return `Scan of "${name}" complete: ${result.added} added, ${result.updated} updated, ${result.moved} moved, ${result.restored} restored, ${result.missing} missing (${result.outcome}, generation ${result.generation}).`;
}

// The job row carries no per-file scan counts, so the async banner
// says "finished" honestly instead of inventing counts; the
// refreshed table's book count is the visible outcome.
function asyncScanMessage(name: string): string {
  return `Scan of "${name}" finished. Per-file counts are not stored on the job row, so none are shown here — see the refreshed book count in the table.`;
}

export async function renderCollections(host: HTMLElement, ctx: ViewCtx): Promise<void> {
  clear(host);
  host.append(
    h("div", { class: "page-head" }, h("h1", {}, "Collections")),
    loading("Loading collections…"),
  );
  let collections: CollectionDto[];
  try {
    collections = await ctx.api.listCollections();
  } catch (error) {
    clear(host);
    host.append(
      h("div", { class: "page-head" }, h("h1", {}, "Collections")),
      errorBanner(describeError(error)),
    );
    return;
  }
  clear(host);
  const status = h("div", {});
  const isAdmin = ctx.auth.user?.role === "admin";
  if (collections.length === 0) {
    host.append(
      h("div", { class: "page-head" }, h("h1", {}, "Collections")),
      status,
      emptyState("No collections are shared with you."),
    );
    return;
  }
  const table = h("table", { class: "table" });
  // Keep the status banner across table refreshes: rebuilding the
  // tbody only replaces the rows, never the banner above them.
  function buildRows(rows: CollectionDto[]): HTMLTableSectionElement {
    const tbody = h("tbody", {});
    for (const collection of rows) {
      const cells = [
        h("td", {}, collection.name),
        h("td", {}, collection.mode),
        h("td", {}, collection.level),
        h("td", {}, String(collection.book_count)),
      ];
      // The button renders only when the row's level grants write;
      // the server re-checks write on every POST regardless.
      if (collection.level === "write") {
        const button = h("button", { type: "button", class: "btn" }, "Rescan");
        button.addEventListener("click", () => {
          void (async () => {
            clear(status);
            button.disabled = true;
            button.textContent = "Scanning…";
            if (!isAdmin) {
              // Non-admin writer: inline (see the split comment at
              // the top of this file). Blocking, with the counts
              // banner, exactly as before the async path existed.
              try {
                const result = await ctx.api.scanCollection(collection.name);
                status.append(infoBanner(scanMessage(collection.name, result)));
                await refreshRows();
              } catch (error) {
                status.append(errorBanner(describeError(error)));
                button.disabled = false;
                button.textContent = "Rescan";
              }
              return;
            }
            let jobId: number;
            try {
              jobId = (await ctx.api.scanCollectionEnqueue(collection.name)).id;
            } catch (error) {
              status.append(errorBanner(describeError(error)));
              button.disabled = false;
              button.textContent = "Rescan";
              return;
            }
            // Poll every 2s, following the Jobs view timer pattern:
            // every tick checks `host.isConnected` and clears its
            // own interval once the host is detached, and terminal
            // states stop the poll — no timer leaks across views.
            const timer = window.setInterval(() => {
              if (!host.isConnected) {
                window.clearInterval(timer);
                return;
              }
              void (async () => {
                try {
                  const job = await ctx.api.getJob(jobId);
                  if (job.state === "done") {
                    window.clearInterval(timer);
                    await refreshRows();
                    status.append(infoBanner(asyncScanMessage(collection.name)));
                  } else if (
                    job.state === "dead" ||
                    job.state === "cancelled" ||
                    job.state === "failed"
                  ) {
                    window.clearInterval(timer);
                    status.append(
                      errorBanner(
                        `Scan of "${collection.name}" ${job.state}${job.error ? `: ${job.error}` : ""}.`,
                      ),
                    );
                    button.disabled = false;
                    button.textContent = "Rescan";
                  }
                } catch (error) {
                  window.clearInterval(timer);
                  status.append(errorBanner(describeError(error)));
                  button.disabled = false;
                  button.textContent = "Rescan";
                }
              })();
            }, POLL_MS);
          })();
        });
        cells.push(h("td", {}, button));
      } else {
        cells.push(h("td", {}));
      }
      tbody.append(h("tr", {}, ...cells));
    }
    return tbody;
  }
  // Refresh the table (counts may have changed); the fresh rows
  // carry fresh buttons, so the clicked button is gone after this.
  async function refreshRows(): Promise<void> {
    const refreshed = await ctx.api.listCollections();
    const current = table.querySelector("tbody");
    if (current) table.replaceChild(buildRows(refreshed), current);
  }
  table.append(
    h(
      "thead",
      {},
      h(
        "tr",
        {},
        h("th", {}, "Name"),
        h("th", {}, "Mode"),
        h("th", {}, "Access"),
        h("th", {}, "Books"),
        h("th", {}, "Actions"),
      ),
    ),
    buildRows(collections),
  );
  host.append(h("div", { class: "page-head" }, h("h1", {}, "Collections")), status, table);
}
