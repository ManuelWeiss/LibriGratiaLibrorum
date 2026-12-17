// Users (admin only): directory table, create form, disable/enable
// toggles, inline password resets, and per-row expandable session
// lists with per-prefix revoke. The server enforces admin
// authorization and every field bound; the checks here are cosmetic
// only (they mirror the CLI/server bounds for fast feedback, never
// as a substitute). Names and metadata render as text nodes.

import { describeError, type AdminUserDto } from "../api.js";
import type { AdminSessionDto } from "../api_client.js";
import type { ViewCtx } from "../view.js";
import { badge, clear, emptyState, errorBanner, h, infoBanner, loading, relativeTime } from "../ui.js";

const USERNAME_MAX = 64;
const PASSWORD_MIN = 12;
const PASSWORD_MAX = 64;

function usernameOk(value: string): boolean {
  const n = [...value].length;
  return n >= 1 && n <= USERNAME_MAX;
}

function passwordOk(value: string): boolean {
  const n = [...value].length;
  return n >= PASSWORD_MIN && n <= PASSWORD_MAX;
}

function field(
  name: string,
  kind: string,
  label: string,
  autocomplete: HTMLInputElement["autocomplete"],
): HTMLInputElement {
  const input = document.createElement("input");
  input.type = kind;
  input.name = name;
  input.required = true;
  input.autocomplete = autocomplete;
  // The visible label comes from fieldRow; aria-label would override
  // the accessible name and break the association (Phase 4).
  input.setAttribute("aria-label", label);
  return input;
}

/** One stacked form row: the label sits above its control in a
 * `.field-row` cell of the form's `.field-grid` (see book.ts and
 * style.css). All admin forms use this — placeholders are hints,
 * never labels (DESIGN.md Components input). */
function fieldRow(label: string, controlId: string, control: HTMLElement): HTMLElement {
  control.id = controlId;
  return h(
    "div",
    { class: "field-row" },
    h("label", { class: "field-label", for: controlId }, label),
    control,
  );
}

