//! x86-64 backend for BedRock
//! Emits a minimal Linux ELF64 executable (System V AMD64).
//! Goal: hosted foundation for eventual self-hosting.

use crate::ir::{IrModule, IrOp, Operand};
use crate::codegen::{Backend, SourceMapEntry};
use std::collections::{HashMap, HashSet, VecDeque};

// ── Physical registers (System V AMD64) ───────────────────
// We allocate from callee-saved + some caller-saved temps.
const RAX: u8 = 0;
const RCX: u8 = 1;
const RDX: u8 = 2;
const RBX: u8 = 3;
const RSP: u8 = 4;
const RBP: u8 = 5;
const RSI: u8 = 6;
const RDI: u8 = 7;
const R8:  u8 = 8;
const R9:  u8 = 9;
const R10: u8 = 10;
const R11: u8 = 11;
const R12: u8 = 12;
const R13: u8 = 13;
const R14: u8 = 14;
const R15: u8 = 15;

/// Allocatable GPRs (avoid RSP/RBP; keep RAX/RDX as temps often)
const PHYS_REGS: &[u8] = &[
    // RCX, R11 (operand/shift scratch) and R14, R15 (compare scratch) are NOT allocatable: codegen clobbers them
    RBX, R12, R13,
    R8, R9, R10,
    RSI, RDI,
];

const CF_L: u8 = R14;
const CF_R: u8 = R15;

const DEFAULT_BASE: u64 = 0x400000;

// ── Bare-metal layout ─────────────────────────────────────
// The image loads at 1 MiB. A multiboot loader enters 32-bit protected mode at
// BARE_STUB, which builds identity page tables, turns on long mode and calls
// BARE_KERNEL, where the BedRock code starts.
//
// The stub bytes below are generated once from an assembler and embedded here so
// that the project carries no assembly source: everything a user writes stays
// BedRock. Regenerate only if the layout constants change.
const BARE_LOAD: u64 = 0x100000;
const BARE_STUB: u64 = 0x100090;
const BARE_KERNEL: u64 = 0x101000;

/// multiboot v1 header: magic, flags = 0, checksum
const MB1_HEADER: [u8; 12] = [
    0x02, 0xB0, 0xAD, 0x1B,
    0x00, 0x00, 0x00, 0x00,
    0xFE, 0x4F, 0x52, 0xE4,
];

/// 512-byte boot sector: reads the payload from LBA 1 to 0x10000, enters
/// protected mode, copies it to 1 MiB and jumps to the 64-bit stub.
/// Offsets 0x2b (u16) and 0x7a (u32) are patched with the sector count
/// and the dword count before the image is written.
const BOOT_SECTOR: [u8; 512] = [
    0xfa, 0xea, 0x06, 0x7c, 0x00, 0x00, 0x31, 0xc0, 0x8e, 0xd8, 0x8e, 0xc0,
    0x8e, 0xd0, 0xbc, 0x00, 0x7c, 0x88, 0x16, 0xdc, 0x7c, 0xe4, 0x92, 0x0c,
    0x02, 0x24, 0xfe, 0xe6, 0x92, 0xc7, 0x06, 0xd2, 0x7c, 0x00, 0x10, 0x66,
    0xc7, 0x06, 0xd4, 0x7c, 0x01, 0x00, 0x00, 0x00, 0xc7, 0x06, 0xe0, 0x7c,
    0xad, 0xde, 0xa1, 0xe0, 0x7c, 0x85, 0xc0, 0x74, 0x45, 0x83, 0xf8, 0x20,
    0x76, 0x03, 0xb8, 0x20, 0x00, 0xa3, 0xde, 0x7c, 0xa3, 0xce, 0x7c, 0x8a,
    0x16, 0xdc, 0x7c, 0xbe, 0xcc, 0x7c, 0xb4, 0x42, 0xcd, 0x13, 0x50, 0x31,
    0xc0, 0x8e, 0xd8, 0x58, 0x72, 0x38, 0xa1, 0xde, 0x7c, 0x89, 0xc3, 0xc1,
    0xe3, 0x05, 0x01, 0x1e, 0xd2, 0x7c, 0x66, 0x0f, 0xb7, 0xc0, 0x66, 0x01,
    0x06, 0xd4, 0x7c, 0xa1, 0xde, 0x7c, 0x8b, 0x1e, 0xe0, 0x7c, 0x29, 0xc3,
    0x89, 0x1e, 0xe0, 0x7c, 0xeb, 0xb4, 0x0f, 0x01, 0x16, 0x00, 0x7d, 0x0f,
    0x20, 0xc0, 0x66, 0x83, 0xc8, 0x01, 0x0f, 0x22, 0xc0, 0xea, 0xa0, 0x7c,
    0x08, 0x00, 0xb8, 0x00, 0xb8, 0x8e, 0xc0, 0x26, 0xc7, 0x06, 0x00, 0x00,
    0x45, 0x0f, 0xeb, 0xf2, 0x66, 0xb8, 0x10, 0x00, 0x8e, 0xd8, 0x8e, 0xc0,
    0x8e, 0xe0, 0x8e, 0xe8, 0x8e, 0xd0, 0xbc, 0x00, 0x00, 0x09, 0x00, 0xbe,
    0x00, 0x00, 0x01, 0x00, 0xbf, 0x00, 0x00, 0x10, 0x00, 0xb9, 0xef, 0xbe,
    0xad, 0xde, 0xfc, 0xf3, 0xa5, 0xea, 0x90, 0x00, 0x10, 0x00, 0x08, 0x00,
    0x10, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x01, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x90, 0x00, 0x00, 0x00, 0x00, 0x8d, 0xb6,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0xff, 0xff, 0x00, 0x00, 0x00, 0x9a, 0xcf, 0x00, 0xff, 0xff, 0x00, 0x00,
    0x00, 0x92, 0xcf, 0x00, 0x17, 0x00, 0xe8, 0x7c, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x55, 0xaa,
];
const BOOT_E820: [u8; 65] = [
    0x31, 0xC0, 0x8E, 0xD8, 0x8E, 0xC0, 0x8E, 0xD0, 0xBC, 0x00, 0x7C, 0x88,
    0x16, 0xDC, 0x7C, 0x66, 0x31, 0xDB, 0xBF, 0x00, 0x60, 0x66, 0xB8, 0x20,
    0xE8, 0x00, 0x00, 0x66, 0xBA, 0x50, 0x41, 0x4D, 0x53, 0xB9, 0x18, 0x00,
    0xCD, 0x15, 0x72, 0x12, 0x66, 0x3D, 0x50, 0x41, 0x4D, 0x53, 0x75, 0x0A,
    0x83, 0xC7, 0x18, 0x66, 0x85, 0xDB, 0x74, 0x02, 0xEB, 0xDB, 0x89, 0x3E,
    0xF0, 0x6F, 0xE9, 0xC4, 0xFE
];
const BOOT_SECTORS_OFF: usize = 0x30;
const BOOT_DWORDS_OFF: usize = 0xbe;

const BARE_STUB_BYTES: [u8; 222] = [
    0xfa, 0xbf, 0x00, 0x00, 0x20, 0x00, 0x31, 0xc0, 0xb9, 0x00, 0x0c, 0x00,
    0x00, 0xf3, 0xab, 0xc7, 0x05, 0x00, 0x00, 0x20, 0x00, 0x03, 0x10, 0x20,
    0x00, 0xc7, 0x05, 0x04, 0x00, 0x20, 0x00, 0x00, 0x00, 0x00, 0x00, 0xc7,
    0x05, 0x00, 0x10, 0x20, 0x00, 0x03, 0x20, 0x20, 0x00, 0xc7, 0x05, 0x04,
    0x10, 0x20, 0x00, 0x00, 0x00, 0x00, 0x00, 0xbf, 0x00, 0x20, 0x20, 0x00,
    0xb8, 0x83, 0x00, 0x00, 0x00, 0xb9, 0x00, 0x02, 0x00, 0x00, 0x89, 0x07,
    0xc7, 0x47, 0x04, 0x00, 0x00, 0x00, 0x00, 0x05, 0x00, 0x00, 0x20, 0x00,
    0x83, 0xc7, 0x08, 0xe2, 0xed, 0x0f, 0x20, 0xe0, 0x83, 0xc8, 0x20, 0x0f,
    0x22, 0xe0, 0xb8, 0x00, 0x00, 0x20, 0x00, 0x0f, 0x22, 0xd8, 0xb9, 0x80,
    0x00, 0x00, 0xc0, 0x0f, 0x32, 0x0d, 0x00, 0x01, 0x00, 0x00, 0x0f, 0x30,
    0x0f, 0x20, 0xc0, 0x0d, 0x01, 0x00, 0x00, 0x80, 0x0f, 0x22, 0xc0, 0x0f,
    0x01, 0x15, 0x68, 0x01, 0x10, 0x00, 0xea, 0x21, 0x01, 0x10, 0x00, 0x08,
    0x00, 0x66, 0xb8, 0x10, 0x00, 0x8e, 0xd8, 0x8e, 0xc0, 0x8e, 0xe0, 0x8e,
    0xe8, 0x8e, 0xd0, 0x48, 0xc7, 0xc4, 0x00, 0x00, 0x09, 0x00, 0x48, 0xc7,
    0xc0, 0x00, 0x10, 0x10, 0x00, 0xff, 0xd0, 0xfa, 0xf4, 0xeb, 0xfc, 0x8d,
    0xb4, 0x26, 0x00, 0x00, 0x00, 0x00, 0x8d, 0xb6, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff, 0xff, 0x00, 0x00,
    0x00, 0x9a, 0xaf, 0x00, 0xff, 0xff, 0x00, 0x00, 0x00, 0x92, 0xcf, 0x00,
    0x17, 0x00, 0x50, 0x01, 0x10, 0x00,
];
const DEFAULT_STACK_SIZE: u64 = 0x10000;

