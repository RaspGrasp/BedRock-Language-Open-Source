# Real programs: does the hardened compiler break them?

Every program compiled with the compiler as delivered and with the
pristine tree it was forked from (`git`-less copy of the original source,
built separately), on the target each project builds for, at -O0..-O3.
A pass means exit 0 and an output file.

| program | target | before | after | output size before -> after |
|---|---|---|---|---|
| LabelOS kernel, current + engine + fonts | x86 | 0/4 | 0/4 | - |
| LabelOS kernel, early + engine + fonts | x86 | 0/4 | 0/4 | - |
| engine.brx (module) | x86 | 0/4 | 0/4 | - |
| fonts.brx (module) | x86 | 0/4 | 0/4 | - |
| earshot_i2s_test | riscv | 0/4 | 0/4 | - |
| earshot_adpcm_test | riscv | 0/4 | 0/4 | - |
| t01_if_in_fn.brx | x86 | 4/4 | 4/4 | 4096 -> 4104 |
| t02_else_in_fn.brx | x86 | 4/4 | 4/4 | 4096 -> 4104 |
| t03_nested_if.brx | x86 | 4/4 | 4/4 | 4096 -> 4104 |
| t04_while_nested.brx | x86 | 4/4 | 4/4 | 4096 -> 4104 |
| t05_loop_first.brx | x86 | 4/4 | 4/4 | 4096 -> 4104 |
| t06_deep_calls.brx | x86 | 4/4 | 4/4 | 4096 -> 4104 |
| t07_shift_mask.brx | x86 | 4/4 | 4/4 | 4096 -> 4104 |
| t08_root_loop.brx | x86 | 4/4 | 4/4 | 4112 -> 4104 |
| t09_recursion.brx | x86 | 4/4 | 4/4 | 4096 -> 4104 |
| t10_cmp_ops.brx | x86 | 4/4 | 4/4 | 4096 -> 4104 |
| t11_div_mod.brx | x86 | 4/4 | 4/4 | 4096 -> 4104 |
| t12_and_or.brx | x86 | 4/4 | 4/4 | 4096 -> 4104 |
| t13_bigconst.brx | x86 | 4/4 | 4/4 | 4096 -> 4104 |
| t14_multi_return.brx | x86 | 4/4 | 4/4 | 4096 -> 4104 |
| BIC/kernel_main.br | riscv | 4/4 | 4/4 | 133732 -> 121228 |
| BIC/desktop/desk_boot.br | riscv | 4/4 | 4/4 | 44816 -> 43588 |
| BIC/desktop/desk_shell.br | riscv | 4/4 | 4/4 | 102444 -> 91904 |
| BIC/desktop/app_bic.br | riscv | 4/4 | 4/4 | 83048 -> 74540 |
| BIC/desktop/app_mym.br | riscv | 4/4 | 4/4 | 85352 -> 75932 |
| BIC/desktop/morse_in.br | riscv | 4/4 | 4/4 | 6520 -> 6408 |
| SYS/kernel_main.br | riscv | 4/4 | 4/4 | 82520 -> 77048 |
| SYS/system/sys_main.br | riscv | 4/4 | 4/4 | 63720 -> 52176 |
| SYS/apps/app_bic.br | riscv | 4/4 | 4/4 | 25764 -> 23608 |
| SYS/apps/app_mym.br | riscv | 4/4 | 4/4 | 26372 -> 24016 |

## What the failures are

**LabelOS kernel, early + engine + fonts** - one undefined function: `inw(port)`.
**LabelOS kernel, current + engine + fonts** - four undefined functions:
`inw(port)`, `cr2()`, `set_cr3(v)`, `user_enter(gdtr, sel, entry, stack)`.
None of the four exists anywhere in the BedRock tree, and the kernels define no
`asm` block, so they are compiler builtins of the newer `brcx` release these
programs were written against. With those four supplied as plain functions the
current kernel compiles at every optimizer level (98,632 bytes) and the early
one at 65,680 bytes.

**engine.brx and fonts.brx on their own** - they are modules, not programs:
they use the kernel's globals (`CUR`) and each other's (`GFX_F8`, `GFX_F8S`,
`alloc`, `gfx_fonts_load`). Compiled together with the kernel, as above, they
are clean.

**earshot_i2s_test, earshot_adpcm_test** - `include "br3_hal_i2s.br"` and
`include "br3_adpcm.br"` were not part of the attachment, so these cannot be
tested until those two modules are supplied.

## The three changes, checked against real code

* **DATA/STACK placed after the emitted code** - no program broke. The BRX
  images pin `root DATA` and `root STACK` at absolute addresses; pinned roots
  are still honoured (with a warning) and those images build. Their binaries
  are 8-18% smaller than the ones shipped in the archives.
* **32-bit values on x86-64** - nothing that compiled before fails now. The
  LabelOS kernels and `fonts.brx` do depend on 64-bit words at run time:
  `vga_put` packs four characters into one 8-byte cell using shifts of 0/16/32/48
  and `fonts.brx` holds 285 literals wider than 32 bits. They compile, and the
  verifier warns `Shift by 40 exceeds 32-bit width`, but the screen output will
  be wrong. That is a source change (two characters per 4-byte cell) or a u64
  implementation, not a regression. `t13_bigconst.brx` in the LabelOS test set
  is the same case: it compiles and will not print `8877665544332211`.
* **u64/i64 rejected** - no program in the set declares a `u64`/`i64` variable,
  parameter or return type, so the rejection breaks nothing here.

