# Migration to BedRock 4.0.0

## Quick checklist
- [ ] Rename sources `.br` → `.brx`
- [ ] Update scripts: `brc3` → `brcx`
- [ ] Always pass `--target` (e.g. `riscv32`, `mips`, `x86`, `ir`)
- [ ] Remove `-O` / `--optimize` from scripts
- [ ] Update includes if tools assumed `.br` only

## Rename command
```bash
find . -type f -name '*.br' ! -path './target/*' -print0 | while IFS= read -r -d '' f; do
  mv -n "$f" "${f%.br}.brx"
done
```

## Example
```bash
brcx kernel_main.brx --target riscv32 -o brx.bin
```
