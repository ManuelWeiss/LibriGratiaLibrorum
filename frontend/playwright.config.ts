import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { defineConfig } from "@playwright/test";

// On this box, browsers load system libs + fonts from ~/.local/debroot
// (orchestrator-extracted .debs; see e2e/README.md). Auto-point the
// loader and fontconfig there when the debroot is present so a bare
// `npx playwright test` finds them; explicit exports win when set.
const debroot = path.join(os.homedir(), ".local/debroot");
if (fs.existsSync(path.join(debroot, "usr/lib/x86_64-linux-gnu/libglib-2.0.so.0"))) {
  const libs = path.join(debroot, "usr/lib/x86_64-linux-gnu");
  if (!process.env.LD_LIBRARY_PATH) process.env.LD_LIBRARY_PATH = libs;
  else if (!process.env.LD_LIBRARY_PATH.split(path.delimiter).includes(libs)) {
    process.env.LD_LIBRARY_PATH = `${libs}${path.delimiter}${process.env.LD_LIBRARY_PATH}`;
  }
}
if (process.env.FONTCONFIG_SYSROOT === undefined && fs.existsSync(path.join(debroot, "etc/fonts/fonts.conf"))) {
  process.env.FONTCONFIG_SYSROOT = debroot;
}

// Chromium only, headless shell. The `headless: true` default launches
// the `chromium-headless-shell` build when installed (Playwright
// 1.66 `browsers.json` pins chromium-headless-shell rev 1259, matching
// ~/.cache/ms-playwright on this box). `webServer` boots a fresh
// scratch server per run via e2e/boot.mjs (lgl-e2e seeding: CLI
// users/collections + enqueued scan drained before serve).
const port = process.env.E2E_PORT ?? "18123";
const baseURL = process.env.E2E_BASE_URL ?? `http://127.0.0.1:${port}`;

export default defineConfig({
  testDir: "./e2e",
  timeout: 90_000,
  expect: { timeout: 10_000 },
  // Shared scratch server with mutated state: serial execution, no
  // retries (a retry would hide a flake instead of fixing it).
  workers: 1,
  fullyParallel: false,
  retries: 0,
  reporter: "list",
  use: {
    baseURL,
    headless: true,
    screenshot: "only-on-failure",
    trace: "retain-on-failure",
  },
  projects: [{ name: "chromium", use: { browserName: "chromium" } }],
  webServer: {
    command: "node ./e2e/boot.mjs",
    url: `${baseURL}/healthz`,
    reuseExistingServer: false,
    timeout: 120_000,
    stdout: "pipe",
    stderr: "pipe",
  },
});
