# LibrisGratiaLibris backend + embedded SPA image.
#
# Multi-stage: frontend build -> Rust build -> minimal debian-slim
# runtime with the two backend binaries only (libris, libris-server).
# The SPA is embedded into `libris-server` at compile time via
# `rust-embed` over `frontend/dist` (see `crates/server/src/frontend.rs`
# and `crates/server/build.rs`): the frontend stage therefore runs
# BEFORE the Rust builder and hands it a real `dist/`, so
# `cargo build --release` embeds the built app, not the committed
# placeholder page. No runtime `/srv/frontend` copy is needed — the
# binary serves the SPA from its own embed (exact-match lookup, SPA
# fallback to `index.html`); a runtime copy would be dead files.
#
# Base-image choice: debian-slim (glibc), not alpine/musl. The workspace
# targets glibc in CI/dev and sqlx links SQLite; a musl static build would
# need a separate target + vendored-link verification for zero size win at
# this stage. Debian slim gives full parity with the tested environment.

# ---- stage 1: frontend ----
FROM node:22-bookworm-slim AS frontend
WORKDIR /src
# Install deps first so this layer caches unless the lockfile changes.
COPY frontend/package.json frontend/package-lock.json ./
RUN npm ci
COPY frontend/ ./
RUN npm run build

# ---- stage 2: build ----
FROM rust:1-bookworm AS builder
WORKDIR /src
# The real SPA bundle, built above, lands where `rust-embed` and
# `build.rs` look for it (`crates/server/../../frontend/dist`).
# This copy must stay before `cargo build` so the binary embeds the
# real app rather than the placeholder fallback.
COPY --from=frontend /src/dist ./frontend/dist
# Manifests + sources. --locked keeps the build on Cargo.lock (matches CI).
COPY Cargo.toml Cargo.lock ./
COPY crates/ ./crates/
RUN cargo build --release --locked

# ---- stage 3: runtime ----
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
