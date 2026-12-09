#!/usr/bin/env python3
"""Turn a Rust error enum (thiserror / Anchor #[error_code] style) into a solwhy catalog.

Usage:
  python3 scripts/rust_enum_to_catalog.py SRC.rs ENUM_NAME --program ID --name "Program" \
      [--source URL] [--anchor] [--offset N] > catalog.toml

Handles sequential discriminants, explicit `= N` / `= 0xN`, `#[error("...")]`,
`#[msg("...")]` (including multi-line string continuations), and `///` doc
comments as a message fallback. `--offset` adds a base (Anchor user errors
start at 6000). Review the output before committing it.
"""
import argparse
import re
import sys


def strip_continuations(s):
    # Rust "\<newline><spaces>" string continuation.
    return re.sub(r"\\\n\s*", "", s)


def parse_enum(text, enum):
    m = re.search(r"pub enum\s+" + re.escape(enum) + r"\s*\{", text)
    if not m:
        sys.exit(f"enum {enum} not found")
    i, depth = m.end(), 1
    start = i
    while depth:
        c = text[i]
        depth += c == "{"
        depth -= c == "}"
        i += 1
    body = strip_continuations(text[start : i - 1])

    out, nxt, msg, doc = [], 0, None, []
    pos = 0
    attr_re = re.compile(r'#\[(?:error|msg)\(\s*"((?:[^"\\]|\\.)*)"', re.S)
    while pos < len(body):
        line_end = body.find("\n", pos)
        if line_end == -1:
            line_end = len(body)
        line = body[pos:line_end].strip()
        if line.startswith("///"):
            doc.append(line[3:].strip())
            pos = line_end + 1
            continue
        if line.startswith("#["):
            # Attributes may span lines; take everything up to the closing ")]".
            close = body.find(")]", pos)
            attr = body[pos : close + 2] if close != -1 else line
            am = attr_re.search(attr)
            if am:
                msg = am.group(1).replace('\\"', '"')
            pos = (close + 2) if close != -1 else line_end + 1
            continue
        if not line or line.startswith("//"):
            pos = line_end + 1
            continue
        vm = re.match(r"([A-Za-z_][A-Za-z0-9_]*)\s*(?:\([^)]*\)|\{[^}]*\})?\s*(?:=\s*(0x[0-9a-fA-F_]+|\d[\d_]*))?\s*,?", line)
        if vm:
            name, disc = vm.group(1), vm.group(2)
            if disc:
                nxt = int(disc.replace("_", ""), 0)
            message = msg or (re.sub(r"^\d+\s*-\s*", "", " ".join(doc)) if doc else None)
            out.append((nxt, name, message))
            nxt += 1
        msg, doc = None, []
        pos = line_end + 1
    return out


def toml_str(s):
    s = " ".join(s.split())  # collapse multi-line Rust string literals
    return '"' + s.replace("\\", "\\\\").replace('"', '\\"') + '"'


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("src")
    ap.add_argument("enum")
    ap.add_argument("--program", required=True)
    ap.add_argument("--name", required=True)
    ap.add_argument("--source")
    ap.add_argument("--anchor", action="store_true")
    ap.add_argument("--offset", type=int, default=0)
    a = ap.parse_args()
    rows = parse_enum(open(a.src).read(), a.enum)
    print(f"program = {toml_str(a.program)}")
    print(f"name = {toml_str(a.name)}")
    if a.anchor:
        print("anchor = true")
    if a.source:
        print(f"source = {toml_str(a.source)}")
    for code, name, message in rows:
        print("\n[[errors]]")
        print(f"code = {code + a.offset}")
        print(f"name = {toml_str(name)}")
        if message:
            print(f"message = {toml_str(message)}")


if __name__ == "__main__":
    main()
