#!/usr/bin/env python3
"""Reference interpreter for BedRock-IR text (the `-t ir` target).

The IR is the compiler's own intermediate form; running it directly separates
"the front end computed the wrong program" from "a backend emitted the wrong
machine code". This is a model of the IR as the backends read it, not a
hardware simulator: it exists so the test suite can execute the `ir` target
and localise a failure.

Usage:
    python3 irvm.py prog.ir [--json]
"""

import argparse
import json
import re
import sys

MASK = 0xFFFFFFFF


def sx(v, bits):
    sign = 1 << (bits - 1)
    v &= (1 << bits) - 1
    return (v ^ sign) - sign


class IrVm:
    def __init__(self, max_steps=5_000_000):
        self.code = []            # list of (op, [operands]) or ("label", name)
        self.labels = {}
        # A vreg name is scoped to the function that uses it: the backends give
        # each function its own register allocation, so a callee's `n` is not
        # the caller's `n`. Roots (Rdf) and %__a0 are shared.
        self.scopes = [{}]
        self.globals = {}
        self.global_names = set()
        self.vregs = {}
        self.mem = {}
        self.stack = []
        self.callstack = []
        self.data_addr = 0x80010000
        self.syms = {}
        self.cf = (0, 0)
        self.pc = 0
        self.steps = 0
        self.max_steps = max_steps
        self.reason = ""
        self.trace = []

    # ---- parsing ------------------------------------------------
    def parse(self, text):
        for raw in text.splitlines():
            line = raw.rstrip()
            if not line.strip():
                continue
            if line.lstrip().startswith(";"):
                continue
            if not line.startswith(" "):
                # label definition: "name:"
                m = re.match(r"^([A-Za-z_.$][\w.$]*):\s*$", line)
                if m:
                    self.labels[m.group(1)] = len(self.code)
                    self.code.append(("label", [m.group(1)]))
                    continue
                raise RuntimeError("unparsed IR line: %r" % raw)
            body = line.strip()
            if ";" in body:
                body = body.split(";", 1)[0].rstrip()
            parts = body.split(None, 1)
            op = parts[0]
            rest = parts[1] if len(parts) > 1 else ""
            operands = self.split_operands(rest)
            # `Mf name` defines the entry point of a function: `Cal name`
            # jumps to it, so it is a label as well as an instruction.
            if op == "Mf" and operands:
                self.labels[operands[0].strip()] = len(self.code)
            self.code.append((op, operands))

    @staticmethod
    def split_operands(rest):
        out = []
        cur = ""
        in_str = False
        for ch in rest:
            if ch == '"':
                in_str = not in_str
                cur += ch
            elif ch == "," and not in_str:
                out.append(cur.strip())
                cur = ""
            else:
                cur += ch
        if cur.strip():
            out.append(cur.strip())
        return out

    # ---- operand resolution -------------------------------------
    def vget(self, name):
        if name == "__a0" or name in self.global_names:
            return self.globals.get(name, 0)
        for scope in reversed(self.scopes):
            if name in scope:
                return scope[name]
        return 0

    def vset(self, name, value):
        value &= MASK
        if name == "__a0" or name in self.global_names:
            self.globals[name] = value
            return
        self.scopes[-1][name] = value

    def val(self, op):
        op = op.strip()
        if op.startswith("%"):
            return self.vget(op[1:]) & MASK
        if op.startswith('"'):
            return op.strip('"')
        if op == "_":
            return 0
        if re.match(r"^-?\d+$", op):
            return int(op) & MASK
        if re.match(r"^0x[0-9a-fA-F]+$", op):
            return int(op, 16) & MASK
        # bare word: a data symbol or a code label
        if op in self.syms:
            return self.syms[op]
        if op in self.labels:
            return 0x80000000 + 4 * self.labels[op]
        return 0

    def put(self, op, value):
        op = op.strip()
        if op.startswith("%"):
            self.vset(op[1:], value)
        else:
            raise RuntimeError("cannot assign to %r" % op)

    def lw(self, addr):
        addr &= MASK
        return (self.mem.get(addr, 0) | (self.mem.get(addr + 1, 0) << 8)
                | (self.mem.get(addr + 2, 0) << 16) | (self.mem.get(addr + 3, 0) << 24))

    def sw(self, addr, val):
        addr &= MASK
        for i in range(4):
            self.mem[addr + i] = (val >> (8 * i)) & 0xFF

    # ---- execution ----------------------------------------------
    def run(self):
        # The module begins with its header (root/global initialisers) and then
        # a Go to the entry block, so execution starts at the first instruction.
        self.pc = 0
        while True:
            if self.steps >= self.max_steps:
                self.reason = "step limit"
                break
            if self.pc < 0 or self.pc >= len(self.code):
                self.reason = "pc out of range"
                break
            op, ops = self.code[self.pc]
            self.steps += 1
            if self.step(op, ops):
                break
        return {"a0": self.globals.get("__a0", 0) & MASK,
                "steps": self.steps, "reason": self.reason}

    def step(self, op, ops):
        """returns True when the program ends"""
        if op == "label":
            self.pc += 1
            return False
        if op == "Mf":
            self.scopes.append({})
            self.pc += 1
            return False
        if op in ("Mk", "Comment", "IntDisable"):
            self.pc += 1
            return False
        if op == "Halt":
            self.reason = "halt"
            return True
        if op == "Go":
            self.pc = self.labels[ops[0]]
            return False
        if op == "Mov":
            self.put(ops[0], self.val(ops[1]))
            self.pc += 1
            return False
        if op in ("Add", "Sub", "Mul", "Div", "Rem", "And", "Orr", "Xor", "Shl", "Shr"):
            dst, a, b = ops[0], self.val(ops[1]), self.val(ops[2])
            signed = len(ops) > 3 and self.val(ops[3]) != 0
            sa, sb = sx(a, 32), sx(b, 32)
            if op == "Add":
                r = a + b
            elif op == "Sub":
                r = a - b
            elif op == "Mul":
                r = a * b
            elif op == "Div":
                if b == 0:
                    r = MASK if not signed else MASK
                elif signed:
                    q = abs(sa) // abs(sb)
                    r = (-q if (sa < 0) != (sb < 0) else q)
                else:
                    r = a // b
            elif op == "Rem":
                if b == 0:
                    r = a if signed else MASK
                elif signed:
                    r = sa - (abs(sa) // abs(sb)) * abs(sb) * (1 if sa >= 0 else -1)
                    r = -(abs(sa) % abs(sb)) if sa < 0 else abs(sa) % abs(sb)
                else:
                    r = a % b
            elif op == "And":
                r = a & b
            elif op == "Orr":
                r = a | b
            elif op == "Xor":
                r = a ^ b
            elif op == "Shl":
                r = a << (b & 31)
            elif op == "Shr":
                r = (sa >> (b & 31)) if signed else (a >> (b & 31))
            self.put(dst, r)
            self.pc += 1
            return False
        if op == "Not":
            self.put(ops[0], ~self.val(ops[1]))
            self.pc += 1
            return False
        if op == "Rdf":
            name = ops[0].strip().lstrip("%")
            self.global_names.add(name)
            self.globals[name] = self.val(ops[1]) & MASK
            self.pc += 1
            return False
        if op == "Df":
            name = ops[0]
            self.syms[name] = self.data_addr
            self.sw(self.data_addr, self.val(ops[1]))
            self.data_addr += 4
            self.pc += 1
            return False
        if op == "StrData":
            name = ops[0]
            s = self.val(ops[1])
            self.syms[name] = self.data_addr
            for i, ch in enumerate(s.encode()):
                self.mem[self.data_addr + i] = ch
            self.mem[self.data_addr + len(s)] = 0
            self.data_addr += (len(s) + 1 + 3) & ~3
            self.pc += 1
            return False
        if op in ("Get", "Peek"):
            self.put(ops[0], self.lw(self.val(ops[1])))
            self.pc += 1
            return False
        if op in ("Bri", "Put", "Poke"):
            self.sw(self.val(ops[1]), self.val(ops[0]))
            self.pc += 1
            return False
        if op in ("Inb", "Outb"):
            self.put(ops[0], 0) if op == "Inb" else None
            self.pc += 1
            return False
        if op == "Cf":
            self.cf = (self.val(ops[0]), self.val(ops[1]))
            self.pc += 1
            return False
        if op == "Jf":
            cond = self.val(ops[0])
            a, b = self.cf
            taken = {
                "==": a == b, "!=": a != b,
                "<": sx(a, 32) < sx(b, 32), ">=": sx(a, 32) >= sx(b, 32),
                ">": sx(a, 32) > sx(b, 32), "<=": sx(a, 32) <= sx(b, 32),
                "<u": a < b, ">=u": a >= b, ">u": a > b, "<=u": a <= b,
            }.get(cond, False)
            if taken:
                self.pc = self.labels[ops[1]]
            else:
                self.pc += 1
            return False
        if op == "Psh":
            self.stack.append(self.val(ops[0]))
            self.pc += 1
            return False
        if op == "Pop":
            self.put(ops[0], self.stack.pop() if self.stack else 0)
            self.pc += 1
            return False
        if op == "Cal":
            target = ops[0].strip()
            self.callstack.append(self.pc + 1)
            if target.startswith("%"):
                addr = self.val(target)
                idx = None
                for name, i in self.labels.items():
                    if 0x80000000 + 4 * i == addr:
                        idx = i
                        break
                if idx is None:
                    raise RuntimeError("call through unknown address 0x%08x" % addr)
                self.pc = idx
                return False
            self.pc = self.labels[target]
            return False
        if op == "Ret":
            if ops:
                self.put("%__a0", self.val(ops[0]))
            if len(self.scopes) > 1:
                self.scopes.pop()
            if not self.callstack:
                self.reason = "ret with empty call stack"
                return True
            self.pc = self.callstack.pop()
            return False
        if op == "Syscall":
            self.pc += 1
            return False
        if op in ("Asm", "Bnw", "Int", "SaveCtx", "RestoreCtx", "Const"):
            self.pc += 1
            return False
        raise RuntimeError("unhandled IR op %r at %d" % (op, self.pc))


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("irfile")
    ap.add_argument("--json", action="store_true")
    ap.add_argument("--max-steps", type=int, default=5_000_000)
    args = ap.parse_args()
    vm = IrVm(max_steps=args.max_steps)
    with open(args.irfile) as f:
        vm.parse(f.read())
    res = vm.run()
    if args.json:
        print(json.dumps(res))
    else:
        print("a0=0x%08x (%d)  steps=%d  reason=%s"
              % (res["a0"], res["a0"], res["steps"], res["reason"]))
    return 0


if __name__ == "__main__":
    sys.exit(main())
