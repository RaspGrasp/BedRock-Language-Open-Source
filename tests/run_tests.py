#!/usr/bin/env python3
"""BedRock compiler test suite runner.

Every case in tests/cases/*.br or *.brx is a small BedRock program that defines

    fn test() @u32 { ... }

and carries an `// expect: <value>` header line. This script wraps each case
in a driver for the selected target, compiles it at every optimizer level,
runs it, and compares the result with the expected value.

Targets and how each one is actually executed:

    x86       compiled to a Linux ELF64 and run natively
    mips      run on tests/emu/mips32.py  (big-endian)
    mips-le   run on tests/emu/mips32.py  (little-endian)
    riscv     run on tests/emu/rv32.py
    ir        run on tests/emu/irvm.py    (reference model of BedRock-IR)

Nothing here is "checked by eye": a target that cannot be executed is
reported as an error, not as a pass.

Usage:
    python3 tests/run_tests.py                       # everything
    python3 tests/run_tests.py --quick                # -O0 only
    python3 tests/run_tests.py --filter loop          # cases matching 'loop'
    python3 tests/run_tests.py --targets x86,riscv
    python3 tests/run_tests.py --json out.json --md report.md
"""

import argparse
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
from concurrent.futures import ProcessPoolExecutor

HERE = os.path.dirname(os.path.abspath(__file__))
REPO = os.path.dirname(HERE)
sys.path.insert(0, os.path.join(HERE, "emu"))

DEFAULT_BRC = os.path.join(REPO, "compiler", "target", "release", "brc3")

X86_BUF = 0x500000

X86_PREFIX = """// ---- generated test driver (tests/run_tests.py) ----
root DATA = 0x500000;
let __tbuf @u32 = [0, 0, 0, 0];
"""

X86_MAIN = """
fn main() @u32 {
    let __r = test();
    poke(0x500000, __r);
    let __w = syscall(1, 1, 0x500000, 4);
    return 0;
}
"""

BARE_MAIN = """
fn main() @u32 {
    return test();
}
"""

EXPECT_RE = re.compile(r"^\s*//\s*expect:\s*(\S+)", re.M)
BASE_RE = re.compile(r"^\s*//\s*base:\s*(\S+)", re.M)
# `// targets: x86,mips` limits a case to the listed targets. A case that needs
# a real stack, such as one that runs three hundred thousand calls, cannot be
# run on the instruction-count-limited emulators without timing out.
TARGETS_RE = re.compile(r"^\s*//\s*targets:\s*(\S+)", re.M)


def parse_case(path):
    with open(path) as f:
        src = f.read()
    m = EXPECT_RE.search(src)
    if not m:
        return None
    tok = m.group(1)
    bm = BASE_RE.search(src)
    base = int(bm.group(1), 0) if bm else 0x80000000
    tm = TARGETS_RE.search(src)
    targets = [t.strip() for t in tm.group(1).split(",")] if tm else None
    if tok.lower() in ("compile-error", "none"):
        return {"expect": None, "compile_only": True, "src": src, "base": base,
                "targets": targets}
    return {"expect": int(tok, 0) & 0xFFFFFFFF, "compile_only": False,
            "src": src, "base": base, "targets": targets}


def build_source(case_src, target):
    if target == "x86":
        return X86_PREFIX + case_src + X86_MAIN
    return case_src + BARE_MAIN


import os


def compile_case(brc, src_text, target, opt, workdir, name):
    ext = {"x86": "elf", "mips": "bin", "mips-le": "bin",
           "riscv": "bin", "ir": "ir"}[target]
    src = os.path.join(workdir, name + ".br")
    out = os.path.join(workdir, name + "." + ext)
    with open(src, "w") as f:
        f.write(src_text)
    # BRTEST_NO_OPT=1: this compiler has no --optimize (brcx 4.0.0 removed it)
    # BRTEST_X86=<arch>: what the "x86" row compiles to (brcx: x86-linux)
    if os.environ.get("BRTEST_NO_OPT"):
        cmd = [brc, src, "--target",
               os.environ.get("BRTEST_X86", "x86-linux") if target == "x86" else target,
               "-o", out, "--no-color"]
    else:
        cmd = [brc, src, "--target", target, "--optimize", str(opt),
           "-o", out, "--no-color"]
    p = subprocess.run(cmd, capture_output=True, text=True, timeout=120)
    ok = p.returncode == 0 and os.path.exists(out)
    return ok, out, p.stdout + p.stderr


