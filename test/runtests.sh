#!/bin/sh

cd "$(dirname "$0")/"

mkdir -p ../data

npx vitest run --fileParallelism=false --hook-timeout=60000