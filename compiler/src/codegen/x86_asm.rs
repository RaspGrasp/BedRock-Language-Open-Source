// x86_asm.rs - a small Intel-syntax assembler for `asm("...")`.
//
// On MIPS an asm string is a raw instruction word and on RISC-V it is either a
// mnemonic or a raw word. On x86 there is no fixed instruction size, so an asm
// string here is Intel-syntax text: one instruction per line, lines separated
// by newlines or semicolons. The subset below covers what a bare-metal kernel
// needs to say that the language has no form for - mostly instructions that
// touch the processor's own registers.
//
// A line the assembler does not understand is reported and skipped, which is
// what the x86 backend used to do with every line. A bare hex word is also
// skipped: on x86 a word is not an instruction boundary, so emitting
// "00000013" would mean `add [rax], al`, not a nop.

/// One encoded instruction, plus anything the caller should warn about.
pub fn assemble(text: &str) -> (Vec<u8>, Vec<String>) {
    let mut out = Vec::new();
    let mut warn = Vec::new();
    for raw_line in text.split(|c| c == '\n' || c == ';') {
        let line = strip_comment(raw_line).trim();
        if line.is_empty() {
            continue;
        }
        match encode(line) {
            Ok(mut bytes) => out.append(&mut bytes),
            Err(e) => warn.push(format!("{}: {}", line, e)),
        }
    }
    (out, warn)
}

fn strip_comment(line: &str) -> &str {
    for (i, c) in line.char_indices() {
        if c == '#' || (c == '/' && line[i..].starts_with("//")) {
            return &line[..i];
        }
    }
    line
}

// ── registers ────────────────────────────────────────────
// (number 0-15, size in bytes)
const GPR8: [&str; 16] = [
    "al", "cl", "dl", "bl", "spl", "bpl", "sil", "dil", "r8b", "r9b", "r10b", "r11b", "r12b",
    "r13b", "r14b", "r15b",
];
const GPR16: [&str; 16] = [
    "ax", "cx", "dx", "bx", "sp", "bp", "si", "di", "r8w", "r9w", "r10w", "r11w", "r12w", "r13w",
    "r14w", "r15w",
];
const GPR32: [&str; 16] = [
    "eax", "ecx", "edx", "ebx", "esp", "ebp", "esi", "edi", "r8d", "r9d", "r10d", "r11d", "r12d",
    "r13d", "r14d", "r15d",
];
const GPR64: [&str; 16] = [
    "rax", "rcx", "rdx", "rbx", "rsp", "rbp", "rsi", "rdi", "r8", "r9", "r10", "r11", "r12", "r13",
    "r14", "r15",
];

fn parse_reg(name: &str) -> Option<(u8, u8)> {
    let n = name.trim().to_ascii_lowercase();
    for (i, r) in GPR8.iter().enumerate() {
        if *r == n {
            return Some((i as u8, 1));
        }
    }
    for (i, r) in GPR16.iter().enumerate() {
        if *r == n {
            return Some((i as u8, 2));
        }
    }
    for (i, r) in GPR32.iter().enumerate() {
        if *r == n {
            return Some((i as u8, 4));
        }
    }
    for (i, r) in GPR64.iter().enumerate() {
        if *r == n {
            return Some((i as u8, 8));
        }
    }
    None
}

// Control registers named in asm: cr0, cr2, cr3, cr4.
fn parse_cr(name: &str) -> Option<u8> {
    let n = name.trim().to_ascii_lowercase();
    match n.as_str() {
        "cr0" => Some(0),
        "cr2" => Some(2),
        "cr3" => Some(3),
        "cr4" => Some(4),
        _ => None,
    }
}

// ── operands ─────────────────────────────────────────────
#[derive(Clone, Copy, Debug)]
enum Op {
    Reg(u8, u8),
    Cr(u8),
    Imm(i64),
    Mem { base: Option<u8>, disp: i64, size: Option<u8> },
}

fn parse_size(word: &str) -> Option<u8> {
    match word.to_ascii_lowercase().as_str() {
        "byte" | "byteptr" | "byte ptr" => Some(1),
        "word" | "wordptr" | "word ptr" => Some(2),
        "dword" | "dwordptr" | "dword ptr" => Some(4),
        "qword" | "qwordptr" | "qword ptr" => Some(8),
        _ => None,
    }
}

