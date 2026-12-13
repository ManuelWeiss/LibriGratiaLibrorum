// Move / Copy panel, shared by book detail and the library bulk bar
// (one component, no per-view forks). Destination names come from
// `listCollections` (writable destinations only: plan §10) and the
// submit is a single `moveBooks` POST (`book_uuids`, `dest_collection`
// name, `mode` `transfer` | `physical` | `copy`, 202 `{job_id, state}`).
// Validation mirrors the server exactly: destination and mode are
// required. Same-collection is NOT blocked client-side — the server
// treats already-destination files as a no-op success (plan skips them),
// so the picker offers every writable collection.
//
// Job visibility decides the async tail (`crates/server/src/jobs.rs`:
// every `/admin/jobs` route requires admin; non-admins answer 403
// `forbidden`, pinned by `contract_jobs_tests`). Admins poll the queued
// job to a terminal state (5s setInterval with the `isConnected` guard,
// the Jobs-view shape) and the caller re-renders on success. Non-admins
// never poll — the banner stays at "queued" with no progress link, the
// panel closes, and the selection is kept (the server answers; the UI
// cannot observe the job).

import { describeError } from "../api.js";
import type { ViewCtx } from "../view.js";
import { clear, errorBanner, h, infoBanner, link } from "../ui.js";

export type MoveMode = "transfer" | "physical" | "copy";

export interface MovePanelCallbacks {
  /** Admin success: caller clears the selection + re-renders (flash). */
  onDone: (message: string) => Promise<void> | void;
  /** Cancel / non-admin queued: caller clears the panel + re-enables. */
  onClose: () => void;
}

const MOVE_POLL_MS = 5000;

const MODE_DEFS: Array<{ mode: MoveMode; label: string }> = [
  { mode: "transfer", label: "Transfer — no file copy; valid only under overlapping roots." },
  { mode: "physical", label: "Physical move — moves bytes (hash-verified copy, then source deleted; managed to managed only)." },
  { mode: "copy", label: "Copy — duplicates bytes (hash-verified copy; source untouched)." },
];

