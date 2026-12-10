import type { Api } from "./api.js";
import type { AuthSession } from "./auth.js";
import type { Router, RouteMatch } from "./router.js";

export interface ViewCtx {
  api: Api;
  auth: AuthSession;
  router: Router;
  match: RouteMatch;
}