enum AllocResult {
    Reg(u8),
    Spill(u32),
}

struct RegAlloc {
    map: HashMap<String, u8>,
    spilled: HashMap<String, u32>,
    free: VecDeque<u8>,
    spill_base: u32,
    next_spill: u32,
}

impl RegAlloc {
    fn new() -> Self {
        RegAlloc {
            map: HashMap::new(),
            spilled: HashMap::new(),
            free: PHYS_REGS.iter().copied().collect(),
            spill_base: 0x100,
            next_spill: 0x100,
        }
    }

    fn alloc(&mut self, name: &str) -> AllocResult {
        if let Some(&r) = self.map.get(name) {
            return AllocResult::Reg(r);
        }
        if let Some(&off) = self.spilled.get(name) {
            return AllocResult::Spill(off);
        }
        if let Some(r) = self.free.pop_front() {
            self.map.insert(name.to_string(), r);
            AllocResult::Reg(r)
        } else {
            let off = self.next_spill;
            self.next_spill += 8;
            self.spilled.insert(name.to_string(), off);
            AllocResult::Spill(off)
        }
    }

    fn reset(&mut self) {
        self.map.clear();
        self.spilled.clear();
        self.free = PHYS_REGS.iter().copied().collect();
        self.next_spill = self.spill_base;
    }
}

enum PatchKind {
    Rel32 { at: usize },          // patch 4-byte relative displacement at `at`
    Abs64 { at: usize },          // patch 8-byte absolute address at `at`
}

pub struct X86Backend {
    code: Vec<u8>,
    source_map: Vec<SourceMapEntry>,
    labels: HashMap<String, usize>,
    /// (patch_offset_in_code, label, kind)
    patches: Vec<(usize, String, PatchKind)>,
    pending_label: Option<String>,
    alloc: RegAlloc,
    cf_left: Option<u8>,
    cf_right: Option<u8>,
    data_symbols: HashMap<String, u64>,
    ctx_buffers: HashMap<String, u64>,
    root_vars: HashSet<String>,
    string_roots: HashSet<String>,
    next_data: u64,
    base_addr: u64,
    stack_addr: u64,
    data_addr: u64,
    data_bytes: Vec<u8>,
    pending_frame: bool,
    frame_active: bool,
    isr_names: std::collections::HashSet<String>,
    isr_mode: bool,
    reloc: bool,
    relocs: Vec<usize>,
    frame_size: i32,
    /// code offset of the imm32 of `sub rsp, frame_size` in the current function's
    /// prologue; patched in finish_frame() once the spill count is known
    frame_imm_at: Option<usize>,
    param_index: u32,
    /// Argument slots pushed since the last call. The callee reads its
    /// arguments from the caller's frame ([rbp+16+8i]) and never pops them, so
    /// the caller has to give the stack back after the call returns: without
    /// this, every call leaked 8 bytes per argument and a loop that calls a
    /// function walked the stack down until it faulted.
    ///
    /// This is a compile-time count, which is sound only because the IR keeps
    /// `Psh ... Cal` adjacent: the builder pushes every argument and emits the
    /// call immediately after, with no branch, label or context operation
    /// between them. An interrupt landing inside that run changes nothing (it
    /// restores rsp to exactly the interrupted value), but a future change that
    /// emitted a conditional between a push and its call would make this count
    /// wrong on one path - keep them adjacent.
    pending_args: u32,
    hosted: bool,
    /// bare metal: multiboot image instead of a Linux executable
    bare: bool,
}

impl X86Backend {
    pub fn new() -> Self {
        X86Backend {
            code: Vec::new(),
            source_map: Vec::new(),
            labels: HashMap::new(),
            patches: Vec::new(),
            pending_label: None,
            alloc: RegAlloc::new(),
            cf_left: None,
            cf_right: None,
            data_symbols: HashMap::new(),
            ctx_buffers: HashMap::new(),
            root_vars: HashSet::new(),
            string_roots: HashSet::new(),
            next_data: 0,
            base_addr: DEFAULT_BASE,
            stack_addr: DEFAULT_BASE + 0x200000,
            data_addr: DEFAULT_BASE + 0x100000,
            data_bytes: Vec::new(),
            pending_frame: false,
            frame_active: false,
            isr_names: std::collections::HashSet::new(),
            isr_mode: false,
            reloc: false,
            relocs: Vec::new(),
            frame_size: 0x200,
            frame_imm_at: None,
            param_index: 0,
            pending_args: 0,
            hosted: false,
            bare: false,
        }
    }

    /// Bare-metal backend: same x86-64 code generator, but the output is a
    /// multiboot image that boots on real hardware and under `qemu -kernel`.
    /// A relocatable bare-metal program: 32-byte header, code, relocation table.
    /// The loader copies the code anywhere, adds its base to every recorded slot,
    /// then jumps to base + entry.
    pub fn new_prog() -> Self {
        let mut b = Self::new_bare();
        b.reloc = true;
        b
    }

    pub fn new_bare() -> Self {
        let mut b = Self::new();
        b.bare = true;
        b.base_addr = BARE_LOAD;
        b.stack_addr = BARE_LOAD + 0x200000;
        b.data_addr = BARE_LOAD + 0x40000;
        b
    }

    fn emit_bytes(&mut self, bytes: &[u8]) {
        self.code.extend_from_slice(bytes);
    }

    fn emit_u8(&mut self, b: u8) {
        self.code.push(b);
    }

    fn emit_u32(&mut self, v: u32) {
        self.code.extend_from_slice(&v.to_le_bytes());
    }

    fn emit_u64(&mut self, v: u64) {
        self.code.extend_from_slice(&v.to_le_bytes());
    }

    fn pos(&self) -> usize {
        self.code.len()
    }

    // ── Encoding helpers ──────────────────────────────────

    fn rex(&mut self, w: bool, r: u8, x: u8, b: u8) {
        let mut rex = 0x40;
        if w {
            rex |= 0x08;
        }
        if r >= 8 {
            rex |= 0x04;
        }
        if x >= 8 {
            rex |= 0x02;
        }
        if b >= 8 {
            rex |= 0x01;
        }
        // Always emit REX.W for 64-bit ops we care about
        if w || r >= 8 || x >= 8 || b >= 8 {
            self.emit_u8(rex);
        }
    }

    fn modrm(&mut self, mode: u8, reg: u8, rm: u8) {
        self.emit_u8((mode << 6) | ((reg & 7) << 3) | (rm & 7));
    }

    /// mov rax, imm64
    fn emit_mov_reg_imm64(&mut self, reg: u8, imm: u64) {
        self.rex(true, 0, 0, reg);
        self.emit_u8(0xB8 + (reg & 7));
        self.emit_u64(imm);
    }

    /// mov reg, reg
    fn emit_mov_rr(&mut self, dst: u8, src: u8) {
        if dst == src {
            return;
        }
        self.rex(true, src, 0, dst);
        self.emit_u8(0x89); // MOV r/m64, r64
        self.modrm(3, src, dst);
    }

    /// mov reg, [reg + disp32]
    fn emit_load64(&mut self, dst: u8, base: u8, disp: i32) {
        self.rex(true, dst, 0, base);
        self.emit_u8(0x8B);
        if disp == 0 && (base & 7) != RBP && (base & 7) != 5 {
            self.modrm(0, dst, base);
            if (base & 7) == 4 {
                self.emit_u8(0x24); // SIB for RSP
            }
        } else if disp >= -128 && disp <= 127 {
            self.modrm(1, dst, base);
            if (base & 7) == 4 {
                self.emit_u8(0x24);
            }
            self.emit_u8(disp as u8);
        } else {
            self.modrm(2, dst, base);
            if (base & 7) == 4 {
                self.emit_u8(0x24);
            }
            self.emit_u32(disp as u32);
        }
    }

    /// mov [reg + disp], reg
    /// A language value is one 32-bit word: truncate the register to 32 bits
    /// so 64-bit arithmetic cannot leak a carry or a borrow into the value.
    fn emit_trunc32(&mut self, reg: u8) {
        if reg >= 8 {
            self.emit_u8(0x45);        // REX.R+B: both fields are the same r8-r15
        }
        self.emit_u8(0x89);
        self.emit_u8(0xC0 | ((reg & 7) << 3) | (reg & 7));
    }

    fn emit_load32(&mut self, dst: u8, base: u8, disp: i32) {
        self.rex(false, dst, 0, base);
        self.emit_u8(0x8B);
        if disp == 0 && (base & 7) != RBP && (base & 7) != 5 {
            self.modrm(0, dst, base);
            if (base & 7) == 4 {
                self.emit_u8(0x24); // SIB for RSP
            }
        } else if disp >= -128 && disp <= 127 {
            self.modrm(1, dst, base);
            if (base & 7) == 4 {
                self.emit_u8(0x24);
            }
            self.emit_u8(disp as u8);
        } else {
            self.modrm(2, dst, base);
            if (base & 7) == 4 {
                self.emit_u8(0x24);
            }
            self.emit_u32(disp as u32);
        }
    }

    /// mov [reg + disp], reg
    fn emit_store64(&mut self, base: u8, disp: i32, src: u8) {
        self.rex(true, src, 0, base);
        self.emit_u8(0x89);
        if disp == 0 && (base & 7) != RBP && (base & 7) != 5 {
            self.modrm(0, src, base);
            if (base & 7) == 4 {
                self.emit_u8(0x24);
            }
        } else if disp >= -128 && disp <= 127 {
            self.modrm(1, src, base);
            if (base & 7) == 4 {
                self.emit_u8(0x24);
            }
            self.emit_u8(disp as u8);
        } else {
            self.modrm(2, src, base);
            if (base & 7) == 4 {
                self.emit_u8(0x24);
            }
            self.emit_u32(disp as u32);
        }
    }

