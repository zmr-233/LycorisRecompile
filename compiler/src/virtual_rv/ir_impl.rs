use super::ir::*; // 导入 ir.rs 中定义的所有公共类型
use crate::register_alloc::target_info::PhysicalReg; // 导入物理寄存器定义
use crate::ssa::ir as ssa; 
use std::fmt; // 导入格式化相关的特质和类型

// --- 新增：为 Operand 实现 From Trait，简化 Rewriter 中的代码 ---

impl From<Slot> for Operand {
    fn from(s: Slot) -> Self {
        Operand::Int(s)
    }
}

impl From<FSlot> for Operand {
    fn from(s: FSlot) -> Self {
        Operand::Float(s)
    }
}

impl From<i32> for Operand {
    fn from(i: i32) -> Self {
        Operand::Imm(i)
    }
}

// 新增：为 u32 实现 From trait
impl From<u32> for Operand {
    fn from(i: u32) -> Self {
        Operand::UImm(i)
    }
}

impl From<Vec<Slot>> for Operand {
    fn from(v: Vec<Slot>) -> Self {
        Operand::Args(v)
    }
}

impl From<Vec<FSlot>> for Operand {
    fn from(v: Vec<FSlot>) -> Self {
        Operand::FArgs(v)
    }
}

// --- 新增：为 VirtRvInst 实现 set_operands 方法 ---

impl VirtRvInst {
    /// 根据一个通用的操作数列表来更新指令。
    /// Rewriter 将使用此方法来设置物化后的物理寄存器。
    pub fn set_operands(&mut self, ops: &[Operand]) {
        macro_rules! expect_int {
            ($op:expr) => {
                if let Operand::Int(s) = $op {
                    s
                } else {
                    panic!("Expected Int operand")
                }
            };
        }
        macro_rules! expect_float {
            ($op:expr) => {
                if let Operand::Float(s) = $op {
                    s
                } else {
                    panic!("Expected Float operand")
                }
            };
        }
        macro_rules! expect_imm {
            ($op:expr) => {
                if let Operand::Imm(i) = $op {
                    i
                } else {
                    panic!("Expected Imm operand")
                }
            };
        }
        // 新增：用于提取 u32 立即数的宏
        macro_rules! expect_uimm {
            ($op:expr) => {
                if let Operand::UImm(i) = $op {
                    i
                } else {
                    panic!("Expected UImm operand")
                }
            };
        }
        // --- 关键：修改宏以返回引用，避免所有权问题 ---
        macro_rules! expect_args {
            ($op:expr) => {
                // 返回一个引用 &Vec<Slot> 而不是尝试移出 Vec<Slot>
                if let Operand::Args(v) = $op {
                    v
                } else {
                    panic!("Expected Args operand")
                }
            };
        }
        macro_rules! expect_fargs {
            ($op:expr) => {
                // 返回一个引用 &Vec<FSlot>
                if let Operand::FArgs(v) = $op {
                    v
                } else {
                    panic!("Expected FArgs operand")
                }
            };
        }

        use VirtRvInst::*;
        match self {
            Add(d, s1, s2)
            | Sub(d, s1, s2)
            | Mul(d, s1, s2)
            | Div(d, s1, s2)
            | Rem(d, s1, s2)
            | Divu(d, s1, s2)
            | Remu(d, s1, s2)
            | Addw(d, s1, s2)
            | Subw(d, s1, s2)
            | Mulw(d, s1, s2)
            | Divw(d, s1, s2)
            | Remw(d, s1, s2)
            | And(d, s1, s2)
            | Or(d, s1, s2)
            | Xor(d, s1, s2)
            | Sll(d, s1, s2)
            | Srl(d, s1, s2)
            | Sra(d, s1, s2)
            | Sllw(d, s1, s2)
            | Srlw(d, s1, s2)
            | Sraw(d, s1, s2)
            | Slt(d, s1, s2)
            | Sltu(d, s1, s2) => {
                *d = expect_int!(ops[0]);
                *s1 = expect_int!(ops[1]);
                *s2 = expect_int!(ops[2]);
            }
            // --- 关键：分离 match 分支 ---
            // 分支 1: 处理带 i32 立即数的指令
            Addi(d, s, imm)
            | Addiw(d, s, imm)
            | Xori(d, s, imm)
            | Slti(d, s, imm)
            | Sltiu(d, s, imm) => {
                *d = expect_int!(ops[0]);
                *s = expect_int!(ops[1]);
                *imm = expect_imm!(ops[2]);
            }
            // 分支 2: 处理带 u32 立即数（移位量）的指令
            Slli(d, s, imm)
            | Srli(d, s, imm)
            | Srai(d, s, imm)
            | Slliw(d, s, imm)
            | Srliw(d, s, imm)
            | Sraiw(d, s, imm) => {
                *d = expect_int!(ops[0]);
                *s = expect_int!(ops[1]);
                *imm = expect_uimm!(ops[2]);
            }
            Seqz(d, s) | Snez(d, s) | SextW(d, s) | Neg(d, s) | Mv(d, s) => {
                *d = expect_int!(ops[0]);
                *s = expect_int!(ops[1]);
            }
            Lw(d, base, _) | Ld(d, base, _) => {
                *d = expect_int!(ops[0]);
                *base = expect_int!(ops[1]);
            }
            Sw(src, base, _) | Sd(src, base, _) => {
                *src = expect_int!(ops[0]);
                *base = expect_int!(ops[1]);
            }
            Flw(d, base, _) => {
                *d = expect_float!(ops[0]);
                *base = expect_int!(ops[1]);
            }
            Fsw(src, base, _) => {
                *src = expect_float!(ops[0]);
                *base = expect_int!(ops[1]);
            }
            FaddS(d, s1, s2) | FsubS(d, s1, s2) | FmulS(d, s1, s2) | FdivS(d, s1, s2) => {
                *d = expect_float!(ops[0]);
                *s1 = expect_float!(ops[1]);
                *s2 = expect_float!(ops[2]);
            }
            FeqS(d, s1, s2) | FltS(d, s1, s2) | FleS(d, s1, s2) => {
                *d = expect_int!(ops[0]);
                *s1 = expect_float!(ops[1]);
                *s2 = expect_float!(ops[2]);
            }
            FnegS(d, s) | FmvS(d, s) => {
                *d = expect_float!(ops[0]);
                *s = expect_float!(ops[1]);
            }
            FcvtSW(d, s) => {
                *d = expect_float!(ops[0]);
                *s = expect_int!(ops[1]);
            }
            FcvtWS(d, s, _) => {
                *d = expect_int!(ops[0]);
                *s = expect_float!(ops[1]);
            }
            FmvXW(d, s) => {
                *d = expect_float!(ops[0]);
                *s = expect_int!(ops[1]);
            }
            FmvWX(d, s) => {
                *d = expect_int!(ops[0]);
                *s = expect_float!(ops[1]);
            }
            Li(d, _) | La(d, _) | Lga(d, _) | StackAlloc { dest: d, .. } => {
                *d = expect_int!(ops[0]);
            }
            Call { args, fargs, .. } => {
                // --- 关键：在调用点克隆 ---
                // expect_args! 现在返回 &Vec<Slot>，我们在这里克隆它。
                *args = expect_args!(&ops[0]).clone();
                *fargs = expect_fargs!(&ops[1]).clone();
            }
            CallIndirect {
                func_ptr,
                args,
                fargs,
                ..
            } => {
                *func_ptr = expect_int!(ops[0]);
                // --- 关键：在调用点克隆 ---
                *args = expect_args!(&ops[1]).clone();
                *fargs = expect_fargs!(&ops[2]).clone();
            }
        }
    }
}

