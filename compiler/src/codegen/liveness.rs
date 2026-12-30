//! Liveness analysis over BedRock-IR.
//!
//! The register allocators used to hand out registers monotonically: once 14
//! (MIPS) or 18 (RISC-V) distinct virtual registers were live in a function,
//! everything else was spilled to the stack, and a function with thousands of
//! temporaries failed outright. This pass computes which virtual registers are
//! live at each instruction, so an allocator can reuse a register as soon as
//! the value in it dies.
//!
//! The analysis is the standard backward dataflow over basic blocks:
//!
//!     live_in[b]  = use[b] ∪ (live_out[b] − def[b])
//!     live_out[b] = ∪ live_in[successor]
//!
//! Successors are the fall-through block, plus the branch target for `Jf` and
//! the target for `Go`. `Ret` and `Halt` have none.

use crate::ir::{IrInstr, IrModule, IrOp, Operand};
use std::collections::{HashMap, HashSet};

/// The virtual registers an instruction reads and the one it writes.
fn def_use(instr: &IrInstr) -> (Option<String>, Vec<String>) {
    let vreg = |i: usize| -> Option<String> {
        match instr.operands.get(i) {
            Some(Operand::VReg(n)) => Some(n.clone()),
            _ => None,
        }
    };
    let uses = |idx: &[usize]| -> Vec<String> { idx.iter().filter_map(|&i| vreg(i)).collect() };

    match &instr.op {
        IrOp::Mov | IrOp::Const => (vreg(0), uses(&[1])),
        IrOp::Rdf => (None, uses(&[1])),
        IrOp::Add | IrOp::Sub | IrOp::Mul | IrOp::Div | IrOp::Rem | IrOp::And
        | IrOp::Orr | IrOp::Xor | IrOp::Shl | IrOp::Shr => (vreg(0), uses(&[1, 2])),
        IrOp::Not => (vreg(0), uses(&[1])),
        IrOp::Get | IrOp::Peek | IrOp::Inb => (vreg(0), uses(&[1])),
        IrOp::Bri | IrOp::Put | IrOp::Poke | IrOp::Outb => (None, uses(&[0, 1])),
        IrOp::Cf => (None, uses(&[0, 1])),
        IrOp::Psh => (None, uses(&[0])),
        IrOp::Pop => (vreg(0), Vec::new()),
        IrOp::Cal => (None, uses(&[0])),
        IrOp::Ret => (None, uses(&[0])),
        IrOp::Syscall => {
            let mut u = Vec::new();
            for i in 1..instr.operands.len() {
                if let Some(n) = vreg(i) { u.push(n); }
            }
            (vreg(0), u)
        }
        _ => (None, Vec::new()),
    }
}

fn target_of(instr: &IrInstr) -> Option<String> {
    match instr.operands.first() {
        Some(Operand::Label(l)) => Some(l.clone()),
        _ => None,
    }
}

