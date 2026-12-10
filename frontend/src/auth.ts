// In-memory session state only (plan §10.2: no localStorage tokens).
// The server cookie (HttpOnly) is the credential; this module caches
// the current user for rendering and re-fetches on every page load.

import type { Api, CurrentUser } from "./api.js";

export type SessionState =
  | { status: "loading" }
  | { status: "anonymous" }
  | { status: "authenticated"; user: CurrentUser };

export class AuthSession {
  private state: SessionState = { status: "loading" };
  private listeners = new Set<(state: SessionState) => void>();

  get current(): SessionState {
    return this.state;
  }

  get user(): CurrentUser | null {
    return this.state.status === "authenticated" ? this.state.user : null;
  }

  subscribe(fn: (state: SessionState) => void): () => void {
    this.listeners.add(fn);
    return () => {
      this.listeners.delete(fn);
    };
  }

  private set(state: SessionState): void {
    this.state = state;
    for (const fn of this.listeners) fn(state);
  }

  async refresh(api: Api): Promise<void> {
    try {
      const user = await api.me();
      this.set({ status: "authenticated", user });
    } catch {
      this.set({ status: "anonymous" });
    }
  }

  async login(api: Api, username: string, password: string): Promise<CurrentUser> {
    const user = await api.login(username, password);
    this.set({ status: "authenticated", user });
    return user;
  }

  async logout(api: Api): Promise<void> {
    try {
      await api.logout();
    } catch {
      // Even if the server already forgot us, clear the local view.
    }
    this.set({ status: "anonymous" });
  }

  markAnonymous(): void {
    if (this.state.status !== "anonymous") this.set({ status: "anonymous" });
  }
}
