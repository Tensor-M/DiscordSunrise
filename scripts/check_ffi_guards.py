#!/usr/bin/env python3
"""Static audit verifying that every production `extern` function across all
workspace crates executes completely inside the shared `sunrise_abi::ffi_guard!`
panic guard macro.
"""

from __future__ import annotations

import glob
import os
import re
import sys
from dataclasses import dataclass

REPO_ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))

EXTERN_FN_RE = re.compile(
    r'\bextern(?:\s+"[^"]+")?\s+fn\s+([A-Za-z_][A-Za-z0-9_]*)'
)
CFG_TEST_RE = re.compile(r"#\s*\[\s*cfg\s*\(\s*test\s*\)\s*\]")
GUARD_INVOCATION_RE = re.compile(
    r"\b(?:(?:::)?sunrise_abi\s*::\s*)?ffi_guard\s*!"
)
LEADING_GUARD_RE = re.compile(
    r"^(?:(?:::)?sunrise_abi\s*::\s*)?ffi_guard\s*!\s*([(\[{])"
)
MATCHING_DELIM = {"(": ")", "[": "]", "{": "}"}


@dataclass
class CallbackFinding:
    crate: str
    rel_path: str
    line: int
    name: str
    guarded: bool
    reason: str = "guarded"


def discover_workspace_crates(repo_root: str = REPO_ROOT) -> list[str]:
    """Return sorted crate directory names under `crates/` that contain a `src/` dir."""
    crates_dir = os.path.join(repo_root, "crates")
    if not os.path.isdir(crates_dir):
        return []
    return sorted(
        entry
        for entry in os.listdir(crates_dir)
        if os.path.isdir(os.path.join(crates_dir, entry, "src"))
    )


def mask_comments_and_strings(src: str) -> str:
    """Replace comments and string/char literals with spaces while preserving
    newlines and `extern "..."` ABI strings."""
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
            prefix = src[max(0, i - 32) : i]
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


def find_matching_delim(text: str, open_idx: int) -> int:
    """Given text[open_idx] in '([{', return the index of its matching closing
    delimiter, or -1 if unbalanced."""
    open_ch = text[open_idx]
    close_ch = MATCHING_DELIM[open_ch]
    depth = 0
    for idx in range(open_idx, len(text)):
        ch = text[idx]
        if ch == open_ch:
            depth += 1
        elif ch == close_ch:
            depth -= 1
            if depth == 0:
                return idx
    return -1


def find_matching_brace(text: str, open_idx: int) -> int:
    """Given text[open_idx] == '{', return the index of the matching '}'."""
    end = find_matching_delim(text, open_idx)
    return end if end != -1 else len(text) - 1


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
                end = find_matching_delim(masked, bracket)
                if end == -1:
                    break
                pos = end + 1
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


def is_body_fully_guarded(masked_body_inner: str) -> tuple[bool, str]:
    """Verify at the token level that `ffi_guard!` is the sole top-level
    expression enclosing the entire callback body (comments/strings already masked).
    """
    trimmed = masked_body_inner.strip()
    if not trimmed:
        return False, "unguarded (empty body)"

    m = LEADING_GUARD_RE.match(trimmed)
    if not m:
        if GUARD_INVOCATION_RE.search(trimmed):
            return False, "partially guarded (statements before or around ffi_guard!)"
        return False, "unguarded"

    open_idx = m.start(1)
    close_idx = find_matching_delim(trimmed, open_idx)
    if close_idx == -1:
        return False, "partially guarded (unbalanced ffi_guard! delimiters)"

    trailing = trimmed[close_idx + 1 :].strip()
    if trailing in ("", ";"):
        return True, "guarded"

    return False, "partially guarded (code after ffi_guard!)"


def audit_source(crate: str, rel_path: str, src: str) -> list[CallbackFinding]:
    masked = mask_comments_and_strings(src)
    test_ranges = find_cfg_test_ranges(masked)
    findings: list[CallbackFinding] = []
    n = len(masked)

    for m in EXTERN_FN_RE.finditer(masked):
        if in_any_range(m.start(), test_ranges):
            continue

        fn_name = m.group(1)
        pos = m.end()

        # Skip whitespace and optional generic parameters <...>
        while pos < n and masked[pos].isspace():
            pos += 1
        if pos < n and masked[pos] == "<":
            angle_depth = 0
            while pos < n:
                if masked[pos] == "<":
                    angle_depth += 1
                elif masked[pos] == ">":
                    angle_depth -= 1
                    if angle_depth == 0:
                        pos += 1
                        break
                pos += 1
            while pos < n and masked[pos].isspace():
                pos += 1

        if pos >= n or masked[pos] != "(":
            continue

        paren_close = find_matching_delim(masked, pos)
        if paren_close == -1:
            continue
        j = paren_close + 1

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
        body_inner = masked[body_open + 1 : body_close]
        guarded, reason = is_body_fully_guarded(body_inner)
        findings.append(
            CallbackFinding(
                crate=crate,
                rel_path=rel_path,
                line=line_number_at(src, m.start()),
                name=fn_name,
                guarded=guarded,
                reason=reason,
            )
        )

    return findings


def audit_file(crate: str, path: str, repo_root: str = REPO_ROOT) -> list[CallbackFinding]:
    with open(path, "r", encoding="utf-8") as fh:
        src = fh.read()
    rel_path = os.path.relpath(path, repo_root)
    return audit_source(crate, rel_path, src)


def main(argv: list[str] | None = None) -> int:
    args = sys.argv[1:] if argv is None else argv
    verbose = "--verbose" in args
    crates = discover_workspace_crates(REPO_ROOT)
    all_findings: list[CallbackFinding] = []

    for crate in crates:
        src_dir = os.path.join(REPO_ROOT, "crates", crate, "src")
        rs_files = sorted(glob.glob(os.path.join(src_dir, "**", "*.rs"), recursive=True))
        crate_findings: list[CallbackFinding] = []
        for path in rs_files:
            crate_findings.extend(audit_file(crate, path, REPO_ROOT))
        all_findings.extend(crate_findings)

        guarded_count = sum(1 for f in crate_findings if f.guarded)
        print(f"{crate}: {guarded_count}/{len(crate_findings)} guarded")
        if verbose:
            for f in crate_findings:
                status = "OK" if f.guarded else f"FAIL ({f.reason})"
                print(f"  [{status}] {f.rel_path}:{f.line}: {f.name}")

    unguarded = [f for f in all_findings if not f.guarded]
    guarded_total = len(all_findings) - len(unguarded)
    print(f"Total: {guarded_total}/{len(all_findings)} guarded, {len(unguarded)} unguarded")

    if unguarded:
        print("\nUnguarded or partially guarded production FFI callbacks:", file=sys.stderr)
        for f in unguarded:
            print(f"  {f.rel_path}:{f.line}: {f.name} ({f.reason})", file=sys.stderr)
        return 1

    return 0


if __name__ == "__main__":
    sys.exit(main())
