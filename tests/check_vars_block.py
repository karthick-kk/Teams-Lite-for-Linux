#!/usr/bin/env python3
"""Validate the CSS variable override block emitted by src/theme.cc.

The block is built by a hand-rolled CSS parser, and the failure mode is silent:
corrupted output produces valid-looking JS that simply never applies. This check
asserts the block is well-formed CSS with only custom-property declarations.

Usage: check_vars_block.py <hook.js>
"""
import re
import sys


def main(path: str) -> int:
    js = open(path, encoding="utf-8", errors="replace").read()

    m = re.search(r"var varsCss='((?:[^'\\]|\\.)*)'", js)
    if not m:
        print("  FAIL varsCss block not found in hook.js")
        return 1

    block = m.group(1)
    brace = block.find("{")
    if brace < 0:
        print("  FAIL varsCss block has no declaration body")
        return 1

    selector, body = block[:brace], block[brace + 1:]
    if not body.rstrip().endswith("}"):
        print("  FAIL varsCss block is not closed")
        return 1

    declarations = body.rstrip()[:-1]
    if not declarations.strip():
        print("  FAIL varsCss block has no declarations")
        return 1

    problems = []

    # Selector text leaking in (e.g. [style*="var(--colorBrandForeground"])
    # means the parser matched inside a rule instead of at a declaration.
    if "[style" in selector or '"' in selector and "[class*=" not in selector:
        problems.append(f"selector looks contaminated: {selector[:70]}")

    for decl in declarations.split(";"):
        decl = decl.strip()
        if not decl:
            continue
        if not re.fullmatch(r"--[A-Za-z0-9_-]+:[^;{}]+", decl):
            problems.append(f"malformed declaration: {decl[:70]}")

    if "--colorBrandBackground:" not in declarations:
        problems.append("brand background variable missing")

    if problems:
        for p in problems:
            print(f"  FAIL {p}")
        return 1

    count = len([d for d in declarations.split(";") if d.strip()])
    print(f"  PASS variable override block well-formed ({count} declarations)")
    return 0


if __name__ == "__main__":
    if len(sys.argv) != 2:
        print(f"usage: {sys.argv[0]} <hook.js>", file=sys.stderr)
        sys.exit(2)
    sys.exit(main(sys.argv[1]))
