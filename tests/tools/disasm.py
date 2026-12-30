#!/usr/bin/env python3
"""Minimal MIPS32 / RV32I disassembler for BedRock raw binaries.

The test suite executes MIPS and RISC-V binaries on the interpreters in
tests/emu/. This tool is for looking at what the compiler emitted when a test
fails: it decodes the same instruction subset the backends generate.

Usage:
    python3 disasm.py prog.bin --arch mips [--base 0x80000000] [--le]
    python3 disasm.py prog.bin --arch riscv [--base 0x80000000]
    python3 disasm.py prog.bin --arch mips --label 0x80000040   # mark an address
"""

import argparse
import sys

MASK = 0xFFFFFFFF

MIPS_SPECIAL = {
    0x00: "sll", 0x02: "srl", 0x03: "sra", 0x04: "sllv", 0x06: "srlv",
    0x07: "srav", 0x08: "jr", 0x09: "jalr", 0x10: "mfhi", 0x11: "mthi",
    0x12: "mflo", 0x13: "mtlo", 0x18: "mult", 0x19: "multu", 0x1A: "div",
    0x1B: "divu", 0x20: "add", 0x21: "addu", 0x22: "sub", 0x23: "subu",
    0x24: "and", 0x25: "or", 0x26: "xor", 0x27: "nor", 0x2A: "slt",
    0x2B: "sltu", 0x0C: "syscall", 0x0D: "break",
}
MIPS_R3 = {"sll", "srl", "sra", "sllv", "srlv", "srav", "add", "addu", "sub",
           "subu", "and", "or", "xor", "nor", "slt", "sltu"}
MIPS_OP = {
    0x02: "j", 0x03: "jal", 0x04: "beq", 0x05: "bne", 0x06: "blez", 0x07: "bgtz",
    0x08: "addi", 0x09: "addiu", 0x0A: "slti", 0x0B: "sltiu", 0x0C: "andi",
    0x0D: "ori", 0x0E: "xori", 0x0F: "lui", 0x20: "lb", 0x21: "lh", 0x23: "lw",
    0x24: "lbu", 0x25: "lhu", 0x28: "sb", 0x29: "sh", 0x2B: "sw", 0x10: "cop0",
}

REG = ["zero", "at", "v0", "v1", "a0", "a1", "a2", "a3",
       "t0", "t1", "t2", "t3", "t4", "t5", "t6", "t7",
       "s0", "s1", "s2", "s3", "s4", "s5", "s6", "s7",
       "t8", "t9", "k0", "k1", "gp", "sp", "fp", "ra"]


def sx(v, bits):
    sign = 1 << (bits - 1)
    v &= (1 << bits) - 1
    return (v ^ sign) - sign


def dis_mips(w, pc):
    op = (w >> 26) & 0x3F
    rs = (w >> 21) & 0x1F
    rt = (w >> 16) & 0x1F
    rd = (w >> 11) & 0x1F
    sa = (w >> 6) & 0x1F
    fn = w & 0x3F
    imm = w & 0xFFFF
    simm = sx(imm, 16)
    if w == 0:
        return "nop"
    if op == 0:
        name = MIPS_SPECIAL.get(fn)
        if name is None:
            return ".word 0x%08x" % w
        if name in ("jr", "jalr"):
            return "%s $%s" % (name, REG[rs]) if name == "jr" else "%s $%s, $%s" % (name, REG[rd], REG[rs])
        if name in ("mfhi", "mflo"):
            return "%s $%s" % (name, REG[rd])
        if name in ("mthi", "mtlo"):
            return "%s $%s" % (name, REG[rs])
        if name in ("mult", "multu", "div", "divu"):
            return "%s $%s, $%s" % (name, REG[rs], REG[rt])
        if name in ("sll", "srl", "sra"):
            return "%s $%s, $%s, %d" % (name, REG[rd], REG[rt], sa)
        if name in ("sllv", "srlv", "srav"):
            return "%s $%s, $%s, $%s" % (name, REG[rd], REG[rt], REG[rs])
        return "%s $%s, $%s, $%s" % (name, REG[rd], REG[rs], REG[rt])
    name = MIPS_OP.get(op)
    if name is None:
        return ".word 0x%08x" % w
    if name == "j" or name == "jal":
        target = ((pc + 4) & 0xF0000000) | ((w & 0x03FFFFFF) << 2)
        return "%s 0x%08x" % (name, target)
    if name in ("beq", "bne"):
        return "%s $%s, $%s, 0x%08x" % (name, REG[rs], REG[rt], (pc + 4 + (simm << 2)) & MASK)
    if name in ("blez", "bgtz"):
        return "%s $%s, 0x%08x" % (name, REG[rs], (pc + 4 + (simm << 2)) & MASK)
    if op == 0x01:
        sub = "bltz" if rt == 0 else "bgez" if rt == 1 else "regimm%d" % rt
        return "%s $%s, 0x%08x" % (sub, REG[rs], (pc + 4 + (simm << 2)) & MASK)
    if name == "lui":
        return "lui $%s, 0x%04x" % (REG[rt], imm)
    if name in ("lw", "lb", "lbu", "lh", "lhu", "sw", "sb", "sh"):
        return "%s $%s, %d($%s)" % (name, REG[rt], simm, REG[rs])
    if op == 0x10:
        return "mfc0/mtc0 $%s, $%s" % (REG[rt], REG[rd])
    return "%s $%s, $%s, %d" % (name, REG[rt], REG[rs], simm)


RV_R3 = {0x33: "add", 0x00: "add"}  # placeholder, handled below