    /// mov reg, [imm64] via rax temp path: mov r10, imm; mov reg, [r10]
    fn emit_store32(&mut self, base: u8, disp: i32, src: u8) {
        self.rex(false, src, 0, base);
        self.emit_u8(0x89);
        if disp == 0 && (base & 7) != RBP && (base & 7) != 5 {
            self.modrm(0, src, base);
            if (base & 7) == 4 {
                self.emit_u8(0x24);
            }
        } else if disp >= -128 && disp <= 127 {
            self.modrm(1, src, base);
            if (base & 7) == 4 {
                self.emit_u8(0x24);
            }
            self.emit_u8(disp as u8);
        } else {
            self.modrm(2, src, base);
            if (base & 7) == 4 {
                self.emit_u8(0x24);
            }
            self.emit_u32(disp as u32);
        }
    }

    /// mov reg, [imm64] via rax temp path: mov r10, imm; mov reg, [r10]
    fn emit_load_abs(&mut self, dst: u8, addr: u64) {
        // R11 is not allocatable, so using it as the address scratch cannot
        // destroy a live value that another operand is holding.
        let tmp = if dst == R11 { R10 } else { R11 };
        self.emit_mov_reg_imm64(tmp, addr);
        self.emit_load64(dst, tmp, 0);
    }

    fn emit_store_abs(&mut self, addr: u64, src: u8) {
        self.emit_mov_reg_imm64(R10, addr);
        // if src is R10, need temp
        if src == R10 {
            self.emit_mov_rr(R11, src);
            self.emit_store64(R10, 0, R11);
        } else {
            self.emit_store64(R10, 0, src);
        }
    }

    /// mov reg, imm64 and record the immediate slot for relocation when the
    /// image is a relocatable program.
    fn emit_mov_abs_addr(&mut self, reg: u8, addr: u64) {
        let at = self.pos() + 2;
        self.emit_mov_reg_imm64(reg, addr);
        if self.reloc {
            self.relocs.push(at);
        }
    }

    fn emit_store_ctx(&mut self, addr: u64, src: u8) {
        self.emit_mov_abs_addr(R10, addr);
        self.emit_store64(R10, 0, src);
    }

    fn emit_load_ctx(&mut self, dst: u8, addr: u64) {
        let tmp = if dst == R11 { R10 } else { R11 };
        self.emit_mov_abs_addr(tmp, addr);
        self.emit_load64(dst, tmp, 0);
    }

    /// 128-byte slot in the data area holding one saved context.
    fn ctx_base(&mut self, name: &str) -> u64 {
        if let Some(&b) = self.ctx_buffers.get(name) {
            return b;
        }
        let b = self.data_addr + self.data_bytes.len() as u64;
        self.ctx_buffers.insert(name.to_string(), b);
        self.data_bytes.extend_from_slice(&[0u8; 128]);
        b
    }

    fn emit_add_rr(&mut self, dst: u8, src: u8) {
        self.rex(false, src, 0, dst);
        self.emit_u8(0x01);
        self.modrm(3, src, dst);
    }
    fn emit_sub_rr(&mut self, dst: u8, src: u8) {
        self.rex(false, src, 0, dst);
        self.emit_u8(0x29);
        self.modrm(3, src, dst);
    }
    fn emit_and_rr(&mut self, dst: u8, src: u8) {
        self.rex(false, src, 0, dst);
        self.emit_u8(0x21);
        self.modrm(3, src, dst);
    }
    fn emit_or_rr(&mut self, dst: u8, src: u8) {
        self.rex(false, src, 0, dst);
        self.emit_u8(0x09);
        self.modrm(3, src, dst);
    }
    fn emit_xor_rr(&mut self, dst: u8, src: u8) {
        self.rex(false, src, 0, dst);
        self.emit_u8(0x31);
        self.modrm(3, src, dst);
    }
    fn emit_cmp_rr(&mut self, left: u8, right: u8) {
        // Compare 32-bit words: comparing the full 64-bit register treated a
        // sign-extended i8/i16 value as a large positive number.
        self.rex(false, right, 0, left);
        self.emit_u8(0x39);
        self.modrm(3, right, left);
    }

    /// imul dst, src  (2-operand)
    fn emit_imul_rr(&mut self, dst: u8, src: u8) {
        self.rex(false, dst, 0, src);
        self.emit_u8(0x0F);
        self.emit_u8(0xAF);
        self.modrm(3, dst, src);
    }

    /// xor edx,edx ; div r/m  → unsigned div rax/reg, quot in rax, rem in rdx
    fn emit_div_rr(&mut self, divisor: u8) {
        // clear rdx
        self.rex(false, RDX, 0, RDX);
        self.emit_u8(0x31);
        self.modrm(3, RDX, RDX);
        self.rex(false, 0, 0, divisor);
        self.emit_u8(0xF7);
        self.modrm(3, 6, divisor); // /6 = DIV
    }

    /// cqo ; idiv r/m64  (signed): quotient in rax, remainder in rdx
    fn emit_idiv_rr(&mut self, divisor: u8) {
        self.emit_u8(0x99); // cdq: sign-fill edx from eax (32-bit)
        self.rex(false, 0, 0, divisor);
        self.emit_u8(0xF7);
        self.modrm(3, 7, divisor); // /7 = IDIV
    }
    fn emit_sar_cl(&mut self, dst: u8) {
        self.rex(false, 0, 0, dst);
        self.emit_u8(0xD3);
        self.modrm(3, 7, dst); // /7 SAR
    }

    fn emit_shl_cl(&mut self, dst: u8) {
        self.rex(false, 0, 0, dst);
        self.emit_u8(0xD3);
        self.modrm(3, 4, dst); // /4 SHL
    }
    fn emit_shr_cl(&mut self, dst: u8) {
        self.rex(false, 0, 0, dst);
        self.emit_u8(0xD3);
        self.modrm(3, 5, dst); // /5 SHR
    }

    fn emit_push(&mut self, reg: u8) {
        if reg >= 8 {
            self.emit_u8(0x41);
        }
        self.emit_u8(0x50 + (reg & 7));
    }
    fn emit_pop(&mut self, reg: u8) {
        if reg >= 8 {
            self.emit_u8(0x41);
        }
        self.emit_u8(0x58 + (reg & 7));
    }

    fn emit_ret(&mut self) {
        self.emit_u8(0xC3);
    }

    fn emit_syscall(&mut self) {
        self.emit_u8(0x0F);
        self.emit_u8(0x05);
    }

    /// call rel32 (patched later) — returns patch site of disp
    fn emit_call_rel_placeholder(&mut self) -> usize {
        self.emit_u8(0xE8);
        let at = self.pos();
        self.emit_u32(0);
        at
    }

    /// jmp rel32 placeholder
    fn emit_jmp_rel_placeholder(&mut self) -> usize {
        self.emit_u8(0xE9);
        let at = self.pos();
        self.emit_u32(0);
        at
    }

    /// jcc rel32 — opcode 0F 8x
    fn emit_jcc_rel_placeholder(&mut self, cc: u8) -> usize {
        self.emit_u8(0x0F);
        self.emit_u8(0x80 | cc);
        let at = self.pos();
        self.emit_u32(0);
        at
    }

    fn emit_sub_rsp(&mut self, imm: i32) {
        self.rex(true, 0, 0, RSP);
        self.emit_u8(0x81);
        self.modrm(3, 5, RSP); // SUB
        self.emit_u32(imm as u32);
    }
    fn emit_add_rsp(&mut self, imm: i32) {
        self.rex(true, 0, 0, RSP);
        self.emit_u8(0x81);
        self.modrm(3, 0, RSP); // ADD
        self.emit_u32(imm as u32);
    }

    // ── Operand helpers ───────────────────────────────────

    fn operand_to_reg(&mut self, op: &Operand, temp: u8) -> u8 {
        match op {
            Operand::VReg(name) => {
                if name == "__a0" {
                    return RAX;
                }
                if self.root_vars.contains(name) {
                    let addr = *self.data_symbols.get(name).unwrap_or(&0);
                    if self.string_roots.contains(name) {
                        // string: the variable holds the address of the data
                        self.emit_mov_reg_imm64(temp, addr);
                    } else {
                        // numeric root: load the value stored at the address
                        self.emit_load_abs(temp, addr);
                    }
                    return temp;
                }
                match self.alloc.alloc(name) {
                    AllocResult::Reg(r) => r,
                    AllocResult::Spill(off) => {
                        self.emit_load64(temp, RBP, -(off as i32));
                        temp
                    }
                }
            }
            Operand::Imm(v) => {
                self.emit_mov_reg_imm64(temp, *v);
                temp
            }
            Operand::Label(name) => {
                if let Some(&d) = self.data_symbols.get(name) {
                    self.emit_mov_reg_imm64(temp, d);
                } else if let Some(&off) = self.labels.get(name) {
                    let addr = if self.reloc {
                        off as u64
                    } else if self.bare {
                        BARE_KERNEL + off as u64
                    } else {
                        self.base_addr + self.text_off() + off as u64
                    };
                    self.emit_mov_reg_imm64(temp, addr);
                } else {
                    // A code label whose body has not been emitted yet (a
                    // function pointer taken before the function): emit the
                    // immediate and let the Abs64 patch fill it in once the
                    // label is known. This is what makes `let fp = &f;` work.
                    self.emit_u8(if temp >= 8 { 0x49 } else { 0x48 });
                    self.emit_u8(0xB8 + (temp & 7));
                    let at = self.pos();
                    self.emit_u32(0);
                    self.emit_u32(0);
                    self.patches.push((at, name.clone(), PatchKind::Abs64 { at }));
                }
                temp
            }
            _ => {
                self.emit_mov_reg_imm64(temp, 0);
                temp
            }
        }
    }

