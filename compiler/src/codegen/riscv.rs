//RISC-V backend
use crate::ir::{IrModule, IrOp, Operand};
use crate::codegen::{Backend, SourceMapEntry};
use std::collections::{HashMap, HashSet, VecDeque};
use super::liveness;

const BASE_ADDR: u32 = 0x80000000;
// Defaults below are only fallbacks for when the source doesn't declare
// STACK/DATA explicitly. They carry no assumption about any specific chip —
// any target (MIPS-style flat memory, ESP32-C3 split flash/SRAM, etc.)
// overrides them via `root BASE`, `root STACK`, `root DATA` in source.
const DEFAULT_STACK_OFFSET: u32 = 0x20000;
const DEFAULT_DATA_OFFSET:  u32 = 0x10000;

/// Space reserved for the stack between the end of the data region and the
/// initial stack pointer (the stack grows down from it).
const STACK_RESERVE: u32 = 0x10000;

fn align16(a: u32) -> u32 {
    (a.wrapping_add(15)) & !15
}

/// Minimum spill frame (bytes). Actual frame grows with register pressure.
const MIN_SPILL_FRAME: i32 = 0x200; // default; grows if register pressure is higher

const ZERO: u32 = 0;
const RA:   u32 = 1;
const SP:   u32 = 2;
const GP:   u32 = 3;
const T0:   u32 = 5;
const T1:   u32 = 6;
const T2:   u32 = 7;
const A0:   u32 = 10;
const CF_L: u32 = 28;
const CF_R: u32 = 29;
const SCR1: u32 = 30;
const SCR2: u32 = 31;




const PHYS_REGS: &[u32] = &[8,9,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27];


const OP_LOAD:   u32 = 0x03;
const OP_IMM:    u32 = 0x13;
const OP_STORE:  u32 = 0x23;
const OP_REG:    u32 = 0x33;
const OP_LUI:    u32 = 0x37;
const OP_BRANCH: u32 = 0x63;
const OP_JALR:   u32 = 0x67;
const OP_JAL:    u32 = 0x6F;
const OP_SYSTEM: u32 = 0x73;


fn r_type(funct7: u32, rs2: u32, rs1: u32, funct3: u32, rd: u32, opcode: u32) -> u32 {
    ((funct7 & 0x7F) << 25) | ((rs2 & 0x1F) << 20) | ((rs1 & 0x1F) << 15)
        | ((funct3 & 0x7) << 12) | ((rd & 0x1F) << 7) | (opcode & 0x7F)
}
fn i_type(imm: i32, rs1: u32, funct3: u32, rd: u32, opcode: u32) -> u32 {
    (((imm as u32) & 0xFFF) << 20) | ((rs1 & 0x1F) << 15)
        | ((funct3 & 0x7) << 12) | ((rd & 0x1F) << 7) | (opcode & 0x7F)
}
fn s_type(imm: i32, rs2: u32, rs1: u32, funct3: u32, opcode: u32) -> u32 {
    let imm = (imm as u32) & 0xFFF;
    let hi = (imm >> 5) & 0x7F;
    let lo = imm & 0x1F;
    (hi << 25) | ((rs2 & 0x1F) << 20) | ((rs1 & 0x1F) << 15)
        | ((funct3 & 0x7) << 12) | (lo << 7) | (opcode & 0x7F)
}
fn b_type(imm: i32, rs2: u32, rs1: u32, funct3: u32, opcode: u32) -> u32 {
    let imm = imm as u32;
    let b12   = (imm >> 12) & 0x1;
    let b11   = (imm >> 11) & 0x1;
    let b10_5 = (imm >> 5)  & 0x3F;
    let b4_1  = (imm >> 1)  & 0xF;
    (b12 << 31) | (b10_5 << 25) | ((rs2 & 0x1F) << 20) | ((rs1 & 0x1F) << 15)
        | ((funct3 & 0x7) << 12) | (b4_1 << 8) | (b11 << 7) | (opcode & 0x7F)
}
fn u_type(imm20: u32, rd: u32, opcode: u32) -> u32 {
    ((imm20 & 0xFFFFF) << 12) | ((rd & 0x1F) << 7) | (opcode & 0x7F)
}
fn j_type(imm: i32, rd: u32, opcode: u32) -> u32 {
    let imm = imm as u32;
    let b20    = (imm >> 20) & 0x1;
    let b19_12 = (imm >> 12) & 0xFF;
    let b11    = (imm >> 11) & 0x1;
    let b10_1  = (imm >> 1)  & 0x3FF;
    (b20 << 31) | (b10_1 << 21) | (b11 << 20) | (b19_12 << 12) | ((rd & 0x1F) << 7) | (opcode & 0x7F)
}


fn nop() -> u32 { i_type(0, ZERO, 0x0, ZERO, OP_IMM) }
fn mv(rd: u32, rs: u32) -> u32 { i_type(0, rs, 0x0, rd, OP_IMM) }
fn addi(rd: u32, rs: u32, imm: i32) -> u32 { i_type(imm, rs, 0x0, rd, OP_IMM) }
fn lw(rd: u32, base: u32, off: i32) -> u32 { i_type(off, base, 0x2, rd, OP_LOAD) }
fn sw(rs2: u32, base: u32, off: i32) -> u32 { s_type(off, rs2, base, 0x2, OP_STORE) }
fn jr(rs: u32) -> u32 { i_type(0, rs, 0x0, ZERO, OP_JALR) }
fn lui(rd: u32, imm20: u32) -> u32 { u_type(imm20, rd, OP_LUI) }
fn xori(rd: u32, rs: u32, imm: i32) -> u32 { i_type(imm, rs, 0x4, rd, OP_IMM) }


struct RegAlloc {
    map:        HashMap<String, u32>,
    spilled:    HashMap<String, u32>,
    free:       VecDeque<u32>,
    spill_base: u32,
    next_spill: u32,
    /// Last instruction at which each vreg is live (see liveness.rs); a
    /// register is reusable only after that point.
    last_live:  HashMap<String, usize>,
    pos:        usize,
    pinned:     HashSet<String>,
}

impl RegAlloc {
    fn new() -> Self {
        RegAlloc {
            map:        HashMap::new(),
            spilled:    HashMap::new(),
            free:       PHYS_REGS.iter().copied().collect(),
            spill_base: 0x100,
            next_spill: 0x100,
            last_live:  HashMap::new(),
            pos:        0,
            pinned:     HashSet::new(),
        }
    }

    fn set_pos(&mut self, pos: usize) {
        if pos != self.pos {
            self.pos = pos;
            self.pinned.clear();
        }
    }

