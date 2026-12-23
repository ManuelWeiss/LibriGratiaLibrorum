// Scans: admin-only scan-lock table (one row per collection) with a
// manual Refresh button and a 5s poll while the view is open.
//
// An unfinished scan (e.g. a cancelled `lgl scan`) stays visible
// here until released or the lease expires: a killed scan never
// releases its lock, so the stranded row shows as Running until an
// admin releases it (Release lock button) or the 15-minute lease
// expires on its own.
//
// No SSE subscription: there is no scan-lock topic on the server
// (scan.* events cover scan lifecycle, not the lock row), so this
// view is poll-only by design.
//
// Timer lifecycle: the poll checks `host.isConnected` on every tick
// and clears its own interval once the host is detached
// (navigation replaces the whole shell), so no timer leaks across
// views — the jobs.ts pattern.

import { describeError, type ScanLockDto } from "../api.js";
import type { ViewCtx } from "../view.js";
import { badge, clear, emptyState, errorBanner, h, infoBanner, loading } from "../ui.js";

const POLL_MS = 5000;

/** State → (badge kind, human label). DESIGN.md: state is never
 * plain text in a table; the raw `last_outcome` string is data
 * (shown verbatim as data elsewhere), the lock state is a badge. */
function stateBadge(row: ScanLockDto): HTMLElement {
  return row.lock_held
    ? badge("running", "Running")
    : badge("queued", "Idle");
}

export async function renderScans(host: HTMLElement, ctx: ViewCtx): Promise<void> {
  const refreshButton = h(
    "button",
    { type: "button", class: "btn" },
    "Refresh",
  ) as HTMLButtonElement;
  const head = (): HTMLElement =>
    h("div", { class: "page-head" }, h("h1", {}, "Scans"), refreshButton);
  clear(host);
  host.append(head(), loading("Loading scans…"));
  let first: ScanLockDto[];
  try {
    first = await ctx.api.listScanLocks();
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
        h("th", {}, "Collection"),
        h("th", {}, "State"),
        h("th", {}, "Generation"),
        h("th", {}, "Locked until"),
        h("th", {}, "Last outcome"),
        h("th", {}, "Updated"),
        h("th", { class: "col-actions" }, "Actions"),
      ),
    ),
    tbody,
  );

  const paint = (rows: ScanLockDto[]): void => {
    clear(tbody);
    if (rows.length === 0) {
      tbody.append(
        h(
          "tr",
          {},
          h("td", { colspan: "7" }, emptyState("No collections yet.")),
        ),
      );
      return;
    }
    for (const row of rows) {
      const cells: HTMLElement[] = [
        h("td", {}, row.collection),
        h("td", {}, stateBadge(row)),
        h("td", {}, String(row.generation)),
        h("td", {}, row.locked_until ?? "—"),
        h("td", {}, row.last_outcome ?? "—"),
        h("td", {}, row.updated_at ?? "—"),
      ];
      // Release renders ONLY when a lock is held (the server
      // re-checks admin + held-ness on every POST regardless).
      // Native confirm() is the deliberate exception here (the
      // collections-view Delete precedent): breaking a lock allows a
      // concurrent scan to claim the collection.
      if (row.lock_held) {
        const release = h(
          "button",
          { type: "button", class: "btn" },
          "Release lock",
        ) as HTMLButtonElement;
        release.addEventListener("click", () => {
          const ok = window.confirm(
            `Release the scan lock for "${row.collection}"? This breaks the current lease (locked until ${row.locked_until ?? "unknown"}) so the next scan can claim the collection.`,
          );
          if (!ok) return;
          void (async () => {
            release.disabled = true;
            try {
              const result = await ctx.api.releaseScanLock(row.collection);
              say(
                infoBanner(
                  result.released
                    ? `Scan lock for "${result.collection}" released.`
                    : `Scan lock for "${result.collection}" was not held.`,
                ),
              );
              await reload();
            } catch (error) {
              say(errorBanner(describeError(error)));
              release.disabled = false;
            }
          })();
        });
        cells.push(h("td", { class: "col-actions" }, release));
      } else {
        cells.push(h("td", { class: "col-actions" }, "—"));
      }
      tbody.append(h("tr", {}, ...cells));
    }
  };

  const reload = async (): Promise<void> => {
    try {
      paint(await ctx.api.listScanLocks());
    } catch (error) {
      say(errorBanner(describeError(error)));
    }
  };

  refreshButton.addEventListener("click", () => {
    void reload();
  });

  paint(first);
  const explain = h(
    "p",
    { class: "muted" },
    "An unfinished scan (e.g. a cancelled `lgl scan`) stays visible here as Running until its lock is released or the lease expires.",
  );
  host.append(head(), explain, status, h("div", { class: "table-scroll" }, table));

  const timer = window.setInterval(() => {
    if (!host.isConnected) {
      window.clearInterval(timer);
      return;
    }
    void reload();
  }, POLL_MS);
}
