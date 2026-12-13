#!/usr/bin/env python3
"""Values evaluated into a page are serialised with serde_json, never formatted by hand.

Finds every format! in the two Rust cores whose text touches `window.`, which is how every script
Shiver evaluates in a page starts, and fails if a value it fills in is not:

- `json!(...)` or `theme_payload(...)` (a serde_json Value) written in place, or
- a name bound in the same file from `json!`, `serde_json::to_string` or `theme_payload`, or
- a constant compiled into the binary (CONSTANTS).

ponytail: a text scan, not a parser. A script built without `window.` in its format! string, or a
name bound twice in one file, gets past it; move to a typed eval helper if that ever bites.
"""

import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SOURCES = [ROOT / "desktop/src-tauri/src", ROOT / "mobile/src-tauri/src"]

# compiled in with include_str!, never data
CONSTANTS = {"BRIDGE_SOURCE"}

SERIALISED = r"(?:serde_json::)?(?:json!|to_string\(|theme_payload\()"


def macro_calls(text, name):
    """Yields (line, inner text) of each `name!(...)`, matching parentheses outside strings."""
    for match in re.finditer(rf"\b{name}!\(", text):
        depth, i, in_str = 1, match.end(), False
        while depth and i < len(text):
            c = text[i]
            if in_str:
                if c == "\\":
                    i += 1
                elif c == '"':
                    in_str = False
            elif c == '"':
                in_str = True
            elif c == "(":
                depth += 1
            elif c == ")":
                depth -= 1
            i += 1
        yield text.count("\n", 0, match.start()) + 1, text[match.end() : i - 1]


def split_args(inner):
    """Splits a macro's arguments on top-level commas."""
    args, depth, in_str, start, i = [], 0, False, 0, 0
    while i < len(inner):
        c = inner[i]
        if in_str:
            if c == "\\":
                i += 1
            elif c == '"':
                in_str = False
        elif c == '"':
            in_str = True
        elif c in "([{":
            depth += 1
        elif c in ")]}":
            depth -= 1
        elif c == "," and depth == 0:
            args.append(inner[start:i].strip())
            start = i + 1
        i += 1
    args.append(inner[start:].strip())
    return [a for a in args if a]


def problems(path):
    text = path.read_text(encoding="utf-8")
    found = []
    for line, inner in macro_calls(text, "format"):
        if "window." not in inner:
            continue
        template, *values = split_args(inner)
        literal = "".join(re.findall(r'"((?:[^"\\]|\\.)*)"', template, re.S)).replace("{{", "").replace("}}", "")
        holes = re.findall(r"\{([^{}:]*)(?::[^{}]*)?\}", literal)
        where = f"{path.relative_to(ROOT).as_posix()}:{line}"

        for name in (h for h in holes if h):
            bound = re.search(rf"\b{re.escape(name)}\b\)?\s*=\s*{SERIALISED}", text)
            if name not in CONSTANTS and not bound:
                found.append(f"{where}: {{{name}}} is not serialised with serde_json")
        for value in values[: holes.count("")]:
            if not re.match(SERIALISED, value):
                found.append(f"{where}: `{value}` is not serialised with serde_json")
    return found


def main():
    found = [p for source in SOURCES for path in sorted(source.rglob("*.rs")) for p in problems(path)]
    for problem in found:
        print(problem)
    if found:
        print("check-evals: wrap each value in json!(...) (AGENTS.md, Rules that must not break)")
        return 1
    print("check-evals: ok")
    return 0


if __name__ == "__main__":
    sys.exit(main())
