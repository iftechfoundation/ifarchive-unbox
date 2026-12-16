#!/bin/sh

cd "$(dirname "$0")/"

mkdir -p ../data

docker compose -f ../docker-compose.yml build --quiet

npx vitest run --fileParallelism=false --hook-timeout=60000