fn parse_num(s: &str) -> Option<i64> {
    let t = s.trim();
    let (neg, t) = match t.strip_prefix('-') {
        Some(rest) => (true, rest.trim()),
        None => (false, t),
    };
    let v = if let Some(h) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        i64::from_str_radix(h, 16).ok()?
    } else if let Some(b) = t.strip_prefix("0b").or_else(|| t.strip_prefix("0B")) {
        i64::from_str_radix(b, 2).ok()?
    } else {
        t.parse::<i64>().ok()?
    };
    Some(if neg { -v } else { v })
}

fn parse_operand(text: &str, size_hint: Option<u8>) -> Result<Op, String> {
    let t = text.trim();
    if t.is_empty() {
        return Err("empty operand".into());
    }
    if let Some((i, s)) = parse_reg(t) {
        return Ok(Op::Reg(i, s));
    }
    if let Some(c) = parse_cr(t) {
        return Ok(Op::Cr(c));
    }
    if let Some(v) = parse_num(t) {
        return Ok(Op::Imm(v));
    }
    if t.starts_with('[') {
        if !t.ends_with(']') {
            return Err("unterminated [".into());
        }
        let inner = &t[1..t.len() - 1];
        let mut base = None;
        let mut disp = 0i64;
        let mut sign = 1i64;
        let mut saw = false;
        for piece in inner.split_whitespace() {
            let p = piece.trim();
            if p == "+" {
                sign = 1;
                continue;
            }
            if p == "-" {
                sign = -1;
                continue;
            }
            if let Some((i, _)) = parse_reg(p) {
                if base.is_some() {
                    return Err("only one base register per memory operand".into());
                }
                base = Some(i);
                saw = true;
                continue;
            }
            match parse_num(p) {
                Some(v) => {
                    disp += sign * v;
                    sign = 1;
                    saw = true;
                }
                None => return Err(format!("cannot parse '{}' in a memory operand", p)),
            }
        }
        if !saw {
            return Err("empty memory operand".into());
        }
        return Ok(Op::Mem { base, disp, size: size_hint });
    }
    Err(format!("unknown operand '{}'", t))
}

// ── encoding helpers ─────────────────────────────────────
struct Enc {
    bytes: Vec<u8>,
}

impl Enc {
    fn new() -> Self {
        Enc { bytes: Vec::new() }
    }
    fn u8(&mut self, b: u8) {
        self.bytes.push(b);
    }
    fn u16(&mut self, v: u16) {
        self.bytes.extend_from_slice(&v.to_le_bytes());
    }
    fn u32(&mut self, v: u32) {
        self.bytes.extend_from_slice(&v.to_le_bytes());
    }
    fn u64(&mut self, v: u64) {
        self.bytes.extend_from_slice(&v.to_le_bytes());
    }
    fn rex(&mut self, w: bool, r: u8, x: u8, b: u8) {
        let rex = 0x40 | ((w as u8) << 3) | ((r >> 3) << 2) | ((x >> 3) << 1) | (b >> 3);
        if rex != 0x40 {
            self.u8(rex);
        }
    }
    fn modrm(&mut self, mode: u8, reg: u8, rm: u8) {
        self.u8((mode << 6) | ((reg & 7) << 3) | (rm & 7));
    }
    // r/m field for a memory operand; returns the mod bits used.
    fn mem(&mut self, reg_field: u8, base: Option<u8>, disp: i64) {
        match base {
            None => {
                // [disp32]: mod=00, rm=100 (SIB), SIB scale=0 index=100(none) base=101
                self.modrm(0, reg_field, 4);
                self.u8(0x25);
                self.u32(disp as u32);
            }
            Some(b) => {
                let (mode, wide) = if disp == 0 && (b & 7) != 5 {
                    (0u8, false)
                } else if disp >= -128 && disp <= 127 {
                    (1u8, false)
                } else {
                    (2u8, true)
                };
                // rsp/r12 as base needs a SIB byte.
                if (b & 7) == 4 {
                    self.modrm(mode, reg_field, 4);
                    self.u8(0x24); // scale 0, index 100 (none), base 100 (rsp)
                } else {
                    self.modrm(mode, reg_field, b);
                }
                if mode == 1 {
                    self.u8(disp as i8 as u8);
                } else if wide {
                    self.u32(disp as u32);
                }
            }
        }
    }
    // r/m field for a register-or-memory operand; returns the operand size in
    // bytes when it comes from the operand.
    fn rm(&mut self, reg_field: u8, op: &Op, imm_size: Option<u8>) -> u8 {
        match op {
            Op::Reg(i, s) => {
                self.modrm(3, reg_field, *i);
                *s
            }
            Op::Mem { base, disp, size } => {
                self.mem(reg_field, *base, *disp);
                size.or(imm_size).unwrap_or(4)
            }
            Op::Imm(_) => 4,
            Op::Cr(_) => 8,
        }
    }
}

