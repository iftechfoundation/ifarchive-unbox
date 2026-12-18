#!/bin/sh

cd "$(dirname "$0")/"

mkdir -p ../data
rm -f ../data/archive-etag.txt

cargo build --manifest-path ../app-rust/Cargo.toml --release
docker compose -f ../docker-compose.yml build --quiet

npx vitest run --hook-timeout=60000