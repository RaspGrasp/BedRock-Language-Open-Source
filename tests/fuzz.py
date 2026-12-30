#!/usr/bin/env python3
"""Differential test generator for the BedRock compiler.

Each generated program is a `fn test() @u32` whose result is computed
INDEPENDENTLY here, in Python, with the language's semantics written out
(32-bit wraparound, unsigned division, shift amounts masked to 5 bits,
unsigned comparisons, u8/u16 stores truncated to their width). The compiler's
answer is compared against that model on every target at every optimizer
level, so an optimizer that changes the answer is caught as well as a backend
that miscompiles.

Only well-defined programs are generated: no division by zero, no
out-of-bounds array access, no uninitialised reads, no unbounded loops.

Usage:
    python3 tests/fuzz.py --count 200                 # generate + run 200 programs
    python3 tests/fuzz.py --count 50 --seed 1000      # a different family
    python3 tests/fuzz.py --count 20 --emit-dir /tmp/fuzzcases   # keep the sources
    python3 tests/fuzz.py --count 200 --save-failures tests/cases/fuzz
"""

import argparse
import json
import os
import random
import subprocess
import sys
import tempfile
from concurrent.futures import ProcessPoolExecutor

HERE = os.path.dirname(os.path.abspath(__file__))
REPO = os.path.dirname(HERE)
sys.path.insert(0, os.path.join(HERE, "emu"))
DEFAULT_BRC = os.path.join(REPO, "compiler", "target", "release", "brc3")

MASK = 0xFFFFFFFF
MAX_STEPS = 2_000_000
# narrow variables on by default now that `expr as u32` exists
NARROW = os.environ.get("FUZZ_NARROW", "1") != "0"

WIDTH_MASK = {"u8": 0xFF, "u16": 0xFFFF, "u32": 0xFFFFFFFF}


def u32(v):
    return v & MASK


# ---------------------------------------------------------------- model ----
# An expression is a tuple; `ev` evaluates it with the language's semantics
# (values are unsigned 32-bit words unless a variable was declared narrower).