    fn dest_reg(&mut self, op: &Operand) -> u8 {
        match op {
            Operand::VReg(name) => {
                if name == "__a0" {
                    return RAX;
                }
                if self.root_vars.contains(name) {
                    return R11;
                }
                match self.alloc.alloc(name) {
                    AllocResult::Reg(r) => r,
                    AllocResult::Spill(_) => R11,
                }
            }
            _ => R11,
        }
    }

    fn writeback(&mut self, op: &Operand, result: u8) {
        if let Operand::VReg(name) = op {
            if self.root_vars.contains(name) {
                let addr = *self.data_symbols.get(name).unwrap_or(&0);
                self.emit_store_abs(addr, result);
                return;
            }
            if let Some(&off) = self.alloc.spilled.get(name) {
                self.emit_store64(RBP, -(off as i32), result);
            }
        }
    }

    fn ensure_frame(&mut self) {
        if self.pending_frame {
            if let Some(name) = self.pending_label.take() {
                self.register_label(&name);
            }
            if self.isr_mode {
                // interrupt frame: keep every general register the handler may touch
                for &r in &[RAX, RCX, RDX, RBX, RBP, RSI, RDI] {
                    self.emit_push(r);
                }
                for r in 8..=15u8 {
                    self.emit_u8(0x41);
                    self.emit_u8(0x50 + (r - 8)); // 41 50..57 = push r8..r15
                }
            }
            self.emit_push(RBP);
            self.emit_mov_rr(RBP, RSP);
            // The frame has to hold every spill slot the allocator can hand
            // out. At 0x80 a function with more than twelve live temporaries
            // spilled below rsp into the callee's frame and lost its values.
            // A fixed size is still a guess: the spill count is only known once
            // the whole function is emitted, and a function with more than 96
            // spilled temporaries reaches past 0x400, i.e. below RSP, where the
            // argument slots the caller pushes and the callee's frame overwrite
            // it. So reserve the imm32 here and patch it in finish_frame().
            self.frame_size = 0x400;
            let at = self.pos() + 3; // rex + 0x81 + modrm precede the imm32
            self.emit_sub_rsp(self.frame_size);
            self.frame_imm_at = Some(at);
            self.pending_frame = false;
            self.frame_active = true;
        }
    }

    /// Patch the frame size of the function that just finished: large enough for
    /// every spill slot the allocator handed out, 16-byte aligned, never smaller
    /// than the 0x400 the prologue reserved.
    fn finish_frame(&mut self) {
        if let Some(at) = self.frame_imm_at.take() {
            let need = self.alloc.next_spill;
            let size = (((need + 15) & !15).max(0x400)) as i32;
            self.frame_size = size;
            self.code[at..at + 4].copy_from_slice(&(size as u32).to_le_bytes());
        }
    }

    fn leave_frame(&mut self) {
        self.finish_frame();
        if self.frame_active {
            self.emit_mov_rr(RSP, RBP);
            self.emit_pop(RBP);
            self.frame_active = false;
        }
    }

    fn register_label(&mut self, name: &str) {
        if std::env::var("BRCX_LABELS").is_ok() {
            eprintln!("REG {:#06x} {}", self.pos(), name);
        }
        self.labels.insert(name.to_string(), self.pos());
    }

    fn patch_rel32(&mut self, at: usize, target_off: usize) {
        // rel = target - (at + 4)
        let rel = target_off as i64 - (at as i64 + 4);
        let bytes = (rel as i32).to_le_bytes();
        self.code[at..at + 4].copy_from_slice(&bytes);
    }

    fn resolve_patches(&mut self) {
        if std::env::var("BRCX_LABELS").is_ok() {
            let mut v: Vec<(&String, &usize)> = self.labels.iter().collect();
            v.sort_by_key(|(_, off)| **off);
            for (name, off) in v {
                eprintln!("LABEL {:#06x} {}", off, name);
            }
            eprintln!("CODELEN {:#06x}", self.code.len());
        }
        let patches = std::mem::take(&mut self.patches);
        for (at, label, kind) in patches {
            match kind {
                PatchKind::Rel32 { .. } => {
                    if let Some(&toff0) = self.labels.get(&label) {
                        // A function label can be stamped on the epilogue bytes that
                        // close the function before it. Skip them so calls and jumps
                        // land on the prologue.
                        let mut toff = toff0;
                        // Only a function label can sit on the epilogue bytes of the
                        // function before it. A control label inside a body (if_end,
                        // loop_head, ...) points at real code, and inside an interrupt
                        // handler that code is the frame teardown itself: skipping it
                        // left the pops and the iretq reading a corrupted frame.
                        let control = ["if_", "loop_", "while_", "or_", "and_", "break", "continue"]
                            .iter()
                            .any(|p| label.starts_with(p));
                        if !control {
                            while toff + 4 < self.code.len()
                                && self.code[toff..toff + 4] == [0x48, 0x89, 0xEC, 0x5D]
                            {
                                toff += 4;
                            }
                        }
                        self.patch_rel32(at, toff);
                    } else {
                        eprintln!("[X86] Unresolved label '{}'", label);
                    }
                }
                PatchKind::Abs64 { .. } => {
                    if let Some(&toff) = self.labels.get(&label) {
                        let abs = if self.reloc {
                            toff as u64
                        } else if self.bare {
                            // bare metal: the payload is copied to 1 MiB but code starts at BARE_KERNEL
                            BARE_KERNEL + toff as u64
                        } else {
                            self.base_addr + self.text_off() + toff as u64
                        };
                        if self.reloc { self.relocs.push(at); }
                        let bytes = abs.to_le_bytes();
                        self.code[at..at + 8].copy_from_slice(&bytes);
                    } else {
                        eprintln!("[X86] Unresolved abs label '{}'", label);
                    }
                }
            }
        }
    }

    fn emit_exit_syscall(&mut self, code_reg: u8) {
        // mov rdi, code; mov rax, 60; syscall
        self.emit_mov_rr(RDI, code_reg);
        self.emit_mov_reg_imm64(RAX, 60);
        self.emit_syscall();
    }

