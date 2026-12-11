# LibrisGratiaLibris backend image.
#
# Multi-stage: Rust build -> minimal debian-slim runtime with the two
# backend binaries only (libris, libris-server).
#
# Base-image choice: debian-slim (glibc), not alpine/musl. The workspace
# targets glibc in CI/dev and sqlx links SQLite; a musl static build would
# need a separate target + vendored-link verification for zero size win at
# this stage. Debian slim gives full parity with the tested environment.
#
# Frontend (SPA) slot: the SPA lands separately. When it does, add a build
# stage that produces static assets, e.g.
#
#   # --- frontend (future, SPA lands separately) ---
#   FROM node:22-bookworm-slim AS frontend
#   WORKDIR /src
#   COPY frontend/ /src/
#   RUN npm ci && npm run build
#
# and a copy into the runtime stage, e.g.
#
#   COPY --from=frontend /src/dist /srv/frontend
#
# The image builds and runs fully WITHOUT it: no stage below requires
# frontend/. The server exposes only the Rust API until the SPA slice lands.

# ---- stage 1: build ----
FROM rust:1-bookworm AS builder
WORKDIR /src
# Manifests + sources. --locked keeps the build on Cargo.lock (matches CI).
COPY Cargo.toml Cargo.lock ./
COPY crates/ ./crates/
RUN cargo build --release --locked

# ---- stage 2: runtime ----
FROM debian:bookworm-slim
RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates curl \
 && rm -rf /var/lib/apt/lists/* \
 && groupadd --system libris \
 && useradd --system --no-create-home --uid 10001 --gid libris libris \
 && mkdir -p /data && chown libris:libris /data

COPY --from=builder /src/target/release/libris /usr/local/bin/libris
COPY --from=builder /src/target/release/libris-server /usr/local/bin/libris-server
COPY docker-entrypoint.sh /usr/local/bin/docker-entrypoint.sh

ENV LIBRIS_DATA_DIR=/data \
    LIBRIS_BIND_ADDR=127.0.0.1:8080 \
    RUST_LOG=info

RUN chmod +x /usr/local/bin/docker-entrypoint.sh \
 && libris-server --check-config

# /data: db.sqlite, cache/ (disposable), optional config.toml. Collections
# are mounted separately (readonly: see docker-compose.example.yml).
VOLUME ["/data"]
EXPOSE 8080

USER libris
ENTRYPOINT ["/usr/local/bin/docker-entrypoint.sh"]
# Default bind stays loopback; port publishing is the operator's choice.
HEALTHCHECK --interval=30s --timeout=5s --start-period=10s --retries=3 \
  CMD curl -fsS http://127.0.0.1:8080/healthz || exit 1
