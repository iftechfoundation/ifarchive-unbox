#!/bin/sh

cd "$(dirname "$0")/"

cargo build --manifest-path app-rust/Cargo.toml --release
docker compose up --build