def ev(node, env):
    kind = node[0]
    if kind == "const":
        return u32(node[1])
    if kind == "var":
        if node[1] not in env:
            raise KeyError("model: unknown variable %r" % (node[1],))
        return u32(env[node[1]])
    if kind == "bin":
        op, l, r = node[1], ev(node[2], env), ev(node[3], env)
        if op == "+":
            return u32(l + r)
        if op == "-":
            return u32(l - r)
        if op == "*":
            return u32(l * r)
        if op == "&":
            return u32(l & r)
        if op == "|":
            return u32(l | r)
        if op == "^":
            return u32(l ^ r)
        if op == "<<":
            return u32(l << (r & 31))
        if op == ">>":
            return u32(l >> (r & 31))
        if op == "/":
            if r == 0:
                raise ZeroDivisionError("model: division by zero")
            return u32(l // r)
        if op == "%":
            if r == 0:
                raise ZeroDivisionError("model: modulo by zero")
            return u32(l % r)
        raise ValueError(op)
    if kind == "call":
        fn = FUNCS[node[1]]
        args = [ev(a, env) for a in node[2]]
        fenv = dict(zip(fn[0], args))
        if fn[2] is not None:                     # if/else body
            return u32(ev(fn[1], fenv) if ev_cond(fn[2][0], fenv)
                       else ev(fn[2][1], fenv))
        return u32(ev(fn[1], fenv))
    if kind == "arr":
        name = node[1]
        idx = ev(node[2], env)
        if not 0 <= idx < len(env[name]):
            raise IndexError("model: %s[%d] out of bounds (len %d)"
                             % (name, idx, len(env[name])))
        return u32(env[name][idx])
    raise ValueError(kind)


def src_expr(node):
    kind = node[0]
    if kind == "const":
        return str(node[1])
    if kind == "var":
        return node[1]
    if kind == "bin":
        return "(%s %s %s)" % (src_expr(node[2]), node[1], src_expr(node[3]))
    if kind == "call":
        return "%s(%s)" % (node[1], ", ".join(src_expr(a) for a in node[2]))
    if kind == "arr":
        return "%s[%s]" % (node[1], src_expr(node[2]))
    raise ValueError(kind)


def ev_cond(c, env):
    l, r = ev(c[1], env), ev(c[2], env)
    return {"<": l < r, ">": l > r, "<=": l <= r, ">=": l >= r,
            "==": l == r, "!=": l != r}[c[0]]


def src_cond(c):
    return "%s %s %s" % (src_expr(c[1]), c[0], src_expr(c[2]))


FUNCS = {}


# ------------------------------------------------------------ statements ---

class Stmt:
    """One statement: its source lines and how the model applies it."""

    def __init__(self, lines, run):
        self.lines = lines
        self.run = run

    def emit(self, indent, out):
        for l in self.lines:
            out.append(" " * indent + l)


def gen_helpers(rng):
    """1-3 pure helper functions over their parameters."""
    func_src = []
    for fi in range(rng.randint(1, 3)):
        nparams = rng.randint(1, 3)
        params = ["p%d" % i for i in range(nparams)]
        body = rand_expr(rng, params, [], 2, allow_calls=False)
        if rng.random() < 0.3:
            # if/else body with a return in each branch
            cond = rand_cond(rng, params, [])
            e1 = rand_expr(rng, params, [], 2, allow_calls=False)
            e2 = rand_expr(rng, params, [], 2, allow_calls=False)
            FUNCS["h%d" % fi] = (params, e1, (cond, e2))
            func_src.append(
                "fn h%d(%s) @u32 {\n    if (%s) {\n        return %s;\n"
                "    } else {\n        return %s;\n    }\n}"
                % (fi, ", ".join(params), src_cond(cond), src_expr(e1),
                   src_expr(e2)))
        else:
            FUNCS["h%d" % fi] = (params, body, None)
            func_src.append("fn h%d(%s) @u32 {\n    return %s;\n}"
                            % (fi, ", ".join(params), src_expr(body)))
    return func_src


def rand_expr(rng, pool, arrays, depth, allow_calls=True):
    if allow_calls and FUNCS and depth > 0 and rng.random() < 0.18:
        name = rng.choice(list(FUNCS.keys()))
        nparams = len(FUNCS[name][0])
        return ("call", name,
                [rand_expr(rng, pool, arrays, depth - 1) for _ in range(nparams)])
    if depth <= 0 or rng.random() < 0.3:
        r = rng.random()
        if pool and r < 0.45:
            return ("var", rng.choice(pool))
        if arrays and r < 0.62:
            name = rng.choice(list(arrays))
            idx = rng.randrange(len(arrays[name]))
            return ("arr", name, ("const", idx))
        return ("const", rng.randint(0, 100000))
    op = rng.choice(["+", "-", "*", "&", "|", "^", "<<", ">>", "/", "%"])
    l = rand_expr(rng, pool, arrays, depth - 1)
    if op in ("/", "%"):
        r = ("const", rng.randint(1, 9))          # never divide by zero
    elif op in ("<<", ">>"):
        if pool and rng.random() < 0.3:
            r = ("var", rng.choice(pool))         # shift amount comes from a
        else:                                     # variable, masked to 5 bits
            r = ("const", rng.randint(0, 31))
    else:
        r = rand_expr(rng, pool, arrays, depth - 1)
    return ("bin", op, l, r)


def rand_cond(rng, pool, arrays):
    op = rng.choice(["<", ">", "<=", ">=", "==", "!="])
    return (op, rand_expr(rng, pool, arrays, 2), rand_expr(rng, pool, arrays, 1))


def stmt_assign(rng, pool, arrays):
    name = rng.choice(pool)
    e = rand_expr(rng, pool, arrays, 2)
    return Stmt(["%s = %s;" % (name, src_expr(e))],
                lambda env, e=e, name=name: env.__setitem__(name, ev(e, env)))


def stmt_arr_store(rng, pool, arrays, index_pool=None):
    name = rng.choice(list(arrays.keys()))
    if index_pool and rng.random() < 0.5:
        idx = ("var", rng.choice(index_pool))
    else:
        idx = ("const", rng.randrange(len(arrays[name])))
    e = rand_expr(rng, pool, arrays, 2)

    def run(env, name=name, idx=idx, e=e):
        i = ev(idx, env)
        if not 0 <= i < len(env[name]):
            raise IndexError("model: %s[%d] out of bounds" % (name, i))
        env[name][i] = ev(e, env)

    return Stmt(["%s[%s] = %s;" % (name, src_expr(idx), src_expr(e))], run)


def stmt_if(rng, state, depth):
    pool, arrays = state["pool"], state["arrays"]
    cond = rand_cond(rng, pool, arrays)
    then_b = gen_block(rng, state, rng.randint(1, 2), depth + 1)
    else_b = gen_block(rng, state, rng.randint(1, 2), depth + 1)
    lines = ["if (%s) {" % src_cond(cond)]
    for s in then_b:
        s.emit(4, lines)
    lines.append("} else {")
    for s in else_b:
        s.emit(4, lines)
    lines.append("}")

    def run(env, cond=cond, then_b=then_b, else_b=else_b):
        block = then_b if ev_cond(cond, env) else else_b
        for s in block:
            s.run(env)

    return Stmt(lines, run)


def stmt_while(rng, state, depth):
    """Counter loop with a small fixed body; bound keeps it well-defined."""
    pool, arrays = state["pool"], state["arrays"]
    state["ncount"] += 1
    counter = "i%d" % state["ncount"]
    # the loop counter is used as an array index, so it must stay inside
    # every array it can address
    bound = rng.randint(1, min([len(v) for v in arrays.values()] or [3]))
    body = []
    for _ in range(rng.randint(1, 2)):
        if rng.random() < 0.45:
            body.append(stmt_assign(rng, pool, arrays))
        else:
            body.append(stmt_arr_store(rng, pool + [counter], arrays,
                                       index_pool=[counter]))
    lines = ["let %s = 0;" % counter, "while (%s < %d) {" % (counter, bound)]
    for s in body:
        s.emit(4, lines)
    lines.append("    %s = %s + 1;" % (counter, counter))
    lines.append("}")

    def run(env, counter=counter, bound=bound, body=body):
        env[counter] = 0
        while env[counter] < bound:
            for s in body:
                s.run(env)
            env[counter] = u32(env[counter] + 1)

    return Stmt(lines, run)


def stmt_nested(rng, state, depth):
    """Two nested counter loops over an accumulator."""
    pool, arrays = state["pool"], state["arrays"]
    state["ncount"] += 2
    outer, inner = "i%d" % (state["ncount"] - 1), "i%d" % state["ncount"]
    n, m = rng.randint(1, 3), rng.randint(1, 3)
    acc = rng.choice(pool)
    a = rand_expr(rng, [outer, inner, acc], arrays, 1, allow_calls=False)
    b = rand_expr(rng, [outer, inner, acc], arrays, 1, allow_calls=False)
    lines = ["let %s = 0;" % outer, "while (%s < %d) {" % (outer, n),
             "    let %s = 0;" % inner,
             "    while (%s < %d) {" % (inner, m),
             "        %s = %s + (%s);" % (acc, acc, src_expr(a)),
             "        %s = %s + (%s);" % (acc, acc, src_expr(b)),
             "        %s = %s + 1;" % (inner, inner),
             "    }",
             "    %s = %s + 1;" % (outer, outer),
             "}"]

    def run(env, outer=outer, inner=inner, n=n, m=m, acc=acc, a=a, b=b):
        env[outer] = 0
        while env[outer] < n:
            env[inner] = 0
            while env[inner] < m:
                env[acc] = u32(env[acc] + ev(a, env))
                env[acc] = u32(env[acc] + ev(b, env))
                env[inner] = u32(env[inner] + 1)
            env[outer] = u32(env[outer] + 1)

    return Stmt(lines, run)


def stmt_loop_break(rng, state, depth):
    """`loop { ... if (c == k) { break; } }` - bounded by the model."""
    pool, arrays = state["pool"], state["arrays"]
    state["ncount"] += 1
    counter = "i%d" % state["ncount"]
    k = rng.randint(1, 6)
    target = rng.choice(pool)
    e = rand_expr(rng, pool, arrays, 1)
    lines = ["let %s = 0;" % counter,
             "loop {",
             "    %s = %s + %s;" % (target, target, src_expr(e)),
             "    %s = %s + 1;" % (counter, counter),
             "    if (%s == %d) {" % (counter, k),
             "        break;",
             "    }",
             "}"]

    def run(env, counter=counter, k=k, target=target, e=e):
        env[counter] = 0
        while True:
            env[target] = u32(env[target] + ev(e, env))
            env[counter] = u32(env[counter] + 1)
            if env[counter] == k:
                break

    return Stmt(lines, run)


def gen_block(rng, state, n, depth):
    out = []
    for _ in range(n):
        if depth > 1:
            out.append(stmt_assign(rng, state["pool"], state["arrays"]))
            continue
        r = rng.random()
        if r < 0.30:
            out.append(stmt_assign(rng, state["pool"], state["arrays"]))
        elif r < 0.45:
            out.append(stmt_arr_store(rng, state["pool"], state["arrays"]))
        elif r < 0.62:
            out.append(stmt_if(rng, state, depth))
        elif r < 0.85:
            out.append(stmt_while(rng, state, depth))
        elif r < 0.95:
            out.append(stmt_nested(rng, state, depth))
        else:
            out.append(stmt_loop_break(rng, state, depth))
    return out


def gen_program(seed):
    """Build one program: returns (source, expected value)."""
    rng = random.Random(seed)
    FUNCS.clear()

    func_src = gen_helpers(rng)

    lines = []
    env = {}
    pool = []                       # variable names usable in expressions
    arrays = {}                     # name -> [values] (the model's memory)
    state = {"pool": pool, "arrays": arrays, "ncount": 0}

    # ---- locals -------------------------------------------------------
    for i in range(rng.randint(3, 6)):
        name = "v%d" % i
        e = rand_expr(rng, pool, arrays, rng.randint(1, 3))
        if NARROW and rng.random() < 0.2:
            # A narrow variable can only be initialised from a literal that
            # already fits (the type checker refuses a wider value without a
            # cast); it is read back through `as u32`, which zero-extends.
            kind = rng.choice(["u8", "u16"])
            mask = WIDTH_MASK[kind]
            lit = rng.randint(0, mask)
            lines.append("    let %s @%s = %d;" % (name, kind, lit))
            env[name] = lit
            wide = "w%d" % i
            lines.append("    let %s @u32 = (%s as u32);" % (wide, name))
            env[wide] = u32(env[name])
            pool.append(wide)
        else:
            lines.append("    let %s @u32 = %s;" % (name, src_expr(e)))
            env[name] = ev(e, env)
            pool.append(name)

    # ---- one or two arrays -------------------------------------------
    for ai in range(rng.randint(1, 2)):
        aname = "A" if ai == 0 else "B"
        alen = rng.randint(4, 8)
        avals = [rng.randint(0, 255) for _ in range(alen)]
        arrays[aname] = list(avals)
        env[aname] = list(avals)
        lines.append("    let %s @u32 = [%s];"
                     % (aname, ", ".join(str(v) for v in avals)))
        if rng.random() < 0.7:
            idx = rng.randrange(alen)
            e = rand_expr(rng, pool, arrays, 2)
            lines.append("    %s[%d] = %s;" % (aname, idx, src_expr(e)))
            env[aname][idx] = ev(e, env)

    # ---- statements ---------------------------------------------------
    for s in gen_block(rng, state, rng.randint(2, 5), 0):
        s.emit(4, lines)
        s.run(env)

    result = rand_expr(rng, pool, arrays, rng.randint(1, 3))
    lines.append("    return %s;" % src_expr(result))
    expected = ev(result, env)

    src = "\n".join(func_src) + "\nfn test() @u32 {\n" + "\n".join(lines) + "\n}\n"
    return src, expected


DRIVER = {
    "x86": ('root DATA = 0x500000;\nlet __tbuf @u32 = [0, 0, 0, 0];\n', """
fn main() @u32 {
    let __r = test();
    poke(0x500000, __r);
    let __w = syscall(1, 1, 0x500000, 4);
    return 0;
}
"""),
    "bare": ("", "\nfn main() @u32 {\n    return test();\n}\n"),
}


def compile_and_run(brc, src, target, opt, workdir, name):
    prefix, suffix = DRIVER["x86"] if target == "x86" else DRIVER["bare"]
    path = os.path.join(workdir, name + ".br")
    with open(path, "w") as f:
        f.write(prefix + src + suffix)
    ext = {"x86": "elf", "mips": "bin", "mips-le": "bin", "riscv": "bin", "ir": "ir"}[target]
    out = os.path.join(workdir, name + "." + ext)
    if os.environ.get("BRTEST_NO_OPT"):
        tgt = os.environ.get("BRTEST_X86", "x86-linux") if target == "x86" else target
        cmd = [brc, path, "--target", tgt, "-o", out, "--no-color"]
    else:
        cmd = [brc, path, "--target", target, "--optimize", str(opt),
               "-o", out, "--no-color"]
    p = subprocess.run(cmd, capture_output=True, text=True, timeout=120)
    if p.returncode != 0 or not os.path.exists(out):
        tail = [l for l in (p.stdout + p.stderr).strip().splitlines() if l.strip()]
        return None, "compile-error: " + (tail[-1] if tail else "?")
    try:
        if target == "x86":
            os.chmod(out, 0o755)
            r = subprocess.run([out], capture_output=True, timeout=20)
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
    except Exception as e:                       # noqa: BLE001 - reported
        return None, "run-error: %s" % e


def one(args):
    brc, seed, target, opt = args
    src, expected = gen_program(seed)
    workdir = tempfile.mkdtemp(prefix="brfuzz-")
    try:
        got, err = compile_and_run(brc, src, target, opt, workdir, "f%d" % seed)
    finally:
        import shutil
        shutil.rmtree(workdir, ignore_errors=True)
    if got is None:
        return {"seed": seed, "target": target, "opt": opt, "status": "error",
                "detail": err, "expected": expected, "src": src}
    if got == expected:
        return {"seed": seed, "target": target, "opt": opt, "status": "pass",
                "detail": "", "expected": expected, "src": src}
    return {"seed": seed, "target": target, "opt": opt, "status": "mismatch",
            "detail": "got 0x%08x (%d), model says 0x%08x (%d)"
                      % (got, got, expected, expected),
            "expected": expected, "src": src}


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--brc", default=DEFAULT_BRC)
    ap.add_argument("--count", type=int, default=100)
    ap.add_argument("--seed", type=int, default=1)
    ap.add_argument("--targets", default="x86,mips,mips-le,riscv,ir")
    ap.add_argument("--opts", default="0,1,2,3")
    ap.add_argument("--jobs", type=int, default=8)
    ap.add_argument("--emit-dir", default=None, help="write the generated sources here")
    ap.add_argument("--save-failures", default=None,
                    help="copy failing programs here as permanent cases")
    ap.add_argument("--json", default=None)
    args = ap.parse_args()

    if not os.path.exists(args.brc):
        print("compiler not found: %s" % args.brc, file=sys.stderr)
        return 2

    seeds = list(range(args.seed, args.seed + args.count))
    if args.emit_dir:
        os.makedirs(args.emit_dir, exist_ok=True)
        for s in seeds:
            src, expected = gen_program(s)
            with open(os.path.join(args.emit_dir, "fuzz_%d.br" % s), "w") as f:
                f.write("// expect: %d\n// fuzz seed %d\n" % (expected, s) + src)

    targets = [t for t in args.targets.split(",") if t]
    opts = [int(o) for o in args.opts.split(",")]
    tasks = [(args.brc, s, t, o) for s in seeds for t in targets for o in opts]
    results = []
    with ProcessPoolExecutor(max_workers=args.jobs) as ex:
        for r in ex.map(one, tasks):
            results.append(r)

    bad = [r for r in results if r["status"] != "pass"]
    print("=" * 70)
    print("differential: %d programs x %d targets x %d opt levels = %d runs"
          % (len(seeds), len(targets), len(opts), len(results)))
    print("  pass %d   mismatch %d   error %d"
          % (sum(1 for r in results if r["status"] == "pass"),
             sum(1 for r in results if r["status"] == "mismatch"),
             sum(1 for r in results if r["status"] == "error")))
    for r in bad[:40]:
        print("  seed %-6d %-8s O%d  %-9s %s" % (r["seed"], r["target"], r["opt"],
                                                 r["status"], r["detail"]))
    if len(bad) > 40:
        print("  ... %d more" % (len(bad) - 40))

    if args.save_failures:
        os.makedirs(args.save_failures, exist_ok=True)
        seen = set()
        for r in bad:
            if r["seed"] in seen:
                continue
            seen.add(r["seed"])
            name = "fuzz_seed%d.br" % r["seed"]
            with open(os.path.join(args.save_failures, name), "w") as f:
                f.write("// expect: %d\n// fuzz seed %d (%s)\n"
                        % (r["expected"], r["seed"], r["detail"]) + r["src"])
        print("saved %d failing programs to %s" % (len(seen), args.save_failures))

    if args.json:
        with open(args.json, "w") as f:
            json.dump({"results": [{k: v for k, v in r.items() if k != "src"}
                                   for r in results]}, f, indent=1)
        print("wrote %s" % args.json)
    return 0 if not bad else 1


if __name__ == "__main__":
    sys.exit(main())