    fn release_dead(&mut self) {
        if self.last_live.is_empty() { return; }
        let pos = self.pos;
        let dead: Vec<String> = self
            .map
            .iter()
            .filter(|(n, _)| {
                !self.pinned.contains(*n)
                    && self.last_live.get(*n).map_or(true, |&last| last < pos)
            })
            .map(|(n, _)| n.clone())
            .collect();
        for n in dead {
            if let Some(r) = self.map.remove(&n) {
                if !self.free.contains(&r) { self.free.push_back(r); }
            }
        }
    }

    fn alloc(&mut self, name: &str) -> AllocResult {
        if let Some(&r) = self.map.get(name) { return AllocResult::Reg(r); }
        if let Some(&off) = self.spilled.get(name) { return AllocResult::Spill(off); }
        self.release_dead();
        if let Some(r) = self.free.pop_front() {
            self.map.insert(name.to_string(), r);
            self.pinned.insert(name.to_string());
            AllocResult::Reg(r)
        } else {
            let off = self.next_spill;
            self.next_spill += 4;
            self.spilled.insert(name.to_string(), off);
            AllocResult::Spill(off)
        }
    }

    fn reset(&mut self) {
        self.map.clear();
        self.spilled.clear();
        self.free = PHYS_REGS.iter().copied().collect();
        self.next_spill = self.spill_base;
        self.pinned.clear();
    }
}

#[derive(Debug)]
enum AllocResult {
    Reg(u32),
    Spill(u32),
}


enum PatchKind {
    Jal { rd: u32 },
    Branch { funct3: u32, rs1: u32, rs2: u32, ord: usize, long: bool },
    LuiAddi { rd: u32 },
}


pub struct RiscvBackend {
    base_addr:    u32,   // where CODE is located/executed from
    stack_addr:   u32,   // NEW: independent SP init value — never derived from base_addr
    data_addr:    u32,   // where globals/root vars are stored — independent of base_addr and stack_addr
    hosted:       bool,  // NEW: true when `root HOSTED = 1;` is present — the binary
                         // is a callable function for a host (e.g. C/ESP-IDF), not a
                         // freestanding program that owns the machine forever.
    code:         Vec<u32>,
    source_map:   Vec<SourceMapEntry>,
    current_line: usize,

    labels:        HashMap<String, usize>,
    label_patches: Vec<(usize, String, PatchKind)>,
    long_branches: HashSet<usize>, // ordinals of conditional branches that need the 2-instruction long form (target beyond +-4KB)
    new_long:      HashSet<usize>,
    big_funcs:     HashSet<usize>, // functions whose frame needs the 2-instruction (>2040 byte) prologue/epilogue
    new_big:       HashSet<usize>,
    func_ord:      usize,
    frame_wide:    bool,
    branch_ord:    usize,

    cf_left:  Option<u32>,
    cf_right: Option<u32>,

   alloc: RegAlloc,

    pending_frame: bool,
    frame_size:    i32,
    frame_patches: Vec<(usize, bool)>, // (code index, is_prologue) of every frame addi, patched at function end
    frame_active:  bool,
    arg_bytes:     u32,
    next_data:    u32,
    data_symbols: HashMap<String, u32>,
    root_vars:    HashSet<String>,

    // ---- layout ------------------------------------------------------
    // Where DATA and STACK go when the source does not pin them: after the
    // code that was actually emitted, settled by re-emitting until stable.
    layout_data:    u32,
    layout_stack:   u32,
    data_ovr:       Option<u32>,
    stack_ovr:      Option<u32>,
    last_code_end:  u32,
    last_data_end:  u32,
    cur_index:      usize,
}

impl RiscvBackend {
    pub fn new() -> Self {
        RiscvBackend {
            base_addr:    BASE_ADDR,
            stack_addr:   BASE_ADDR.wrapping_add(DEFAULT_STACK_OFFSET),
            data_addr:    BASE_ADDR.wrapping_add(DEFAULT_DATA_OFFSET),
            hosted:       false,
            code:         Vec::new(),
            source_map:   Vec::new(),
            current_line: 0,
            labels:        HashMap::new(),
            label_patches: Vec::new(),
            long_branches: HashSet::new(),
            new_long:      HashSet::new(),
            big_funcs:     HashSet::new(),
            new_big:       HashSet::new(),
            func_ord:      0,
            frame_wide:    false,
            branch_ord:    0,
            cf_left:  None,
            cf_right: None,
           alloc: RegAlloc::new(),
            pending_frame: false,
            frame_size:    MIN_SPILL_FRAME,
            frame_patches: Vec::new(),
            frame_active:  false,
            arg_bytes:     0,
            next_data:    BASE_ADDR.wrapping_add(DEFAULT_DATA_OFFSET),
            data_symbols: HashMap::new(),
            root_vars:    HashSet::new(),
            layout_data:   0,
            layout_stack:  0,
            data_ovr:      None,
            stack_ovr:     None,
            last_code_end: 0,
            last_data_end: 0,
            cur_index:     0,
        }
    }


    fn emit(&mut self, instr: u32) {
        let addr = self.base_addr + (self.code.len() as u32 * 4);
        self.source_map.push(SourceMapEntry {
            line:        self.current_line,
            address:     addr,
            instruction: instr,
            source:      String::new(),
        });
        self.code.push(instr);
    }


    fn compute_frame_size(&self) -> i32 {
        let used = self.alloc.next_spill.saturating_sub(self.alloc.spill_base);
        let need = self.alloc.spill_base as i32 + (used as i32) + 0x20;
        if need > MIN_SPILL_FRAME { ((need + 15) / 16) * 16 } else { MIN_SPILL_FRAME }
    }

    fn ensure_spill_frame(&mut self) {
        if self.pending_frame {
            self.frame_size = self.compute_frame_size();
            self.frame_wide = self.big_funcs.contains(&self.func_ord);
            self.frame_patches.push((self.code.len(), true));
            self.emit(addi(SP, SP, -self.frame_size));
            if self.frame_wide { self.emit(nop()); }
            self.pending_frame = false;
            self.frame_active = true;
        }
    }

    /// The prologue is emitted before the spill count is known, so patch every
    /// frame addi of the finished function with the real size (spills used to
    /// overflow the fixed 0x200 frame into the caller's frame).
    fn finalize_frame(&mut self) {
        let size = self.compute_frame_size();
        if size > 4064 {
            eprintln!("error: function needs a {}-byte stack frame (limit 4064): too many spilled temporaries", size);
            std::process::exit(1);
        }
        if size > 2032 && !self.frame_wide && !self.frame_patches.is_empty() {
            self.new_big.insert(self.func_ord);      // recompile with a 2-instruction frame adjust
        }
        let (a, b) = if size > 2032 { (2032, size - 2032) } else { (size, 0) };
        for &(i, pro) in &self.frame_patches {
            let sg = if pro { -1 } else { 1 };
            self.code[i] = addi(SP, SP, sg * a);
            if self.frame_wide { self.code[i + 1] = addi(SP, SP, sg * b); }
        }
        self.frame_patches.clear();
    }

