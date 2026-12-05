#!/bin/sh

set -e

cd "$(dirname "$0")/"

mkdir -p ../data
cp options.json ../data/
docker compose -f ../docker-compose.yml up --build -d --quiet-build --wait

npx vitest run

docker compose -f ../docker-compose.yml down