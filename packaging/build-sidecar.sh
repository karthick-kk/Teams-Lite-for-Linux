#!/bin/bash
set -euo pipefail

# Build the tfl-recorder Rust sidecar.
# Usage: ./packaging/build-sidecar.sh [output-dir]
# Default output: build/ (next to the tfl binary)

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PROJECT_ROOT="$(dirname "$SCRIPT_DIR")"
OUTPUT_DIR="${1:-$PROJECT_ROOT/build}"
# Resolve relative output dirs against the caller's cwd (script cd's later)
if [ ! -d "$OUTPUT_DIR" ]; then
  mkdir -p "$OUTPUT_DIR"
fi
OUTPUT_DIR="$(cd "$OUTPUT_DIR" && pwd)"

echo "[sidecar] Building tfl-recorder in $PROJECT_ROOT/src-sidecar"

cd "$PROJECT_ROOT/src-sidecar"
cargo build --release --locked

# Copy binary to output dir
mkdir -p "$OUTPUT_DIR"
cp target/release/tfl-recorder "$OUTPUT_DIR/tfl-recorder"

echo "[sidecar] Binary at $OUTPUT_DIR/tfl-recorder"
