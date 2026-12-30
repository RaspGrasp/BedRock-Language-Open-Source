#!/usr/bin/env python3
"""MIPS32 (big- or little-endian) interpreter for BedRock MIPS binaries.

Written for the BedRock test suite. It implements the instruction subset the
MIPS backend emits and raises on anything else, so a passing test cannot come
from the emulator inventing behaviour.

Usage:
    python3 mips32.py prog.bin [--base 0x80000000] [--le] [--max-steps N]
    python3 mips32.py prog.bin --json [--dump 0x80010000]

Execution starts at `base`. The compiler's `Halt` is `j` to itself; that, or
the step limit, ends the run. The result is $v0 ($2).
"""

import argparse
import json
import sys

MASK = 0xFFFFFFFF


def sx(v, bits):
    sign = 1 << (bits - 1)
    v &= (1 << bits) - 1
    return (v ^ sign) - sign


class Machine:
    def __init__(self, base=0x80000000, little_endian=False, max_steps=20_000_000):
        self.base = base
        self.le = little_endian
        self.reg = [0] * 32
        self.hi = 0
        self.lo = 0
        self.pc = base
        self.mem = {}
        self.steps = 0
        self.max_steps = max_steps
        self.halted = False
        # Any access below the image base is a bug in the generated code: the
        # data and stack regions must follow BASE. Raise instead of silently
        # serving a zero, so a test cannot pass with a stray pointer.
        self.floor = base
        self.reason = ""
        self.cop0 = {}

    # ---- memory -------------------------------------------------
    def lb(self, addr):
        if (addr & MASK) < self.floor:
            raise RuntimeError("memory read below image base: 0x%08x" % (addr & MASK))
        return self.mem.get(addr & MASK, 0)

    def sb(self, addr, val):
        if (addr & MASK) < self.floor:
            raise RuntimeError("memory write below image base: 0x%08x" % (addr & MASK))
        self.mem[addr & MASK] = val & 0xFF

    def lw(self, addr):
        addr &= MASK
        b = [self.lb(addr + i) for i in range(4)]
        if self.le:
            return b[0] | (b[1] << 8) | (b[2] << 16) | (b[3] << 24)
        return (b[0] << 24) | (b[1] << 16) | (b[2] << 8) | b[3]

    def sw(self, addr, val):
        addr &= MASK
        val &= MASK
        if self.le:
            order = [(val >> (8 * i)) & 0xFF for i in range(4)]
        else:
            order = [(val >> (8 * (3 - i))) & 0xFF for i in range(4)]
        for i in range(4):
            self.sb(addr + i, order[i])

    def lh(self, addr):
        addr &= MASK
        b0, b1 = self.lb(addr), self.lb(addr + 1)
        return (b0 | (b1 << 8)) if self.le else ((b0 << 8) | b1)

    def sh(self, addr, val):
        addr &= MASK
        if self.le:
            self.sb(addr, val & 0xFF)
            self.sb(addr + 1, (val >> 8) & 0xFF)
        else:
            self.sb(addr, (val >> 8) & 0xFF)
            self.sb(addr + 1, val & 0xFF)

    def load_binary(self, data):
        for i, b in enumerate(data):
            self.sb(self.base + i, b)

    # ---- registers ----------------------------------------------
    def get(self, r):
        return self.reg[r] & MASK

    def set(self, r, v):
        if r != 0:
            self.reg[r] = v & MASK

    def run(self):
        while not self.halted:
            if self.steps >= self.max_steps:
                self.reason = "step limit (%d) reached" % self.max_steps
                break
            self.step()
        return self.result()

    def step(self):
        pc = self.pc
        insn = self.lw(pc)
        self.steps += 1
        nxt = (pc + 4) & MASK
        op = (insn >> 26) & 0x3F
        rs = (insn >> 21) & 0x1F
        rt = (insn >> 16) & 0x1F
        rd = (insn >> 11) & 0x1F
        sa = (insn >> 6) & 0x1F
        fn = insn & 0x3F
        imm = insn & 0xFFFF
        simm = sx(imm, 16)

        if op == 0x00:                                   # SPECIAL
            if fn == 0x00:
                self.set(rd, self.get(rt) << sa)
            elif fn == 0x02:
                self.set(rd, self.get(rt) >> sa)
            elif fn == 0x03:
                self.set(rd, sx(self.get(rt), 32) >> sa)
            elif fn == 0x04:
                self.set(rd, self.get(rt) << (self.get(rs) & 0x1F))
            elif fn == 0x06:
                self.set(rd, self.get(rt) >> (self.get(rs) & 0x1F))
            elif fn == 0x07:
                self.set(rd, sx(self.get(rt), 32) >> (self.get(rs) & 0x1F))
            elif fn == 0x08:                             # JR
                nxt = self.get(rs)
            elif fn == 0x09:                             # JALR
                self.set(rd, nxt)
                nxt = self.get(rs)
            elif fn == 0x10:                             # MFHI
                self.set(rd, self.hi)
            elif fn == 0x11:                             # MTHI
                self.hi = self.get(rs)
            elif fn == 0x12:                             # MFLO
                self.set(rd, self.lo)
            elif fn == 0x13:                             # MTLO
                self.lo = self.get(rs)
            elif fn == 0x18:                             # MULT
                p = sx(self.get(rs), 32) * sx(self.get(rt), 32)
                self.lo = p & MASK
                self.hi = (p >> 32) & MASK
            elif fn == 0x19:                             # MULTU
                p = self.get(rs) * self.get(rt)
                self.lo = p & MASK
                self.hi = (p >> 32) & MASK
            elif fn == 0x1A:                             # DIV
                a, b = sx(self.get(rs), 32), sx(self.get(rt), 32)
                if b == 0:
                    self.lo, self.hi = 0xFFFFFFFF, a & MASK
                else:
                    q = abs(a) // abs(b)
                    q = -q if (a < 0) != (b < 0) else q
                    r = a - q * b
                    self.lo, self.hi = q & MASK, r & MASK
            elif fn == 0x1B:                             # DIVU
                a, b = self.get(rs), self.get(rt)
                if b == 0:
                    self.lo, self.hi = MASK, a
                else:
                    self.lo, self.hi = a // b, a % b
            elif fn == 0x20:                             # ADD (traps on overflow on real hw)
                self.set(rd, self.get(rs) + self.get(rt))
            elif fn == 0x21:                             # ADDU
                self.set(rd, self.get(rs) + self.get(rt))
            elif fn == 0x22:
                self.set(rd, self.get(rs) - self.get(rt))
            elif fn == 0x23:                             # SUBU
                self.set(rd, self.get(rs) - self.get(rt))
            elif fn == 0x24:
                self.set(rd, self.get(rs) & self.get(rt))
            elif fn == 0x25:
                self.set(rd, self.get(rs) | self.get(rt))
            elif fn == 0x26:
                self.set(rd, self.get(rs) ^ self.get(rt))
            elif fn == 0x27:                             # NOR
                self.set(rd, ~(self.get(rs) | self.get(rt)))
            elif fn == 0x2A:                             # SLT
                self.set(rd, int(sx(self.get(rs), 32) < sx(self.get(rt), 32)))
            elif fn == 0x2B:                             # SLTU
                self.set(rd, int(self.get(rs) < self.get(rt)))
            elif fn in (0x0C, 0x0D):                     # SYSCALL / BREAK
                self.reason = "syscall/break"
                self.halted = True
                return
            else:
                raise RuntimeError("bad SPECIAL funct 0x%02x at 0x%08x" % (fn, pc))
        elif op == 0x02:                                 # J
            nxt = ((pc + 4) & 0xF0000000) | ((insn & 0x03FFFFFF) << 2)
        elif op == 0x03:                                 # JAL
            self.set(31, nxt)
            nxt = ((pc + 4) & 0xF0000000) | ((insn & 0x03FFFFFF) << 2)
        elif op == 0x04:                                 # BEQ
            if self.get(rs) == self.get(rt):
                nxt = (pc + 4 + (simm << 2)) & MASK
        elif op == 0x05:                                 # BNE
            if self.get(rs) != self.get(rt):
                nxt = (pc + 4 + (simm << 2)) & MASK
        elif op == 0x06:                                 # BLEZ
            if sx(self.get(rs), 32) <= 0:
                nxt = (pc + 4 + (simm << 2)) & MASK
        elif op == 0x07:                                 # BGTZ
            if sx(self.get(rs), 32) > 0:
                nxt = (pc + 4 + (simm << 2)) & MASK
        elif op == 0x01:                                 # REGIMM
            if rt == 0x00:                               # BLTZ
                if sx(self.get(rs), 32) < 0:
                    nxt = (pc + 4 + (simm << 2)) & MASK
            elif rt == 0x01:                             # BGEZ
                if sx(self.get(rs), 32) >= 0:
                    nxt = (pc + 4 + (simm << 2)) & MASK
            elif rt == 0x10:                             # BLTZAL
                self.set(31, nxt)
                if sx(self.get(rs), 32) < 0:
                    nxt = (pc + 4 + (simm << 2)) & MASK
            elif rt == 0x11:                             # BGEZAL
                self.set(31, nxt)
                if sx(self.get(rs), 32) >= 0:
                    nxt = (pc + 4 + (simm << 2)) & MASK
            else:
                raise RuntimeError("bad REGIMM rt %d at 0x%08x" % (rt, pc))
        elif op == 0x08:                                 # ADDI
            self.set(rt, self.get(rs) + simm)
        elif op == 0x09:                                 # ADDIU
            self.set(rt, self.get(rs) + simm)
        elif op == 0x0A:                                 # SLTI
            self.set(rt, int(sx(self.get(rs), 32) < simm))
        elif op == 0x0B:                                 # SLTIU
            self.set(rt, int(self.get(rs) < (simm & MASK)))
        elif op == 0x0C:                                 # ANDI
            self.set(rt, self.get(rs) & imm)
        elif op == 0x0D:                                 # ORI
            self.set(rt, self.get(rs) | imm)
        elif op == 0x0E:                                 # XORI
            self.set(rt, self.get(rs) ^ imm)
        elif op == 0x0F:                                 # LUI
            self.set(rt, imm << 16)
        elif op == 0x20:                                 # LB
            self.set(rt, sx(self.lb((self.get(rs) + simm) & MASK), 8))
        elif op == 0x21:                                 # LH
            self.set(rt, sx(self.lh((self.get(rs) + simm) & MASK), 16))
        elif op == 0x23:                                 # LW
            self.set(rt, self.lw((self.get(rs) + simm) & MASK))
        elif op == 0x24:                                 # LBU
            self.set(rt, self.lb((self.get(rs) + simm) & MASK))
        elif op == 0x25:                                 # LHU
            self.set(rt, self.lh((self.get(rs) + simm) & MASK))
        elif op == 0x28:                                 # SB
            self.sb((self.get(rs) + simm) & MASK, self.get(rt))
        elif op == 0x29:                                 # SH
            self.sh((self.get(rs) + simm) & MASK, self.get(rt))
        elif op == 0x2B:                                 # SW
            self.sw((self.get(rs) + simm) & MASK, self.get(rt))
        elif op == 0x10:                                 # COP0
            rs_f = rs
            if rs_f == 0x00:                             # MFC0
                self.set(rt, self.cop0.get(rd, 0))
            elif rs_f == 0x04:                           # MTC0
                self.cop0[rd] = self.get(rt)
            else:
                raise RuntimeError("bad COP0 rs %d at 0x%08x" % (rs_f, pc))
        else:
            raise RuntimeError("unknown opcode 0x%02x (insn 0x%08x) at 0x%08x"
                               % (op, insn, pc))

        if nxt == pc:
            self.halted = True
            self.reason = "self-jump (halt)"
            return
        self.pc = nxt & MASK

    def result(self):
        return {
            "v0": self.get(2),
            "pc": self.pc,
            "steps": self.steps,
            "halted": self.halted,
            "reason": self.reason,
            "regs": {"$%d" % i: self.get(i) for i in range(32)},
        }


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("binary")
    ap.add_argument("--base", default="0x80000000")
    ap.add_argument("--le", action="store_true")
    ap.add_argument("--max-steps", type=int, default=20_000_000)
    ap.add_argument("--json", action="store_true")
    ap.add_argument("--dump", default=None)
    args = ap.parse_args()

    with open(args.binary, "rb") as f:
        data = f.read()
    m = Machine(base=int(args.base, 0), little_endian=args.le, max_steps=args.max_steps)
    m.load_binary(data)
    res = m.run()
    if args.dump is not None:
        res["dump"] = m.lw(int(args.dump, 0))
    if args.json:
        print(json.dumps(res))
    else:
        print("v0=0x%08x (%d)  steps=%d  halted=%s  reason=%s"
              % (res["v0"], res["v0"], res["steps"], res["halted"], res["reason"]))
    return 0


if __name__ == "__main__":
    sys.exit(main())