    fn emit_instr(&mut self, instr: &crate::ir::IrInstr) {
        match &instr.op {
            IrOp::Mk | IrOp::Mf | IrOp::Comment | IrOp::Rdf => {}
            _ => self.ensure_frame(),
        }

        match &instr.op {
            IrOp::Mk => {
                if let Some(Operand::Label(name)) = instr.operands.first() {
                    // Only the program-end label closes the frame. A label inside a
                    // function body (if_end, loop_head, ...) must point at the code
                    // that follows it, so the epilogue has to land after the label,
                    // not before it. Emitting it here put every jump target one
                    // epilogue too far and tore down rbp/rsp on the way in.
                    if name.starts_with("main_entry") {
                        self.leave_frame();
                        self.alloc.reset();
                        self.pending_frame = true;
                        self.frame_active = false;
                    } else {
                        // A control label that comes before the first real
                        // instruction of a function would otherwise be stamped
                        // ahead of the frame prologue, so every jump into it
                        // re-entered the prologue and grew the stack forever.
                        self.ensure_frame();
                    }
                    self.register_label(name);
                }
            }
            IrOp::Mf => {
                if let Some(Operand::Label(name)) = instr.operands.first() {
                    self.isr_mode = self.isr_names.contains(name);
                    self.leave_frame();
                    if let Some(prev) = self.pending_label.take() {
                        self.register_label(&prev);
                    }
                    self.pending_label = Some(name.clone());
                    self.alloc.reset();
                    self.pending_frame = true;
                    self.frame_active = false;
                    self.param_index = 0;
                    self.pending_args = 0;
                }
            }
            IrOp::Mov => {
                if instr.operands.len() < 2 {
                    return;
                }
                let dst = self.dest_reg(&instr.operands[0]);
                let src = self.operand_to_reg(&instr.operands[1], RAX);
                self.emit_mov_rr(dst, src);
                self.writeback(&instr.operands[0], dst);
            }
            IrOp::Add | IrOp::Sub | IrOp::And | IrOp::Orr | IrOp::Xor => {
                if instr.operands.len() < 3 {
                    return;
                }
                let dst = self.dest_reg(&instr.operands[0]);
                let l = self.operand_to_reg(&instr.operands[1], RAX);
                let r = self.operand_to_reg(&instr.operands[2], RCX);
                self.emit_mov_rr(dst, l);
                match instr.op {
                    IrOp::Add => self.emit_add_rr(dst, r),
                    IrOp::Sub => self.emit_sub_rr(dst, r),
                    IrOp::And => self.emit_and_rr(dst, r),
                    IrOp::Orr => self.emit_or_rr(dst, r),
                    IrOp::Xor => self.emit_xor_rr(dst, r),
                    _ => {}
                }
                self.emit_trunc32(dst);
                self.writeback(&instr.operands[0], dst);
            }
            IrOp::Mul => {
                if instr.operands.len() < 3 {
                    return;
                }
                let dst = self.dest_reg(&instr.operands[0]);
                let l = self.operand_to_reg(&instr.operands[1], RAX);
                let r = self.operand_to_reg(&instr.operands[2], RCX);
                self.emit_mov_rr(dst, l);
                self.emit_imul_rr(dst, r);
                self.emit_trunc32(dst);
                self.writeback(&instr.operands[0], dst);
            }
            IrOp::Div | IrOp::Rem => {
                if instr.operands.len() < 3 {
                    return;
                }
                let dst = self.dest_reg(&instr.operands[0]);
                // The dividend goes to RAX, not to R11: materialising a
                // data-label operand (a root variable) uses R11 as its scratch,
                // so a root divisor used to overwrite a dividend that was
                // waiting in R11 and the division ran on the divisor's slot
                // address instead (1600 / D with root D = 80 gave 0x500000/80).
                let l = self.operand_to_reg(&instr.operands[1], RAX);
                let r = self.operand_to_reg(&instr.operands[2], RCX);
                self.emit_mov_rr(RAX, l);
                // div/idiv divide RDX:RAX. RDX is a live scratch register here,
                // so it must be cleared (unsigned) or sign-filled (signed)
                // first, or the quotient picks up whatever was in it.
                if instr.operands.len() > 3 {
                    self.emit_u8(0x48); self.emit_u8(0x99);          // cqo
                    self.emit_idiv_rr(r);
                } else {
                    self.emit_u8(0x31); self.emit_u8(0xD2);          // xor edx, edx
                    self.emit_div_rr(r);
                }
                if matches!(instr.op, IrOp::Div) {
                    self.emit_mov_rr(dst, RAX);
                } else {
                    self.emit_mov_rr(dst, RDX);
                }
                self.emit_trunc32(dst);
                self.writeback(&instr.operands[0], dst);
            }
            IrOp::Shl | IrOp::Shr => {
                if instr.operands.len() < 3 {
                    return;
                }
                let dst = self.dest_reg(&instr.operands[0]);
                let l = self.operand_to_reg(&instr.operands[1], RAX);
                self.emit_mov_rr(dst, l);
                // A constant shift uses the immediate form: going through RCX
                // clobbered the value whenever the destination itself was RCX,
                // which is how a sign-extending i8/i16 narrow lost its value.
                if let Some(Operand::Imm(v)) = instr.operands.get(2) {
                    let sub = match instr.op {
                        IrOp::Shl => 4u8,
                        IrOp::Shr => if instr.operands.len() > 3 { 7 } else { 5 },
                        _ => 5,
                    };
                    // 32-bit shift: a 64-bit sar of a 32-bit word moved the
                    // sign bit out of reach and produced a positive number.
                    if dst >= 8 {
                        self.emit_u8(0x41);
                    }
                    self.emit_u8(0xC1);
                    self.emit_u8(0xC0 | (sub << 3) | (dst & 7));
                    self.emit_u8((*v & 63) as u8);
                } else {
                    let r = self.operand_to_reg(&instr.operands[2], RCX);
                    self.emit_mov_rr(RCX, r);
                    // the language shifts a 32-bit word, so the count is taken
                    // mod 32. A 64-bit shr masks to 63 instead, which turned
                    // `x >> 30569` into `x >> 41` and gave 0.
                    self.emit_u8(0x48); self.emit_u8(0x83); self.emit_u8(0xE1); self.emit_u8(0x1F);
                    match instr.op {
                        IrOp::Shl => self.emit_shl_cl(dst),
                        IrOp::Shr => { if instr.operands.len() > 3 { self.emit_sar_cl(dst) } else { self.emit_shr_cl(dst) } }
                        _ => {}
                    }
                }
                self.emit_trunc32(dst);
                self.writeback(&instr.operands[0], dst);
            }
            // Get reads a language value (a u32 word: array element, struct
            // field, global). Peek is the 64-bit memory read the bare-metal
            // kernels use for their packed cells, so the two stay separate.
            IrOp::Get => {
                if instr.operands.len() < 2 {
                    return;
                }
                // R10 is allocatable, so using it as the address scratch could
                // destroy a live value; R11 is the scratch that is not.
                let addr = self.operand_to_reg(&instr.operands[1], R11);
                if addr != R11 {
                    self.emit_mov_rr(R11, addr);
                }
                let dst = self.dest_reg(&instr.operands[0]);
                self.emit_load32(dst, R11, 0);
                self.writeback(&instr.operands[0], dst);
            }
            IrOp::Peek => {
                if instr.operands.len() < 2 {
                    return;
                }
                let dst = self.dest_reg(&instr.operands[0]);
                let addr = self.operand_to_reg(&instr.operands[1], R10);
                self.emit_load64(dst, addr, 0);
                self.writeback(&instr.operands[0], dst);
            }
            IrOp::Int => {
                // int_enable(vec, handler): one 16-byte IDT gate at 0x5000 + vec*16
                let vec = match instr.operands.first() {
                    Some(Operand::Imm(v)) => *v as u8,
                    _ => 0,
                };
                let handler = match instr.operands.get(1) {
                    Some(Operand::Label(n)) => n.clone(),
                    _ => String::new(),
                };
                self.ensure_frame();
                // rdx = gate address
                self.emit_u8(0x48);
                self.emit_u8(0xBA);
                self.emit_u32(0x5000 + (vec as u32) * 16);
                self.emit_u32(0);
                // selector 0x08, IST 0, type 0x8E
                self.emit_u8(0x66); self.emit_u8(0xC7); self.emit_u8(0x42); self.emit_u8(0x02); self.emit_u8(0x08); self.emit_u8(0x00);
                self.emit_u8(0xC6); self.emit_u8(0x42); self.emit_u8(0x04); self.emit_u8(0x00);
                self.emit_u8(0xC6); self.emit_u8(0x42); self.emit_u8(0x05); self.emit_u8(0x8E);
                // rax = handler address (patched once labels are known)
                self.emit_u8(0x48);
                self.emit_u8(0xB8);
                let at = self.pos();
                self.emit_u32(0);
                self.emit_u32(0);
                self.patches.push((at, handler, PatchKind::Abs64 { at }));
                // gate: low 16, mid 16, high 32
                self.emit_u8(0x66); self.emit_u8(0x89); self.emit_u8(0x02);            // mov [rdx], ax
                self.emit_u8(0x48); self.emit_u8(0xC1); self.emit_u8(0xE8); self.emit_u8(0x10); // shr rax,16
                self.emit_u8(0x66); self.emit_u8(0x89); self.emit_u8(0x42); self.emit_u8(0x06); // mov [rdx+6], ax
                self.emit_u8(0x48); self.emit_u8(0xC1); self.emit_u8(0xE8); self.emit_u8(0x10); // shr rax,16
                self.emit_u8(0x89); self.emit_u8(0x42); self.emit_u8(0x08);            // mov [rdx+8], eax
                // IDTR at 0x4FF0: limit 4095, base 0x5000
                self.emit_u8(0x48); self.emit_u8(0xB8); self.emit_u32(0x4FF0); self.emit_u32(0);
                self.emit_u8(0x66); self.emit_u8(0xC7); self.emit_u8(0x00); self.emit_u8(0xFF); self.emit_u8(0x0F); // mov word [rax],0x0FFF
                self.emit_u8(0x48); self.emit_u8(0xC7); self.emit_u8(0x40); self.emit_u8(0x02); self.emit_u32(0x5000); // mov qword [rax+2],0x5000
                self.emit_u8(0x0F); self.emit_u8(0x01); self.emit_u8(0x18);            // lidt [rax]
                self.emit_u8(0xFB);                                                    // sti
            }
            IrOp::Interrupt => {
                if let Some(Operand::Imm(v)) = instr.operands.first() {
                    self.emit_u8(0xCD);       // int imm8
                    self.emit_u8(*v as u8);
                }
            }
            IrOp::Jump => {
                if let Some(op) = instr.operands.first() {
                    let r = self.operand_to_reg(op, RAX);
                    self.emit_mov_rr(RAX, r);
                    self.emit_u8(0xFF);
                    self.emit_u8(0xE0); // jmp rax
                }
            }
            IrOp::IntDisable => {
                self.emit_u8(0xFA); // cli
            }
            IrOp::Outw => {
                // Outw(val, port) -> out dx, ax
                if instr.operands.len() < 2 {
                    return;
                }
                let val = self.operand_to_reg(&instr.operands[0], RAX);
                if val != RAX {
                    self.emit_mov_rr(RAX, val);
                }
                let port = self.operand_to_reg(&instr.operands[1], RDX);
                if port != RDX {
                    self.emit_mov_rr(RDX, port);
                }
                self.emit_u8(0x66);
                self.emit_u8(0xEF);
            }
            IrOp::Inw => {
                // Inw(dest, port) -> in ax, dx ; zero-extend to rax
                if instr.operands.len() < 2 {
                    return;
                }
                let port = self.operand_to_reg(&instr.operands[1], RDX);
                if port != RDX {
                    self.emit_mov_rr(RDX, port);
                }
                self.emit_u8(0x66);
                self.emit_u8(0xED);
                self.emit_u8(0x48);
                self.emit_u8(0x0F);
                self.emit_u8(0xB7);
                self.emit_u8(0xC0);
                let dst = self.dest_reg(&instr.operands[0]);
                if dst != RAX {
                    self.emit_mov_rr(dst, RAX);
                }
                self.writeback(&instr.operands[0], dst);
            }
            IrOp::Outb => {
                // Outb(val, port) -> out dx, al
                if instr.operands.len() < 2 {
                    return;
                }
                let val = self.operand_to_reg(&instr.operands[0], RAX);
                // Move the value into AL before materialising the port, or the
                // port load (RDX) would overwrite a value that already lives there.
                if val != RAX {
                    self.emit_mov_rr(RAX, val);
                }
                let port = self.operand_to_reg(&instr.operands[1], RDX);
                if port != RDX {
                    self.emit_mov_rr(RDX, port);
                }
                self.emit_u8(0xEE);
            }
            IrOp::SetCr3 => {
                // set_cr3(addr): mov cr3, rax ; flushes the TLB
                if let Some(op) = instr.operands.first() {
                    let r = self.operand_to_reg(op, R11);
                    self.emit_mov_rr(RAX, r);
                    self.emit_u8(0x0F); self.emit_u8(0x22); self.emit_u8(0xD8);
                }
            }
            IrOp::Cr2 => {
                // cr2() -> mov rax, cr2 ; the faulting address of the last page fault
                if let Some(op) = instr.operands.first() {
                    let dst = self.dest_reg(op);
                    self.emit_u8(0x0F); self.emit_u8(0x20); self.emit_u8(0xD0); // mov rax, cr2
                    if dst != RAX { self.emit_mov_rr(dst, RAX); }
                    self.writeback(op, dst);
                }
            }
            IrOp::Inb => {
                // Inb(dest, port) -> in al, dx ; zero-extend to rax
                if instr.operands.len() < 2 {
                    return;
                }
                let port = self.operand_to_reg(&instr.operands[1], RDX);
                if port != RDX {
                    self.emit_mov_rr(RDX, port);
                }
                self.emit_u8(0xEC);
                self.emit_u8(0x48);
                self.emit_u8(0x0F);
                self.emit_u8(0xB6);
                self.emit_u8(0xC0);
                let dst = self.dest_reg(&instr.operands[0]);
                if dst != RAX {
                    self.emit_mov_rr(dst, RAX);
                }
                self.writeback(&instr.operands[0], dst);
            }
            IrOp::Put => {
                // A language store: one u32 element, so it must not clobber the
                // neighbouring element of a u32 array (Bri/Poke stay 64-bit for
                // the bare-metal kernels' packed cells).
                if instr.operands.len() < 2 {
                    return;
                }
                // The value is computed first: it may contain a call, and a
                // call does not preserve R11 (it is not an allocatable
                // register, so the call sequence never saves it), which would
                // leave the address holding the callee's leftovers.
                let mut val = self.operand_to_reg(&instr.operands[0], RAX);
                if val == R11 {
                    self.emit_mov_rr(RAX, val);
                    val = RAX;
                }
                let addr = self.operand_to_reg(&instr.operands[1], R11);
                if addr != R11 {
                    self.emit_mov_rr(R11, addr);
                }
                self.emit_store32(R11, 0, val);
            }
            IrOp::Bri | IrOp::Poke => {
                if instr.operands.len() < 2 {
                    return;
                }
                // Bri(val, addr). The value is materialised first, exactly as
                // in Put: an operand that names a data slot is loaded through
                // R11, so an address already sitting in R11 would be replaced
                // by the value's slot address and the store would land on the
                // value's own slot (poke(0x3010, R) with a root R wrote
                // nothing to 0x3010).
                let mut val = self.operand_to_reg(&instr.operands[0], RAX);
                if val == R11 {
                    self.emit_mov_rr(RAX, val);
                    val = RAX;
                }
                let addr = self.operand_to_reg(&instr.operands[1], R11);
                if addr != R11 {
                    self.emit_mov_rr(R11, addr);
                }
                self.emit_store64(R11, 0, val);
            }
            IrOp::Cf => {
                if instr.operands.len() < 2 {
                    return;
                }
                let l = self.operand_to_reg(&instr.operands[0], RAX);
                let r = self.operand_to_reg(&instr.operands[1], RCX);
                self.emit_mov_rr(CF_L, l);
                self.emit_mov_rr(CF_R, r);
                self.cf_left = Some(CF_L);
                self.cf_right = Some(CF_R);
            }
            IrOp::Jf => {
                if instr.operands.len() < 2 {
                    return;
                }
                let cond = match &instr.operands[0] {
                    Operand::Str(s) => s.as_str(),
                    _ => "==",
                };
                let label = match &instr.operands[1] {
                    Operand::Label(l) => l.clone(),
                    _ => return,
                };
                let l = self.cf_left.unwrap_or(CF_L);
                let r = self.cf_right.unwrap_or(CF_R);
                self.emit_cmp_rr(l, r);
                // CC: 0=O 1=NO 2=B/C 3=AE 4=E 5=NE 6=BE 7=A 8=S 9=NS C=L D=GE E=LE F=G
                let cc = match cond {
                    "==" => 0x4, // JE — but Jf means jump if condition (invert for branch-false?)
                    // Looking at RISC-V: jf means jump if condition is TRUE (the inverted cond is stored for false path)
                    // In IR builder invert_cond is passed to jf for the "skip" path
                    // So jf "==" means jump if equal
                    "!=" => 0x5, // JNE
                    "<" => 0xC,  // JL signed
                    ">=" => 0xD, // JGE
                    ">" => 0xF,  // JG
                    "<=" => 0xE, // JLE
                    "<u" => 0x2,  // JB  (unsigned)
                    ">=u" => 0x3, // JAE
                    ">u" => 0x7,  // JA
                    "<=u" => 0x6, // JBE
                    _ => 0x5,
                };
                let at = self.emit_jcc_rel_placeholder(cc);
                self.patches
                    .push((at, label, PatchKind::Rel32 { at }));
            }
            IrOp::Go => {
                if let Some(Operand::Label(label)) = instr.operands.first() {
                    let at = self.emit_jmp_rel_placeholder();
                    self.patches
                        .push((at, label.clone(), PatchKind::Rel32 { at }));
                }
            }
            IrOp::Cal => {
                let direct = matches!(instr.operands.first(), Some(Operand::Label(_)));
                let label = if let Some(Operand::Label(l)) = instr.operands.first() {
                    l.clone()
                } else {
                    String::new()
                };
                if !instr.operands.is_empty() {
                    self.ensure_frame();
                    // Save live GPRs to frame (not on stack — args already pushed)
                    let mut saves: Vec<u8> = self.alloc.map.values().copied().collect();
                    saves.sort_unstable();
                    saves.dedup();
                    for (i, &r) in saves.iter().enumerate() {
                        let off = -((0x50 + i * 8) as i32);
                        self.emit_store64(RBP, off, r);
                    }
                    if direct {
                        let at = self.emit_call_rel_placeholder();
                        self.patches
                            .push((at, label.clone(), PatchKind::Rel32 { at }));
                    } else {
                        // call through a function pointer: call r/m64 (FF /2).
                        // R11 is the scratch register, so a target living in a
                        // live allocatable register is never disturbed.
                        let target = self.operand_to_reg(&instr.operands[0], R11);
                        self.emit_u8(if target >= 8 { 0x49 } else { 0x48 });
                        self.emit_u8(0xFF);
                        self.emit_u8(0xD0 | (target & 7));
                    }
                    // Preserve return value in RAX before restoring live regs
                    // Fixed slot [rbp-0x48] holds the call result
                    self.emit_store64(RBP, -0x48, RAX);
                    for (i, &r) in saves.iter().enumerate() {
                        let off = -((0x50 + i * 8) as i32);
                        self.emit_load64(r, RBP, off);
                    }
                    // Reload return into RAX so subsequent Mov %dst, __a0 works
                    self.emit_load64(RAX, RBP, -0x48);
                }
                // Give back the argument slots this call pushed. The callee
                // reads them from the caller's frame and never pops them, so
                // leaving them allocated leaked 8 bytes per argument on every
                // call: a loop that calls a function walked rsp down 8 bytes an
                // iteration until the stack hit unmapped memory (SIGSEGV at a
                // few million iterations) or, on a small fixed stack, ran into
                // whatever was below it.
                if self.pending_args > 0 {
                    self.emit_add_rsp((self.pending_args as i32) * 8);
                    self.pending_args = 0;
                }
            }
            IrOp::Ret => {
                if let Some(val) = instr.operands.first() {
                    let r = self.operand_to_reg(val, RAX);
                    self.emit_mov_rr(RAX, r);
                }
                // epilogue on THIS path only; frame_active stays set so later returns in the same
                // function (e.g. `if (..) { return x; } return y;`) still restore rsp/rbp
                if self.frame_active {
                    self.emit_mov_rr(RSP, RBP);
                    self.emit_pop(RBP);
                }
                if self.isr_mode {
                    for r in (8..=15u8).rev() {
                        self.emit_u8(0x41);
                        self.emit_u8(0x58 + (r - 8)); // 41 58..5F = pop r8..r15
                    }
                    for &r in &[RDI, RSI, RBP, RBX, RDX, RCX, RAX] {
                        self.emit_pop(r);
                    }
                    self.emit_u8(0x48);
                    self.emit_u8(0xCF); // iretq
                    return;
                }
                self.emit_ret();
            }
            IrOp::Psh => {
                if let Some(op) = instr.operands.first() {
                    // Use R11 scratch — never RAX (return / intermediate)
                    let r = self.operand_to_reg(op, R11);
                    self.emit_push(r);
                    self.pending_args += 1;
                }
            }
            IrOp::Pop => {
                // System V stack args: after prologue, arg i is at [rbp+16+8*i]
                self.ensure_frame();
                if let Some(dest_op) = instr.operands.first() {
                    let dst = self.dest_reg(dest_op);
                    let off = 16 + (self.param_index as i32) * 8;
                    self.param_index += 1;
                    self.emit_load64(dst, RBP, off);
                    self.writeback(dest_op, dst);
                }
            }
            IrOp::Syscall => {
                // operands: dest, nr [,arg0..arg5]
                if instr.operands.is_empty() { return; }
                let dest_op = &instr.operands[0];
                let nr_op = instr.operands.get(1);
                let arg_ops: Vec<&Operand> = instr.operands.iter().skip(2).collect();
                let arg_regs = [RDI, RSI, RDX, R10, R8, R9];

                // Save live allocated regs clobbered by syscall (rax,rcx,rdx,rsi,rdi,r8-r11)
                let clobbered = [RAX, RCX, RDX, RSI, RDI, R8, R9, R10, R11];
                let mut saves: Vec<u8> = self
                    .alloc
                    .map
                    .values()
                    .copied()
                    .filter(|r| clobbered.contains(r))
                    .collect();
                saves.sort_unstable();
                saves.dedup();
                for &r in &saves {
                    self.emit_push(r);
                }

                for (i, a) in arg_ops.iter().enumerate() {
                    if i >= 6 { break; }
                    let reg = arg_regs[i];
                    match a {
                        Operand::Imm(v) => self.emit_mov_reg_imm64(reg, *v),
                        _ => {
                            let r = self.operand_to_reg(a, R11);
                            if r != reg { self.emit_mov_rr(reg, r); }
                        }
                    }
                }
                if let Some(nr) = nr_op {
                    match nr {
                        Operand::Imm(v) => self.emit_mov_reg_imm64(RAX, *v),
                        _ => {
                            let r = self.operand_to_reg(nr, R11);
                            self.emit_mov_rr(RAX, r);
                        }
                    }
                }
                self.emit_syscall();
                // Keep result in R11 temporarily while restoring
                self.emit_mov_rr(R11, RAX);
                for &r in saves.iter().rev() {
                    self.emit_pop(r);
                }
                let dst = self.dest_reg(dest_op);
                self.emit_mov_rr(dst, R11);
                self.writeback(dest_op, dst);
            }

            IrOp::StrData => {
                // already materialized in compile() prepass
            }

            IrOp::Halt => {
                if self.bare {
                    // Bare metal has no kernel to return to: halt forever.
                    self.emit_bytes(&[0xFA, 0xF4, 0xEB, 0xFD]); // cli; hlt; jmp -3
                } else {
                    // Use RAX as exit status (return value of main if present)
                    self.emit_exit_syscall(RAX);
                }
            }
            IrOp::Rdf => {
                // root define: name, value
                if instr.operands.len() >= 2 {
                    if let Operand::VReg(name) = &instr.operands[0] {
                        let val = match &instr.operands[1] {
                            Operand::Imm(v) => *v,
                            _ => 0,
                        };
                        // special roots
                        match name.as_str() {
                            "BASE" => self.base_addr = val,
                            "STACK" => self.stack_addr = val,
                            "DATA" => {
                                self.data_addr = val;
                                self.next_data = val;
                            }
                            "HOSTED" => self.hosted = val != 0,
                            _ => {
                                if !self.data_symbols.contains_key(name) {
                                    let addr = self.data_addr + self.data_bytes.len() as u64;
                                    // pad data with 8 bytes zero; value applied at runtime via init
                                    self.data_symbols.insert(name.clone(), addr);
                                    self.root_vars.insert(name.clone());
                                    let mut bytes = val.to_le_bytes().to_vec();
                                    bytes.resize(8, 0);
                                    self.data_bytes.extend_from_slice(&bytes);
                                }
                            }
                        }
                    }
                }
            }
            IrOp::Df => {
                // Already materialized in the compile() prepass, exactly like
                // StrData. Emitting it here as well appended a second copy of
                // every array literal to the data segment, so the segment held
                // the literal twice (and the symbols pointed at the second
                // copy): a five-element u32 literal cost 60 bytes instead of
                // 20, and anything that sized or copied the data segment saw
                // the phantom copy. One place lays out data: the prepass.
            }
            IrOp::Not => {
                if instr.operands.len() < 2 {
                    return;
                }
                let dst = self.dest_reg(&instr.operands[0]);
                let src = self.operand_to_reg(&instr.operands[1], RAX);
                self.emit_mov_rr(dst, src);
                // not dst
                self.rex(true, 0, 0, dst);
                self.emit_u8(0xF7);
                self.modrm(3, 2, dst);
                self.writeback(&instr.operands[0], dst);
            }
            IrOp::SaveCtx => {
                // save_ctx buf; records rsp, rflags, the address after this
                // sequence, and the callee-saved registers into a data slot.
                if let Some(Operand::Label(name)) = instr.operands.first() {
                    let name = name.clone();
                    let buf = self.ctx_base(&name);
                    self.emit_store_ctx(buf, RSP);
                    self.emit_u8(0x9C); // pushfq
                    self.emit_u8(0x58); // pop rax
                    self.emit_store_ctx(buf + 16, RAX);
                    self.emit_u8(0xE8); // call +0: pushes the resume address
                    self.emit_u32(0);
                    self.emit_u8(0x58); // pop rax
                    self.emit_store_ctx(buf + 8, RAX);
                    for (i, r) in [RBX, RBP, R12, R13, R14, R15].iter().enumerate() {
                        self.emit_store_ctx(buf + 24 + (i as u64) * 8, *r);
                    }
                }
            }
            IrOp::RestoreCtx => {
                // restore_ctx buf; puts back rflags and the callee-saved
                // registers, switches to the saved stack, and jumps to the
                // saved resume address.
                if let Some(Operand::Label(name)) = instr.operands.first() {
                    let name = name.clone();
                    let buf = self.ctx_base(&name);
                    self.emit_load_ctx(RAX, buf + 16);
                    self.emit_push(RAX);
                    self.emit_u8(0x9D); // popfq
                    self.emit_u8(0xFB); // sti: a context saved inside an interrupt
                                        // handler has IF clear, and the task that
                                        // resumes must run with interrupts on
                    for (i, r) in [RBX, RBP, R12, R13, R14, R15].iter().enumerate() {
                        self.emit_load_ctx(*r, buf + 24 + (i as u64) * 8);
                    }
                    self.emit_load_ctx(RAX, buf + 8);
                    self.emit_load_ctx(RSP, buf);
                    self.emit_u8(0xFF); // jmp rax
                    self.emit_u8(0xE0);
                }
            }
            IrOp::UserEnter => {
                // user_enter(gdt, tss_selector, entry, stack); loads the GDT,
                // the task register, then iretq into ring 3. Nothing below it
                // runs until an interrupt brings the cpu back to ring 0.
                if instr.operands.len() >= 4 {
                    let g = self.operand_to_reg(&instr.operands[0], R11);
                    self.emit_mov_rr(RAX, g);
                    self.emit_u8(0x0F); self.emit_u8(0x01); self.emit_u8(0x10); // lgdt [rax]
                    let s = self.operand_to_reg(&instr.operands[1], R11);
                    self.emit_mov_rr(RAX, s);
                    self.emit_u8(0x0F); self.emit_u8(0x00); self.emit_u8(0xD8); // ltr ax
                    let e = self.operand_to_reg(&instr.operands[2], R11);
                    self.emit_mov_rr(RAX, e);
                    let k = self.operand_to_reg(&instr.operands[3], R11);
                    self.emit_mov_rr(RDX, k);
                    self.emit_u8(0x6A); self.emit_u8(0x23);       // push user data selector
                    self.emit_u8(0x52);                           // push rdx (user rsp)
                    self.emit_u8(0x68); self.emit_u32(0x202);     // push rflags, IF set
                    self.emit_u8(0x6A); self.emit_u8(0x1B);       // push user code selector
                    self.emit_u8(0x50);                           // push rax (entry)
                    self.emit_u8(0x48); self.emit_u8(0xCF);       // iretq
                }
            }
            IrOp::Asm => {
                // Intel-syntax text, assembled here: x86 has no fixed
                // instruction size, so the string cannot be raw words the way
                // it is on MIPS. A line the assembler does not know is
                // reported and skipped rather than silently dropped.
                if let Some(Operand::Str(raw)) = instr.operands.first() {
                    let (bytes, warnings) = crate::codegen::x86_asm::assemble(raw);
                    for w in warnings {
                        eprintln!("[X86] asm: {}", w);
                    }
                    for b in bytes {
                        self.emit_u8(b);
                    }
                }
            }
            _ => {
                // unsupported ops: nop
            }
        }
    }

