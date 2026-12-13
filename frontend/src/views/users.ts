// Users (admin only): directory table, create form, disable/enable
// toggles, and inline password resets. The server enforces admin
// authorization and every field bound; the checks here are cosmetic
// only (they mirror the CLI/server bounds for fast feedback, never
// as a substitute). Names and metadata render as text nodes.

import { describeError, type AdminUserDto } from "../api.js";
import type { ViewCtx } from "../view.js";
import { clear, emptyState, errorBanner, h, infoBanner, loading } from "../ui.js";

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
  input.setAttribute("aria-label", label);
  return input;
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

  const createUser = field("new-username", "text", "New username", "off");
  createUser.maxLength = USERNAME_MAX;
  createUser.placeholder = "Username (1-64 chars)";
  const createPass = field("new-password", "password", "New password", "new-password");
  createPass.minLength = PASSWORD_MIN;
  createPass.maxLength = PASSWORD_MAX;
  createPass.placeholder = "Password (12-64 chars)";
  const createName = document.createElement("input");
  createName.type = "text";
  createName.name = "new-display-name";
  createName.placeholder = "Display name (optional)";
  createName.setAttribute("aria-label", "New display name");
  const createAdmin = document.createElement("input");
  createAdmin.type = "checkbox";
  createAdmin.setAttribute("aria-label", "Admin");
  const createButton = h("button", { type: "submit", class: "btn btn-primary" }, "Create user") as HTMLButtonElement;
  const createForm = h(
    "form",
    { class: "inline-form card", method: "post" },
    createUser,
    createPass,
    createName,
    h("label", { class: "check" }, createAdmin, " Admin"),
    createButton,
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

  const paint = (rows: AdminUserDto[]): void => {
    clear(tbody);
    if (rows.length === 0) {
      tbody.append(h("tr", {}, h("td", {}, emptyState("No users yet."))));
      return;
    }
    for (const user of rows) {
      const toggle = h(
        "button",
        { type: "button", class: "btn" },
        user.disabled ? "Enable" : "Disable",
      ) as HTMLButtonElement;
      toggle.addEventListener("click", () => {
        void (async () => {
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

      const fresh = field("reset-password", "password", `New password for ${user.username}`, "new-password");
      fresh.minLength = PASSWORD_MIN;
      fresh.maxLength = PASSWORD_MAX;
      fresh.placeholder = "New password…";
      const resetButton = h("button", { type: "submit", class: "btn" }, "Reset password") as HTMLButtonElement;
      const resetForm = h("form", { class: "inline-form", method: "post" }, fresh, resetButton);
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

      const actions = h("div", { class: "user-actions" }, toggle, resetForm);
      tbody.append(
        h(
          "tr",
          {},
          h("td", {}, user.username),
          h("td", {}, user.display_name ?? "—"),
          h("td", {}, user.role),
          h("td", {}, user.disabled ? "disabled" : "active"),
          h("td", {}, user.created),
          h("td", {}, actions),
        ),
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
  host.append(head(), status, createForm, table);
}
