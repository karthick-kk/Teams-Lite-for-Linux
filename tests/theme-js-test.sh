#!/bin/bash
# Regression tests for the theme injection JavaScript in src/theme.cc.
#
# Guards against:
#   - generated JS with syntax errors (stray // comments, unescaped quotes)
#   - CSS custom properties parsed out of selectors instead of declarations
#   - theme not applying to DOM added after page load (the persistence bug)
#
# Requires: node (syntax check), and npm of jsdom for the behavioral tests.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

CXX="${CXX:-g++}"
echo "[test] building theme js dumper"
"$CXX" -std=c++20 -I"$ROOT/src" \
    "$ROOT/tests/theme-js-check.cc" "$ROOT/src/theme.cc" \
    -o "$WORK/dump"

status=0
for css in "$ROOT"/data/themes/*.css; do
    name="$(basename "$css" .css)"
    echo "[test] $name"

    out="$WORK/$name"
    mkdir -p "$out"
    "$WORK/dump" "$css" "$out"

    if ! node --check "$out/hook.js"; then
        echo "  FAIL hook.js has a syntax error"
        status=1
    fi
    if ! node --check "$out/inject.js"; then
        echo "  FAIL inject.js has a syntax error"
        status=1
    fi

    # The override block must be well-formed CSS: real custom-property
    # declarations, with no selector text leaking in from the parser.
    if ! python3 -I "$ROOT/tests/check_vars_block.py" "$out/hook.js"; then
        status=1
    fi

    # Continuously re-theming new DOM is what fixes the persistence bug.
    if ! grep -q 'MutationObserver' "$out/hook.js"; then
        echo "  FAIL no MutationObserver in hook.js"
        status=1
    fi
    if ! grep -q 'replaceSync' "$out/hook.js"; then
        echo "  FAIL no replaceSync hook in hook.js"
        status=1
    fi
    # The old bug: scanner stopped after a fixed number of passes.
    if grep -q 'scanCount' "$out/hook.js"; then
        echo "  FAIL fixed-count scanner is back (theme drifts back to stock)"
        status=1
    fi
done

echo "[test] behavioral DOM test"
if node -e 'require("jsdom")' 2>/dev/null; then
    # Behavioral checks assert Yaru Dark's colors.
    ( cd "$ROOT" && node tests/theme-dom-test.js "$WORK/yaru-dark" )
else
    echo "  SKIP jsdom not installed (npm i -D jsdom)"
fi

echo
if [ "$status" -eq 0 ]; then
    echo "[test] theme JS checks passed"
else
    echo "[test] theme JS checks FAILED"
fi
exit "$status"