def dis_riscv(w, pc):
    op = w & 0x7F
    rd = (w >> 7) & 0x1F
    f3 = (w >> 12) & 0x7
    rs1 = (w >> 15) & 0x1F
    rs2 = (w >> 20) & 0x1F
    f7 = (w >> 25) & 0x7F
    imm_i = sx(w >> 20, 12)
    imm_s = sx(((w >> 25) << 5) | ((w >> 7) & 0x1F), 12)
    imm_b = sx((((w >> 31) & 1) << 12) | (((w >> 7) & 1) << 11)
               | (((w >> 25) & 0x3F) << 5) | (((w >> 8) & 0xF) << 1), 13)
    imm_j = sx((((w >> 31) & 1) << 20) | (((w >> 12) & 0xFF) << 12)
               | (((w >> 20) & 1) << 11) | (((w >> 21) & 0x3FF) << 1), 21)
    X = ["x%d" % i for i in range(32)]
    ABI = {0: "zero", 1: "ra", 2: "sp", 3: "gp", 4: "tp", 5: "t0", 6: "t1", 7: "t2",
           8: "s0", 9: "s1", 10: "a0", 11: "a1", 12: "a2", 13: "a3", 14: "a4",
           15: "a5", 16: "a6", 17: "a7", 18: "s2", 19: "s3", 20: "s4", 21: "s5",
           22: "s6", 23: "s7", 24: "s8", 25: "s9", 26: "s10", 27: "s11",
           28: "t3", 29: "t4", 30: "t5", 31: "t6"}
    if w == 0x00000013:
        return "nop"
    if op == 0x37:
        return "lui %s, 0x%05x" % (ABI[rd], (w >> 12) & 0xFFFFF)
    if op == 0x17:
        return "auipc %s, 0x%05x" % (ABI[rd], (w >> 12) & 0xFFFFF)
    if op == 0x6F:
        return "jal %s, 0x%08x" % (ABI[rd], (pc + imm_j) & MASK)
    if op == 0x67:
        return "jalr %s, %d(%s)" % (ABI[rd], imm_i, ABI[rs1])
    if op == 0x63:
        name = {0: "beq", 1: "bne", 4: "blt", 5: "bge", 6: "bltu", 7: "bgeu"}.get(f3, "branch%d" % f3)
        return "%s %s, %s, 0x%08x" % (name, ABI[rs1], ABI[rs2], (pc + imm_b) & MASK)
    if op == 0x03:
        name = {0: "lb", 1: "lh", 2: "lw", 4: "lbu", 5: "lhu"}.get(f3, "load%d" % f3)
        return "%s %s, %d(%s)" % (name, ABI[rd], imm_i, ABI[rs1])
    if op == 0x23:
        name = {0: "sb", 1: "sh", 2: "sw"}.get(f3, "store%d" % f3)
        return "%s %s, %d(%s)" % (name, ABI[rs2], imm_s, ABI[rs1])
    if op == 0x13:
        name = {0: "addi", 2: "slti", 3: "sltiu", 4: "xori", 6: "ori", 7: "andi"}.get(f3)
        if f3 == 1:
            return "slli %s, %s, %d" % (ABI[rd], ABI[rs1], (w >> 20) & 0x1F)
        if f3 == 5:
            n = "srai" if (w >> 30) & 1 else "srli"
            return "%s %s, %s, %d" % (n, ABI[rd], ABI[rs1], (w >> 20) & 0x1F)
        return "%s %s, %s, %d" % (name or "opimm%d" % f3, ABI[rd], ABI[rs1], imm_i)
    if op == 0x33:
        if f7 == 0x01:
            name = {0: "mul", 1: "mulh", 2: "mulhsu", 3: "mulhu", 4: "div",
                    5: "divu", 6: "rem", 7: "remu"}.get(f3, "m%d" % f3)
            return "%s %s, %s, %s" % (name, ABI[rd], ABI[rs1], ABI[rs2])
        name = {0: ("add" if f7 == 0 else "sub"), 1: "sll", 2: "slt", 3: "sltu",
                4: "xor", 5: ("srl" if f7 == 0 else "sra"), 6: "or", 7: "and"}.get(f3, "op%d" % f3)
        return "%s %s, %s, %s" % (name, ABI[rd], ABI[rs1], ABI[rs2])
    if op == 0x73:
        return {0x00000073: "ecall", 0x00100073: "ebreak", 0x30200073: "mret",
                0x10500073: "wfi"}.get(w, "csr 0x%08x" % w)
    return ".word 0x%08x" % w


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("binary")
    ap.add_argument("--arch", choices=["mips", "riscv"], required=True)
    ap.add_argument("--base", default="0x80000000")
    ap.add_argument("--le", action="store_true")
    ap.add_argument("--label", action="append", default=[], help="address to annotate")
    args = ap.parse_args()
    base = int(args.base, 0)
    data = open(args.binary, "rb").read()
    marks = {int(x, 0) for x in args.label}
    for i in range(0, len(data) - 3, 4):
        chunk = data[i:i + 4]
        w = int.from_bytes(chunk, "little" if args.le else "big")
        addr = base + i
        mark = "<-- " if addr in marks else "    "
        if args.arch == "mips":
            print("%s0x%08x: %08x  %s" % (mark, addr, w, dis_mips(w, addr)))
        else:
            print("%s0x%08x: %08x  %s" % (mark, addr, w, dis_riscv(w, addr)))
    return 0


if __name__ == "__main__":
    sys.exit(main())
