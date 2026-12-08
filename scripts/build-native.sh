#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
npm ci
npm run typecheck
npm run build:native
cargo build --release --locked --manifest-path native/research-server/Cargo.toml
cargo build --release --locked --manifest-path native/factor-runtime/Cargo.toml