def run_x86(elf, timeout=10):
    os.chmod(elf, 0o755)
    p = subprocess.run([elf], capture_output=True, timeout=timeout)
    if len(p.stdout) >= 4:
        return int.from_bytes(p.stdout[:4], "little"), None
    return None, "no output (exit=%d, stdout=%d bytes)" % (
        p.returncode, len(p.stdout))


MAX_STEPS = int(os.environ.get("BRTEST_MAX_STEPS", "2000000"))


def run_mips(binary, le, base=0x80000000):
    import mips32
    m = mips32.Machine(base=base, little_endian=le, max_steps=MAX_STEPS)
    with open(binary, "rb") as f:
        m.load_binary(f.read())
    try:
        r = m.run()
    except Exception as e:                       # noqa: BLE001 - reported, not hidden
        return None, "emulator: %s" % e
    return r["v0"], None


def run_riscv(binary, base=0x80000000):
    import rv32
    m = rv32.Machine(base=base, max_steps=MAX_STEPS)
    with open(binary, "rb") as f:
        m.load_binary(f.read())
    try:
        r = m.run()
    except Exception as e:                       # noqa: BLE001
        return None, "emulator: %s" % e
    return r["a0"], None


def run_ir(path):
    import irvm
    vm = irvm.IrVm(max_steps=MAX_STEPS)
    with open(path) as f:
        vm.parse(f.read())
    try:
        r = vm.run()
    except Exception as e:                       # noqa: BLE001
        return None, "ir-vm: %s" % e
    return r["a0"], None


def execute(target, out, base=0x80000000):
    try:
        if target == "x86":
            return run_x86(out)
        if target == "mips":
            return run_mips(out, False, base)
        if target == "mips-le":
            return run_mips(out, True, base)
        if target == "riscv":
            return run_riscv(out, base)
        if target == "ir":
            return run_ir(out)
    except subprocess.TimeoutExpired:
        return None, "timeout"
    except Exception as e:                       # noqa: BLE001
        return None, "run error: %s" % e
    return None, "unknown target"