//==============================================================================
// 用于调试的 Display 实现
//==============================================================================

// ... Slot, FSlot, Label 等的 Display 实现保持不变 ...
impl fmt::Display for Slot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // 增强：如果槽号在物理寄存器范围内，则打印其 ABI 名称
        if self.0 < 32 {
            if let Ok(preg) = PhysicalReg::try_from(self.0) {
                return write!(f, "{}", preg);
            }
        }
        // 否则，打印为虚拟寄存器
        write!(f, "s{}", self.0)
    }
}

impl fmt::Display for FSlot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // 增强：同样处理浮点物理寄存器
        if let Ok(preg) = PhysicalReg::try_from(self.0) {
            if preg as u32 >= PhysicalReg::Ft0 as u32 {
                return write!(f, "{}", preg);
            }
        }
        // 如果不是一个有效的物理浮点寄存器，则打印为虚拟寄存器
        write!(f, "f{}", self.0)
    }
}

impl fmt::Display for VirtRvBlockLabel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, ".L{}", self.0)
    }
}

impl fmt::Display for VirtRvFuncLabel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl fmt::Display for VirtRvGlobalLabel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "@{}", self.0)
    }
}

impl fmt::Display for CallDest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CallDest::Int(s) => write!(f, "{}", s),
            CallDest::Float(fs) => write!(f, "{}", fs),
            CallDest::None => write!(f, "none"),
        }
    }
}

impl fmt::Display for VirtRvFunc {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // 格式化函数签名
        let args: Vec<String> = self.args.iter().map(|s| s.to_string()).collect();
        let fargs: Vec<String> = self.fargs.iter().map(|f| f.to_string()).collect();
        let all_args = [args, fargs].concat().join(", ");
        writeln!(f, "fn {}({}) {{", self.name, all_args)?;

