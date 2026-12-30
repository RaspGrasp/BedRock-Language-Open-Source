#!/usr/bin/env python3
"""Compile the real BedRock corpus on every target and report what breaks.

The corpus is every real BedRock program available:

  tests/corpus/lib/   the standard library modules (a copy of
                      github.com/RaspGrasp/brc3_lib, see SOURCE.txt)
  examples/           the programs shipped with the compiler
  verification/       the pressure-bug reproducers kept in the repo
  bedrock_bench_riscv.zip -> src/br/   the benchmark suite's BedRock sources

Hand-written tests find what their author thought of; these find the rest.

Each program is compiled on every target at every optimizer level. When a
program defines `main` it is also run on each target and the answers are
compared across backends, so a disagreement shows up even without an
independent model of the answer.

Usage:
    python3 tests/corpus.py                      # compile everything
    python3 tests/corpus.py --run                # also run programs with main
    python3 tests/corpus.py --targets x86,ir --opts 0
    python3 tests/corpus.py --json /tmp/corpus.json --md tests/results-corpus.md
"""

import argparse
import glob
import json
import os
import re
import subprocess
import sys
import tempfile
import zipfile
from concurrent.futures import ProcessPoolExecutor

HERE = os.path.dirname(os.path.abspath(__file__))
REPO = os.path.dirname(HERE)
sys.path.insert(0, os.path.join(HERE, "emu"))
DEFAULT_BRC = os.path.join(REPO, "compiler", "target", "release", "brc3")
BENCH_ZIP = os.path.join(REPO, "bedrock_bench_riscv.zip")
MAX_STEPS = 5_000_000


def collect(bench_dir):
    """Every real program, as (group, path)."""
    out = []
    for p in sorted(glob.glob(os.path.join(REPO, "tests", "corpus", "lib", "*.br"))):
        out.append(("lib", p))
    for p in sorted(glob.glob(os.path.join(REPO, "examples", "*.br"))):
        out.append(("examples", p))
    for p in sorted(glob.glob(os.path.join(REPO, "verification", "*.br"))):
        out.append(("verification", p))
    libdir = os.path.join(REPO, "tests", "corpus", "lib")
    for p in sorted(glob.glob(os.path.join(libdir, "*.br"))):
        outdir = os.path.join(bench_dir, "combo")
        os.makedirs(outdir, exist_ok=True)
        # bare include "x.br" resolves next to the source file, so the whole
        # library has to sit next to the generated drivers
        for f in glob.glob(os.path.join(libdir, "*.br")):
            dst = os.path.join(outdir, os.path.basename(f))
            if not os.path.exists(dst):
                with open(f, "rb") as src, open(dst, "wb") as d:
                    d.write(src.read())
        out.append(("lib-combo", make_combo(libdir, os.path.basename(p), outdir)))
    # ---- the whole library as one program -----------------------------
    outdir = os.path.join(bench_dir, "all")
    os.makedirs(outdir, exist_ok=True)
    for f in glob.glob(os.path.join(libdir, "*.br")):
        dst = os.path.join(outdir, os.path.basename(f))
        if not os.path.exists(dst):
            with open(f, "rb") as src, open(dst, "wb") as d:
                d.write(src.read())
    all_driver = os.path.join(outdir, "lib_all.br")
    with open(all_driver, "w") as f:
        f.write('include "_brx_stub.br";\n')
        for mod in sorted(glob.glob(os.path.join(libdir, "*.br"))):
            base = os.path.basename(mod)
            if base in ("_brx_stub.br", "k_heap.br", "k_image.br"):
                continue          # these two need the unshipped BRX ABI
            f.write('include "%s";\n' % base)
        f.write("\nfn main() @u32 { return 0; }\n")
    out.append(("lib-all", all_driver))

    if os.path.exists(BENCH_ZIP):
        with zipfile.ZipFile(BENCH_ZIP) as z:
            for n in sorted(z.namelist()):
                if n.endswith(".br"):
                    dst = os.path.join(bench_dir, os.path.basename(n))
                    with open(dst, "wb") as f:
                        f.write(z.read(n))
                    out.append(("bench", dst))
    return out


INC_RE = re.compile(r'^\s*include\s+"([^"]+)"', re.M)


