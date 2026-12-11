#!/bin/sh
# Container entrypoint: pass --config /data/config.toml when that file is
# present (bind-mounted as :ro), otherwise rely on LGL_ env + defaults.
set -eu
if [ -f /data/config.toml ]; then
  exec lgl-server --config /data/config.toml "$@"
fi
exec lgl-server "$@"