    /// load/store a spill slot; offsets beyond the 12-bit immediate go through `scratch`
    fn spill_mem(&mut self, load: bool, reg: u32, off: i32, scratch: u32) {
        let (base, imm) = if off <= 2047 { (SP, off) } else {
            self.emit(addi(scratch, SP, 2032));
            (scratch, off - 2032)
        };
        if load { self.emit(lw(reg, base, imm)); } else { self.emit(sw(reg, base, imm)); }
    }

    fn leave_spill_frame(&mut self) {
        if self.frame_active {
            self.emit(addi(SP, SP, self.frame_size));
            self.frame_active = false;
        }
    }

    /// Epilogue for a `Ret`: releases the frame on THIS path only and keeps
    /// `frame_active` set, so later `Ret`s in the same function (multiple
    /// returns) also restore SP.
    fn emit_ret_epilogue(&mut self) {
        if self.frame_active {
            self.frame_patches.push((self.code.len(), false));
            self.emit(addi(SP, SP, self.frame_size));
            if self.frame_wide { self.emit(nop()); }
        }
    }

    /// Function boundary: just forget the frame, never emit code (dead path).
    fn forget_frame(&mut self) {
        self.finalize_frame();
        self.func_ord += 1;
        self.frame_wide = false;
        self.frame_active = false;
    }

    fn patch(&mut self, idx: usize, instr: u32) {
        self.code[idx] = instr;
        self.source_map[idx].instruction = instr;
    }


    fn emit_li(&mut self, reg: u32, imm: u32) {
        let upper = imm.wrapping_add(0x800) >> 12;
        let lower = (imm as i32).wrapping_sub(((upper as i32) & 0xFFFFF) << 12);
        if upper == 0 {
            self.emit(addi(reg, ZERO, lower));
        } else {
            self.emit(lui(reg, upper));
            if lower != 0 { self.emit(addi(reg, reg, lower)); } else { self.emit(nop()); }
        }
    }

    fn get_jump_target(&self, index: usize) -> u32 {
        self.base_addr + (index as u32 * 4)
    }


        fn operand_to_reg(&mut self, op: &Operand, temp_reg: u32) -> u32 {
        match op {
            Operand::VReg(name) => {
              
                if name == "__a0" {
                    return A0;
                }
                if self.root_vars.contains(name) {
                    let addr = *self.data_symbols.get(name).unwrap_or(&0);
                    self.emit_li(temp_reg, addr);
                    self.emit(lw(temp_reg, temp_reg, 0));
                    return temp_reg;
                }
                match self.alloc.alloc(name) {
                    AllocResult::Reg(r) => r,
                    AllocResult::Spill(off) => {
                        self.spill_mem(true, temp_reg, off as i32 + self.arg_bytes as i32, temp_reg);
                        temp_reg
                    }
                }
            }
            Operand::Imm(v) => { self.emit_li(temp_reg, *v as u32); temp_reg }
            Operand::Label(name) => {
                let addr = if let Some(&d) = self.data_symbols.get(name) { d }
                    else if let Some(&idx) = self.labels.get(name) { self.get_jump_target(idx) }
                    else { 0 };
                self.emit_li(temp_reg, addr);
                temp_reg
            }
            _ => { self.emit_li(temp_reg, 0); temp_reg }
        }
    }

        fn dest_reg(&mut self, op: &Operand) -> u32 {
        match op {
            Operand::VReg(name) => {
                if name == "__a0" {
                    return A0;
                }
                if self.root_vars.contains(name) { return T0; }
                match self.alloc.alloc(name) {
                    AllocResult::Reg(r) => r,
                    AllocResult::Spill(_) => T0,
                }
            }
            _ => T0,
        }
    }

    fn writeback_if_spilled(&mut self, op: &Operand, result_reg: u32) {
        if let Operand::VReg(name) = op {
            if self.root_vars.contains(name) {
                let addr = *self.data_symbols.get(name).unwrap_or(&0);
                if T2 != result_reg {
                    self.emit_li(T2, addr);
                    self.emit(sw(result_reg, T2, 0));
                }
                return;
            }
            if let Some(&off) = self.alloc.spilled.get(name) {
                let scr = if result_reg == T2 { T1 } else { T2 };
                self.spill_mem(false, result_reg, off as i32 + self.arg_bytes as i32, scr);
            }
        }
    }


    fn register_label(&mut self, name: &str) {
        self.labels.insert(name.to_string(), self.code.len());
    }

    fn resolve_patches(&mut self) {
        let patches = std::mem::take(&mut self.label_patches);
        for (site, label, kind) in patches {
            let Some(&target_idx) = self.labels.get(label.as_str()) else {
                eprintln!("[RISCV IR] Unresolved label: '{}'", label);
                continue;
            };
            let target_addr = self.get_jump_target(target_idx);
            let site_addr   = self.get_jump_target(site);
            let offset      = (target_addr as i64 - site_addr as i64) as i32;
            match kind {
                PatchKind::Jal { rd } => {
                    self.patch(site, j_type(offset, rd, OP_JAL));
                }
                PatchKind::Branch { funct3, rs1, rs2, ord, long } => {
                    if long {
                        // inverted branch hops over a JAL (range +-1MB)
                        self.patch(site,     b_type(8, rs2, rs1, funct3 ^ 1, OP_BRANCH));
                        self.patch(site + 1, j_type(offset - 4, ZERO, OP_JAL));
                    } else {
                        if offset < -4096 || offset > 4094 {
                            self.new_long.insert(ord);
                        }
                        self.patch(site, b_type(offset, rs2, rs1, funct3, OP_BRANCH));
                    }
                }
                PatchKind::LuiAddi { rd } => {
                    let upper = target_addr.wrapping_add(0x800) >> 12;
                    let lower = (target_addr as i32).wrapping_sub(((upper as i32) & 0xFFFFF) << 12);
                    self.patch(site,     lui(rd, upper));
                    self.patch(site + 1, addi(rd, rd, lower));
                }
            }
        }
    }

    fn emit_jal_patch(&mut self, rd: u32, label: &str) {
        let site = self.code.len();
        self.emit(0);
        self.label_patches.push((site, label.to_string(), PatchKind::Jal { rd }));
    }

    fn emit_branch_patch(&mut self, funct3: u32, rs1: u32, rs2: u32, label: &str) {
        let site = self.code.len();
        let ord = self.branch_ord;
        self.branch_ord += 1;
        let long = self.long_branches.contains(&ord);
        self.emit(0);
        if long { self.emit(0); }
        self.label_patches.push((site, label.to_string(), PatchKind::Branch { funct3, rs1, rs2, ord, long }));
    }


