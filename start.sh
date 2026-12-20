#!/bin/sh

cd "$(dirname "$0")/"

cargo build --release -p ifarchive-unbox
docker compose up --build