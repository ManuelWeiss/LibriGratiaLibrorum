---
description: Live two-user verification of server behavior with scripted curl (auth, isolation, SSE suppression).
---

# libris-e2e

Use for any task that changes runtime behavior. Build both binaries
first (`cargo build -p libris-server -p libris-cli`), then run ONE
scripted pass — no interactive probing.

## Setup (loopback, throwaway dirs)

```sh
B=./target/debug/libris
D=$(mktemp -d)/data
echo -n "alicepw12345" | $B --data-dir $D user add alice --admin --password-stdin
echo -n "bobpw1234567"  | $B --data-dir $D user add bob --password-stdin
# collections + sharing per your task, then scan
printf 'bind_addr = "127.0.0.1:18XXX"\ndata_dir = "%s"\n' "$D" > /tmp/e2e/config.toml
./target/debug/libris-server --config /tmp/e2e/config.toml &
```

Log in as both users, storing cookies in separate jars
(`curl -c ajar` / `-c bjar`, `-b` to reuse).

## What to assert (adapt to your task)

- Isolation: bob's list/feed contains ONLY his collections; cross-user
  object UUID → 404 with a body byte-identical to a random-UUID 404.
- Auth: unauthenticated → 401 `problem+json` (never redirect);
  login → `me` → logout → 401 round-trip; wrong-password and
  unknown-user failures byte-identical; rate limit trips after N rapid
  failures.
- Bearer: valid → 200; expired/revoked/out-of-scope → 401 identical
  to the cookie failure. `Authorization` header wins over cookie.
- Basic (OPDS only): allowed with TLS-terminated config, 401 without
  the LAN opt-in; REST routes never accept Basic.
- SSE (`GET /api/v1/events`): opens as `text/event-stream`; bob's
  stream carries only a heartbeat while alice's visible-only edit
  lands mid-stream (start `curl --max-time 25`, PATCH, compare).
- SPA (if touched): `/` serves the app, deep link serves index,
  `/api/*` stays `problem+json`, hashed assets have correct MIME.

Paste the full outputs in the final report. Kill the server when done.
