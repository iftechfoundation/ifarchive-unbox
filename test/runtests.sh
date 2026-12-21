#!/bin/sh

set -e

cd "$(dirname "$0")/"

mkdir -p data

cargo build --manifest-path ../Cargo.toml --release
docker compose -f ../docker-compose.yml --profile test build --quiet

npx vitest run --fileParallelism=false --hook-timeout=60000