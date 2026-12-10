#!/usr/bin/env bash
# Backup/restore drill (plan §8.6) — seeds a small library, backs up, wipes,
# restores, and verifies convergence (reindex + rescan to zero).
#
# Runs against `libris` + `libris-server` on PATH (native or inside a
# container via --entrypoint). Env knobs (defaults shown):
#   LIBRIS_BIN=libris  LIBRIS_SERVER_BIN=libris-server
#   DATA_DIR=./drill-data  LIB_DIR=./drill-lib  BACKUP=./drill-backup.sqlite
#   BIND_ADDR=127.0.0.1:8080  USERNAME=admin  PASSWORD=…  PORT=8080
set -euo pipefail

LIBRIS_BIN="${LIBRIS_BIN:-libris}"
LIBRIS_SERVER_BIN="${LIBRIS_SERVER_BIN:-libris-server}"
DATA_DIR="${DATA_DIR:-./drill-data}"
LIB_DIR="${LIB_DIR:-./drill-lib}"
BACKUP="${BACKUP:-./drill-backup.sqlite}"
BIND_ADDR="${BIND_ADDR:-127.0.0.1:8080}"
USERNAME="${USERNAME:-drilladmin}"
PASSWORD="${PASSWORD:-drill-password-123}"
BASE_URL="http://127.0.0.1:${BIND_ADDR##*:}"

step() { echo "### $1"; }
fail() { echo "DRILL FAILED: $1" >&2; exit 1; }

step "0. clean sandbox (data + lib + backup)"
rm -rf "$DATA_DIR" "$LIB_DIR" "$BACKUP"
mkdir -p "$DATA_DIR" "$LIB_DIR/sub"

step "1. seed 3 small EPUBs (2 at root, 1 in sub/)"
for n in 1 2; do
  python3 scripts/make-epub.py "$LIB_DIR/book$n.epub" "Drill Book $n" "Drill Author" "marker-$n" >/dev/null
done
python3 scripts/make-epub.py "$LIB_DIR/sub/book3.epub" "Drill Book 3" "Drill Author" "marker-3" >/dev/null

step "2. register readonly collection + scan (expect added=3)"
OUT="$("$LIBRIS_BIN" --data-dir "$DATA_DIR" collection-add "$LIB_DIR" --name main --mode readonly)"
echo "$OUT"
OUT="$("$LIBRIS_BIN" --data-dir "$DATA_DIR" scan main)"
echo "$OUT"
grep -q "added=3" <<<"$OUT" || fail "first scan should add 3"

step "3. rescan converges to zero"
OUT="$("$LIBRIS_BIN" --data-dir "$DATA_DIR" scan main)"
echo "$OUT"
grep -q "added=0 updated=0 moved=0 restored=0 missing=0" <<<"$OUT" || fail "rescan not zero"

step "4. create admin user + start server"
echo "$PASSWORD" | "$LIBRIS_BIN" --data-dir "$DATA_DIR" user add "$USERNAME" --admin --password-stdin
LIBRIS_DATA_DIR="$DATA_DIR" LIBRIS_BIND_ADDR="$BIND_ADDR" "$LIBRIS_SERVER_BIN" >"$DATA_DIR/server.log" 2>&1 &
SRV_PID=$!
sleep 2
curl -fsS "$BASE_URL/healthz" || fail "/healthz not 200"
echo " /healthz OK"
curl -fsS "$BASE_URL/readyz" || fail "/readyz not 200"
echo " /readyz OK"

step "5. login + /me (session survives backup)"
curl -fsS -c "$DATA_DIR/cookies.txt" -H 'Content-Type: application/json' \
  -d "{\"username\":\"$USERNAME\",\"password\":\"$PASSWORD\"}" "$BASE_URL/api/v1/auth/login" >/dev/null
curl -fsS -b "$DATA_DIR/cookies.txt" "$BASE_URL/api/v1/auth/me"
echo ""

step "6. backup (checkpoint + copy), then wipe /data db files"
"$LIBRIS_BIN" --data-dir "$DATA_DIR" backup "$BACKUP"
kill -TERM "$SRV_PID" 2>/dev/null || true
wait "$SRV_PID" 2>/dev/null || true
ls -la "$BACKUP"
rm -f "$DATA_DIR/db.sqlite" "$DATA_DIR/db.sqlite-wal" "$DATA_DIR/db.sqlite-shm"
rm -rf "$DATA_DIR/cache"

step "7. restore + verify (reindex ok, rescan zeros, login intact)"
cp "$BACKUP" "$DATA_DIR/db.sqlite"
chmod 0600 "$DATA_DIR/db.sqlite"
"$LIBRIS_BIN" --data-dir "$DATA_DIR" reindex
OUT="$("$LIBRIS_BIN" --data-dir "$DATA_DIR" scan main)"
echo "$OUT"
grep -q "added=0 updated=0 moved=0 restored=0 missing=0" <<<"$OUT" || fail "post-restore rescan not zero"
"$LIBRIS_BIN" --data-dir "$DATA_DIR" user list
"$LIBRIS_BIN" --data-dir "$DATA_DIR" search "Drill Book" | head -4

step "8. server still boots on restored DB (/healthz + login)"
LIBRIS_DATA_DIR="$DATA_DIR" LIBRIS_BIND_ADDR="$BIND_ADDR" "$LIBRIS_SERVER_BIN" >"$DATA_DIR/server2.log" 2>&1 &
SRV_PID=$!
sleep 2
curl -fsS "$BASE_URL/healthz" || fail "/healthz after restore not 200"
curl -fsS -c "$DATA_DIR/cookies2.txt" -H 'Content-Type: application/json' \
  -d "{\"username\":\"$USERNAME\",\"password\":\"$PASSWORD\"}" "$BASE_URL/api/v1/auth/login" >/dev/null
curl -fsS -b "$DATA_DIR/cookies2.txt" "$BASE_URL/api/v1/auth/me"
echo ""
kill -TERM "$SRV_PID" 2>/dev/null || true
wait "$SRV_PID" 2>/dev/null || true
echo "DRILL GREEN"
