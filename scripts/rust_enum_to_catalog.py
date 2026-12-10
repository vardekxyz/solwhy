#!/usr/bin/env python3
"""Turn a Rust error enum (thiserror / Anchor #[error_code] style) into a solwhy catalog.

Usage:
  python3 scripts/rust_enum_to_catalog.py SRC.rs ENUM_NAME --program ID --name "Program" \
      [--source URL] [--anchor] [--offset N] [--output catalog.toml]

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
    m = re.search(r"(?:pub(?:\([^)]*\))?\s+)?enum\s+" + re.escape(enum) + r"\s*\{", text)
    if not m:
        sys.exit(f"enum {enum} not found")
    i, depth = m.end(), 1
    start = i
    while depth and i < len(text):
        c = text[i]
        depth += c == "{"
        depth -= c == "}"
        i += 1
    if depth:
        sys.exit(f"enum {enum} has no closing brace")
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
            if re.match(r"#\[cfg(?:_attr)?\b", line):
                sys.exit(f"conditional variants are unsupported in {enum}; use a built IDL")
            if line.startswith(("#[error(", "#[msg(")):
                # Message attributes can span several lines.
                close = body.find(")]", pos)
                if close == -1:
                    sys.exit(f"unclosed message attribute in {enum}")
                am = attr_re.search(body[pos : close + 2])
                if am:
                    msg = am.group(1).replace('\"', '"')
                pos = close + 2
            elif line.endswith("]"):
                pos = line_end + 1
            else:
                sys.exit(f"unsupported attribute in {enum}: {line}")
            continue
        if not line or line.startswith("//"):
            pos = line_end + 1
            continue
        vm = re.fullmatch(r"([A-Za-z_][A-Za-z0-9_]*)\s*(?:\([^)]*\)|\{[^}]*\})?\s*(?:=\s*(0x[0-9a-fA-F_]+|\d[\d_]*))?\s*,?\s*(?://.*)?", line)
        if not vm:
            sys.exit(f"unsupported variant in {enum}: {line}")
        name, disc = vm.group(1), vm.group(2)
        if disc:
            digits = disc.replace("_", "")
            nxt = int(digits, 16 if digits.startswith("0x") else 10)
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
    ap.add_argument("--output", help="write the catalog to this file instead of stdout")
    a = ap.parse_args()
    with open(a.src, encoding="utf-8") as source_file:
        rows = parse_enum(source_file.read(), a.enum)
    if not rows:
        sys.exit(f"enum {a.enum} contains no variants")
    lines = [f"program = {toml_str(a.program)}", f"name = {toml_str(a.name)}"]
    if a.anchor:
        lines.append("anchor = true")
    if a.source:
        lines.append(f"source = {toml_str(a.source)}")
    codes = set()
    for code, name, message in rows:
        number = code + a.offset
        if not 0 <= number <= 0xFFFF_FFFF or number in codes:
            sys.exit(f"invalid or duplicate code {number} for {name}")
        codes.add(number)
        lines.extend(["", "[[errors]]", f"code = {number}", f"name = {toml_str(name)}"])
        if message:
            lines.append(f"message = {toml_str(message)}")
    output = "\n".join(lines) + "\n"
    if a.output:
        with open(a.output, "x", encoding="utf-8") as output_file:
            output_file.write(output)
    else:
        print(output, end="")


if __name__ == "__main__":
    main()
