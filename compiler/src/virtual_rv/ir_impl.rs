use super::ir::*; // 导入 ir.rs 中定义的所有公共类型
use crate::register_alloc::target_info::PhysicalReg; // 导入物理寄存器定义
use std::fmt; // 导入格式化相关的特质和类型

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
        if self.0 < 32 {
            // 将 FSlot 索引转换回 PhysicalReg 的 u32 值
            let preg_val = self.0 + (PhysicalReg::Ft0 as u32);
            if let Ok(preg) = PhysicalReg::try_from(preg_val) {
                return write!(f, "{}", preg);
            }
        }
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
            Fld(d, base, off) => format_mem!("fld", d, off, base),
            Fsd(s, base, off) => format_mem!("fsd", s, off, base),
            FaddD(d, s1, s2) => format_r!("fadd.d", d, s1, s2),
            FsubD(d, s1, s2) => format_r!("fsub.d", d, s1, s2),
            FmulD(d, s1, s2) => format_r!("fmul.d", d, s1, s2),
            FdivD(d, s1, s2) => format_r!("fdiv.d", d, s1, s2),
            FeqD(d, s1, s2) => format_r!("feq.d", d, s1, s2),
            FltD(d, s1, s2) => format_r!("flt.d", d, s1, s2),
            FleD(d, s1, s2) => format_r!("fle.d", d, s1, s2),
            FcvtDS(d, s) => format_u!("fcvt.d.s", d, s), // 新增
            FcvtDW(d, s) => format_u!("fcvt.d.w", d, s),
            FcvtWD(d, s) => format_u!("fcvt.w.d", d, s),
            SextW(d, s) => format_u!("sext.w", d, s),
            Neg(d, s) => format_u!("neg", d, s),
            FnegD(d, s) => format_u!("fneg.d", d, s),
            Mv(d, s) => format_u!("mv", d, s),
            FmvD(d, s) => format_u!("fmv.d", d, s),
            FmvXW(d, s) => format_u!("fmv.w.x", d, s),
            FmvWX(d, s) => format_u!("fmv.x.w", d, s),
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