def one_task(args):
    brc, case_name, case_path, target, opt = args
    info = parse_case(case_path)
    if info is None:
        return {"case": case_name, "target": target, "opt": opt,
                "status": "error", "detail": "no // expect: header"}
    workdir = tempfile.mkdtemp(prefix="brt-")
    try:
        src = build_source(info["src"], target)
        try:
            ok, out, log = compile_case(brc, src, target, opt, workdir, case_name)
        except subprocess.TimeoutExpired:
            return {"case": case_name, "target": target, "opt": opt,
                    "status": "compile-timeout", "detail": ""}
        if not ok:
            first = [l for l in log.strip().splitlines() if l.strip()]
            return {"case": case_name, "target": target, "opt": opt,
                    "status": "compile-error",
                    "detail": first[-1] if first else "compile failed"}
        if info["compile_only"]:
            return {"case": case_name, "target": target, "opt": opt,
                    "status": "pass", "detail": "compiled"}
        got, err = execute(target, out, info["base"])
        if got is None:
            return {"case": case_name, "target": target, "opt": opt,
                    "status": "run-error", "detail": err or ""}
        if got == info["expect"]:
            return {"case": case_name, "target": target, "opt": opt,
                    "status": "pass", "detail": ""}
        return {"case": case_name, "target": target, "opt": opt,
                "status": "fail",
                "detail": "got 0x%08x (%d), expected 0x%08x (%d)"
                          % (got, got, info["expect"], info["expect"])}
    finally:
        shutil.rmtree(workdir, ignore_errors=True)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--brc", default=DEFAULT_BRC)
    ap.add_argument("--cases", default=os.path.join(HERE, "cases"))
    ap.add_argument("--targets", default="x86,mips,mips-le,riscv,ir")
    ap.add_argument("--opts", default="0,1,2,3")
    ap.add_argument("--filter", default=None)
    ap.add_argument("--quick", action="store_true", help="optimizer level 0 only")
    ap.add_argument("--json", default=None)
    ap.add_argument("--md", default=None)
    ap.add_argument("--jobs", type=int, default=8)
    ap.add_argument("--verbose", action="store_true")
    args = ap.parse_args()

    if not os.path.exists(args.brc):
        print("compiler not found: %s\n  build it with: cd compiler && cargo build --release"
              % args.brc, file=sys.stderr)
        return 2

    targets = [t.strip() for t in args.targets.split(",") if t.strip()]
    opts = [0] if args.quick else [int(o) for o in args.opts.split(",")]

    cases = []
    for fn in sorted(os.listdir(args.cases)):
        if not (fn.endswith(".br") or fn.endswith(".brx")):
            continue
        name = os.path.splitext(fn)[0]
        if args.filter and args.filter not in name:
            continue
        cases.append((name, os.path.join(args.cases, fn)))
    if not cases:
        print("no cases found in %s" % args.cases, file=sys.stderr)
        return 2

    def case_targets(path):
        parsed = parse_case(path)
        return parsed["targets"] if parsed else None

    tasks = [(args.brc, name, path, t, o)
             for (name, path) in cases for t in targets for o in opts
             if case_targets(path) is None or t in case_targets(path)]
    results = []
    with ProcessPoolExecutor(max_workers=args.jobs) as ex:
        for r in ex.map(one_task, tasks):
            results.append(r)

    # ---- summary -------------------------------------------------
    order = {"pass": 0, "fail": 1, "run-error": 2, "compile-error": 3,
             "compile-timeout": 4, "error": 5}
    by_case = {}
    for r in results:
        by_case.setdefault(r["case"], []).append(r)

    npass = sum(1 for r in results if r["status"] == "pass")
    print("=" * 78)
    print("BedRock test suite: %d cases x %d targets x %d opt levels = %d runs"
          % (len(cases), len(targets), len(opts), len(results)))
    print("=" * 78)

    hdr = "%-34s" % "case"
    for t in targets:
        hdr += " %-9s" % t
    print(hdr)
    for name, _ in cases:
        row = "%-34s" % name[:34]
        for t in targets:
            rs = [r for r in by_case[name] if r["target"] == t]
            bad = [r for r in rs if r["status"] != "pass"]
            if not rs:
                row += " %-9s" % "-"
            elif not bad:
                row += " %-9s" % ("PASS" if len(rs) == 1 else "PASS%d" % len(rs))
            else:
                opts_bad = ",".join(str(r["opt"]) for r in bad)
                row += " %-9s" % ("F%s" % opts_bad)
        print(row)

    print("-" * 78)
    print("%d/%d runs passed" % (npass, len(results)))
    if npass != len(results):
        print("\nFailures:")
        for r in results:
            if r["status"] != "pass":
                print("  %-30s %-8s O%d  %-14s %s"
                      % (r["case"], r["target"], r["opt"], r["status"], r["detail"]))

    if args.json:
        with open(args.json, "w") as f:
            json.dump({"results": results}, f, indent=1)
        print("\nwrote %s" % args.json)

    if args.md:
        with open(args.md, "w") as f:
            f.write("# BedRock test results\n\n")
            f.write("| case | " + " | ".join(targets) + " |\n")
            f.write("|---|" + "---|" * len(targets) + "\n")
            for name, _ in cases:
                cells = []
                for t in targets:
                    rs = [r for r in by_case[name] if r["target"] == t]
                    bad = [r for r in rs if r["status"] != "pass"]
                    if not rs:
                        cells.append("-")
                    elif not bad:
                        cells.append("pass" if len(rs) == 1 else "pass x%d" % len(rs))
                    else:
                        cells.append("FAIL O" + ",O".join(str(r["opt"]) for r in bad))
                f.write("| %s | %s |\n" % (name, " | ".join(cells)))
            f.write("\n## Failures\n\n")
            for r in results:
                if r["status"] != "pass":
                    f.write("- `%s` %s O%d: %s (%s)\n"
                            % (r["case"], r["target"], r["opt"], r["status"], r["detail"]))
        print("wrote %s" % args.md)

    return 0 if npass == len(results) else 1


if __name__ == "__main__":
    sys.exit(main())
