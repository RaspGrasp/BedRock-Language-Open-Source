pub mod mips;
pub mod arm;
pub mod riscv;
pub mod x86;
pub mod x86_asm;
pub mod ir_emit;
pub mod liveness;

use crate::ir::IrModule;
#[derive(Debug, Clone)]
pub struct SourceMapEntry {
    pub line:        usize,
    pub address:     u32,
    pub instruction: u32,
    pub source:      String,
}


pub trait Backend {

    fn compile(&mut self, module: &IrModule) -> Vec<u8>;

    fn get_source_map(&self) -> Vec<SourceMapEntry> {
        Vec::new()
    }
}


#[derive(Debug, Clone, PartialEq)]
pub enum Target {
    Mips,
    MipsLe,  
    Arm,
    Riscv,
    /// x86-64, bootable bare metal: multiboot image for a kernel
    X86Bare,
    X86Prog,
    /// x86-64, hosted: Linux ELF64 executable
    X86,
    Ir,
}

impl Target {
    pub fn from_str(s: &str) -> Option<Self> {
        match s.to_lowercase().as_str() {
            "mips" | "mips-be" => Some(Target::Mips),
            "mips-le" => Some(Target::MipsLe),
            "arm" => Some(Target::Arm),
            "riscv" | "risc-v" | "rv32" | "riscv32" => Some(Target::Riscv),
            "x86" | "x86-bare" | "x86-baremetal" | "x86_64-bare" => Some(Target::X86Bare),
            "x86-prog" | "x86prog" | "x86-program" => Some(Target::X86Prog),
            "x86-linux" | "x86_64-linux" | "x86_64" | "x64" | "amd64" => Some(Target::X86),
            "ir" => Some(Target::Ir),
            _ => None,
        }
    }

    pub fn parse_or_list(s: &str) -> Result<Self, String> {
        Self::from_str(s).ok_or_else(|| {
            format!(
                "unknown target '{s}'\n  available: mips, mips-le, riscv, riscv32, x86, x86-linux, ir  (arm: stub)"
            )
        })
    }

    pub fn name(&self) -> &str {
        match self {
            Target::Mips   => "mips-be",
            Target::MipsLe => "mips-le", 
            Target::Arm    => "arm",
            Target::Riscv  => "riscv32",
            Target::X86Bare => "x86",
            Target::X86Prog => "x86-prog",
            Target::X86    => "x86-linux",
            Target::Ir     => "ir",
        }
    }

    pub fn output_extension(&self) -> &str {
        match self {
            Target::Mips | Target::MipsLe => "bin",
            Target::Arm                   => "bin",
            Target::Riscv                 => "bin",
            Target::X86Bare               => "img",
            Target::X86Prog               => "brp",
            Target::X86                   => "elf",
            Target::Ir                    => "ir",
        }
    }
}

pub fn select_backend(target: &Target) -> Box<dyn Backend> {
    match target {
        Target::Mips   => Box::new(mips::MipsBackend::new()),
        Target::MipsLe => Box::new(mips::MipsBackend::new_le()),
        Target::Arm    => Box::new(arm::ArmBackend::new()),
        Target::Riscv  => Box::new(riscv::RiscvBackend::new()),
        Target::X86Bare => Box::new(x86::X86Backend::new_bare()),
        Target::X86Prog => Box::new(x86::X86Backend::new_prog()),
        Target::X86    => Box::new(x86::X86Backend::new()),
        Target::Ir     => Box::new(ir_emit::IrEmitBackend::new()),
    }
}
