#!/usr/bin/env node
// Playwright webServer boot: seed a scratch instance the lgl-e2e way,
// then serve it. Stdlib only — no dependencies.
//
// Sequence (mirrors .opencode/skills/lgl-e2e/SKILL.md):
//   1. Fresh scratch dirs under os.tmpdir() (data + two collection roots).
//   2. EPUBs via scripts/make-epub.py (repo's parseable-EPUB writer).
//   3. Users via `lgl user add` (alice admin, bob), collections via
//      `lgl collection-add` (both managed), bob granted read on e2e-main.
//   4. `lgl scan --enqueue e2e-main` + `lgl worker run --until-idle` so
//      the Jobs view has a finished `scan_collection` job before the
//      server starts (the server worker would otherwise need a 5s
//      poll to drain it — seeding drains it synchronously instead).
//   5. Spawn `lgl-server --config <scratch>/config.toml` and wait for
//      `/healthz`. Stay alive until Playwright SIGTERMs us, then kill
//      the server and remove scratch (unless E2E_KEEP_DATA=1).
//
// Env: E2E_PORT (default 18123). data_dir is always a fresh mkdtemp.

import { execFileSync, spawn } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(here, "../..");
const lglBin = path.join(repoRoot, "target/debug/lgl");
const serverBin = path.join(repoRoot, "target/debug/lgl-server");
const makeEpub = path.join(repoRoot, "scripts/make-epub.py");

const PORT = process.env.E2E_PORT ?? "18123";
if (!/^\d+$/.test(PORT)) {
  console.error(`[e2e-boot] E2E_PORT must be numeric, got ${JSON.stringify(PORT)}`);
  process.exit(1);
}

function fail(message) {
  console.error(`[e2e-boot] ${message}`);
  process.exit(1);
}

function need(file, hint) {
  if (!fs.existsSync(file)) {
    fail(`missing ${file} — ${hint}`);
  }
}

need(lglBin, "run `cargo build -p lgl-server -p lgl-cli` from the repo root, or `npm run test:e2e` in frontend/");
need(serverBin, "run `cargo build -p lgl-server -p lgl-cli` from the repo root, or `npm run test:e2e` in frontend/");
need(makeEpub, "scripts/make-epub.py must exist (repo root)");
need(path.join(repoRoot, "frontend/dist/index.html"), "run `npm run build` in frontend/ then `cargo build -p lgl-server` so the embedded SPA is current");

// --- Scratch layout --------------------------------------------------------
let tmpRoot;
try {
  tmpRoot = fs.mkdtempSync(path.join(os.tmpdir(), "lgl-e2e-"));
} catch (error) {
  fail(`mkdtemp failed: ${error.message}`);
}
const dataDir = path.join(tmpRoot, "data");
const libMain = path.join(tmpRoot, "lib-main");
const libDst = path.join(tmpRoot, "lib-dst");
const watchedDir = path.join(tmpRoot, "watched");
for (const dir of [dataDir, libMain, libDst, watchedDir]) {
  fs.mkdirSync(dir, { recursive: true });
}
console.log(`[e2e-boot] tmpRoot=${tmpRoot}`);
console.log(`[e2e-boot] data_dir=${dataDir} lib-main=${libMain} lib-dst=${libDst} watched=${watchedDir}`);
// Handshake for the uploads spec: it imports via the API (needs
// the multipart path) and via the watched drop folder (needs to
// write into `watchedDir` from the spec process). Both read this
// file to learn the scratch root; it is removed with cleanup.
fs.writeFileSync(path.join(os.tmpdir(), "lgl-e2e-tmproot"), tmpRoot);

function runLgl(args, input) {
  const opts = { stdio: ["pipe", "inherit", "inherit"] };
  if (input !== undefined) opts.input = input;
  execFileSync(lglBin, ["--data-dir", dataDir, ...args], opts);
}

// --- EPUBs -----------------------------------------------------------------
const books = [
  ["bulk-alpha.epub", "Bulk Alpha E2E", "E2E Bulk Author", "alpha-marker"],
  ["bulk-beta.epub", "Bulk Beta E2E", "E2E Bulk Author", "beta-marker"],
  ["move-target.epub", "Move Target E2E", "E2E Move Author", "move-marker"],
  ["shelf-target.epub", "Shelf Target E2E", "E2E Shelf Author", "shelf-marker"],
  ["provider-target.epub", "Provider Target E2E", "E2E Provider Author", "provider-marker"],
];
for (const [file, title, creator, marker] of books) {
  execFileSync("python3", [makeEpub, path.join(libMain, file), title, creator, marker], {
    stdio: "inherit",
  });
}

