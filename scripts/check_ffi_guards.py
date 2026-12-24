#!/usr/bin/env python3
"""Static audit verifying that every production extern "C" and extern "system"
function in sunrise-gpui, sunrise-hooks, and sunrise-core executes inside the
shared `sunrise_abi::ffi_guard!` panic guard macro.
"""

from __future__ import annotations

import glob
import os
import re
import sys
from dataclasses import dataclass

REPO_ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
TARGET_CRATES = ("sunrise-gpui", "sunrise-hooks", "sunrise-core")

EXTERN_FN_RE = re.compile(
    r'\bextern\s+"(?:C|system)"\s+fn\s+([A-Za-z_][A-Za-z0-9_]*)'
)
CFG_TEST_RE = re.compile(r"#\s*\[\s*cfg\s*\(\s*test\s*\)\s*\]")
GUARD_INVOCATION_RE = re.compile(r"\b(?:sunrise_abi::)?ffi_guard\s*!")


@dataclass
class CallbackFinding:
    crate: str
    rel_path: str
    line: int
    name: str
    guarded: bool


def mask_comments_and_strings(src: str) -> str:
    """Replace comments and string/char literals with spaces while preserving
    newlines and `extern "C"` / `extern "system"` ABI strings."""
    out = list(src)
    n = len(src)
    i = 0

    while i < n:
        ch = src[i]

        # Line comment: // ... \n
        if ch == "/" and i + 1 < n and src[i + 1] == "/":
            while i < n and src[i] != "\n":
                out[i] = " "
                i += 1
            continue

        # Nested block comment: /* ... */
        if ch == "/" and i + 1 < n and src[i + 1] == "*":
            depth = 1
            out[i] = " "
            out[i + 1] = " "
            i += 2
            while i < n and depth > 0:
                if src[i] == "/" and i + 1 < n and src[i + 1] == "*":
                    depth += 1
                    out[i] = " "
                    out[i + 1] = " "
                    i += 2
                elif src[i] == "*" and i + 1 < n and src[i + 1] == "/":
                    depth -= 1
                    out[i] = " "
                    out[i + 1] = " "
                    i += 2
                else:
                    if src[i] != "\n":
                        out[i] = " "
                    i += 1
            continue

        # Raw string literal: r#"..."# or br#"..."#
        if (ch == "r" or (ch == "b" and i + 1 < n and src[i + 1] == "r")) and (
            i == 0 or not (src[i - 1].isalnum() or src[i - 1] == "_")
        ):
            j = i + (2 if ch == "b" else 1)
            hashes = 0
            while j < n and src[j] == "#":
                hashes += 1
                j += 1
            if j < n and src[j] == '"':
                for k in range(i, j + 1):
                    out[k] = " "
                i = j + 1
                end_seq = '"' + ("#" * hashes)
                while i < n:
                    if src.startswith(end_seq, i):
                        for k in range(i, i + len(end_seq)):
                            out[k] = " "
                        i += len(end_seq)
                        break
                    if src[i] != "\n":
                        out[i] = " "
                    i += 1
                continue

        # Normal string literal: "..."
        if ch == '"':
            # Keep ABI strings immediately after `extern ` intact.
            prefix = src[max(0, i - 16) : i]
            if re.search(r"\bextern\s+$", prefix):
                j = i + 1
                while j < n and src[j] != '"':
                    if src[j] == "\\":
                        j += 2
                    else:
                        j += 1
                i = j + 1
                continue

            out[i] = " "
            i += 1
            while i < n:
                if src[i] == "\\":
                    if src[i] != "\n":
                        out[i] = " "
                    if i + 1 < n and src[i + 1] != "\n":
                        out[i + 1] = " "
                    i += 2
                    continue
                if src[i] == '"':
                    out[i] = " "
                    i += 1
                    break
                if src[i] != "\n":
                    out[i] = " "
                i += 1
            continue

        # Char literal (distinguished from Rust lifetime 'a):
        if ch == "'" and i + 1 < n:
            if src[i + 1] == "\\":
                j = i + 2
                while j < n and src[j] != "'" and src[j] != "\n":
                    j += 1
                if j < n and src[j] == "'":
                    for k in range(i, j + 1):
                        out[k] = " "
                    i = j + 1
                    continue
            elif i + 2 < n and src[i + 2] == "'":
                out[i] = " "
                out[i + 1] = " "
                out[i + 2] = " "
                i += 3
                continue

        i += 1

    return "".join(out)


def find_matching_brace(text: str, open_idx: int) -> int:
    """Given text[open_idx] == '{', return the index of the matching '}'."""
    depth = 0
    for idx in range(open_idx, len(text)):
        if text[idx] == "{":
            depth += 1
        elif text[idx] == "}":
            depth -= 1
            if depth == 0:
                return idx
    return len(text) - 1