    fn emit_startup(&mut self) {
        // _start: set up rsp if freestanding; for ELF Linux, rsp is already set by kernel
        // We still align and jump to main_entry via IR's go instruction
        if !self.hosted {
            // optional: mov rsp, stack_addr for freestanding
            // On Linux ELF, leave rsp as loader provided
        }
    }


    /// Bootable raw disk image: 512-byte boot sector followed by the payload
    /// (32-bit stub at 0x90, BedRock code at 0x1000, data at 0x10000).
    /// Boots with `qemu-system-x86_64 -drive format=raw,file=kernel.img`.
    fn build_img_bare(&self, text: &[u8]) -> Vec<u8> {
        let stub_off = (BARE_STUB - BARE_LOAD) as usize;
        let text_off = (BARE_KERNEL - BARE_LOAD) as usize;
        assert!(stub_off + BARE_STUB_BYTES.len() <= text_off, "entry stub collides with the kernel");
        // the data section moved to payload offset 0x40000 so the kernel code
        // has room to grow; it must still end before the file system, which
        // mkfs places at payload offset 0x1C000
        assert!(
            text_off + text.len() <= 0x1C000,
            "kernel code must end before the file system at payload offset 0x1C000"
        );

        let data_off = 0x40000usize;
        let mut payload_len = text_off + text.len();
        if !self.data_bytes.is_empty() {
            payload_len = payload_len.max(data_off + self.data_bytes.len());
        }
        let payload_len = (payload_len + 511) / 512 * 512;

        let mut out = vec![0u8; 512 + payload_len];
        out[..512].copy_from_slice(&BOOT_SECTOR);
        // Real-mode prologue + INT 15h/E820 memory map, parked in the free tail
        // of the boot sector. The first jump is redirected to it and it returns
        // to 0x7c15, the A20 line step, once the map is written to 0x6000.
        out[0] = 0xFA;
        out[1] = 0xEA;
        out[2] = 0x10;
        out[3] = 0x7D;
        out[4] = 0x00;
        out[5] = 0x00;
        out[0x110..0x110 + BOOT_E820.len()].copy_from_slice(&BOOT_E820);

        let sectors = (payload_len / 512) as u16;
        let dwords = ((payload_len + 3) / 4) as u32;
        out[BOOT_SECTORS_OFF..BOOT_SECTORS_OFF + 2].copy_from_slice(&sectors.to_le_bytes());
        out[BOOT_DWORDS_OFF..BOOT_DWORDS_OFF + 4].copy_from_slice(&dwords.to_le_bytes());

        let p = 512usize;
        out[p + stub_off..p + stub_off + BARE_STUB_BYTES.len()].copy_from_slice(&BARE_STUB_BYTES);
        out[p + text_off..p + text_off + text.len()].copy_from_slice(text);
        if !self.data_bytes.is_empty() {
            out[p + data_off..p + data_off + self.data_bytes.len()].copy_from_slice(&self.data_bytes);
        }
        out
    }