        // 为了确定性输出，按标签对基本块进行排序
        let mut sorted_blocks: Vec<_> = self.blocks.values().collect();
        sorted_blocks.sort_by_key(|b| b.label);

        for block in sorted_blocks {
            writeln!(f, "{}:", block.label)?;
            for inst in &block.insts {
                writeln!(f, "    {}", inst)?;
            }
            writeln!(f, "    {}", block.term)?;
        }
        writeln!(f, "}}")
    }
}

impl fmt::Display for VirtRvInst {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        use VirtRvInst::*;
        // 宏用于减少重复代码
        macro_rules! format_r {
            ($name:expr, $d:expr, $s1:expr, $s2:expr) => {
                write!(f, "{} {}, {}, {}", $name, $d, $s1, $s2)
            };
        }
        macro_rules! format_i {
            ($name:expr, $d:expr, $s:expr, $i:expr) => {
                write!(f, "{} {}, {}, {}", $name, $d, $s, $i)
            };
        }
        macro_rules! format_mem {
            ($name:expr, $d:expr, $off:expr, $base:expr) => {
                write!(f, "{} {}, {}({})", $name, $d, $off, $base)
            };
        }
        macro_rules! format_u {
            ($name:expr, $d:expr, $s:expr) => {
                write!(f, "{} {}, {}", $name, $d, $s)
            };
        }

        match self {
            Add(d, s1, s2) => format_r!("add", d, s1, s2),
            Sub(d, s1, s2) => format_r!("sub", d, s1, s2),
            Mul(d, s1, s2) => format_r!("mul", d, s1, s2),
            Div(d, s1, s2) => format_r!("div", d, s1, s2),
            Divu(d, s1, s2) => format_r!("divu", d, s1, s2),
            Rem(d, s1, s2) => format_r!("rem", d, s1, s2),
            Remu(d, s1, s2) => format_r!("remu", d, s1, s2),
            Addw(d, s1, s2) => format_r!("addw", d, s1, s2),
            Subw(d, s1, s2) => format_r!("subw", d, s1, s2),
            Mulw(d, s1, s2) => format_r!("mulw", d, s1, s2),
            Divw(d, s1, s2) => format_r!("divw", d, s1, s2),
            Remw(d, s1, s2) => format_r!("remw", d, s1, s2),
            Addi(d, s, i) => format_i!("addi", d, s, i),
            Addiw(d, s, i) => format_i!("addiw", d, s, i),
            And(d, s1, s2) => format_r!("and", d, s1, s2),
            Or(d, s1, s2) => format_r!("or", d, s1, s2),
            Xor(d, s1, s2) => format_r!("xor", d, s1, s2),
            Sll(d, s1, s2) => format_r!("sll", d, s1, s2),
            Srl(d, s1, s2) => format_r!("srl", d, s1, s2),
            Sra(d, s1, s2) => format_r!("sra", d, s1, s2),
            Sllw(d, s1, s2) => format_r!("sllw", d, s1, s2),
            Srlw(d, s1, s2) => format_r!("srlw", d, s1, s2),
            Sraw(d, s1, s2) => format_r!("sraw", d, s1, s2),

            Xori(d, s, i) => format_i!("xori", d, s, i),

            Slli(d, s, i) => format_i!("slli", d, s, i),
            Srli(d, s, i) => format_i!("srli", d, s, i),
            Srai(d, s, i) => format_i!("srai", d, s, i),
            Slliw(d, s, i) => format_i!("slliw", d, s, i),
            Srliw(d, s, i) => format_i!("srliw", d, s, i),
            Sraiw(d, s, i) => format_i!("sraiw", d, s, i),
            Slt(d, s1, s2) => format_r!("slt", d, s1, s2),
            Sltu(d, s1, s2) => format_r!("sltu", d, s1, s2),
            Slti(d, s, i) => format_i!("slti", d, s, i),
            Sltiu(d, s, i) => format_i!("sltiu", d, s, i),
            Seqz(d, s) => format_u!("seqz", d, s),
            Snez(d, s) => format_u!("snez", d, s),

            Lw(d, base, off) => format_mem!("lw", d, off, base),
            Sw(s, base, off) => format_mem!("sw", s, off, base),
            Ld(d, base, off) => format_mem!("ld", d, off, base), // 新增
            Sd(s, base, off) => format_mem!("sd", s, off, base), // 新增
            Flw(d, base, off) => format_mem!("flw", d, off, base),
            Fsw(s, base, off) => format_mem!("fsw", s, off, base),
            FaddS(d, s1, s2) => format_r!("fadd.s", d, s1, s2),
            FsubS(d, s1, s2) => format_r!("fsub.s", d, s1, s2),
            FmulS(d, s1, s2) => format_r!("fmul.s", d, s1, s2),
            FdivS(d, s1, s2) => format_r!("fdiv.s", d, s1, s2),
            FeqS(d, s1, s2) => format_r!("feq.s", d, s1, s2),
            FltS(d, s1, s2) => format_r!("flt.s", d, s1, s2),
            FleS(d, s1, s2) => format_r!("fle.s", d, s1, s2),
            SextW(d, s) => format_u!("sext.w", d, s),
            Neg(d, s) => format_u!("neg", d, s),
            FnegS(d, s) => format_u!("fneg.s", d, s),
            Mv(d, s) => format_u!("mv", d, s),
            FmvS(d, s) => format_u!("fmv.s", d, s),
            FmvXW(d, s) => format_u!("fmv.w.x", d, s),
            FmvWX(d, s) => format_u!("fmv.x.w", d, s),
            FcvtSW(d, s) => format_u!("fcvt.s.w", d, s),
            FcvtWS(d, s, mode) => {
                let mode_str = match mode {
                    ssa::RoundMode::RoundTowardZero => "rtz",
                    ssa::RoundMode::RoundNearestEven => "rne",
                    ssa::RoundMode::RoundDown => "rdn",
                    ssa::RoundMode::RoundUp => "rup",
                    ssa::RoundMode::RoundNearestMaxMagnitude => "rmm",
                };
                write!(f, "fcvt.w.s {}, {}, {}", d, s, mode_str)
            }
            Li(d, i) => write!(f, "li {}, {}", d, i),
            La(d, l) => write!(f, "la {}, {}", d, l),
            Lga(d, l) => write!(f, "la {}, {}", d, l),
            Call { .. } | CallIndirect { .. } => {
                let (dest, func_part, args, fargs) = match self {
                    Call {
                        dest,
                        func,
                        args,
                        fargs,
                    } => (dest, format!("call {}", func), args, fargs),
                    CallIndirect {
                        dest,
                        func_ptr,
                        args,
                        fargs,
                    } => (dest, format!("call_indirect {}", func_ptr), args, fargs),
                    _ => unreachable!(),
                };
                if !matches!(dest, CallDest::None) {
                    write!(f, "{} = ", dest)?;
                }
                write!(f, "{}", func_part)?;
                let all_args: Vec<String> = args
                    .iter()
                    .map(|s| s.to_string())
                    .chain(fargs.iter().map(|fs| fs.to_string()))
                    .collect();
                if !all_args.is_empty() {
                    write!(f, " ({})", all_args.join(", "))?;
                }
                Ok(())
            }
            StackAlloc { dest, size, align } => {
                write!(
                    f,
                    "{} = stack_alloc(size: {}, align: {})",
                    dest, size, align
                )
            }
        }
    }
}