def find_cfg_test_ranges(masked: str) -> list[tuple[int, int]]:
    """Return character index ranges covered by `#[cfg(test)]` items."""
    ranges: list[tuple[int, int]] = []
    n = len(masked)

    for m in CFG_TEST_RE.finditer(masked):
        pos = m.end()
        # Skip subsequent attributes #[...] and whitespace
        while pos < n:
            while pos < n and masked[pos].isspace():
                pos += 1
            if pos < n and masked[pos] == "#":
                bracket = masked.find("[", pos)
                if bracket == -1:
                    break
                depth = 0
                j = bracket
                while j < n:
                    if masked[j] == "[":
                        depth += 1
                    elif masked[j] == "]":
                        depth -= 1
                        if depth == 0:
                            pos = j + 1
                            break
                    j += 1
                else:
                    break
            else:
                break

        # Find the first `{` or `;` belonging to the annotated item
        j = pos
        while j < n and masked[j] not in "{;":
            j += 1
        if j < n and masked[j] == "{":
            end = find_matching_brace(masked, j)
            ranges.append((m.start(), end + 1))
        elif j < n and masked[j] == ";":
            ranges.append((m.start(), j + 1))

    return ranges


def in_any_range(pos: int, ranges: list[tuple[int, int]]) -> bool:
    return any(start <= pos < end for start, end in ranges)


def line_number_at(src: str, pos: int) -> int:
    return src.count("\n", 0, pos) + 1


def audit_file(crate: str, path: str) -> list[CallbackFinding]:
    with open(path, "r", encoding="utf-8") as fh:
        src = fh.read()

    masked = mask_comments_and_strings(src)
    test_ranges = find_cfg_test_ranges(masked)
    rel_path = os.path.relpath(path, REPO_ROOT)
    findings: list[CallbackFinding] = []

    for m in EXTERN_FN_RE.finditer(masked):
        if in_any_range(m.start(), test_ranges):
            continue

        fn_name = m.group(1)
        # Skip past optional generic parameters <...> and parameter list (...)
        pos = m.end()
        n = len(masked)

        # Find opening `(` of parameter list
        paren_open = masked.find("(", pos)
        if paren_open == -1:
            continue
        depth = 0
        j = paren_open
        while j < n:
            if masked[j] == "(":
                depth += 1
            elif masked[j] == ")":
                depth -= 1
                if depth == 0:
                    j += 1
                    break
            j += 1

        # Scan for `{` (function body) vs `;` (foreign fn declaration)
        # while ignoring `;` inside array return types like `[u64; 3]`.
        body_open = -1
        bracket_depth = 0
        while j < n:
            ch = masked[j]
            if ch == "[":
                bracket_depth += 1
            elif ch == "]":
                bracket_depth = max(0, bracket_depth - 1)
            elif bracket_depth == 0:
                if ch == "{":
                    body_open = j
                    break
                if ch == ";":
                    break
            j += 1

        if body_open == -1:
            continue

        body_close = find_matching_brace(masked, body_open)
        body_text = masked[body_open : body_close + 1]
        guarded = bool(GUARD_INVOCATION_RE.search(body_text))
        findings.append(
            CallbackFinding(
                crate=crate,
                rel_path=rel_path,
                line=line_number_at(src, m.start()),
                name=fn_name,
                guarded=guarded,
            )
        )

    return findings


def main() -> int:
    verbose = "--verbose" in sys.argv[1:]
    all_findings: list[CallbackFinding] = []

    for crate in TARGET_CRATES:
        src_dir = os.path.join(REPO_ROOT, "crates", crate, "src")
        rs_files = sorted(glob.glob(os.path.join(src_dir, "**", "*.rs"), recursive=True))
        crate_findings: list[CallbackFinding] = []
        for path in rs_files:
            crate_findings.extend(audit_file(crate, path))
        all_findings.extend(crate_findings)

        guarded_count = sum(1 for f in crate_findings if f.guarded)
        print(f"{crate}: {guarded_count}/{len(crate_findings)} guarded")
        if verbose:
            for f in crate_findings:
                status = "OK" if f.guarded else "UNGUARDED"
                print(f"  [{status}] {f.rel_path}:{f.line}: {f.name}")

    unguarded = [f for f in all_findings if not f.guarded]
    guarded_total = len(all_findings) - len(unguarded)
    print(f"Total: {guarded_total}/{len(all_findings)} guarded, {len(unguarded)} unguarded")

    if unguarded:
        print("\nUnguarded production FFI callbacks:", file=sys.stderr)
        for f in unguarded:
            print(f"  {f.rel_path}:{f.line}: {f.name}", file=sys.stderr)
        return 1

    return 0


if __name__ == "__main__":
    sys.exit(main())
