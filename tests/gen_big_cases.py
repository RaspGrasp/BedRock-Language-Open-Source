#!/usr/bin/env python3
"""Regenerate the cases whose source is too large to edit by hand.

long_branch.br: an `if` body larger than a 16-bit MIPS branch offset (>128 KB of
code). The body is `s = 1;` repeated because that costs code bytes without
creating temporaries, which would overflow the RISC-V spill frame.
"""
import os

HERE = os.path.dirname(os.path.abspath(__file__))
N = 20000


def main():
    lines = [
        "// expect: 7",
        "// branches: the `if` body is larger than a 16-bit branch offset",
        "// (>128 KB of code), so the branch to the else label is out of range and",
        "// the backend must expand it. The body statements create no temporaries,",
        "// so this also stays inside the RISC-V spill-frame limit.",
        "// The stack is pushed above the 160 KB of code so the two regions cannot",
        "// overlap; with the default offsets this program would run its stack into",
        "// its own code.",
        "root STACK = 0x80100000;",
        "fn test() @u32 {",
        "    let s = 0;",
        "    if (1 == 1) {",
    ]
    lines += ["        s = 1;"] * N
    lines += ["    } else {", "        s = 99;", "    }", "    return s + 6;", "}"]
    path = os.path.join(HERE, "cases", "long_branch.br")
    with open(path, "w") as f:
        f.write("\n".join(lines) + "\n")
    print("wrote %s (%d statements)" % (path, N))


if __name__ == "__main__":
    main()