export function mountMovePanel(
  ctx: ViewCtx,
  panelHost: HTMLElement,
  statusEl: HTMLElement,
  bookUuids: string[],
  callbacks: MovePanelCallbacks,
): void {
  clear(panelHost);
  const count = bookUuids.length;
  const isAdmin = ctx.auth.user?.role === "admin";

  const destSelect = document.createElement("select");
  destSelect.setAttribute("aria-label", "Destination collection");
  destSelect.disabled = true;
  const placeholder = document.createElement("option");
  placeholder.value = "";
  placeholder.textContent = "Choose destination…";
  destSelect.append(placeholder);
  const destPicker = h("label", { class: "shelf-picker" }, "Destination", destSelect);

  const modeBox = h("div", { role: "radiogroup", "aria-label": "Move mode" });
  const radios: HTMLInputElement[] = [];
  for (const def of MODE_DEFS) {
    const radio = document.createElement("input");
    radio.type = "radio";
    radio.name = "move-mode";
    radio.value = def.mode;
    radio.setAttribute("aria-label", `Mode ${def.mode}`);
    radio.disabled = true;
    radios.push(radio);
    modeBox.append(h("label", { class: "check" }, radio, ` ${def.label}`));
  }

  const confirmText = h("p", { class: "muted" }, "Choose a destination and a mode.");
  const cancelBtn = h("button", { type: "button", class: "btn" }, "Cancel");
  const moveBtn = h("button", { type: "button", class: "btn btn-primary" }, "Confirm move");
  moveBtn.disabled = true;

  const syncConfirm = (): void => {
    const dest = destSelect.value;
    const mode = radios.find((radio) => radio.checked)?.value ?? "";
    if (dest === "" || mode === "") {
      confirmText.textContent = "Choose a destination and a mode.";
    } else {
      confirmText.textContent = `Move ${count} book${count === 1 ? "" : "s"} to "${dest}" (${mode})?`;
    }
    moveBtn.disabled = destSelect.disabled || dest === "" || mode === "";
  };

  const setBusy = (busy: boolean): void => {
    destSelect.disabled = busy;
    for (const radio of radios) radio.disabled = busy;
    moveBtn.disabled = busy || destSelect.value === "" || !radios.some((radio) => radio.checked);
    cancelBtn.disabled = busy;
  };

  cancelBtn.addEventListener("click", () => {
    callbacks.onClose();
  });

  destSelect.addEventListener("change", syncConfirm);
  for (const radio of radios) radio.addEventListener("change", syncConfirm);

  moveBtn.addEventListener("click", () => {
    void (async () => {
      const dest = destSelect.value;
      const mode = radios.find((radio) => radio.checked)?.value ?? "";
      if (dest === "") {
        statusEl.append(errorBanner("Choose a destination collection."));
        return;
      }
      if (mode === "") {
        statusEl.append(errorBanner("Choose a mode."));
        return;
      }
      if (count === 0) {
        statusEl.append(errorBanner("No books selected."));
        return;
      }
      clear(statusEl);
      setBusy(true);
      let jobId: number;
      try {
        const queued = await ctx.api.moveBooks([...bookUuids], dest, mode);
        jobId = queued.job_id;
      } catch (error) {
        statusEl.append(errorBanner(describeError(error)));
        setBusy(false);
        syncConfirm();
        return;
      }
      if (!isAdmin) {
        // `GET /api/v1/admin/jobs/{id}` is admin-only: a non-admin
        // writer cannot poll for completion (it would 403), so the
        // queued banner is the honest end state — no link, no poll.
        statusEl.append(infoBanner(`Move queued (job ${jobId}).`));
        clear(panelHost);
        callbacks.onClose();
        return;
      }
      statusEl.append(
        h(
          "div",
          { class: "banner banner-info", role: "status" },
          `Move queued (job ${jobId}). `,
          link("/jobs", "View jobs"),
        ),
      );
      const poll = window.setInterval(() => {
        if (!statusEl.isConnected) {
          window.clearInterval(poll);
          return;
        }
        void (async () => {
          let job;
          try {
            job = await ctx.api.getJob(jobId);
          } catch (error) {
            window.clearInterval(poll);
            clear(statusEl);
            statusEl.append(errorBanner(describeError(error)));
            setBusy(false);
            syncConfirm();
            return;
          }
          if (job.state === "done") {
            window.clearInterval(poll);
            await callbacks.onDone(`Moved ${count} books to "${dest}".`);
          } else if (job.state === "dead" || job.state === "cancelled" || job.state === "failed") {
            window.clearInterval(poll);
            clear(statusEl);
            const detail = job.summary ?? "Move failed";
            const extra = job.error ? `: ${job.error}` : "";
            statusEl.append(errorBanner(`Move ${job.state} (${detail})${extra}.`));
            setBusy(false);
            syncConfirm();
          }
        })();
      }, MOVE_POLL_MS);
    })();
  });

  panelHost.append(
    h(
      "div",
      { class: "bulk-bar" },
      h("p", {}, `Move ${count} book${count === 1 ? "" : "s"} to another collection.`),
      destPicker,
      modeBox,
      confirmText,
      h("div", { class: "inline-form" }, cancelBtn, moveBtn),
    ),
  );

  void (async () => {
    try {
      const collections = await ctx.api.listCollections();
      const writable = collections.filter((entry) => entry.level === "write");
      if (writable.length === 0) {
        statusEl.append(
          h("p", { class: "muted" }, "No writable collections to move to."),
        );
        return;
      }
      for (const entry of writable) {
        const option = document.createElement("option");
        option.value = entry.name;
        option.textContent = entry.name;
        destSelect.append(option);
      }
      destSelect.disabled = false;
      for (const radio of radios) radio.disabled = false;
      syncConfirm();
    } catch (error) {
      statusEl.append(errorBanner(describeError(error)));
    }
  })();
}
