#!/bin/sh
# Container entrypoint: pass --config /data/config.toml when that file is
# present (bind-mounted as :ro), otherwise rely on LIBRIS_ env + defaults.
set -eu
if [ -f /data/config.toml ]; then
  exec libris-server --config /data/config.toml "$@"
fi
exec libris-server "$@"