def include_closure(path, seen=None, order=None):
    """Files a module pulls in, dependencies first (mirrors the compiler)."""
    if seen is None:
        seen, order = set(), []
    real = os.path.realpath(path)
    if real in seen:
        return order
    seen.add(real)
    base = os.path.dirname(path)
    try:
        with open(path, encoding="utf-8", errors="replace") as f:
            text = f.read()
    except OSError:
        return order
    for inc in INC_RE.findall(text):
        dep = os.path.join(base, inc)
        if os.path.exists(dep):
            include_closure(dep, seen, order)
    order.append(path)
    return order


def make_combo(libdir, module, outdir):
    """Write a driver that includes a module and everything it depends on."""
    files = include_closure(os.path.join(libdir, module))
    lines = ['include "%s";' % os.path.basename(f) for f in files]
    body = ""
    for f in files:
        try:
            with open(f, encoding="utf-8", errors="replace") as fh:
                body += fh.read()
        except OSError:
            pass
    if not re.search(r"^\s*fn\s+main\s*\(", body, re.M):
        lines.append("")
        lines.append("fn main() @u32 { return 0; }")
    dst = os.path.join(outdir, "combo_" + module)
    with open(dst, "w") as f:
        f.write("\n".join(lines) + "\n")
    return dst


def has_main(path):
    try:
        with open(path, encoding="utf-8", errors="replace") as f:
            return re.search(r"^\s*fn\s+main\s*\(", f.read(), re.M) is not None
    except OSError:
        return False


def compile_one(brc, path, target, opt, workdir):
    out = os.path.join(workdir, "out.%s" % target)
    if os.environ.get("BRTEST_NO_OPT"):
        tgt = os.environ.get("BRTEST_X86", "x86-linux") if target == "x86" else target
        cmd = [brc, path, "--target", tgt, "-o", out, "--no-color"]
    else:
        cmd = [brc, path, "--target", target, "--optimize", str(opt),
               "-o", out, "--no-color"]
    p = subprocess.run(cmd, capture_output=True, text=True, timeout=180)
    if p.returncode == 0 and os.path.exists(out):
        return True, out, ""
    lines = [l.strip() for l in (p.stdout + p.stderr).splitlines() if l.strip()]
    hits = [l for l in lines if "ERROR" in l or "error" in l]
    err = hits[0] if hits else (lines[-1] if lines else
                                "exit %d, no message" % p.returncode)
    return False, out, err + "\n" + "\n".join(lines)


def run_one(target, out):
    if target == "x86":
        os.chmod(out, 0o755)
        r = subprocess.run([out], capture_output=True, timeout=30)
        if len(r.stdout) < 4:
            return None, "no output (exit=%d)" % r.returncode
        return int.from_bytes(r.stdout[:4], "little"), None
    if target in ("mips", "mips-le"):
        import mips32
        m = mips32.Machine(little_endian=(target == "mips-le"), max_steps=MAX_STEPS)
        with open(out, "rb") as f:
            m.load_binary(f.read())
        return m.run()["v0"], None
    if target == "riscv":
        import rv32
        m = rv32.Machine(max_steps=MAX_STEPS)
        with open(out, "rb") as f:
            m.load_binary(f.read())
        return m.run()["a0"], None
    import irvm
    vm = irvm.IrVm(max_steps=MAX_STEPS)
    with open(out) as f:
        vm.parse(f.read())
    return vm.run()["a0"], None