fn size_of(op: &Op) -> Option<u8> {
    match op {
        Op::Reg(_, s) => Some(*s),
        Op::Mem { size, .. } => *size,
        Op::Imm(_) => None,
        Op::Cr(_) => None,
    }
}

fn is_mem(op: &Op) -> bool {
    matches!(op, Op::Mem { .. })
}

/// Immediate width to emit for an ALU group instruction.
fn imm_width(size: u8, v: i64) -> u8 {
    if size == 8 && (v > i32::MAX as i64 || v < i32::MIN as i64) {
        4 // 64-bit ALU with a sign-extended imm32 is all x86 offers
    } else if v >= -128 && v <= 127 {
        1
    } else {
        4
    }
}

fn encode(line: &str) -> Result<Vec<u8>, String> {
    let mut parts = line.splitn(2, char::is_whitespace);
    let mnem = parts.next().unwrap_or("").to_ascii_lowercase();
    let rest = parts.next().unwrap_or("").trim();
    let mut e = Enc::new();

    // Split operands, keeping "byte ptr [..]" style prefixes attached.
    let raw_ops = split_operands(rest);
    let mut size_hint: Option<u8> = None;
    let mut ops_text: Vec<String> = Vec::new();
    for t in raw_ops {
        // "byte ptr [x]", "byte [x]" and "byte" alone all set the size of the
        // memory operand that follows.
        let lower = t.to_ascii_lowercase();
        let mut consumed = false;
        for prefix in ["byte ptr", "word ptr", "dword ptr", "qword ptr", "byte", "word", "dword", "qword"] {
            if lower.starts_with(prefix) {
                let after = &t[prefix.len()..];
                if after.is_empty() || after.starts_with(char::is_whitespace) {
                    if let Some(sz) = parse_size(prefix) {
                        size_hint = Some(sz);
                        let rest = after.trim();
                        if !rest.is_empty() {
                            ops_text.push(rest.to_string());
                        }
                        consumed = true;
                    }
                    break;
                }
            }
        }
        if !consumed {
            ops_text.push(t);
        }
    }
    let mut ops: Vec<Op> = Vec::new();
    for (i, t) in ops_text.iter().enumerate() {
        let hint = if i == 0 && is_mem_text(t) { size_hint } else { None };
        ops.push(parse_operand(t, hint)?);
    }

    match mnem.as_str() {
        "nop" => e.u8(0x90),
        "pause" => {
            e.u8(0xF3);
            e.u8(0x90)
        }
        "cli" => e.u8(0xFA),
        "sti" => e.u8(0xFB),
        "hlt" => e.u8(0xF4),
        "ret" | "retq" => e.u8(0xC3),
        "leave" => e.u8(0xC9),
        "iretq" => {
            e.u8(0x48);
            e.u8(0xCF)
        }
        "int3" => e.u8(0xCC),
        "cpuid" => {
            e.u8(0x0F);
            e.u8(0xA2)
        }
        "rdtsc" => {
            e.u8(0x0F);
            e.u8(0x31)
        }
        "rdmsr" => {
            e.u8(0x0F);
            e.u8(0x32)
        }
        "wrmsr" => {
            e.u8(0x0F);
            e.u8(0x30)
        }
        "swapgs" => {
            e.u8(0x0F);
            e.u8(0x01);
            e.u8(0xF8)
        }
        "sysretq" => {
            e.u8(0x48);
            e.u8(0x0F);
            e.u8(0x07)
        }
        "lfence" => {
            e.u8(0x0F);
            e.u8(0xAE);
            e.u8(0xE8)
        }
        "mfence" => {
            e.u8(0x0F);
            e.u8(0xAE);
            e.u8(0xF0)
        }
        "sfence" => {
            e.u8(0x0F);
            e.u8(0xAE);
            e.u8(0xF8)
        }
        "int" => {
            let v = imm_of(&ops, 0)?;
            e.u8(0xCD);
            e.u8(v as u8);
        }
        "push" | "pop" => {
            let (i, s) = reg_of(&ops, 0)?;
            if s != 8 {
                return Err("push/pop take a 64-bit register".into());
            }
            e.rex(false, 0, 0, i);
            e.u8(if mnem == "push" { 0x50 } else { 0x58 } + (i & 7));
        }
        "inc" | "dec" => {
            let op = ops.first().ok_or("missing operand")?;
            let (i, s) = match op {
                Op::Reg(i, s) => (*i, *s),
                _ => return Err("inc/dec take a register".into()),
            };
            e.rex(s == 8, 0, 0, i);
            if s == 1 {
                e.u8(0xFE);
                e.modrm(3, if mnem == "inc" { 0 } else { 1 }, i);
            } else {
                e.u8(0xFF);
                e.modrm(3, if mnem == "inc" { 0 } else { 1 }, i);
            }
        }
        "lgdt" | "lidt" => {
            let op = ops.first().ok_or("missing operand")?;
            e.rex(false, 0, 0, 0);
            e.u8(0x0F);
            e.u8(0x01);
            let digit = if mnem == "lgdt" { 2 } else { 3 };
            let (base, disp) = match op {
                Op::Mem { base, disp, .. } => (*base, *disp),
                Op::Reg(i, _) => {
                    // lgdt rax is not a form x86 has; treat a register as [reg]
                    (Some(*i), 0)
                }
                _ => return Err("lgdt/lidt take a memory operand".into()),
            };
            e.mem(digit, base, disp);
        }
        "ltr" => {
            let (i, _) = reg_of(&ops, 0)?;
            e.rex(false, 0, 0, i);
            e.u8(0x0F);
            e.u8(0x00);
            e.modrm(3, 3, i);
        }
        "invlpg" => {
            let op = ops.first().ok_or("missing operand")?;
            let (base, disp) = match op {
                Op::Mem { base, disp, .. } => (*base, *disp),
                _ => return Err("invlpg takes a memory operand".into()),
            };
            e.u8(0x0F);
            e.u8(0x01);
            e.mem(7, base, disp);
        }
        "mov" => return encode_mov(&mut e, &ops),
        "add" | "or" | "and" | "sub" | "xor" | "cmp" | "adc" | "sbb" | "test" => {
            return encode_alu(&mut e, &mnem, &ops)
        }
        other => return Err(format!("not an instruction this assembler knows ('{}')", other)),
    }
    Ok(e.bytes)
}