    /// Relocatable program image for the LabelOS loader.
    /// header: magic 'BPRG', version, entry offset, code size, reloc count, reloc table offset, reserved
    fn build_prog(&self, text: &[u8]) -> Vec<u8> {
        let code_len = text.len();
        let reloc_off = 32 + code_len;
        let n = self.relocs.len();
        let mut out = vec![0u8; reloc_off + n * 4];
        out[0..4].copy_from_slice(&0x47525042u32.to_le_bytes());
        out[4..8].copy_from_slice(&1u32.to_le_bytes());
        out[8..12].copy_from_slice(&0u32.to_le_bytes());
        out[12..16].copy_from_slice(&(code_len as u32).to_le_bytes());
        out[16..20].copy_from_slice(&(n as u32).to_le_bytes());
        out[20..24].copy_from_slice(&(reloc_off as u32).to_le_bytes());
        out[32..32 + code_len].copy_from_slice(text);
        for (i, off) in self.relocs.iter().enumerate() {
            let b = (*off as u32).to_le_bytes();
            out[reloc_off + i * 4..reloc_off + i * 4 + 4].copy_from_slice(&b);
        }
        out
    }

    /// Byte offset of the code inside the ELF file: headers rounded up to 16.
    /// Label offsets are relative to the code array, so an absolute address is
    /// base_addr + text_off + offset. (1.0.3 had the same constant as TEXT_OFF.)
    fn text_off(&self) -> u64 {
        let headers = 64usize + 56 * if self.data_bytes.is_empty() { 1 } else { 2 };
        (((headers + 15) / 16) * 16) as u64
    }

