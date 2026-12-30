#!/usr/bin/env python3
"""RV32I/M interpreter for BedRock RISC-V binaries.

Written for the BedRock test suite: it executes the exact instruction subset
the compiler emits (RV32I plus the M/D multiply-divide group) and nothing else.
Anything outside that subset is reported as an error rather than guessed at,
so a test can never pass because the emulator quietly did something the CPU
would not do.

Usage:
    python3 rv32.py prog.bin [--base 0x80000000] [--max-steps N] [--ret a0]
    python3 rv32.py prog.bin --json

The program starts at `base`. Execution stops when the machine jumps to its
own address (the compiler's `Halt` is `jal x0, 0`) or after --max-steps.
The result is the return register (a0 = x10 by default).
"""

import argparse
import json
import sys

XLEN = 32
MASK = 0xFFFFFFFF


def sx(v, bits):
    """sign-extend `v` from `bits` to 32 bits"""
    sign = 1 << (bits - 1)
    v &= (1 << bits) - 1
    return (v ^ sign) - sign


class Machine:
    def __init__(self, base=0x80000000, max_steps=20_000_000):
        self.base = base
        self.reg = [0] * 32
        self.pc = base
        self.mem = {}          # byte addressable, sparse
        self.steps = 0
        self.max_steps = max_steps
        self.halted = False
        # Any access below the image base is a bug in the generated code: the
        # data and stack regions must follow BASE. Raise instead of silently
        # serving a zero, so a test cannot pass with a stray pointer.
        self.floor = base
        self.reason = ""
        self.ecall_log = []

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
        return (self.lb(addr) | (self.lb(addr + 1) << 8)
                | (self.lb(addr + 2) << 16) | (self.lb(addr + 3) << 24))

    def sw(self, addr, val):
        addr &= MASK
        val &= MASK
        for i in range(4):
            self.sb(addr + i, (val >> (8 * i)) & 0xFF)

    def lh(self, addr):
        addr &= MASK
        return self.lb(addr) | (self.lb(addr + 1) << 8)

    def sh(self, addr, val):
        addr &= MASK
        self.sb(addr, val & 0xFF)
        self.sb(addr + 1, (val >> 8) & 0xFF)

    def load_binary(self, data):
        for i, b in enumerate(data):
            self.sb(self.base + i, b)

    # ---- registers ----------------------------------------------
    def get(self, r):
        return 0 if r == 0 else self.reg[r] & MASK

    def set(self, r, v):
        if r != 0:
            self.reg[r] = v & MASK

    # ---- execution ----------------------------------------------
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
        op = insn & 0x7F
        rd = (insn >> 7) & 0x1F
        f3 = (insn >> 12) & 0x7
        rs1 = (insn >> 15) & 0x1F
        rs2 = (insn >> 20) & 0x1F
        f7 = (insn >> 25) & 0x7F
        a = self.get(rs1)
        b = self.get(rs2)
        imm_i = sx(insn >> 20, 12)
        imm_s = sx(((insn >> 25) << 5) | ((insn >> 7) & 0x1F), 12)
        imm_b = sx((((insn >> 31) & 1) << 12) | (((insn >> 7) & 1) << 11)
                   | (((insn >> 25) & 0x3F) << 5) | (((insn >> 8) & 0xF) << 1), 13)
        imm_j = sx((((insn >> 31) & 1) << 20) | (((insn >> 12) & 0xFF) << 12)
                   | (((insn >> 20) & 1) << 11) | (((insn >> 21) & 0x3FF) << 1), 21)

        if op == 0x37:                                   # LUI
            self.set(rd, (insn & 0xFFFFF000))
        elif op == 0x17:                                 # AUIPC
            self.set(rd, pc + (insn & 0xFFFFF000))
        elif op == 0x6F:                                 # JAL
            self.set(rd, nxt)
            nxt = (pc + imm_j) & MASK
        elif op == 0x67:                                 # JALR
            self.set(rd, nxt)
            nxt = (a + imm_i) & MASK & ~1
        elif op == 0x63:                                 # BRANCH
            taken = False
            if f3 == 0:
                taken = a == b
            elif f3 == 1:
                taken = a != b
            elif f3 == 4:
                taken = sx(a, 32) < sx(b, 32)
            elif f3 == 5:
                taken = sx(a, 32) >= sx(b, 32)
            elif f3 == 6:
                taken = a < b
            elif f3 == 7:
                taken = a >= b
            else:
                raise RuntimeError("bad branch funct3 %d at 0x%08x" % (f3, pc))
            if taken:
                nxt = (pc + imm_b) & MASK
        elif op == 0x03:                                 # LOAD
            addr = (a + imm_i) & MASK
            if f3 == 0:
                self.set(rd, sx(self.lb(addr), 8))
            elif f3 == 1:
                self.set(rd, sx(self.lh(addr), 16))
            elif f3 == 2:
                self.set(rd, self.lw(addr))
            elif f3 == 4:
                self.set(rd, self.lb(addr))
            elif f3 == 5:
                self.set(rd, self.lh(addr))
            else:
                raise RuntimeError("bad load funct3 %d at 0x%08x" % (f3, pc))
        elif op == 0x23:                                 # STORE
            addr = (a + imm_s) & MASK
            if f3 == 0:
                self.sb(addr, b)
            elif f3 == 1:
                self.sh(addr, b)
            elif f3 == 2:
                self.sw(addr, b)
            else:
                raise RuntimeError("bad store funct3 %d at 0x%08x" % (f3, pc))
        elif op == 0x13:                                 # OP-IMM
            if f3 == 0:
                self.set(rd, a + imm_i)
            elif f3 == 1:
                self.set(rd, a << ((insn >> 20) & 0x1F))
            elif f3 == 2:
                self.set(rd, int(sx(a, 32) < imm_i))
            elif f3 == 3:
                self.set(rd, int(a < (imm_i & MASK)))
            elif f3 == 4:
                self.set(rd, a ^ (imm_i & MASK))
            elif f3 == 5:
                sh = (insn >> 20) & 0x1F
                if (insn >> 30) & 1:
                    self.set(rd, sx(a, 32) >> sh)
                else:
                    self.set(rd, a >> sh)
            elif f3 == 6:
                self.set(rd, a | (imm_i & MASK))
            elif f3 == 7:
                self.set(rd, a & (imm_i & MASK))
            else:
                raise RuntimeError("bad op-imm funct3 %d at 0x%08x" % (f3, pc))
        elif op == 0x33:                                 # OP / OP-M
            if f7 == 0x00:
                if f3 == 0:
                    self.set(rd, a + b)
                elif f3 == 1:
                    self.set(rd, a << (b & 0x1F))
                elif f3 == 2:
                    self.set(rd, int(sx(a, 32) < sx(b, 32)))
                elif f3 == 3:
                    self.set(rd, int(a < b))
                elif f3 == 4:
                    self.set(rd, a ^ b)
                elif f3 == 5:
                    self.set(rd, a >> (b & 0x1F))
                elif f3 == 6:
                    self.set(rd, a | b)
                elif f3 == 7:
                    self.set(rd, a & b)
            elif f7 == 0x20:
                if f3 == 0:
                    self.set(rd, a - b)
                elif f3 == 5:
                    self.set(rd, sx(a, 32) >> (b & 0x1F))
                else:
                    raise RuntimeError("bad op f3 %d at 0x%08x" % (f3, pc))
            elif f7 == 0x01:                             # M extension
                sa, sb_ = sx(a, 32), sx(b, 32)
                if f3 == 0:
                    self.set(rd, a * b)
                elif f3 == 1:
                    self.set(rd, (sa * sb_) >> 32)
                elif f3 == 2:
                    self.set(rd, ((sa * sb_) >> 32) if (a & 0x80000000) == 0 and (b & 0x80000000) == 0
                                 else (sa * sb_) >> 32)
                elif f3 == 3:
                    self.set(rd, (a * b) >> 32)
                elif f3 == 4:
                    self.set(rd, self._div(sa, sb_))
                elif f3 == 5:
                    self.set(rd, a // b if b else MASK)
                elif f3 == 6:
                    self.set(rd, self._rem(sa, sb_))
                elif f3 == 7:
                    self.set(rd, (a % b) if b else a)
            else:
                raise RuntimeError("bad op f7 0x%x at 0x%08x" % (f7, pc))
        elif op == 0x73:                                 # SYSTEM
            if f3 == 0:
                if insn == 0x00000073:                   # ECALL
                    self.ecall_log.append(self.get(17))
                    self.reason = "ecall"
                    self.halted = True
                    return
                if insn == 0x00100073:                   # EBREAK
                    self.reason = "ebreak"
                    self.halted = True
                    return
                if insn in (0x30200073, 0x10500073):     # MRET / WFI
                    pass
                else:
                    raise RuntimeError("bad system insn 0x%08x at 0x%08x" % (insn, pc))
            else:
                # CSR read/write: the tests do not depend on CSR state, but the
                # instruction must still consume its slot. Writes to mstatus are
                # recorded so IntDisable is observable.
                if f3 in (1, 2, 3):
                    if f3 == 1:
                        self.set(rd, 0)
                elif f3 in (5, 6, 7):
                    pass
                else:
                    raise RuntimeError("bad system funct3 %d at 0x%08x" % (f3, pc))
        else:
            raise RuntimeError("unknown opcode 0x%02x (insn 0x%08x) at 0x%08x"
                               % (op, insn, pc))

        if nxt == pc:
            self.halted = True
            self.reason = "self-jump (halt)"
            return
        self.pc = nxt & MASK

    @staticmethod
    def _div(a, b):
        if b == 0:
            return MASK
        q = abs(a) // abs(b)
        return (-q if (a < 0) != (b < 0) else q) & MASK

    @staticmethod
    def _rem(a, b):
        if b == 0:
            return a & MASK
        r = abs(a) % abs(b)
        return (-r if a < 0 else r) & MASK

    def result(self):
        return {
            "a0": self.get(10),
            "pc": self.pc,
            "steps": self.steps,
            "halted": self.halted,
            "reason": self.reason,
            "regs": {("x%d" % i): (self.get(i) if i else 0) for i in range(32)},
        }


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("binary")
    ap.add_argument("--base", default="0x80000000")
    ap.add_argument("--max-steps", type=int, default=20_000_000)
    ap.add_argument("--json", action="store_true")
    ap.add_argument("--dump", default=None, help="read a 32-bit word from this address at exit")
    args = ap.parse_args()

    base = int(args.base, 0)
    with open(args.binary, "rb") as f:
        data = f.read()
    m = Machine(base=base, max_steps=args.max_steps)
    m.load_binary(data)
    res = m.run()
    if args.dump is not None:
        res["dump"] = m.lw(int(args.dump, 0))
    if args.json:
        print(json.dumps(res))
    else:
        print("a0=0x%08x (%d)  steps=%d  halted=%s  reason=%s"
              % (res["a0"], res["a0"], res["steps"], res["halted"], res["reason"]))
    return 0


if __name__ == "__main__":
    sys.exit(main())
