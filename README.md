<p align="center">
  <img src="assets/banner.png" alt="BedRock. Built from the ground up. A systems language and its own compiler." width="100%">
</p>

<p align="center">
  <a href="https://bedrock.site.je">Website</a> ·
  <a href="https://bedrock.site.je/documentation">Documentation</a> ·
  <a href="https://bedrock.site.je/library">Library</a> ·
  <a href="https://github.com/RaspGrasp/BedRock-Language-Open-Source/releases">Releases</a> ·
  <a href="https://marketplace.visualstudio.com/items?itemName=mrDevRussia.bedrock-lang">VS Code extension</a>
</p>

BedRock is a systems programming language for direct hardware control, with a compiler written from scratch in Rust. It emits machine code for RISC-V, MIPS and x86-64. There is no LLVM, no runtime and no external crate in between.

> **4.0.0 is out (1 January 2027).** The driver is now `brcx`, sources are `.brx`, and `--target` is required; `brc3` and `.br` still work with a deprecation warning until 5.0.0. This tree carries the 30 December fixes to the x86-64 call boundary and to array literal layout. What changed, what is fixed and what is still missing is in [CHANGELOG.md](CHANGELOG.md) and [RELEASE_NOTES_v4.0.0.md](RELEASE_NOTES_v4.0.0.md). The test suite, the differential fuzzer and the corpus runner ship in [tests/](tests/).

```c
root BASE  = 0x80000000;
root DATA  = 0x80010000;
root STACK = 0x80020000;

fn add2(a, b) {
    return a + b;
}

fn main() {
    let z = add2(3, 4);
    poke(0x3FC8F000, z);
}

loop {
}
```

```bash
brc3 app.br --target riscv -o app.bin
```

## Get started

You need [Rust](https://rustup.rs). The compiler has no other dependencies.

```bash
git clone https://github.com/RaspGrasp/BedRock-Language-Open-Source.git
cd BedRock-Language-Open-Source/compiler
cargo build --release
```

Compile the example that ships with the repository:

```bash
./target/release/brc3 ../examples/test.br --target riscv -o test.bin
```

See what the compiler does with it:

```bash
./target/release/brc3 ../examples/test.br --emit-ir
```

A prebuilt 64-bit Linux binary is in [`bin/`](bin).

## Three rules

- **No magic.** What you write is what runs. No garbage collector, no implicit allocation, no virtual dispatch.
- **Output you can audit.** The result is raw machine words. Open it in a hex viewer or `objdump`.
- **Direct hardware control.** `peek`, `poke`, `inb`, `outb` and `asm` reach memory and devices with no layer in the middle.

## The layers

| Layer | What it is |
|---|---|
| **LabelOS** | The system: desktop shell, notification bar, radio and messaging apps |
| **BRX** | The kernel, written in BedRock for the ESP32-C3 |
| **BedRock** | The language |
| **brc3** | The compiler: 18 Rust files, 8,858 lines |
| **Machine code** | RISC-V, MIPS, x86-64 |

This repository holds the language and the compiler. The kernel and the system are described in the [documentation](https://bedrock.site.je/documentation).

## Targets

| `--target` | Output | State |
|---|---|---|
| `riscv` | `.bin`, RV32I/M | Supported |
| `x86` | `.elf`, Linux x86-64 | Supported, see limits |
| `mips`, `mips-le` | `.bin`, MIPS-32 | Supported, no recursion yet |
| `ir` | `.ir`, readable BedRock IR | Supported |
| `arm` | none | Stub only |

`mips` is the default, so pass `--target` when you build for anything else.

<details>
<summary><b>All compiler options</b></summary>

```text
brc3 <file.br> [OPTIONS]
brc3 ins <package>       install a package into ./brc3_lib
brc3 list                list installed packages

-o, --output <path>      output file
-t, --target <arch>      mips | mips-le | riscv | x86 | ir
-O, --optimize <n>       0 to 3, experimental
    --emit-ir            print the IR and stop
    --no-color           plain output
-V, --version
-h, --help
```

</details>

<details>
<summary><b>How a program is compiled</b></summary>

```mermaid
flowchart TD
  A[source.br] --> B[Lexer] --> C[Parser] --> D[Type inference] --> E[Verifier]
  E --> F["Optimizer (optional)"] --> G[BedRock IR]
  G --> H[RISC-V]
  G --> I[MIPS]
  G --> J[x86-64]
```

</details>

## Known limits

BedRock publishes its limits next to its features. The December 2026 reference records 50 defects and 36 open questions, each with its file and line.

- ARM is a stub. RISC-V, MIPS, MIPS-LE, x86-64 (bare metal and Linux) and the IR emitter are the targets that work.
- `brcx ins <package>` fetches single-file modules from the brc3_lib registry. A package that lives in a subdirectory of that repo is not fetched.
- The published module library compiles 1300 of 1820 corpus programs. Every failure comes from a module that needs a sibling module or a symbol this release does not ship; none comes from the compiler.
- Values are one 32-bit word by design. `u64` and `i64` are refused with a diagnostic instead of being truncated quietly.
- The four-optimizer-level results in `tests/results-*.md` describe the 1.0.3 tree only. 4.0.0 removed `--optimize`.
- Windows is untested in this release, and so is the hardware path: the suite runs on emulators and on Linux x86-64, not on a board.

The [v4.0 page](https://bedrock.site.je/v4) lists what has to be fixed before the next major version.

## More

- [BedRock Language Library](https://github.com/RaspGrasp/BedRock-Language-Library): bare-metal libraries and examples
- [brc3_lib](https://github.com/RaspGrasp/brc3_lib): compiler packages
- [bedrock-docs](https://github.com/RaspGrasp/bedrock-docs): documentation source

Found a bug? [Open an issue](https://github.com/RaspGrasp/BedRock-Language-Open-Source/issues) with the source file, the target and the output of `brc3 --version`.

## Credit

BedRock is made by Karim Mohamed Hanafy Abdelgawad. The lexer, parser, typing, IR, optimizers and the MIPS backend are original project work. Later backend and tooling passes used AI assistants for review and routine work, with testing and ownership kept on the author's side.

Released under the [MIT License](LICENSE).