    fn emit_module(&mut self, module: &IrModule) {
        let mut used_as_label: HashSet<String> = HashSet::new();
        for instr in &module.instructions {
            for op in &instr.operands {
                if let Operand::Label(name) = op { used_as_label.insert(name.clone()); }
            }
        }

        for instr in &module.instructions {
            if instr.op == IrOp::Rdf {
                if let Operand::VReg(name) = &instr.operands[0] {
                    // BASE / DATA / STACK / HOSTED are configuration, not
                    // variables: they must not get a data slot (with the
                    // default DATA offset that slot can land inside the code
                    // region and corrupt it).
                    if matches!(name.as_str(), "BASE" | "DATA" | "STACK" | "HOSTED") {
                        continue;
                    }
                    if !self.data_symbols.contains_key(name) {
                        self.root_vars.insert(name.clone());
                        if used_as_label.contains(name) {
                            if let Some(Operand::Imm(val)) = instr.operands.get(1) {
                                self.data_symbols.insert(name.clone(), *val as u32);
                            }
                        } else {
                            let addr = self.next_data;
                            self.data_symbols.insert(name.clone(), addr);
                            self.next_data += 4;
                        }
                    }
                }
            }
        }

        for (i, instr) in module.instructions.iter().enumerate() {
              if matches!(instr.op, IrOp::Mk | IrOp::Mf) {
                if let Some(Operand::Label(name)) = instr.operands.first() {
                    self.labels.insert(name.clone(), i);
                }
            }
        }

        for (i, instr) in module.instructions.iter().enumerate() {
            self.current_line += 1;
            self.cur_index = i;
            self.emit_instr(instr);
        }

        self.finalize_frame();
        self.resolve_patches();
    }