def one(args):
    brc, group, path, target, opt, do_run = args
    workdir = tempfile.mkdtemp(prefix="brcorpus-")
    try:
        ok, out, err = compile_one(brc, path, target, opt, workdir)
        first, _, allmsg = err.partition("\n")
        res = {"group": group, "path": path, "name": os.path.basename(path),
               "target": target, "opt": opt, "ok": ok, "detail": first,
               "all": allmsg,
               "value": None, "run_error": None}
        if ok and do_run:
            try:
                res["value"], res["run_error"] = run_one(target, out)
            except Exception as e:                # noqa: BLE001 - reported
                res["run_error"] = str(e)
        return res
    finally:
        import shutil
        shutil.rmtree(workdir, ignore_errors=True)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--brc", default=DEFAULT_BRC)
    ap.add_argument("--targets", default="x86,mips,mips-le,riscv,ir")
    ap.add_argument("--opts", default="0,1,2,3")
    ap.add_argument("--jobs", type=int, default=12)
    ap.add_argument("--groups", default="",
                    help="comma separated subset: lib,lib-combo,lib-all,examples,verification,bench")
    ap.add_argument("--run", action="store_true",
                    help="also run programs that define main")
    ap.add_argument("--json", default=None)
    ap.add_argument("--md", default=None)
    args = ap.parse_args()

    if not os.path.exists(args.brc):
        print("compiler not found: %s" % args.brc, file=sys.stderr)
        return 2

    targets = [t for t in args.targets.split(",") if t]
    opts = [int(o) for o in args.opts.split(",")]

    bench_dir = tempfile.mkdtemp(prefix="brbench-")
    progs = collect(bench_dir)
    if args.groups:
        keep = {g.strip() for g in args.groups.split(",") if g.strip()}
        progs = [p for p in progs if p[0] in keep]
    if not progs:
        print("no corpus programs found", file=sys.stderr)
        return 2

    tasks = []
    for group, path in progs:
        do_run = args.run and has_main(path)
        for t in targets:
            for o in opts:
                tasks.append((args.brc, group, path, t, o, do_run))

    results = []
    with ProcessPoolExecutor(max_workers=args.jobs) as ex:
        for r in ex.map(one, tasks):
            results.append(r)

    # ---- per program x target: how many optimizer levels compiled -------
    names = [(g, p) for g, p in progs]
    per = {}
    for r in results:
        key = (r["group"], r["name"], r["target"])
        per.setdefault(key, []).append(r)

    bad = [r for r in results if not r["ok"]]
    runs = [r for r in results if r["value"] is not None]

    print("=" * 78)
    print("corpus: %d programs x %d targets x %d optimizer levels = %d compiles"
          % (len(progs), len(targets), len(opts), len(results)))
    print("  compiled %d   failed %d" % (len(results) - len(bad), len(bad)))
    by_group = {}
    for r in results:
        g = by_group.setdefault(r["group"], [0, 0])
        g[0] += 1
        if not r["ok"]:
            g[1] += 1
    for g in sorted(by_group):
        tot, fails = by_group[g]
        print("  %-14s %3d/%3d compiled" % (g, tot - fails, tot))

    # classify: a module that calls into a sibling module it does not
    # include is the library's own structure, not a compiler defect
    def needs_siblings(detail):
        return ("undefined function" in detail
                or "undefined variable" in detail
                or "include file not found" in detail)

    real = [r for r in bad if not needs_siblings(r.get("all", r["detail"]))]
    print("  failures from a sibling module or an unshipped symbol: %d"
          % (len(bad) - len(real)))
    print("  failures with another cause: %d" % len(real))

    # distinct failing programs, with the first error seen
    seen = {}
    for r in bad:
        seen.setdefault((r["group"], r["name"]), r)
    if seen:
        print("\nfailing programs (%d):" % len(seen))
        for (g, n), r in sorted(seen.items()):
            print("  %-14s %-26s %s" % (g, n, r["detail"][:110]))

    # cross-target agreement for programs that were run
    if runs:
        vals = {}
        for r in runs:
            vals.setdefault((r["group"], r["name"], r["opt"]), {})[r["target"]] = r["value"]
        disagree = 0
        for key, d in sorted(vals.items()):
            if len(set(d.values())) > 1:
                disagree += 1
                if disagree <= 10:
                    print("  DISAGREE %-24s O%d  %s" % (key[1], key[2], d))
        print("\n  ran %d programs; %d target disagreements" % (len(vals), disagree))

    if args.json:
        with open(args.json, "w") as f:
            json.dump({"results": results}, f, indent=1)
        print("wrote %s" % args.json)

    if args.md:
        with open(args.md, "w") as f:
            f.write("# Corpus compile results\n\n")
            f.write("%d programs, %d targets, optimizer levels %s\n\n"
                    % (len(progs), len(targets), ",".join(str(o) for o in opts)))
            f.write("| program | group | %s |\n" % " | ".join(targets))
            f.write("|---|---|%s\n" % ("---|" * len(targets)))
            for group, path in names:
                name = os.path.basename(path)
                cells = []
                for t in targets:
                    rs = per.get((group, name, t), [])
                    good = sum(1 for r in rs if r["ok"])
                    cells.append("%d/%d" % (good, len(rs)))
                f.write("| %s | %s | %s |\n" % (name, group, " | ".join(cells)))
        print("wrote %s" % args.md)

    return 0 if not bad else 1


if __name__ == "__main__":
    sys.exit(main())
