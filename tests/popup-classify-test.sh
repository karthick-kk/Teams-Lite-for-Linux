#!/bin/bash
# Regression test for popup classification (OnBeforePopup).
#
# Guards the bug where the Document Picture-in-Picture compact meeting window
# (disposition CEF_WOD_NEW_PICTURE_IN_PICTURE, URL about:blank) was treated as
# an external link, handed to xdg-open, and cancelled — so navigating away from
# an active Teams meeting made the meeting view vanish while call audio kept
# playing.
#
# Standalone: no CEF linkage, just the pure logic in src/popup_classify.h.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

CXX="${CXX:-g++}"
echo "[test] building popup classifier"
"$CXX" -std=c++20 -I"$ROOT/src" \
    "$ROOT/tests/popup-classify-test.cc" \
    -o "$WORK/popup-classify-test"

"$WORK/popup-classify-test"