    fn build_elf(&self, text: &[u8]) -> Vec<u8> {
        // ELF64 ET_EXEC with two PT_LOAD: RX text, R data
        let ehdr_size = 64usize;
        let phdr_size = 56usize;
        let phnum = if self.data_bytes.is_empty() { 1usize } else { 2usize };
        let headers = ehdr_size + phdr_size * phnum;
        let text_off = ((headers + 15) / 16) * 16;
        let text_size = text.len();
        let data_off = ((text_off + text_size + 0xFFF) / 0x1000) * 0x1000; // page-align for p_vaddr congruence
        let data_size = self.data_bytes.len();
        let file_size = data_off + data_size;

        let text_vaddr = self.base_addr + text_off as u64;
        let data_vaddr = self.data_addr; // assigned in compile prepass as base+0x20000

        let mut out = vec![0u8; file_size.max(headers)];

        out[0..4].copy_from_slice(&[0x7f, b'E', b'L', b'F']);
        out[4] = 2; out[5] = 1; out[6] = 1; out[7] = 0;
        out[16] = 2; out[17] = 0; // ET_EXEC
        out[18] = 0x3e; out[19] = 0; // EM_X86_64
        out[20..24].copy_from_slice(&1u32.to_le_bytes());
        let entry = text_vaddr; // may be patched to main_entry
        out[24..32].copy_from_slice(&entry.to_le_bytes());
        out[32..40].copy_from_slice(&(ehdr_size as u64).to_le_bytes());
        out[52..54].copy_from_slice(&(ehdr_size as u16).to_le_bytes());
        out[54..56].copy_from_slice(&(phdr_size as u16).to_le_bytes());
        out[56..58].copy_from_slice(&(phnum as u16).to_le_bytes());

        // PHDR0: text RX — from file offset 0 covering headers+text for simplicity
        let ph0 = ehdr_size;
        out[ph0..ph0+4].copy_from_slice(&1u32.to_le_bytes()); // PT_LOAD
        out[ph0+4..ph0+8].copy_from_slice(&5u32.to_le_bytes()); // R|X
        out[ph0+16..ph0+24].copy_from_slice(&self.base_addr.to_le_bytes());
        out[ph0+24..ph0+32].copy_from_slice(&self.base_addr.to_le_bytes());
        let text_filesz = (text_off + text_size) as u64;
        out[ph0+32..ph0+40].copy_from_slice(&text_filesz.to_le_bytes());
        out[ph0+40..ph0+48].copy_from_slice(&text_filesz.to_le_bytes());
        out[ph0+48..ph0+56].copy_from_slice(&0x1000u64.to_le_bytes());

        // PHDR1: data R
        let ph1 = ehdr_size + phdr_size;
        out[ph1..ph1+4].copy_from_slice(&1u32.to_le_bytes());
        out[ph1+4..ph1+8].copy_from_slice(&6u32.to_le_bytes()); // R|W — allows poke/runtime buffers
        out[ph1+8..ph1+16].copy_from_slice(&(data_off as u64).to_le_bytes()); // p_offset
        out[ph1+16..ph1+24].copy_from_slice(&data_vaddr.to_le_bytes());
        out[ph1+24..ph1+32].copy_from_slice(&data_vaddr.to_le_bytes());
        out[ph1+32..ph1+40].copy_from_slice(&(data_size as u64).to_le_bytes());
        out[ph1+40..ph1+48].copy_from_slice(&(data_size as u64).to_le_bytes());
        out[ph1+48..ph1+56].copy_from_slice(&0x1000u64.to_le_bytes());

        if text_off + text_size > out.len() {
            out.resize(text_off + text_size, 0);
        }
        out[text_off..text_off+text_size].copy_from_slice(text);
        if data_size > 0 {
            if data_off + data_size > out.len() {
                out.resize(data_off + data_size, 0);
            }
            out[data_off..data_off+data_size].copy_from_slice(&self.data_bytes);
        }
        out
    }
}

impl Backend for X86Backend {
    fn compile(&mut self, module: &IrModule) -> Vec<u8> {
        self.code.clear();
        self.labels.clear();
        self.patches.clear();
        self.alloc.reset();
        self.data_bytes.clear();
        self.data_symbols.clear();
        self.root_vars.clear();
        self.string_roots.clear();
        self.pending_frame = true;
        self.frame_active = false;
        self.frame_imm_at = None;
        self.isr_names.clear();
        self.isr_mode = false;
        for instr in &module.instructions {
            if instr.op == IrOp::Int {
                if let Some(Operand::Label(name)) = instr.operands.get(1) {
                    self.isr_names.insert(name.clone());
                }
            }
        }

        // Pass 0: roots
        for instr in &module.instructions {
            if instr.op == IrOp::Rdf && instr.operands.len() >= 2 {
                if let Operand::VReg(name) = &instr.operands[0] {
                    let val = match &instr.operands[1] {
                        Operand::Imm(v) => *v,
                        _ => 0,
                    };
                    match name.as_str() {
                        "BASE" => self.base_addr = val,
                        "STACK" => self.stack_addr = val,
                        "DATA" => { self.data_addr = val; self.next_data = val; }
                        "HOSTED" => self.hosted = val != 0,
                        _ => {}
                    }
                }
            }
        }

        if self.bare {
            // A multiboot loader decides where the image goes, so the load
            // address is fixed rather than taken from the source.
            self.base_addr = BARE_LOAD;
            if self.data_addr == 0 || self.data_addr < BARE_KERNEL {
                self.data_addr = BARE_LOAD + 0x10000;
            }
        }

        // Only override if the user never set DATA (still at construction default)
        if self.data_addr == 0 {
            self.data_addr = self.base_addr + 0x20000;
        }

        // Pass 1: materialize string/data symbols so AddressOf works during emit
        for instr in &module.instructions {
            match &instr.op {
                IrOp::StrData => {
                    if instr.operands.len() >= 2 {
                        if let (Operand::Label(name), Operand::Str(s)) =
                            (&instr.operands[0], &instr.operands[1])
                        {
                            let addr = self.data_addr + self.data_bytes.len() as u64;
                            self.data_symbols.insert(name.clone(), addr);
                            self.root_vars.insert(name.clone());
                            self.string_roots.insert(name.clone());
                            self.data_bytes.extend(s.bytes());
                            self.data_bytes.push(0);
                        }
                    }
                }
                IrOp::Df => {
                    if instr.operands.len() >= 2 {
                        if let (Operand::Label(name), Operand::Imm(v)) =
                            (&instr.operands[0], &instr.operands[1])
                        {
                            let addr = self.data_addr + self.data_bytes.len() as u64;
                            self.data_symbols.insert(name.clone(), addr);
                            // One u32 element per Df. The IR indexes arrays by
                            // 4 bytes, so an 8-byte slot here put the literal's
                            // elements 8 bytes apart while `a[i]` addressed them
                            // 4 bytes apart, and every element after the first
                            // read the high half of the previous slot. This
                            // prepass is the only place data is laid out (the
                            // emit pass skips Df), so the stride here is the
                            // stride the running program sees.
                            let mut b = v.to_le_bytes().to_vec();
                            b.resize(4, 0);
                            self.data_bytes.extend_from_slice(&b);
                        }
                    }
                }
                _ => {}
            }
        }

        // Emit code — label offsets are relative to code buffer start
        for instr in &module.instructions {
            self.emit_instr(instr);
        }
        self.resolve_patches();

        // Build ELF; code offsets are from start of text segment
        // Rebuild with correct base: labels stored as offsets in code[]
        // ELF places text at text_off; rel32 patches already relative — OK
        // For entry: first byte of code

        let text = self.code.clone();
        let mut elf = if self.reloc { self.build_prog(&text) } else if self.bare { self.build_img_bare(&text) } else { self.build_elf(&text) };

        // CRITICAL: rel32 are correct within text; but we need e_entry =
        // base + text_off, and any absolute data addresses independent.

        // If main_entry exists, entry should point there
        // e_entry already set correctly inside build_elf to start of text


        eprintln!(
            "[X86] ELF64 executable: {} code bytes, {} labels",
            text.len(),
            self.labels.len()
        );
        elf
    }

    fn get_source_map(&self) -> Vec<SourceMapEntry> {
        self.source_map.clone()
    }
}