// --- Users, collections, sharing (lgl-e2e pattern) -------------------------
runLgl(["user", "add", "alice", "--admin", "--password-stdin"], "alicepw12345");
runLgl(["user", "add", "bob", "--password-stdin"], "bobpw1234567");
runLgl(["collection-add", libMain, "--name", "e2e-main", "--mode", "managed"]);
runLgl(["collection-add", libDst, "--name", "e2e-dst", "--mode", "managed"]);
runLgl(["share", "add", "--collection", "e2e-main", "--user", "bob", "--level", "read"]);

// Finished scan job via enqueue + synchronous worker drain.
runLgl(["scan", "--enqueue", "e2e-main"]);
runLgl(["worker", "run", "--until-idle", "--kinds", "scan_collection"]);
console.log("[e2e-boot] seeded: alice(admin)/bob, e2e-main(managed, scanned), e2e-dst(managed, empty)");

// --- Server ----------------------------------------------------------------
// Isolated reader origin (slice 2): the app is `127.0.0.1:PORT`,
// the reader is `localhost:PORT` — different host strings, so a
// different browser origin with no shared cookies on the same
// loopback listener (Host-header routing, see
// `crates/server/src/reader_origin.rs`). `base_url` pins the
// reader's `frame-ancestors` to the app origin.
const configPath = path.join(tmpRoot, "config.toml");
fs.writeFileSync(
  configPath,
  `bind_addr = "127.0.0.1:${PORT}"\ndata_dir = "${dataDir}"\nbase_url = "http://127.0.0.1:${PORT}"\nreader_base_url = "http://localhost:${PORT}"\nuploads_collection = "e2e-main"\nwatched_dir = "${watchedDir}"\nwatched_poll_secs = 2\n`,
);
console.log(`[e2e-boot] uploads_collection=e2e-main watched_dir=${watchedDir} poll=2s`);

let shuttingDown = false;
const child = spawn(serverBin, ["--config", configPath], {
  stdio: ["ignore", "pipe", "pipe"],
});
child.stdout.pipe(process.stdout);
child.stderr.pipe(process.stderr);
child.on("error", (error) => {
  console.error(`[e2e-boot] failed to spawn server: ${error.message}`);
  process.exit(1);
});
child.on("exit", (code, signal) => {
  console.log(`[e2e-boot] server exited code=${code} signal=${signal}`);
  if (!shuttingDown) process.exit(code ?? 1);
});

function shutdown() {
  if (shuttingDown) return;
  shuttingDown = true;
  console.log("[e2e-boot] shutting down");
  child.kill("SIGTERM");
  setTimeout(() => {
    child.kill("SIGKILL");
    cleanup();
    process.exit(0);
  }, 5000).unref();
  child.once("exit", () => {
    cleanup();
    process.exit(0);
  });
}
function cleanup() {
  fs.rmSync(path.join(os.tmpdir(), "lgl-e2e-tmproot"), { force: true });
  if (process.env.E2E_KEEP_DATA === "1") {
    console.log(`[e2e-boot] keeping data at ${tmpRoot}`);
    return;
  }
  fs.rmSync(tmpRoot, { recursive: true, force: true });
  console.log(`[e2e-boot] removed ${tmpRoot}`);
}
process.on("SIGTERM", shutdown);
process.on("SIGINT", shutdown);

// Wait for /healthz (up to ~60s: server start is ~1s, seeding is done).
const healthUrl = `http://127.0.0.1:${PORT}/healthz`;
let ready = false;
for (let i = 0; i < 120; i += 1) {
  if (child.exitCode !== null) break;
  try {
    const res = await fetch(healthUrl);
    if (res.ok) {
      ready = true;
      break;
    }
  } catch {
    // Not up yet.
  }
  await new Promise((resolve) => setTimeout(resolve, 500));
}
if (!ready) {
  console.error(`[e2e-boot] server did not become healthy at ${healthUrl}`);
  child.kill("SIGKILL");
  process.exit(1);
}
console.log(`[e2e-boot] ready at http://127.0.0.1:${PORT}/ (healthz ok)`);

// Stay alive as long as the server lives (Playwright owns our lifetime).
await new Promise(() => {});