impl fmt::Display for VirtRvTerm {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        use VirtRvTerm::*;
        match self {
            J(label) => write!(f, "j {}", label),
            Branch {
                cond,
                then_target,
                else_target,
            } => {
                write!(
                    f,
                    "br {}, then: {}, else: {}",
                    cond, then_target, else_target
                )
            }
            Ret { int_val, float_val } => {
                write!(f, "ret")?;
                if let Some(v) = int_val {
                    write!(f, " {}", v)?;
                }
                if let Some(v) = float_val {
                    write!(f, " {}", v)?;
                }
                Ok(())
            }
            TailCall { args, fargs, .. } | TailCallIndirect { args, fargs, .. } => {
                let func_part = match self {
                    TailCall { func, .. } => format!("tail {}", func),
                    TailCallIndirect { func_ptr, .. } => format!("tail_indirect {}", func_ptr),
                    _ => unreachable!(),
                };
                write!(f, "{}", func_part)?;
                let all_args: Vec<String> = args
                    .iter()
                    .map(|s| s.to_string())
                    .chain(fargs.iter().map(|fs| fs.to_string()))
                    .collect();
                if !all_args.is_empty() {
                    write!(f, " ({})", all_args.join(", "))?;
                }
                Ok(())
            }
            Unreachable => write!(f, "unreachable"),
        }
    }
}
// 在这里添加新的 impl 块
impl VirtRvFunc {
    /// 分配一个新的整数虚拟寄存器 (slot)，返回其 ID。
    pub fn new_slot(&mut self) -> u32 {
        let slot_id = self.slot_count;
        self.slot_count += 1;
        slot_id
    }

    /// 分配一个新的浮点虚拟寄存器 (fslot)，返回其 ID。
    pub fn new_fslot(&mut self) -> u32 {
        let fslot_id = self.fslot_count;
        self.fslot_count += 1;
        fslot_id
    }
}
