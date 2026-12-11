---
description: Run the backup/restore drill natively and (when Docker is available) inside the image; produce the transcript.
---

# libris-drill

`scripts/backup-restore-drill.sh` is the drill. It takes env knobs
(`DATA_DIR`, `LIB_DIR`, `BACKUP`, `BIND_ADDR`, `LIBRIS_BIN`,
`LIBRIS_SERVER_BIN`) and asserts every step itself (`set -euo
pipefail` + `fail`); a green run ends with `DRILL GREEN`.

## Native run (always)

```sh
cargo build -p libris-server -p libris-cli
PATH=$PWD/target/debug:$PATH DATA_DIR=/tmp/drill/data LIB_DIR=/tmp/drill/lib \
  BACKUP=/tmp/drill/backup.sqlite BIND_ADDR=127.0.0.1:18XXX \
  bash scripts/backup-restore-drill.sh
```

## Docker run (only if `docker ps` works)

```sh
docker build -t librisgratialibris:latest .
# drill inside the image via --entrypoint, or compose per docs/deployment.md
```

Assert: image builds, `/healthz` 200, drill transcript green,
`integrity_check: ok` after restore, rescan converges to zeros,
login works on the restored DB. Paste the transcript (tail 30 lines
minimum) in the final report and append it to
`docs/backup-restore.md` if the procedure changed.

## Rules

- Never hand-fetch registry manifests with curl to "simulate" a
  build. If the daemon is unavailable, stop and report it as the
  blocker — do not invent workarounds.
- The drill wipes its own sandbox dirs (`rm -rf $DATA_DIR $LIB_DIR`);
  never point it at a real library. Default ports: pick a fresh
  loopback port per run to avoid clashes.
