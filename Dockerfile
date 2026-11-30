# syntax=docker/dockerfile:1.7
# SystemCircuit — Cloud-Agnostic Multi-Stage Container Image
#
# Stage 1: Rust release build of the `sc` CLI/server binary (`#![forbid(unsafe_code)]`)
# Stage 2: Node static build of the interactive `ui/` DAG explorer
# Stage 3: Minimal Debian-slim non-root runtime exposing port 8090
#
# Security defaults:
# - Runs as unprivileged user `systemcircuit` (UID/GID 10001).
# - Default CMD binds to loopback `127.0.0.1:8090` *inside the container*, so it is NOT
#   reachable through `docker run -p`. To reach it from the host, override the args, e.g.
#     docker run -p 127.0.0.1:8090:8090 -v "$PWD/keys.json:/etc/systemcircuit/api-keys/keys.json:ro" <image>
#       serve --bind 0.0.0.0:8090 --allow-non-loopback --auth bearer
#       --api-keys-file /etc/systemcircuit/api-keys/keys.json --store /data/runs
# - In Kubernetes / container orchestrators behind an authenticated ingress or
#   service mesh, override CMD args with a real auth provider (`bearer` or `oidc`), e.g.:
#     ["serve", "--bind", "0.0.0.0:8090", "--allow-non-loopback", "--auth", "bearer", "--api-keys-file", "/etc/systemcircuit/api-keys/keys.json", "--store", "/data/runs"]
#
# Default CARGO_FEATURES compile in every storage, auth, and event-bus backend the
# Helm chart can configure (S3/Azure Blob/GCS, OIDC, NATS, Kafka via pure-Rust
# rskafka, Event Hubs, Event Grid, SQS, Pub/Sub). Pass --build-arg
# CARGO_FEATURES="" for a minimal offline build.

# -----------------------------------------------------------------------------
# Stage 1: Rust release builder
# -----------------------------------------------------------------------------
# 1.94+: the locked aws-sdk-sqs / aws-smithy-* crates (feature `sqs`) require rustc 1.94.1.
FROM rust:1.100-bookworm AS rust-builder

ARG CARGO_FEATURES="cloud-storage,oidc,event-buses"

# `sqs` (aws-sdk) pulls aws-lc-rs/aws-lc-sys, which compiles C via the cc crate and
# can fall back to CMake. gcc/make/perl ship with rust:bookworm; add cmake + clang.
RUN apt-get update \
    && apt-get install -y --no-install-recommends cmake clang \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /build

# Copy workspace manifests and source crates
COPY Cargo.toml Cargo.lock* ./
COPY crates ./crates
COPY examples ./examples

# Build release `sc` binary (supports empty CARGO_FEATURES="" for minimal offline build)
RUN if [ -n "${CARGO_FEATURES}" ]; then \
      cargo build --release --locked --bin sc --features "${CARGO_FEATURES}"; \
    else \
      cargo build --release --locked --bin sc; \
    fi \
    && strip /build/target/release/sc

# -----------------------------------------------------------------------------
# Stage 2: UI static asset builder
# -----------------------------------------------------------------------------
FROM node:22-alpine AS ui-builder

WORKDIR /ui

COPY ui/package.json ui/package-lock.json* ./
RUN if [ -f package-lock.json ]; then npm ci; else npm install; fi

COPY ui/ ./
RUN npm run build

# -----------------------------------------------------------------------------
# Stage 3: Minimal non-root runtime
# -----------------------------------------------------------------------------
FROM debian:bookworm-slim AS runtime

RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates tzdata \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd --gid 10001 systemcircuit \
    && useradd --uid 10001 --gid 10001 --home-dir /data --shell /usr/sbin/nologin --create-home systemcircuit \
    && mkdir -p /data/runs /usr/share/systemcircuit/ui \
    && chown -R 10001:10001 /data /usr/share/systemcircuit

COPY --from=rust-builder --chown=10001:10001 /build/target/release/sc /usr/local/bin/sc
# Static UI bundle for ingress/side-car hosting (`sc serve` does not serve it).
COPY --from=ui-builder --chown=10001:10001 /ui/dist /usr/share/systemcircuit/ui

WORKDIR /data
USER 10001:10001

EXPOSE 8090

ENTRYPOINT ["/usr/local/bin/sc"]
CMD ["serve", "--bind", "127.0.0.1:8090", "--store", "/data/runs"]
