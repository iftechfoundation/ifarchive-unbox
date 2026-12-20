# syntax=docker/dockerfile:1

# Multi stage Rust build with cargo-chef and sccache
# Based on https://depot.dev/blog/rust-dockerfile-best-practices

# FROM lukemathwalker/cargo-chef:latest-rust-1.100-slim-trixie as base
# WORKDIR /app
# #RUN cargo install cargo-chef sccache
# RUN apt-get update && \
#     apt-get install -y --no-install-recommends sccache && \
#     rm -rf /var/lib/apt/lists/*
# ENV RUSTC_WRAPPER=sccache SCCACHE_DIR=/sccache

# FROM base AS planner
# COPY . .
# RUN --mount=type=cache,target=/usr/local/cargo/registry \
#     --mount=type=cache,target=$SCCACHE_DIR,sharing=locked \
#     cargo chef prepare --recipe-path recipe.json

# FROM base AS builder
# COPY --from=planner /app/recipe.json recipe.json
# RUN --mount=type=cache,target=/usr/local/cargo/registry \
#     --mount=type=cache,target=$SCCACHE_DIR,sharing=locked \
#     cargo chef cook --release --recipe-path recipe.json
# COPY . .
# RUN --mount=type=cache,target=/usr/local/cargo/registry \
#     --mount=type=cache,target=$SCCACHE_DIR,sharing=locked \
#     cargo build --release

FROM debian:trixie-slim AS runtime
WORKDIR /home
RUN apt-get update && \
    apt-get install -y --no-install-recommends ca-certificates curl && \
    rm -rf /var/lib/apt/lists/*
#COPY --from=builder /app/target/release/ifarchive-unbox /usr/local/bin
COPY ../target/release/ifarchive-unbox /usr/local/bin
ENTRYPOINT ["/usr/local/bin/ifarchive-unbox"]