fn is_mem_text(t: &str) -> bool {
    t.trim_start().starts_with('[')
}

fn imm_of(ops: &[Op], i: usize) -> Result<i64, String> {
    match ops.get(i) {
        Some(Op::Imm(v)) => Ok(*v),
        Some(_) => Err("expected an immediate".into()),
        None => Err("missing operand".into()),
    }
}

fn reg_of(ops: &[Op], i: usize) -> Result<(u8, u8), String> {
    match ops.get(i) {
        Some(Op::Reg(r, s)) => Ok((*r, *s)),
        Some(_) => Err("expected a register".into()),
        None => Err("missing operand".into()),
    }
}

fn encode_mov(e: &mut Enc, ops: &[Op]) -> Result<Vec<u8>, String> {
    if ops.len() != 2 {
        return Err("mov takes two operands".into());
    }
    match (&ops[0], &ops[1]) {
        // mov cr, r64 / mov r64, cr
        (Op::Cr(c), Op::Reg(r, _)) => {
            e.rex(false, *c, 0, *r);
            e.u8(0x0F);
            e.u8(0x22);
            e.modrm(3, *c, *r);
        }
        (Op::Reg(r, _), Op::Cr(c)) => {
            e.rex(false, *c, 0, *r);
            e.u8(0x0F);
            e.u8(0x20);
            e.modrm(3, *c, *r);
        }
        (Op::Reg(d, ds), Op::Imm(v)) => {
            let size = *ds;
            if size == 1 {
                e.rex(false, 0, 0, *d);
                e.u8(0xB0 + (d & 7));
                e.u8(*v as u8);
            } else {
                e.rex(size == 8, 0, 0, *d);
                e.u8(0xB8 + (d & 7));
                match size {
                    2 => e.u16(*v as u16),
                    8 => e.u64(*v as u64),
                    _ => e.u32(*v as u32),
                }
            }
        }
        (Op::Reg(d, ds), Op::Reg(s, ss)) => {
            let size = if *ds != 0 { *ds } else { *ss };
            e.rex(size == 8, *s, 0, *d);
            e.u8(0x89);
            e.modrm(3, *s, *d);
        }
        (Op::Reg(d, ds), mem) if is_mem(mem) => {
            let size = size_of(mem).unwrap_or(*ds);
            e.rex(size == 8, *d, 0, 0);
            e.u8(0x8B);
            e.rm(*d, mem, Some(*ds));
        }
        (mem, Op::Reg(s, ss)) if is_mem(mem) => {
            let size = size_of(mem).unwrap_or(*ss);
            e.rex(size == 8, *s, 0, 0);
            e.u8(0x89);
            e.rm(*s, mem, Some(*ss));
        }
        (mem, Op::Imm(v)) if is_mem(mem) => {
            let size = size_of(mem).unwrap_or(4);
            e.rex(size == 8, 0, 0, 0);
            if size == 1 {
                e.u8(0xC6);
                e.rm(0, mem, Some(1));
                e.u8(*v as u8);
            } else {
                e.u8(0xC7);
                e.rm(0, mem, Some(size));
                e.u32(*v as u32);
            }
        }
        _ => return Err("mov: unsupported operand pair".into()),
    }
    Ok(std::mem::take(&mut e.bytes))
}

