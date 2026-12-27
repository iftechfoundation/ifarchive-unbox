#!/bin/bash

set -e

cd "$(dirname "$0")/"

if [[ $1 == "test" ]]; then
    cargo build --release
    docker compose --profile test up --build
else
    cargo build --release -p ifarchive-unbox
    docker compose up --build
fi