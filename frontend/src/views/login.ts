// Login (session cookie). On 401 the server cookie simply is not set;
// the message shown is the server's problem detail as plain text.

import { describeError, UnauthorizedError } from "../api.js";
import { safeNext } from "../router.js";
import type { ViewCtx } from "../view.js";
import { clear, errorBanner, h } from "../ui.js";

export async function renderLogin(host: HTMLElement, ctx: ViewCtx): Promise<void> {
  clear(host);
  if (ctx.auth.user) {
    ctx.router.navigate(safeNext(ctx.match.query["next"]));
    return;
  }

  const errorSlot = h("div", {});
  const username = document.createElement("input");
  username.name = "username";
  username.autocomplete = "username";
  username.required = true;
  username.type = "text";

  const password = document.createElement("input");
  password.name = "password";
  password.autocomplete = "current-password";
  password.required = true;
  password.type = "password";

  const brand = h(
    "div",
    { class: "login-hero" },
    h("img", {
      src: "/login-library.jpg",
      alt: "Grand library reading hall",
      class: "login-hero-img",
    }),
  );

  const form = h(
    "form",
    { class: "card form-card login-form", method: "post" },
    h("h1", { class: "login-title" }, "Libri gratia librorum"),
    h("h2", {}, "Log in"),
    h("label", { for: "login-username" }, "Username"),
    h("div", {}, username),
    h("label", { for: "login-password" }, "Password"),
    h("div", {}, password),
    h("button", { type: "submit", class: "btn btn-primary" }, "Log in"),
    errorSlot,
  );
  username.id = "login-username";
  password.id = "login-password";

  form.addEventListener("submit", (event) => {
    event.preventDefault();
    void (async () => {
      clear(errorSlot);
      try {
        await ctx.auth.login(ctx.api, username.value, password.value);
        ctx.router.navigate(safeNext(ctx.match.query["next"]));
      } catch (error) {
        if (error instanceof UnauthorizedError) {
          errorSlot.append(errorBanner("Invalid credentials."));
        } else {
          errorSlot.append(errorBanner(describeError(error)));
        }
      }
    })();
  });

  host.append(h("div", { class: "login-wrap" }, form, brand));
  username.focus();
}
