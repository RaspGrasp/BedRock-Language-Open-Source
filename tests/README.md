# BedRock compiler test suite

Every case is a small BedRock program with the expected result in a header comment:

```bedrock
// expect: 5050
// loops: while accumulating 1..100
fn test() @u32 {
    let i = 1;
    let s = 0;
    while (i <= 100) {
        s = s + i;
        i = i + 1;
    }
    return s;
}
```

The runner wraps each case in a driver and executes it on every target:

| target | how it is executed |
|---|---|
| `x86` | compiled to a Linux ELF64 and run natively (the driver writes the result to stdout) |
| `mips` | `tests/emu/mips32.py`, big endian, result read from `$v0` |
| `mips-le` | `tests/emu/mips32.py`, little endian |
| `riscv` | `tests/emu/rv32.py`, result read from `a0` |
| `ir` | `tests/emu/irvm.py`, a reference interpreter for BedRock-IR |

No target is "checked by eye". If a target cannot be executed the run is reported as an error.

## Running

```bash
cd compiler && cargo build --release     # produces target/release/brc3
cd ..
python3 tests/run_tests.py               # 98 case files x 5 targets x -O0..-O3
python3 tests/run_tests.py --quick       # -O0 only (fast)
python3 tests/run_tests.py --filter loop # cases whose name matches
python3 tests/run_tests.py --targets mips,riscv
python3 tests/run_tests.py --json out.json --md report.md
```

Exit status is 0 when every run passed.

## Case headers

* `// expect: <number>` — the value `test()` must return (decimal or `0x` hex).
* `// base: <address>` — load and run the image at this base instead of `0x80000000`
  (used by `base_relocation`, which checks that DATA and STACK follow BASE).
* `// targets: x86,mips` — run the case only on the listed targets. Used by the
  two call-stack cases, which make a million calls: the instruction-counted
  emulators cannot finish that inside a test run. A case without the header
  runs everywhere, so a full run is 96 x 5 + 2 = 482 runs over 98 files.

The interpreters refuse any memory access below the image base, so a program whose data or stack
region failed to follow `BASE` fails instead of silently reading zeros.

## Executing MIPS and RISC-V without hardware

There is no qemu in this environment, so `tests/emu/mips32.py` and `tests/emu/rv32.py` implement
exactly the instruction subset the backends emit and raise on anything else. A test therefore
cannot pass because an interpreter guessed. `tests/tools/disasm.py` prints the same subset for
reading generated code:

```bash
python3 tests/tools/disasm.py prog.bin --arch mips --le
python3 tests/tools/disasm.py prog.bin --arch riscv
```

## Limits worth knowing

* `BRTEST_MAX_STEPS` (default 2,000,000) caps interpreter steps. `fn_fib` (fib(20), ~580k
  instructions) needs the default; a lower cap makes it fail as a timeout, not a miscompile.
* The interpreters model a flat machine: every address is mapped, except that accesses below the
  image base are rejected.
* `int`/`int_enable`/`save_ctx`/`b`(bnw) have no observable behaviour here, so they are not
  covered by runtime tests.

## Differential testing (`fuzz.py`)

`fuzz.py` generates programs instead of listing them. Each one has randomised
arithmetic, branches, nested loops, `loop`/`break`, function calls and array
reads and writes, and the expected answer is computed in Python with the
language's semantics written out. Only well-defined programs are generated:
no division by zero, no out-of-bounds access, no unbounded loops.

```
python3 tests/fuzz.py --count 500 --seed 1 --jobs 12      # 500 programs, 10,000 runs
python3 tests/fuzz.py --count 50 --emit-dir /tmp/fz      # keep the sources
python3 tests/fuzz.py --count 500 --save-failures tests/cases/fuzz
```

`--seed N` starts the family at N, so a run is reproducible: the two families
used for the delivered results are seeds 1-500 and 5000-5499.

## The real corpus (`corpus.py`)

`corpus.py` compiles every real BedRock program available on every target at
every optimizer level: the 45 modules of `brc3_lib` (vendored in
`tests/corpus/lib`, see its `SOURCE.txt`), `examples/`, the benchmark sources
inside `bedrock_bench_riscv.zip`, and `verification/`. It also builds the whole
library as a single program (`lib-all`), which is how the library is meant to
be used.

```
python3 tests/corpus.py                     # compile everything
python3 tests/corpus.py --run               # also run programs that define main
python3 tests/corpus.py --groups lib-all --run
python3 tests/corpus.py --json out.json --md tests/results-corpus.md
```
