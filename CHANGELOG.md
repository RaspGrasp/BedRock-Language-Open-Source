# Changelog

## 4.0.0 (December 2026)

Hardening pass on the 4.0.0 tree. The version stays 4.0.0: this is the release
build of the version already published, with the backend defects below fixed and
the test suite that found them added to the repository.

### Fixed
- x86-64, both `x86` bare metal and `x86-linux`: an operand that names a data
  slot (a root variable) was materialised through R11, the same scratch register
  that already held the instruction's other operand, so one operand destroyed the
  other. Two symptoms: `poke(0x3010, R)` with `root R = 1234` stored R's value
  into R's own slot instead of 0x3010, and `1600 / D` with `root D = 80` divided
  the divisor's slot address by 80 and returned 65536, because the dividend had
  been overwritten before the divide. The store emitters now compute the value
  before the address, which is the order `Put` already used, and the division
  keeps its dividend in RAX instead of R11 (`tests/cases/store_root_value.br`,
  `div_root_divisor.br`, `rem_root_divisor.br`).
- Data labels are scoped to the function that declares them. A string or array
  literal is labelled with its variable's name in a symbol table shared by the
  whole file, so two functions that each wrote `let s = "..."` (or
  `let a @u32 = [...]`) produced two symbols with the same name: the second
  overwrote the first, and both functions read the last literal - which is how a
  helper with its own `let s = "ok"` ends up printing another function's string.
  Inside a function the label is now `f$s`; a file-scope literal keeps its bare
  name, and a local still shadows a global of the same name
  (`tests/cases/string_same_name_two_functions.br`,
  `string_root_and_local_same_name.br`, `array_same_name_two_functions.br`,
  `string_and_array_same_name.br`).
- Windows and every console: ANSI colour. The compiler now asks the Windows
  console to interpret ANSI escapes at startup (ENABLE_VIRTUAL_TERMINAL_PROCESSING
  on the stdout handle, the same thing rustc does), so a plain `cmd` or PowerShell
  window shows colour instead of raw escape sequences; the call is Windows-only,
  and it returns quietly when there is no console or an old Windows refuses the
  mode, so a redirected stream keeps the previous behaviour. Colour is also
  decided once for the whole run from stdout instead of from stderr, which it
  was painting anyway: `brcx --help > notes.txt` used to write escape codes into
  the file whenever stderr was still a terminal, and now the file is clean.
- x86-64, both `x86` bare metal and `x86-linux`: a function call never released
  the argument slots it pushed. The callee reads its arguments out of the
  caller's frame (`[rbp+16+8i]`) and does not pop them, and the caller left rsp
  where the pushes had put it, so every call permanently consumed eight bytes
  per argument. A loop that calls a function therefore walked the stack down by
  eight bytes an iteration: 1,000,000 two-argument calls in a loop died with
  SIGSEGV on the Linux target, and on a small fixed stack the frames reach
  whatever sits below them, which is how a program ends up with its own string
  data and locals overwritten by stale stack contents. The caller now adds
  8 x arguments back to rsp after the call returns
  (`tests/cases/call_stack_release.br`, `tests/cases/call_stack_release_two_args.br`,
  both limited to x86 because the instruction-counted emulators cannot run a
  million calls; `tests/run_tests.py` gained an optional `// targets:` header
  for that).
- x86-64, both `x86` bare metal and `x86-linux`: an array literal was written
  into the data segment twice. The `compile()` prepass that exists so `&name`
  resolves during emit laid it out at 8 bytes an element, and the emit pass then
  appended a second copy at 4 bytes an element. A five-element `u32` literal
  cost 60 bytes instead of 20, every array symbol pointed at the second copy
  (`&a` was `0x500028` instead of `0x500000`), and because that second copy was
  appended after every string, an array declared before a string landed after it
  in memory. That last part was the one place where the x86 data layout
  disagreed with MIPS and RISC-V, which lay data out in declaration order. The
  prepass is now the only place data is laid out, at the same 4-byte stride the
  code indexes with, and the emit pass skips `Df` the way it already skipped
  `StrData`. Reproducer: a program that declares `let a @u32 = [1, 2, 3];`, then
  `let s = "AB";`, and returns 1 when `&a < &s` gave 0 on x86 and 1 on every
  other target before the change; it now gives 1 everywhere
  (`tests/cases/array_before_string_order.br`). Also added
  `tests/cases/array_last_element.br` and `tests/cases/array_literal_stride.br`.
- MIPS: `__a0` return mapping to `$v0`; long branch expansion instead of a
  truncated 16-bit offset; BASE-derived DATA and stack layout; one stack pointer
  for frames and pushes; the return-address slot; string data emission; indirect
  `jalr`.
- RISC-V: argument byte count; BASE-derived defaults.
- x86-64, both `x86` bare metal and `x86-linux`: language arithmetic emitted
  32-bit (add, sub, and, or, xor, imul, div, idiv, shifts, compare) with
  zero-extension after each result; `cdq` for 32-bit divide and explicit RDX
  setup; variable shift counts masked to 31; 32-bit array stores and loads
  (`Put`/`Get`) kept separate from the 64-bit raw `peek`/`poke`; `Df` emits four
  bytes per element; indirect calls and function addresses; frame size derived
  from the spill count instead of a fixed 0x400.
- Casts: `expr as u8|u16|u32|i8|i16|i32`, handled in lexer, parser, AST and type
  inference and lowered before codegen. `as u64/i64/bool` is refused with an
  explanation.
- Parser: a keyword used as a name is a hard error with a message, instead of a
  silent exit 1.
- `brcx ins <package>`: the registry URLs now match the layout the brc3_lib
  repository actually publishes (flat `<name>.br` modules), so package install
  works again instead of returning 404 for every name.

### Build
The Linux x86-64 `brcx` in this package is the maintainer's build of this tree, shipped as built. The release is verified against that binary, whose SHA-256 is in `SHA256SUMS.txt`, rather than against a local rebuild, because a Rust build on a different toolchain does not reproduce the same bytes.

### Added
- `tests/`: 98 language cases across five targets (x86-64, MIPS, MIPS-LE,
  RISC-V, IR), a differential fuzzer that compares every target against an
  independent model, and a corpus runner over the published module library.
  96 cases run on all five targets and 2 are x86-only (`// targets: x86`,
  because they make a million calls and the instruction-counted emulators
  cannot run that inside a test), so a full run is 96 x 5 + 2 = 482 runs.
- `PATCH-NOTES.txt`: the local patch list, with the reason for each change.
- `README.md`: the 32-bit value model stated as a design decision.

### Changed
- `--optimize` removed, because it had no reliable effect. The
  four-optimizer-level results in `tests/results-*.md` describe the 1.0.3 tree
  only.

### Known limits
- `brcx ins <package>` fetches single-file modules from the brc3_lib registry.
  A package that lives in a subdirectory of that repo is not fetched.
- The published module library compiles 1300 of 1820 corpus programs. Every
  failure comes from a module that needs a sibling module or a symbol this
  release does not ship; none comes from the compiler.

## Credit and scope

Compiler core lexer parser typing IR optimizers and the long MIPS line are
original project work. Later backend and tooling passes used assistants for
review and grunt work with testing and ownership kept on the author side.