      fn emit_instr(&mut self, instr: &crate::ir::IrInstr) {
        self.alloc.set_pos(self.cur_index);

        match &instr.op {
            IrOp::Mk | IrOp::Mf | IrOp::Pop | IrOp::Comment | IrOp::Rdf => {}
            _ => self.ensure_spill_frame(),
        }

        match &instr.op {
              
           IrOp::Mk => {
                if let Some(Operand::Label(name)) = instr.operands.first() {
                    self.register_label(name);
                    if name.starts_with("main_entry") {
                        self.forget_frame();
                        self.alloc.reset();
                        self.pending_frame = true;
                        self.frame_active  = false;
                        self.arg_bytes = 0;
                    }
                }
            }

               IrOp::Mf => {
                if let Some(Operand::Label(name)) = instr.operands.first() {
                    self.forget_frame();
                    self.register_label(name);
                    self.alloc.reset();
                    self.pending_frame = true;
                    self.frame_active  = false;
                    self.arg_bytes = 0;
                }
            }

            IrOp::Halt => {
                if self.hosted {
                    // Hosted mode: give the host's sp/gp back exactly as
                    // they were, then do a REAL return — never trap the
                    // host in an infinite loop or leave its stack pointer
                    // clobbered by our own stack/RA regions.
                    let save_sp_addr = self.stack_addr.wrapping_add(0x1000);
                    let save_gp_addr = self.stack_addr.wrapping_add(0x1004);
                    self.emit_li(T0, save_sp_addr);
                    self.emit(lw(SP, T0, 0));
                    self.emit_li(T0, save_gp_addr);
                    self.emit(lw(GP, T0, 0));
                    self.emit(jr(RA));
                } else {
                    // Freestanding mode (unchanged): we own the machine
                    // forever, so an infinite loop is the correct "end".
                    self.emit(j_type(0, ZERO, OP_JAL));
                }
            }

            IrOp::Mov => {
                if instr.operands.len() < 2 { return; }
                if let Operand::VReg(name) = &instr.operands[0] {
                    if self.root_vars.contains(name) {
                        let addr = *self.data_symbols.get(name).unwrap_or(&0);
                        let src = self.operand_to_reg(&instr.operands[1], T1);
                        self.emit_li(T2, addr);
                        self.emit(sw(src, T2, 0));
                        return;
                    }
                }
                let src = self.operand_to_reg(&instr.operands[1], T1);
                let dst = self.dest_reg(&instr.operands[0]);
                self.emit(mv(dst, src));
                self.writeback_if_spilled(&instr.operands[0], dst);
            }

            IrOp::Rdf => {
                if instr.operands.len() < 2 { return; }
                if let Operand::VReg(name) = &instr.operands[0] {
                    if matches!(name.as_str(), "BASE" | "DATA" | "STACK" | "HOSTED") {
                        return;      // configuration only, no storage
                    }
                    let addr = *self.data_symbols.get(name).unwrap_or(&0);
                    let src = self.operand_to_reg(&instr.operands[1], T1);
                    self.emit_li(T2, addr);
                    self.emit(sw(src, T2, 0));
                }
            }

            IrOp::Df => {
                if instr.operands.len() < 2 { return; }
                if let (Operand::Label(name), Operand::Imm(val)) = (&instr.operands[0], &instr.operands[1]) {
                    let addr = self.next_data;
                    self.data_symbols.insert(name.clone(), addr);
                    self.emit_li(T1, *val as u32);
                    self.emit_li(T2, addr);
                    self.emit(sw(T1, T2, 0));
                    self.next_data += 4;
                }
            }

            IrOp::Bri | IrOp::Put => {
                if instr.operands.len() < 2 { return; }
                let val  = self.operand_to_reg(&instr.operands[0], T1);
                let addr = self.operand_to_reg(&instr.operands[1], T2);
                self.emit(sw(val, addr, 0));
            }

            IrOp::Get => {
                if instr.operands.len() < 2 { return; }
                let dst  = self.dest_reg(&instr.operands[0]);
                let addr = self.operand_to_reg(&instr.operands[1], T2);
                self.emit(lw(dst, addr, 0));
                self.writeback_if_spilled(&instr.operands[0], dst);
            }

            IrOp::Add | IrOp::Sub | IrOp::And | IrOp::Orr | IrOp::Xor => {
                if instr.operands.len() < 3 { return; }
                let dst = self.dest_reg(&instr.operands[0]);
                let l   = self.operand_to_reg(&instr.operands[1], T1);
                let r   = self.operand_to_reg(&instr.operands[2], T2);
                let w = match &instr.op {
                    IrOp::Add => r_type(0x00, r, l, 0x0, dst, OP_REG),
                    IrOp::Sub => r_type(0x20, r, l, 0x0, dst, OP_REG),
                    IrOp::And => r_type(0x00, r, l, 0x7, dst, OP_REG),
                    IrOp::Orr => r_type(0x00, r, l, 0x6, dst, OP_REG),
                    IrOp::Xor => r_type(0x00, r, l, 0x4, dst, OP_REG),
                    _ => unreachable!(),
                };
                self.emit(w);
                self.writeback_if_spilled(&instr.operands[0], dst);
            }

            IrOp::Mul => {
                if instr.operands.len() < 3 { return; }
                let dst = self.dest_reg(&instr.operands[0]);
                let l   = self.operand_to_reg(&instr.operands[1], T1);
                let r   = self.operand_to_reg(&instr.operands[2], T2);
                self.emit(r_type(0x01, r, l, 0x0, dst, OP_REG)); // MUL
                self.writeback_if_spilled(&instr.operands[0], dst);
            }

            IrOp::Div => {
                if instr.operands.len() < 3 { return; }
                let dst = self.dest_reg(&instr.operands[0]);
                let l   = self.operand_to_reg(&instr.operands[1], T1);
                let r   = self.operand_to_reg(&instr.operands[2], T2);
                // DIV (signed) when the IR marks it, else DIVU (language defaults to u32)
                let f3 = if instr.operands.len() > 3 { 0x4 } else { 0x5 };
                self.emit(r_type(0x01, r, l, f3, dst, OP_REG));
                self.writeback_if_spilled(&instr.operands[0], dst);
            }

            IrOp::Rem => {
                if instr.operands.len() < 3 { return; }
                let dst = self.dest_reg(&instr.operands[0]);
                let l   = self.operand_to_reg(&instr.operands[1], T1);
                let r   = self.operand_to_reg(&instr.operands[2], T2);
                // REM (signed) when marked, else REMU
                let f3 = if instr.operands.len() > 3 { 0x6 } else { 0x7 };
                self.emit(r_type(0x01, r, l, f3, dst, OP_REG));
                self.writeback_if_spilled(&instr.operands[0], dst);
            }

            IrOp::Shl => {
                if instr.operands.len() < 3 { return; }
                let dst = self.dest_reg(&instr.operands[0]);
                let l   = self.operand_to_reg(&instr.operands[1], T1);
                match &instr.operands[2] {
                    Operand::Imm(sa) => self.emit(i_type((*sa as i32) & 31, l, 0x1, dst, OP_IMM)), // SLLI
                    op2 => {
                        let r = self.operand_to_reg(op2, T2);
                        self.emit(r_type(0x00, r, l, 0x1, dst, OP_REG)); // SLL
                    }
                }
                self.writeback_if_spilled(&instr.operands[0], dst);
            }

            IrOp::Shr => {
                if instr.operands.len() < 3 { return; }
                let dst = self.dest_reg(&instr.operands[0]);
                let l   = self.operand_to_reg(&instr.operands[1], T1);
                match &instr.operands[2] {
                    Operand::Imm(sa) => {
                        // SRAI when signed (funct7 0x20 lives in imm[11:5])
                        let hi = if instr.operands.len() > 3 { 0x400 } else { 0 };
                        self.emit(i_type(((*sa as i32) & 31) | hi, l, 0x5, dst, OP_IMM));
                    }
                    op2 => {
                        let r = self.operand_to_reg(op2, T2);
                        let f7 = if instr.operands.len() > 3 { 0x20 } else { 0x00 };
                        self.emit(r_type(f7, r, l, 0x5, dst, OP_REG)); // SRL / SRA
                    }
                }
                self.writeback_if_spilled(&instr.operands[0], dst);
            }

            IrOp::Not => {
                if instr.operands.len() < 2 { return; }
                let dst = self.dest_reg(&instr.operands[0]);
                let src = self.operand_to_reg(&instr.operands[1], T1);
                self.emit(xori(dst, src, -1)); // bitwise NOT
                self.writeback_if_spilled(&instr.operands[0], dst);
            }
            IrOp::Syscall => {
                // OS syscalls are x86-hosted only for now
            }

            IrOp::StrData => {
                // Place a NUL-terminated string at the next DATA address and
                // emit stores so freestanding images initialize SRAM.
                if instr.operands.len() < 2 { return; }
                let name = match &instr.operands[0] {
                    Operand::Label(n) => n.clone(),
                    _ => return,
                };
                let s = match &instr.operands[1] {
                    Operand::Str(s) => s.clone(),
                    _ => return,
                };
                let mut bytes: Vec<u8> = s.into_bytes();
                bytes.push(0);
                while bytes.len() % 4 != 0 { bytes.push(0); }
                let base = self.next_data;
                self.data_symbols.insert(name, base);
                let mut off = 0u32;
                while off < bytes.len() as u32 {
                    let i = off as usize;
                    let word = (bytes[i] as u32)
                        | ((bytes.get(i+1).copied().unwrap_or(0) as u32) << 8)
                        | ((bytes.get(i+2).copied().unwrap_or(0) as u32) << 16)
                        | ((bytes.get(i+3).copied().unwrap_or(0) as u32) << 24);
                    self.emit_li(T1, base + off);
                    self.emit_li(T2, word);
                    self.emit(sw(T2, T1, 0));
                    off += 4;
                }
                self.next_data = base + bytes.len() as u32;
            }

            IrOp::Cf => {
                if instr.operands.len() < 2 { return; }
                let l = self.operand_to_reg(&instr.operands[0], T1);
                let r = self.operand_to_reg(&instr.operands[1], T2);
                self.emit(mv(CF_L, l));
                self.emit(mv(CF_R, r));
                self.cf_left  = Some(CF_L);
                self.cf_right = Some(CF_R);
            }

            IrOp::Jf => {
                if instr.operands.len() < 2 { return; }
                let cond = match &instr.operands[0] { Operand::Str(s) => s.clone(), _ => "==".to_string() };
                let label = match &instr.operands[1] { Operand::Label(l) => l.clone(), _ => return };
                let l = self.cf_left.unwrap_or(CF_L);
                let r = self.cf_right.unwrap_or(CF_R);
                match cond.as_str() {
                    // equality
                    "==" => self.emit_branch_patch(0x0, l, r, &label),
                    "!=" => self.emit_branch_patch(0x1, l, r, &label),
                    // signed compares: works with two's-complement unary minus
                    // (e.g. -5 < 0 is true). Use u32 addresses carefully.
                    "<"  => self.emit_branch_patch(0x4, l, r, &label), // BLT
                    ">=" => self.emit_branch_patch(0x5, l, r, &label), // BGE
                    ">"  => self.emit_branch_patch(0x4, r, l, &label),
                    "<=" => self.emit_branch_patch(0x5, r, l, &label),
                    // unsigned ordering compares (u8/u16/u32/bool operands): BLTU / BGEU
                    "<u"  => self.emit_branch_patch(0x6, l, r, &label),
                    ">=u" => self.emit_branch_patch(0x7, l, r, &label),
                    ">u"  => self.emit_branch_patch(0x6, r, l, &label),
                    "<=u" => self.emit_branch_patch(0x7, r, l, &label),
                    _ => {
                        eprintln!("[RISCV IR] Unknown JF condition: '{}'", cond);
                        self.emit_branch_patch(0x1, l, r, &label);
                    }
                }
            }

            IrOp::Go => {
                if let Some(Operand::Label(label)) = instr.operands.first() {
                    self.emit_jal_patch(ZERO, label);
                }
            }

            IrOp::Psh => {
                if instr.operands.is_empty() { return; }
                let src = self.operand_to_reg(&instr.operands[0], T1);
                self.emit(addi(SP, SP, -4));
                self.emit(sw(src, SP, 0));
                self.arg_bytes = self.arg_bytes.saturating_add(4);
            }

            IrOp::Pop => {
                if instr.operands.is_empty() { return; }
                let dst = self.dest_reg(&instr.operands[0]);
                self.emit(lw(dst, SP, 0));
                self.emit(addi(SP, SP, 4));
                self.writeback_if_spilled(&instr.operands[0], dst);
            }

         IrOp::Cal => {
                // `call(f)` with a pointer held in a variable / array element / expression is an
                // INDIRECT call (it used to be silently dropped: only label operands were handled).
                let indirect = matches!(instr.operands.first(), Some(Operand::VReg(_)));
                let dummy = Operand::Label(String::new());
                let first = instr.operands.first().unwrap_or(&dummy);
                let label_owned = match first { Operand::Label(l) => l.clone(), _ => "<indirect>".to_string() };
                if instr.operands.first().is_some() {
                    let label = &label_owned;
                    if label.is_empty() { return; }
                    let ptr_reg = if indirect { Some(self.operand_to_reg(first, T0)) } else { None };
                    if let Some(pr) = ptr_reg { if pr != T0 { self.emit(mv(T0, pr)); } }

                    let adj = self.arg_bytes as i32;

                    let mut saved: Vec<(u32, i32)> = Vec::new();
                    let mut regs_used: Vec<u32> = self.alloc.map.values().copied().collect();
                    regs_used.sort_unstable();
                    regs_used.dedup();
                    let mut off: i32 = 0x40;
                    for reg in regs_used { saved.push((reg, off)); off += 4; }

                    // Saved above the pushed arguments: after the callee pops
                    // them SP is back at the frame base, so the restore uses
                    // the unshifted offsets.
                    for &(reg, o) in &saved {
                        self.emit(sw(reg, SP, o + adj));
                    }

                    // Save return address in the caller's frame (not on GP).
                    self.emit(addi(GP, GP, -4));
                    self.emit(sw(RA, GP, 0));
                    if indirect { self.emit(i_type(0, T0, 0x0, RA, OP_JALR)); } else { self.emit_jal_patch(RA, label); }
                    // Callee has popped args: SP is +adj vs pre-call-after-pushes.
                    self.emit(lw(RA, GP, 0));
                    self.emit(addi(GP, GP, 4));

                    for &(reg, o) in &saved {
                        self.emit(lw(reg, SP, o));
                    }

                    self.arg_bytes = 0;
                }
            }

               IrOp::Ret => {
                if let Some(op) = instr.operands.first() {
                    let src = self.operand_to_reg(op, A0);
                    if src != A0 { self.emit(mv(A0, src)); }
                }
                self.emit_ret_epilogue();
                self.emit(jr(RA));
            }

            IrOp::Int => {
                if instr.operands.len() < 2 { return; }
                if let Operand::Label(handler) = &instr.operands[1] {
                    let site = self.code.len();
                    self.emit(0);
                    self.emit(0);
                    self.label_patches.push((site, handler.clone(), PatchKind::LuiAddi { rd: SCR1 }));
                }
            }

            IrOp::Inb | IrOp::Inw | IrOp::Peek => {
                if instr.operands.len() < 2 { return; }
                let dst  = self.dest_reg(&instr.operands[0]);
                let addr = self.operand_to_reg(&instr.operands[1], T2);
                self.emit(lw(dst, addr, 0));
                self.writeback_if_spilled(&instr.operands[0], dst);
            }

            IrOp::Outb | IrOp::Outw | IrOp::Poke => {
                if instr.operands.len() < 2 { return; }
                let val  = self.operand_to_reg(&instr.operands[0], T1);
                let addr = self.operand_to_reg(&instr.operands[1], T2);
                self.emit(sw(val, addr, 0));
            }

            IrOp::Asm => {
        
                if let Some(Operand::Str(raw)) = instr.operands.first() {
                    self.emit_asm_string(raw);
                }
            }

            IrOp::Const => {
                if instr.operands.len() < 2 { return; }
                let dst = self.dest_reg(&instr.operands[0]);
                let val = self.operand_to_reg(&instr.operands[1], T0);
                self.emit(mv(dst, val));
                self.writeback_if_spilled(&instr.operands[0], dst);
            }

            IrOp::Bnw => {}

            IrOp::Interrupt => {
                eprintln!("[CODEGEN] interrupt(n) is only implemented for x86-64");
            }
            IrOp::Jump => {
                // not supported on this backend yet: no indirect jump
                eprintln!("[CODEGEN] jump(addr) is only implemented for x86-64");
            }
            IrOp::IntDisable => {
                let csr_mstatus: i32 = 0x300;
                self.emit(i_type(csr_mstatus, 0x8, 0x7, ZERO, OP_SYSTEM));
            }

            IrOp::SaveCtx => {
            
                if let Some(Operand::Label(name)) = instr.operands.first() {
                    let base = self.ctx_base(name);
                    self.emit_li(T2, base);
                    for (i, &r) in PHYS_REGS.iter().enumerate() { self.emit(sw(r, T2, (i * 4) as i32)); }
                    let n = PHYS_REGS.len() as i32;
                    self.emit(sw(RA, T2, n * 4));
                    self.emit(sw(SP, T2, (n + 1) * 4));
                    self.emit(sw(GP, T2, (n + 2) * 4));
                    self.emit(0x0000_0017 | (T1 << 7));          // auipc t1, 0
                    self.emit(addi(T1, T1, 12));                  // t1 = address after the sw below
                    self.emit(sw(T1, T2, (n + 3) * 4));
                }
            }

            IrOp::RestoreCtx => {
                // Switch to the context stored in the buffer: registers, ra, sp, gp, then jump to its resume address.
                if let Some(Operand::Label(name)) = instr.operands.first() {
                    let base = self.ctx_base(name);
                    let n = PHYS_REGS.len() as i32;
                    self.emit_li(T2, base);
                    self.emit(lw(T1, T2, (n + 3) * 4));
                    for (i, &r) in PHYS_REGS.iter().enumerate() { self.emit(lw(r, T2, (i * 4) as i32)); }
                    self.emit(lw(RA, T2, n * 4));
                    self.emit(lw(GP, T2, (n + 2) * 4));
                    self.emit(lw(SP, T2, (n + 1) * 4));
                    self.emit(jr(T1));
                }
            }

            IrOp::SetCr3 => {
                eprintln!("[CODEGEN] set_cr3 is only implemented for x86-64");
            }
            IrOp::Cr2 => {
                eprintln!("[CODEGEN] cr2 is only implemented for x86-64");
            }
            IrOp::UserEnter => {
                eprintln!("[CODEGEN] user_enter is only implemented for x86-64");
            }
            IrOp::Comment => {}
        }
    }
}

