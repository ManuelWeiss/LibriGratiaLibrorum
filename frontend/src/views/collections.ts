// Collections: list of what the caller may see, plus a Rescan action
// for collections the caller may write to and a Delete action for
// collections the caller owns (the server enforces both checks
// regardless of whether the button is rendered).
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
import { subscribeSseRefresh } from "../sse_consume.js";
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

  const nameInput = document.createElement("input");
  nameInput.type = "text";
  nameInput.required = true;
  nameInput.maxLength = 200;
  nameInput.placeholder = "Collection name";
  nameInput.setAttribute("aria-label", "New collection name");

  const pathInput = document.createElement("input");
  pathInput.type = "text";
  pathInput.required = true;
  pathInput.placeholder = "/absolute/dir";
  pathInput.setAttribute("aria-label", "New collection path");

  const modeSelect = document.createElement("select");
  modeSelect.setAttribute("aria-label", "New collection mode");
  for (const mode of ["readonly", "managed"]) {
    const option = document.createElement("option");
    option.value = mode;
    option.textContent = mode;
    modeSelect.append(option);
  }

  const createForm = h(
    "form",
    { class: "inline-form card", method: "post" },
    h("h2", {}, "New collection"),
    nameInput,
    pathInput,
    modeSelect,
    h("button", { type: "submit", class: "btn btn-primary" }, "Create collection"),
  );

  const listHost = h("div", {});
  // A rescan poll is mid-flight: live repaints defer until it ends
  // (a repaint would rebuild the "Scanning…" button under its own
  // poll). The poll's own refresh on completion covers the data.
  let scanBusy = false;

  function buildRows(rows: CollectionDto[], onScanDone: () => Promise<void>): HTMLTableSectionElement {
    const tbody = h("tbody", {});
    for (const collection of rows) {
      const cells = [
        h("td", {}, collection.name),
        h("td", {}, collection.mode),
        h("td", {}, collection.level),
        h("td", {}, String(collection.book_count)),
      ];
      const actions: HTMLElement[] = [];
      // The Rescan button renders only when the row's level grants
      // write; the server re-checks write on every POST regardless.
      if (collection.level === "write") {
        const button = h("button", { type: "button", class: "btn" }, "Rescan");
        button.addEventListener("click", () => {
          void (async () => {
            clear(status);
            scanBusy = true;
            button.disabled = true;
            button.textContent = "Scanning…";
            if (!isAdmin) {
              try {
                const result = await ctx.api.scanCollection(collection.name);
                status.append(infoBanner(scanMessage(collection.name, result)));
                await onScanDone();
              } catch (error) {
                status.append(errorBanner(describeError(error)));
                button.disabled = false;
                button.textContent = "Rescan";
              }
              scanBusy = false;
              return;
            }
            let jobId: number;
            try {
              jobId = (await ctx.api.scanCollectionEnqueue(collection.name)).id;
            } catch (error) {
              status.append(errorBanner(describeError(error)));
              button.disabled = false;
              button.textContent = "Rescan";
              scanBusy = false;
              return;
            }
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
                    scanBusy = false;
                    await onScanDone();
                    status.append(infoBanner(asyncScanMessage(collection.name)));
                  } else if (
                    job.state === "dead" ||
                    job.state === "cancelled" ||
                    job.state === "failed"
                  ) {
                    window.clearInterval(timer);
                    scanBusy = false;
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
                  scanBusy = false;
                  status.append(errorBanner(describeError(error)));
                  button.disabled = false;
                  button.textContent = "Rescan";
                }
              })();
            }, POLL_MS);
          })();
        });
        actions.push(button);
      }
      // Delete renders only when the server says the caller owns
      // the collection (or is an admin); the server re-checks
      // owner/admin on every DELETE regardless. Native `confirm()`
      // is the deliberate exception to the no-prompt rule here:
      // the action is destructive and irreversible.
      if (collection.owner) {
        const del = h("button", { type: "button", class: "btn" }, "Delete");
        del.addEventListener("click", () => {
          const ok = window.confirm(
            `Delete collection "${collection.name}"? This removes the collection and its exclusive books from the library. Books shared with other collections keep their files there. Files on disk are NOT deleted. This cannot be undone.`,
          );
          if (!ok) return;
          void (async () => {
            clear(status);
            del.disabled = true;
            del.textContent = "Deleting…";
            try {
              await ctx.api.deleteCollection(collection.name);
              await onScanDone();
              status.append(
                infoBanner(`Collection "${collection.name}" deleted. Files on disk were not touched.`),
              );
            } catch (error) {
              status.append(errorBanner(describeError(error)));
              del.disabled = false;
              del.textContent = "Delete";
            }
          })();
        });
        actions.push(del);
      }
      cells.push(h("td", {}, ...actions));
      tbody.append(h("tr", {}, ...cells));
    }
    return tbody;
  }

  function paint(rows: CollectionDto[]): void {
    clear(listHost);
    if (rows.length === 0) {
      listHost.append(emptyState("No collections are shared with you."));
      return;
    }
    const table = h("table", { class: "table" });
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
      buildRows(rows, refresh),
    );
    listHost.append(table);
  }

  async function refresh(): Promise<void> {
    const fresh = await ctx.api.listCollections();
    paint(fresh);
  }

  createForm.addEventListener("submit", (event) => {
    event.preventDefault();
    void (async () => {
      clear(status);
      const name = nameInput.value.trim();
      const path = pathInput.value.trim();
      const mode = modeSelect.value;
      if (!name || !path) {
        status.append(errorBanner("Name and path are both required."));
        return;
      }
      try {
        const created = await ctx.api.createCollection(name, path, mode);
        nameInput.value = "";
        pathInput.value = "";
        await refresh();
        status.append(infoBanner(`Collection "${created.name}" created.`));
      } catch (error) {
        status.append(errorBanner(describeError(error)));
      }
    })();
  });

  paint(collections);
  host.append(h("div", { class: "page-head" }, h("h1", {}, "Collections")), createForm, status, listHost);

  // Live resync (see `sse_consume.ts`): `scan.*` (+ `calibre.`)
  // change the book counts this table shows; collection
  // create/delete emits no topic today (a future `collection.*`
  // topic will cover it). Preservation: the create form lives
  // outside `listHost` (unsent input survives), and a repaint
  // defers while a rescan poll is mid-flight (`scanBusy` above —
  // the poll's own refresh covers the data when it finishes).
  // Refresh failures banner through the view's own status slot,
  // like the manual/poll paths.
  subscribeSseRefresh({
    prefixes: ["scan.", "calibre.", "collection."],
    isAlive: () => host.isConnected,
    isBusy: () => scanBusy,
    refresh: async () => {
      try {
        await refresh();
      } catch (error) {
        clear(status);
        status.append(errorBanner(describeError(error)));
      }
    },
  });
}
