# syntax=docker/dockerfile:1

# ---------- Build stage ----------
FROM rust:1-alpine@sha256:8d0e82abfdf9a38071e07cabc5afba4ddbe077631a80e4e742a760c38beadc33 AS builder
WORKDIR /build

# curl is used by utoipa-swagger-ui to download its UI assets at build time.
# The `openssl` crate (pulled in transitively by rust-s3) is built with its
# `vendored` feature, so perl + make compile a static OpenSSL into the fully
# static musl binary (Alpine's openssl-dev only ships shared libraries).
RUN apk add --no-cache curl make musl-dev perl pkgconf

# Cache dependencies by compiling a minimal stub first, so the real build
# only recompiles the crate itself.
#
# The stub references nothing, so cargo's `unused_dependencies` manifest lint
# reports every dependency that only the real source uses — sixteen of them on
# v0.0.13 (arrow, chrono-tz, cron, csv, futures, include_dir, parquet,
# r2d2_postgres, refinery, rust-s3, tar, tower-http, tracing-subscriber, ureq,
# utoipa-swagger-ui, zip). That is an artefact of the warming stub, not a
# statement about the manifest: the real build below uses all of them, and the
# list is pure noise in the release log. Only the warm-up's own failure is
# worth surfacing, so its output is captured and printed only when it fails.
COPY Cargo.toml Cargo.lock ./
RUN mkdir src \
    && echo 'fn main() {}' > src/main.rs \
    && { cargo build --release --locked >/tmp/deps-warmup.log 2>&1 \
         || { cat /tmp/deps-warmup.log; exit 1; }; } \
    && rm -rf src /tmp/deps-warmup.log

# Build the real application.
# Docker COPY preserves the host files' original mtimes, which may be older than
# the stub build's Cargo fingerprint. Bump the mtimes so Cargo recompiles the
# crate (while still reusing the already-cached dependencies).
COPY src ./src
COPY migrations ./migrations
# The built-in station image is embedded into the binary at compile time.
COPY assets ./assets
RUN find src migrations assets -type f -exec touch {} + \
    && cargo build --release --locked

# ---------- Runtime stage ----------
FROM alpine:3.24@sha256:f59abe656b692d901e184be3445e084786602108599d2a51d229c0f5a48c71bf
# `curl` is required by the HEALTHCHECK below. The dedicated `app` account
# (uid/gid 1000) matches the Docker Compose bind mounts: `./tiles` is host-owned
# by the developer's uid 1000, so the basemap can be written without running the
# container as root.
RUN apk add --no-cache ca-certificates curl \
    && addgroup -g 1000 app \
    && adduser -u 1000 -G app -D -s /sbin/nologin app

WORKDIR /app
COPY --from=builder /build/target/release/bike_counter /usr/local/bin/bike_counter
COPY docker/entrypoint.sh /entrypoint.sh
RUN chmod +x /entrypoint.sh

# The app reads the bind-mounted config.toml and listens on 8080 (>1024); it
# only writes to the /data bind mount, so it never needs root.
USER app

EXPOSE 8080
ENTRYPOINT ["/entrypoint.sh"]

# The container is healthy only while the application reports itself ready,
# i.e. while PostgreSQL answers the readiness probe. Postgres only: provider
# reachability is informational and lives on /health/providers, so a slow city
# website can never flap this container or block the frontend start.
HEALTHCHECK --interval=30s --timeout=5s --start-period=10s --retries=3 \
  CMD curl --fail --silent http://localhost:8080/health/ready || exit 1