fn encode_alu(e: &mut Enc, mnem: &str, ops: &[Op]) -> Result<Vec<u8>, String> {
    if ops.len() != 2 {
        return Err(format!("{} takes two operands", mnem));
    }
    let digit: u8 = match mnem {
        "add" => 0,
        "or" => 1,
        "adc" => 2,
        "sbb" => 3,
        "and" => 4,
        "sub" => 5,
        "xor" => 6,
        "cmp" => 7,
        "test" => 0,
        _ => return Err("unsupported ALU operation".into()),
    };
    if mnem == "test" {
        match (&ops[0], &ops[1]) {
            (Op::Reg(r, s), Op::Reg(r2, _)) => {
                e.rex(*s == 8, *r2, 0, *r);
                e.u8(0x85);
                e.modrm(3, *r2, *r);
            }
            (Op::Reg(r, s), Op::Imm(v)) => {
                e.rex(*s == 8, 0, 0, *r);
                e.u8(0xF7);
                e.modrm(3, 0, *r);
                e.u32(*v as u32);
            }
            _ => return Err("test: unsupported operand pair".into()),
        }
        return Ok(std::mem::take(&mut e.bytes));
    }
    match (&ops[0], &ops[1]) {
        (Op::Reg(d, ds), Op::Reg(s, _)) => {
            e.rex(*ds == 8, *s, 0, *d);
            e.u8(0x01 | (digit << 3));
            e.modrm(3, *s, *d);
        }
        (Op::Reg(d, ds), Op::Imm(v)) => {
            let size = *ds;
            let w = imm_width(size, *v);
            e.rex(size == 8, 0, 0, *d);
            if w == 1 {
                e.u8(0x83);
                e.modrm(3, digit, *d);
                e.u8(*v as i8 as u8);
            } else {
                e.u8(0x81);
                e.modrm(3, digit, *d);
                e.u32(*v as u32);
            }
        }
        (mem, Op::Reg(s, ss)) if is_mem(mem) => {
            let size = size_of(mem).unwrap_or(*ss);
            e.rex(size == 8, *s, 0, 0);
            e.u8(0x01 | (digit << 3));
            e.rm(*s, mem, Some(*ss));
        }
        (Op::Reg(d, ds), mem) if is_mem(mem) => {
            let size = size_of(mem).unwrap_or(*ds);
            e.rex(size == 8, *d, 0, 0);
            e.u8(0x03 | (digit << 3));
            e.rm(*d, mem, Some(*ds));
        }
        (mem, Op::Imm(v)) if is_mem(mem) => {
            let size = size_of(mem).unwrap_or(4);
            e.rex(size == 8, 0, 0, 0);
            if size == 1 {
                e.u8(0x80);
                e.rm(digit, mem, Some(1));
                e.u8(*v as u8);
            } else {
                e.u8(0x81);
                e.rm(digit, mem, Some(size));
                e.u32(*v as u32);
            }
        }
        _ => return Err(format!("{}: unsupported operand pair", mnem)),
    }
    Ok(std::mem::take(&mut e.bytes))
}

// Split "a, b" but not inside brackets, and keep "byte ptr" with its operand.
fn split_operands(rest: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut depth = 0i32;
    for c in rest.chars() {
        match c {
            '[' => {
                depth += 1;
                cur.push(c);
            }
            ']' => {
                depth -= 1;
                cur.push(c);
            }
            ',' if depth == 0 => {
                out.push(cur.trim().to_string());
                cur.clear();
            }
            _ => cur.push(c),
        }
    }
    let last = cur.trim();
    if !last.is_empty() {
        out.push(last.to_string());
    }
    out
}