export async function renderUsers(host: HTMLElement, ctx: ViewCtx): Promise<void> {
  const head = (): HTMLElement =>
    h("div", { class: "page-head" }, h("h1", {}, "Users"));
  clear(host);
  host.append(head(), loading("Loading users…"));
  let first: AdminUserDto[];
  try {
    first = await ctx.api.listUsers();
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

  const createUser = field("new-username", "text", "Username", "off");
  createUser.maxLength = USERNAME_MAX;
  createUser.placeholder = "Username (1-64 chars)";
  const createPass = field("new-password", "password", "Password", "new-password");
  createPass.minLength = PASSWORD_MIN;
  createPass.maxLength = PASSWORD_MAX;
  createPass.placeholder = "Password (12-64 chars)";
  const createName = document.createElement("input");
  createName.type = "text";
  createName.name = "new-display-name";
  createName.placeholder = "Display name (optional)";
  createName.setAttribute("aria-label", "Display name (optional)");
  const createAdmin = document.createElement("input");
  createAdmin.type = "checkbox";
  createAdmin.setAttribute("aria-label", "Admin");
  const createButton = h("button", { type: "submit", class: "btn btn-primary" }, "Create user") as HTMLButtonElement;
  const createForm = h(
    "form",
    { class: "field-grid card", method: "post" },
    h("h2", {}, "New user"),
    fieldRow("Username", "new-username", createUser),
    fieldRow("Password", "new-password", createPass),
    fieldRow("Display name (optional)", "new-display-name", createName),
    h("label", { class: "check" }, createAdmin, " Admin"),
    h("div", { class: "field-actions" }, createButton),
  );
  createForm.addEventListener("submit", (event) => {
    event.preventDefault();
    void (async () => {
      const username = createUser.value;
      const password = createPass.value;
      if (!usernameOk(username)) {
        say(errorBanner("Username must be 1-64 characters."));
        return;
      }
      if (!passwordOk(password)) {
        say(errorBanner(`Password must be ${PASSWORD_MIN}-${PASSWORD_MAX} characters.`));
        return;
      }
      createButton.disabled = true;
      try {
        const made = await ctx.api.createUser(
          username,
          password,
          createName.value.trim() === "" ? null : createName.value,
          createAdmin.checked,
        );
        createUser.value = "";
        createPass.value = "";
        createName.value = "";
        createAdmin.checked = false;
        say(infoBanner(`Created user "${made.username}".`));
        await reload();
      } catch (error) {
        say(errorBanner(describeError(error)));
      } finally {
        createButton.disabled = false;
      }
    })();
  });

  const table = h("table", { class: "table" });
  const tbody = h("tbody", {});
  table.append(
    h(
      "thead",
      {},
      h(
        "tr",
        {},
        h("th", {}, "Username"),
        h("th", {}, "Display name"),
        h("th", {}, "Role"),
        h("th", {}, "Status"),
        h("th", {}, "Created"),
        h("th", {}, "Actions"),
      ),
    ),
    tbody,
  );

  const meUsername = ctx.auth.user?.username ?? null;

  const paint = (rows: AdminUserDto[]): void => {
    clear(tbody);
    if (rows.length === 0) {
      tbody.append(h("tr", {}, h("td", {}, emptyState("No users yet."))));
      return;
    }
    for (const user of rows) {
      // The admin's own row gets no Disable button (the server still
      // enforces cannot_disable_self with 422; this is cosmetic). An
      // Enable button on a disabled self row is still offered.
      const isSelf = meUsername !== null && user.username === meUsername;
      let toggle: HTMLButtonElement | null = null;
      if (!isSelf || user.disabled) {
        toggle = h(
          "button",
          { type: "button", class: "btn" },
          user.disabled ? "Enable" : "Disable",
        ) as HTMLButtonElement;
        toggle.addEventListener("click", () => {
          void (async () => {
            if (toggle === null) return;
            toggle.disabled = true;
            try {
              const next = !user.disabled;
              const saved = await ctx.api.setUserDisabled(user.username, next);
              say(
                infoBanner(
                  next
                    ? `Disabled user "${saved.username}".`
                    : `Enabled user "${saved.username}".`,
                ),
              );
              await reload();
            } catch (error) {
              say(errorBanner(describeError(error)));
              toggle.disabled = false;
            }
          })();
        });
      }

      // Per-row expandable session list: count, user_agent, expiries,
      // and a Revoke button per prefix. Revoking refreshes the list.
      const sessionsPanel = h("div", { class: "sessions-panel" });
      const sessionsRow = h("tr", {}, h("td", { colspan: "6" }, sessionsPanel));
      sessionsRow.hidden = true;
      const sessionsToggle = h("button", { type: "button", class: "btn" }, "Sessions") as HTMLButtonElement;
      let sessionsOpen = false;
      let sessionsLoaded = false;
      let sessionCount: number | null = null;
      const syncSessionsToggle = (): void => {
        sessionsToggle.textContent = sessionsOpen
          ? "Hide sessions"
          : sessionCount === null
            ? "Sessions"
            : `Sessions (${sessionCount})`;
      };
      const paintSessions = (items: AdminSessionDto[]): void => {
        clear(sessionsPanel);
        sessionCount = items.length;
        syncSessionsToggle();
        if (items.length === 0) {
          sessionsPanel.append(h("p", {}, "No active sessions."));
          return;
        }
        sessionsPanel.append(h("p", {}, `Sessions (${items.length}):`));
        const list = h("div", { class: "session-list" });
        // Sessions are identified to the admin by device + expiry,
        // never by the raw token prefix (DESIGN.md: no raw values).
        // The prefix is still the revoke key internally.
        items.forEach((session, index) => {
          const children: Array<string | HTMLElement> = [
            h("span", {}, `Session ${index + 1}`),
            h("span", {}, session.user_agent ?? "Unknown device"),
            h("span", {}, `expires ${session.expires_at}`),
            h(
              "span",
              {},
              session.absolute_expires_at === null ? "no absolute expiry" : `absolute ${session.absolute_expires_at}`,
            ),
          ];
          if (session.prefix !== null && session.prefix !== "") {
            const prefix = session.prefix;
            const revoke = h("button", { type: "button", class: "btn" }, "Revoke") as HTMLButtonElement;
            revoke.addEventListener("click", () => {
              void (async () => {
                revoke.disabled = true;
                try {
                  await ctx.api.revokeUserSession(user.username, prefix);
                  say(infoBanner(`Revoked a session for "${user.username}".`));
                  paintSessions(await ctx.api.listUserSessions(user.username));
                } catch (error) {
                  say(errorBanner(describeError(error)));
                  revoke.disabled = false;
                }
              })();
            });
            children.push(revoke);
          }
          list.append(h("div", { class: "session-item" }, ...children));
        });
        sessionsPanel.append(list);
      };
      const loadSessions = async (): Promise<void> => {
        try {
          paintSessions(await ctx.api.listUserSessions(user.username));
          sessionsLoaded = true;
        } catch (error) {
          say(errorBanner(describeError(error)));
        }
      };
      sessionsToggle.addEventListener("click", () => {
        sessionsOpen = !sessionsOpen;
        sessionsRow.hidden = !sessionsOpen;
        syncSessionsToggle();
        if (sessionsOpen && !sessionsLoaded) void loadSessions();
      });

      const fresh = field("reset-password", "password", `New password for ${user.username}`, "new-password");
      fresh.minLength = PASSWORD_MIN;
      fresh.maxLength = PASSWORD_MAX;
      fresh.placeholder = "New password…";
      const resetButton = h("button", { type: "submit", class: "btn" }, "Reset password") as HTMLButtonElement;
      // The reset form hides behind a toggle so the Actions cell is
      // two controls (Disable, Sessions), not three (Phase 4).
      const resetToggle = h("button", { type: "button", class: "btn", "aria-expanded": "false", "aria-controls": `reset-${user.username}` }, "Reset password") as HTMLButtonElement;
      const resetForm = h(
        "form",
        { class: "inline-form", method: "post", id: `reset-${user.username}`, hidden: "" },
        fresh,
        resetButton,
      );
      resetToggle.addEventListener("click", () => {
        const open = resetForm.hidden;
        resetForm.hidden = !open;
        resetToggle.setAttribute("aria-expanded", String(open));
        if (open) fresh.focus();
      });
      resetForm.addEventListener("submit", (event) => {
        event.preventDefault();
        void (async () => {
          if (!passwordOk(fresh.value)) {
            say(errorBanner(`Password must be ${PASSWORD_MIN}-${PASSWORD_MAX} characters.`));
            return;
          }
          resetButton.disabled = true;
          try {
            await ctx.api.resetUserPassword(user.username, fresh.value);
            fresh.value = "";
            say(infoBanner(`Password updated for "${user.username}".`));
          } catch (error) {
            say(errorBanner(describeError(error)));
          } finally {
            resetButton.disabled = false;
          }
        })();
      });

      const actions = h("div", { class: "user-actions" }, toggle, sessionsToggle, resetToggle, resetForm);
      tbody.append(
        h(
          "tr",
          {},
          h("td", {}, user.username),
          h("td", {}, user.display_name ?? "—"),
          h("td", {}, user.role === "admin" ? badge("running", "Admin") : badge("queued", "User")),
          h("td", {}, user.disabled ? badge("failed", "Disabled") : badge("done", "Active")),
          h("td", {}, relativeTime(user.created)),
          h("td", {}, actions),
        ),
        sessionsRow,
      );
    }
  };

  const reload = async (): Promise<void> => {
    try {
      paint(await ctx.api.listUsers());
    } catch (error) {
      say(errorBanner(describeError(error)));
    }
  };

  paint(first);
  host.append(head(), status, createForm, h("div", { class: "table-scroll" }, table));
}