impl RiscvBackend {
    /// address of a context buffer: an existing data symbol (e.g. a user array of >= 23 words) or a new 96-byte slot
    fn ctx_base(&mut self, name: &str) -> u32 {
        if let Some(&b) = self.data_symbols.get(name) { return b; }
        let b = self.next_data;
        self.data_symbols.insert(name.to_string(), b);
        self.next_data = b + 96;
        b
    }

    // ----------------------------------------------------------------
    // Enhanced inline assembler (hex + useful mnemonics)
    // ----------------------------------------------------------------

    fn csr_number(name: &str) -> Option<u32> {
        match name.to_lowercase().as_str() {
            "mstatus"   => Some(0x300),
            "misa"      => Some(0x301),
            "mie"       => Some(0x304),
            "mtvec"     => Some(0x305),
            "mscratch"  => Some(0x340),
            "mepc"      => Some(0x341),
            "mcause"    => Some(0x342),
            "mtval"     => Some(0x343),
            "mip"       => Some(0x344),
            "cycle"     => Some(0xC00),
            "time"      => Some(0xC01),
            "instret"   => Some(0xC02),
            _ => {
                // accept raw number
                if let Ok(v) = u32::from_str_radix(name.trim_start_matches("0x").trim_start_matches("0X"), 16) {
                    Some(v)
                } else if let Ok(v) = name.parse::<u32>() {
                    Some(v)
                } else {
                    None
                }
            }
        }
    }

