# Bare metal on x86-64 (`--target x86`)

`--target x86` produces a **bootable raw disk image**, not a Linux program.
`--target x86-linux` is the x86-64 Linux ELF target, unchanged.

## Build and run

```bash
brcx kernel.brx --target x86 -o kernel.img
qemu-system-x86_64 -drive format=raw,file=kernel.img
```

No GRUB, no ISO, no assembly in your project, and no `-kernel` flag.

`-kernel` is deliberately not used: it needs a multiboot loader, and the
SeaBIOS that ships with Ubuntu and Linux Mint is not built with multiboot
support. With `-kernel` those machines fall through to network boot and loop
on "Booting from Hard Disk..." forever. A self-contained boot sector boots
the same image on every BIOS.

## What the compiler puts in the file

| offset | contents |
|--------|----------|
| `0x000` | 512-byte boot sector: reads the rest of the image from disk, copies the payload to 1 MiB, enters protected mode, then long mode, then jumps to `0x100090` |
| `0x200` + `0x090` | 32-bit stub: identity page tables, PAE, long mode, far jump to 64-bit |
| `0x200` + `0x1000` | your BedRock code, linked at `0x101000` |
| `0x200` + `0x10000` | data section at `0x110000` |

The stub and the boot sector are emitted by the compiler as bytes, so the
project contains no assembly source: the kernel is written entirely in BedRock.

## Writing to the screen

VGA text memory starts at `0xB8000`, two bytes per cell: character then
attribute. `poke` stores a 64-bit word, so one poke paints four cells:

```bedrock
poke(0xB8000, 0x0F520F640F650F42);   // "BedR", white on black
```

## main() must not return

Bare metal has no kernel to return to. On `--target x86-linux` the compiler
appends an `exit` syscall after `main`; on `--target x86` it now appends a
`cli; hlt` loop instead, because that syscall would fault on bare metal.
End `main` with `loop { }` anyway.

## Limits of this first version

- No interrupts, no keyboard, no memory map handed to the kernel yet.
- `poke`/`peek` are 64-bit; there is no byte or word store yet.
- Code must stay under 60 KiB: code starts at `0x101000`, data at `0x110000`.
- Only one CPU is running and it is whatever core the BIOS picked.
