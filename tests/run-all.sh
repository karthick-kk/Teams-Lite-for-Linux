#!/bin/bash
# Run all TFL regression tests. Exits non-zero if any test fails.
set -uo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
status=0

for t in "$ROOT"/tests/*-test.sh; do
    [ -x "$t" ] || [ -f "$t" ] || continue
    [ "$t" = "$ROOT/tests/run-all.sh" ] && continue
    echo "=== $(basename "$t") ==="
    if ! bash "$t"; then
        status=1
    fi
    echo
done

if [ "$status" -eq 0 ]; then
    echo "[test] all tests passed"
else
    echo "[test] FAILURES"
fi
exit "$status"