    fn reg_number(name: &str) -> Option<u32> {
        match name.to_lowercase().as_str() {
            "zero" | "x0" => Some(0),
            "ra"   | "x1" => Some(1),
            "sp"   | "x2" => Some(2),
            "gp"   | "x3" => Some(3),
            "tp"   | "x4" => Some(4),
            "t0"   | "x5" => Some(5),
            "t1"   | "x6" => Some(6),
            "t2"   | "x7" => Some(7),
            "s0" | "fp" | "x8" => Some(8),
            "s1"   | "x9" => Some(9),
            "a0"   | "x10" => Some(10),
            "a1"   | "x11" => Some(11),
            "a2"   | "x12" => Some(12),
            "a3"   | "x13" => Some(13),
            "a4"   | "x14" => Some(14),
            "a5"   | "x15" => Some(15),
            "a6"   | "x16" => Some(16),
            "a7"   | "x17" => Some(17),
            "s2"   | "x18" => Some(18),
            "s3"   | "x19" => Some(19),
            "s4"   | "x20" => Some(20),
            "s5"   | "x21" => Some(21),
            "s6"   | "x22" => Some(22),
            "s7"   | "x23" => Some(23),
            "s8"   | "x24" => Some(24),
            "s9"   | "x25" => Some(25),
            "s10"  | "x26" => Some(26),
            "s11"  | "x27" => Some(27),
            "t3"   | "x28" => Some(28),
            "t4"   | "x29" => Some(29),
            "t5"   | "x30" => Some(30),
            "t6"   | "x31" => Some(31),
            _ => None,
        }
    }

    fn emit_asm_string(&mut self, raw: &str) {
        // Split into individual instructions by newline or semicolon
        for line in raw.split(|c| c == '\n' || c == ';') {
            let line = line.trim();
            if line.is_empty() || line.starts_with("//") || line.starts_with('#') {
                continue;
            }

            // Try mnemonic first
            if self.try_emit_mnemonic(line) {
                continue;
            }

            // Fallback: treat as space/comma separated hex words
            for tok in line.split(|c: char| c.is_whitespace() || c == ',') {
                let t = tok.trim().trim_start_matches("0x").trim_start_matches("0X");
                if t.is_empty() { continue; }
                if let Ok(word) = u32::from_str_radix(t, 16) {
                    self.emit(word);
                } else {
                    eprintln!("[RISCV] asm: unknown token '{}'", tok);
                }
            }
        }
    }

    fn try_emit_mnemonic(&mut self, line: &str) -> bool {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.is_empty() { return false; }

        let op = parts[0].to_lowercase();

        match op.as_str() {
            "wfi" => {
                // 0x10500073
                self.emit(0x10500073);
                true
            }
            "mret" => {
                // 0x30200073
                self.emit(0x30200073);
                true
            }
            "ecall" => {
                self.emit(0x00000073);
                true
            }
            "ebreak" => {
                self.emit(0x00100073);
                true
            }
            "ret" => {
                // jalr x0, ra, 0
                self.emit(i_type(0, RA, 0, ZERO, OP_JALR));
                true
            }
            "jr" if parts.len() >= 2 => {
                if let Some(rs) = Self::reg_number(parts[1].trim_end_matches(',')) {
                    self.emit(i_type(0, rs, 0, ZERO, OP_JALR));
                    true
                } else {
                    eprintln!("[RISCV] asm: bad register in jr '{}'", parts[1]);
                    false
                }
            }
            "csrr" if parts.len() >= 3 => {
                // csrr rd, csr
                let rd_s = parts[1].trim_end_matches(',');
                let csr_s = parts[2];
                if let (Some(rd), Some(csr)) = (Self::reg_number(rd_s), Self::csr_number(csr_s)) {
                    // csrrs rd, csr, x0
                    self.emit(i_type(csr as i32, ZERO, 0x2, rd, OP_SYSTEM));
                    true
                } else {
                    eprintln!("[RISCV] asm: bad csrr '{}'", line);
                    false
                }
            }
            "csrw" if parts.len() >= 3 => {
                // csrw csr, rs
                let csr_s = parts[1].trim_end_matches(',');
                let rs_s  = parts[2];
                if let (Some(csr), Some(rs)) = (Self::csr_number(csr_s), Self::reg_number(rs_s)) {
                    // csrrw x0, csr, rs
                    self.emit(i_type(csr as i32, rs, 0x1, ZERO, OP_SYSTEM));
                    true
                } else {
                    eprintln!("[RISCV] asm: bad csrw '{}'", line);
                    false
                }
            }
            "csrs" if parts.len() >= 3 => {
                let csr_s = parts[1].trim_end_matches(',');
                let rs_s  = parts[2];
                if let (Some(csr), Some(rs)) = (Self::csr_number(csr_s), Self::reg_number(rs_s)) {
                    // csrrs x0, csr, rs
                    self.emit(i_type(csr as i32, rs, 0x2, ZERO, OP_SYSTEM));
                    true
                } else {
                    eprintln!("[RISCV] asm: bad csrs '{}'", line);
                    false
                }
            }
            "csrc" if parts.len() >= 3 => {
                let csr_s = parts[1].trim_end_matches(',');
                let rs_s  = parts[2];
                if let (Some(csr), Some(rs)) = (Self::csr_number(csr_s), Self::reg_number(rs_s)) {
                    // csrrc x0, csr, rs
                    self.emit(i_type(csr as i32, rs, 0x3, ZERO, OP_SYSTEM));
                    true
                } else {
                    eprintln!("[RISCV] asm: bad csrc '{}'", line);
                    false
                }
            }
            "csrsi" if parts.len() >= 3 => {
                let csr_s = parts[1].trim_end_matches(',');
                let imm_s = parts[2];
                if let Some(csr) = Self::csr_number(csr_s) {
                    if let Ok(imm) = imm_s.parse::<u32>() {
                        // csrrsi x0, csr, zimm
                        self.emit(i_type(csr as i32, imm & 0x1F, 0x6, ZERO, OP_SYSTEM));
                        return true;
                    }
                }
                eprintln!("[RISCV] asm: bad csrsi '{}'", line);
                false
            }
            "csrci" if parts.len() >= 3 => {
                let csr_s = parts[1].trim_end_matches(',');
                let imm_s = parts[2];
                if let Some(csr) = Self::csr_number(csr_s) {
                    if let Ok(imm) = imm_s.parse::<u32>() {
                        // csrrci x0, csr, zimm
                        self.emit(i_type(csr as i32, imm & 0x1F, 0x7, ZERO, OP_SYSTEM));
                        return true;
                    }
                }
                eprintln!("[RISCV] asm: bad csrci '{}'", line);
                false
            }
            _ => false,
        }
    }
}