/// Live-in set for every instruction of the module, indexed like
/// `module.instructions`.
pub fn live_in(module: &IrModule) -> Vec<HashSet<String>> {
    let ins = &module.instructions;
    let n = ins.len();
    let mut live_in: Vec<HashSet<String>> = vec![HashSet::new(); n];
    if n == 0 {
        return live_in;
    }

    // ---- block boundaries --------------------------------------------
    // A block starts at a label (Mk) or at the instruction after a terminator.
    let mut starts: Vec<usize> = vec![0];
    for (i, instr) in ins.iter().enumerate() {
        let term = matches!(instr.op, IrOp::Go | IrOp::Ret | IrOp::Halt);
        if term && i + 1 < n {
            starts.push(i + 1);
        }
        if instr.op == IrOp::Mk && i != 0 && *starts.last().unwrap() != i {
            starts.push(i);
        }
    }
    starts.sort_unstable();
    starts.dedup();

    let block_of: HashMap<usize, usize> = starts
        .iter()
        .enumerate()
        .map(|(b, &s)| (s, b))
        .collect();
    let label_block: HashMap<String, usize> = ins
        .iter()
        .enumerate()
        .filter_map(|(i, instr)| {
            if instr.op == IrOp::Mk {
                target_of(instr).and_then(|l| block_of.get(&i).map(|&b| (l, b)))
            } else {
                None
            }
        })
        .collect();

    // instruction range of each block
    let mut range: Vec<(usize, usize)> = Vec::with_capacity(starts.len());
    for (b, &s) in starts.iter().enumerate() {
        let e = starts.get(b + 1).copied().unwrap_or(n);
        range.push((s, e));
    }

    let mut succs: Vec<Vec<usize>> = vec![Vec::new(); starts.len()];
    for (b, &(s, e)) in range.iter().enumerate() {
        let last = e - 1;
        let instr = &ins[last];
        let fall = if e < n { Some(b + 1) } else { None };
        match instr.op {
            IrOp::Halt | IrOp::Ret => {}
            IrOp::Go => {
                if let Some(l) = target_of(instr) {
                    if let Some(&t) = label_block.get(&l) {
                        succs[b].push(t);
                    }
                }
            }
            IrOp::Jf => {
                if let Some(l) = target_of(instr) {
                    if let Some(&t) = label_block.get(&l) {
                        succs[b].push(t);
                    }
                }
                if let Some(f) = fall { succs[b].push(f); }
            }
            _ => {
                if let Some(f) = fall { succs[b].push(f); }
            }
        }
        let _ = s;
    }

    // ---- per-block use / def ------------------------------------------
    let mut use_b: Vec<HashSet<String>> = vec![HashSet::new(); starts.len()];
    let mut def_b: Vec<HashSet<String>> = vec![HashSet::new(); starts.len()];
    for (b, &(s, e)) in range.iter().enumerate() {
        for i in s..e {
            let (d, u) = def_use(&ins[i]);
            for name in u {
                if !def_b[b].contains(&name) {
                    use_b[b].insert(name);
                }
            }
            if let Some(d) = d {
                def_b[b].insert(d);
            }
        }
    }

    // ---- fixpoint ------------------------------------------------------
    let mut live_in_b: Vec<HashSet<String>> = vec![HashSet::new(); starts.len()];
    let mut live_out_b: Vec<HashSet<String>> = vec![HashSet::new(); starts.len()];
    let mut changed = true;
    let mut rounds = 0;
    while changed && rounds < 10_000 {
        changed = false;
        rounds += 1;
        for b in (0..starts.len()).rev() {
            let mut out: HashSet<String> = HashSet::new();
            for &s in &succs[b] {
                for n in &live_in_b[s] {
                    out.insert(n.clone());
                }
            }
            let mut inn = use_b[b].clone();
            for n in &out {
                if !def_b[b].contains(n) {
                    inn.insert(n.clone());
                }
            }
            if inn != live_in_b[b] || out != live_out_b[b] {
                live_in_b[b] = inn;
                live_out_b[b] = out;
                changed = true;
            }
        }
    }

    // ---- expand to per-instruction live-in ------------------------------
    for (b, &(s, e)) in range.iter().enumerate() {
        let mut live = live_out_b[b].clone();
        for i in (s..e).rev() {
            let (d, u) = def_use(&ins[i]);
            if let Some(d) = d {
                live.remove(&d);
            }
            for name in u {
                live.insert(name);
            }
            live_in[i] = live.clone();
        }
    }
    live_in
}

/// The last instruction index at which each virtual register is live. A
/// register may only be reused after this point: freeing it earlier would
/// strand a value that another branch still needs.
pub fn last_live(module: &IrModule) -> HashMap<String, usize> {
    let mut last: HashMap<String, usize> = HashMap::new();
    for (i, set) in live_in(module).iter().enumerate() {
        for n in set {
            last.insert(n.clone(), i);
        }
    }
    last
}
