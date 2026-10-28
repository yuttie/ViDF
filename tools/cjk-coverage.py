#!/usr/bin/env python3
"""Writes src/cjk_coverage.rs: the letters each Adobe collection has, as
the Unicode CMaps that MuPDF compiles in map them.

usage: tools/cjk-coverage.py MUPDF_SOURCE/source/pdf/cmaps > src/cjk_coverage.rs
"""

import re
import sys
from pathlib import Path

COLLECTIONS = [("JAPAN1", "UniJIS"), ("GB1", "UniGB"), ("CNS1", "UniCNS"), ("KOREA1", "UniKS")]


def code_point(code):
    """A code of a UTF-16 CMap or a Unicode one as a code point."""
    if code > 0xFFFF:
        hi, lo = code >> 16, code & 0xFFFF
        return 0x10000 + ((hi - 0xD800) << 10) + (lo - 0xDC00)
    return code


def ranges(path):
    text = path.read_text()
    for lo, hi in re.findall(r"^\{(0x[0-9a-f]+),(0x[0-9a-f]+),", text, re.M):
        yield code_point(int(lo, 16)), code_point(int(hi, 16))


def merged(spans):
    out = []
    for lo, hi in sorted(spans):
        if out and lo <= out[-1][1] + 1:
            out[-1][1] = max(out[-1][1], hi)
        else:
            out.append([lo, hi])
    return out


def main():
    cmaps = Path(sys.argv[1])
    print("//! The letters each Adobe collection of Chinese, Japanese or Korean")
    print("//! has, as the Unicode CMaps of MuPDF map them. Written by")
    print("//! tools/cjk-coverage.py; do not edit.")
    for name, prefix in COLLECTIONS:
        spans = merged([*ranges(cmaps / f"{prefix}-UTF16-H.h"), *ranges(cmaps / f"{prefix}-X.h")])
        print()
        print("#[rustfmt::skip]")
        print(f"pub const {name}: &[(u32, u32)] = &[")
        for i in range(0, len(spans), 6):
            print("    " + " ".join(f"(0x{lo:x}, 0x{hi:x})," for lo, hi in spans[i : i + 6]))
        print("];")


main()