impl Backend for RiscvBackend {
    fn compile(&mut self, module: &IrModule) -> Vec<u8> {
        // Two things are settled by recompiling:
        //  * conditional branches only reach +-4KB, and big frames need a
        //    two-instruction prologue (deterministic ordinals);
        //  * the data and stack regions must sit after the emitted code, and
        //    moving them changes the instructions that build their addresses.
        self.long_branches.clear();
        self.big_funcs.clear();
        self.layout_data  = 0;
        self.layout_stack = 0;
        for _attempt in 0..6 {
            let out = loop {
                self.new_long.clear();
                self.new_big.clear();
                let out = self.compile_once(module);
                if self.new_long.is_empty() && self.new_big.is_empty() {
                    break out;
                }
                let add: Vec<usize> = self.new_long.iter().copied().collect();
                self.long_branches.extend(add);
                let addb: Vec<usize> = self.new_big.iter().copied().collect();
                self.big_funcs.extend(addb);
            };
            let want_data = self.data_ovr
                .unwrap_or_else(|| align16(self.last_code_end).wrapping_add(0x100));
            let want_stack = self.stack_ovr
                .unwrap_or_else(|| align16(self.last_data_end).wrapping_add(STACK_RESERVE));
            if want_data == self.layout_data && want_stack == self.layout_stack {
                return out;
            }
            self.layout_data  = want_data;
            self.layout_stack = want_stack;
        }
        self.compile_once(module)
    }

    fn get_source_map(&self) -> Vec<SourceMapEntry> {
        self.source_map.clone()
    }
}

impl RiscvBackend {
    fn compile_once(&mut self, module: &IrModule) -> Vec<u8> {
        self.branch_ord = 0;
        self.func_ord = 0;
        self.frame_wide = false;
        self.frame_patches.clear();
        self.code.clear();
        self.source_map.clear();
        self.labels.clear();
        self.label_patches.clear();
        self.alloc.reset();
        self.pending_frame = false;
        self.frame_active  = false;
        self.cf_left  = None;
        self.cf_right = None;
        self.root_vars.clear();
        self.data_symbols.clear();
        self.hosted = false;
        self.base_addr  = BASE_ADDR;
        self.stack_addr = 0;
        self.data_addr  = 0;
        self.data_ovr   = None;
        self.stack_ovr  = None;

        // First pass: let the SOURCE decide every address explicitly.
        // No chip is assumed here — BASE/STACK/DATA are independent knobs.
        for instr in &module.instructions {
            if instr.op == IrOp::Rdf {
                if let (Some(Operand::VReg(name)), Some(Operand::Imm(val))) =
                    (instr.operands.get(0), instr.operands.get(1))
                {
                    match name.as_str() {
                        "BASE"   => self.base_addr  = *val as u32,
                        "STACK"  => self.stack_ovr  = Some(*val as u32),
                        "DATA"   => self.data_ovr   = Some(*val as u32),
                        "HOSTED" => self.hosted = *val != 0,
                        _ => {}
                    }
                }
            }
        }
        // Anything the source did not pin goes after the code (see compile()):
        // a large program pushes its data and stack up instead of overwriting
        // itself. The first attempt uses the classic offsets.
        self.data_addr = self.data_ovr
            .or(if self.layout_data != 0 { Some(self.layout_data) } else { None })
            .unwrap_or_else(|| self.base_addr.wrapping_add(DEFAULT_DATA_OFFSET));
        self.stack_addr = self.stack_ovr
            .or(if self.layout_stack != 0 { Some(self.layout_stack) } else { None })
            .unwrap_or_else(|| self.data_addr.wrapping_add(DEFAULT_STACK_OFFSET));
        self.next_data = self.data_addr;
        self.alloc.last_live = liveness::last_live(module);
        self.alloc.pos       = 0;

        // GP now serves as a dedicated return-address stack, kept far
        // away from SP's region (arguments/spills) so the two can never
        // collide for any realistic program size.
        let ra_stack_addr = self.stack_addr.wrapping_add(0x2000);

        if self.hosted {
            // We are being called as a FUNCTION from an existing host
            // (e.g. C/ESP-IDF) that already has its own valid sp/gp and
            // expects us to give them back unharmed on return. Save the
            // host's sp/gp into fixed slots reserved well away from our
            // own stack/data/RA regions before we touch either register.
            let save_sp_addr = self.stack_addr.wrapping_add(0x1000);
            let save_gp_addr = self.stack_addr.wrapping_add(0x1004);
            self.emit_li(T0, save_sp_addr);
            self.emit(sw(SP, T0, 0));
            self.emit_li(T0, save_gp_addr);
            self.emit(sw(GP, T0, 0));
        }

        self.emit_li(GP, ra_stack_addr);
        self.emit(nop());
        self.emit_li(SP, self.stack_addr);

        self.emit_module(module);

        self.last_code_end = self.base_addr.wrapping_add((self.code.len() as u32) * 4);
        self.last_data_end = self.next_data;

        self.code.iter()
            .flat_map(|&w| w.to_le_bytes().to_vec())
            .collect()
    }

}
