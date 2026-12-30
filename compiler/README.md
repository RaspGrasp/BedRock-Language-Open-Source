# BedRock Compiler (`brcx`) — v4.0.0

Breaking release. See [RELEASE_NOTES_v4.0.0.md](RELEASE_NOTES_v4.0.0.md).

> **This tree carries the 30 December 2026 changes.** Four defects are fixed on
> top of the 24 December package - a call leaked its argument slots on the
> stack, an array literal was written into the data segment twice, an operand
> naming a root variable was loaded through the register that held the other
> operand, and string and array labels were shared across functions - and the
> compiler now turns on ANSI colour for the Windows console itself and decides
> colour from stdout rather than stderr. The four codegen fixes have regression
> cases in `tests/cases/`; the console path is Windows-only and is not exercised
> by the suite. All five have entries in `CHANGELOG.md` and `PATCH-NOTES.txt`. `START-HERE.txt` opens with the details. Build it the same
> way: `cargo build --release`, then `./target/release/brcx app.brx --target
> x86-linux -o app`. The prebuilt binaries in `bin-linux-x86_64/` and `dist/`
> come from this tree.

```bash
cargo build --release
./target/release/brcx app.brx --target riscv32 -o app.bin
```

## Values are one 32-bit word

Every value in BedRock is a single 32-bit word. That is a design decision, not an
unfinished feature. The targets this compiler aims at have 32-bit addresses and
pointers, and their registers, loads, stores and arithmetic are built around a
32-bit word. u64 and i64 are not supported, and the compiler refuses them with a
diagnostic instead of truncating them quietly. When a program needs more than 32
bits, keep the value in a pair of u32 variables and carry the high half yourself:
add the low halves, then add the high halves plus the carry out of the low add.
The same shape covers 64-bit counters, timestamps and addresses.

- Binary: **brcx** (shim **brc3** deprecated)
- Extension: **.brx** (`.br` deprecated)
- `--target` required
- `--optimize` removed

## Credit and scope

Compiler core lexer parser typing IR optimizers and the long MIPS line are
original project work. Later backend and tooling passes used assistants for
review and grunt work with testing and ownership kept on the author side.

The test suite, the differential fuzzer and the corpus runner in `tests/` came
out of that review work. They are part of the repository so the claims above can
be checked by running them.
