//! 将具体的 Asm IR 写入到文本汇编文件。
//!
//! 此模块是汇编发射器的最后一步。它接收一个 `AsmProg` 结构，
//! 遍历其中的所有条目（指令、伪指令、汇编器指令、标签），
//! 并将它们格式化为符合 GNU Assembler (GAS) 语法的字符串，
//! 最终写入到一个实现了 `std::io::Write` 的输出流中。
//!
//! 一个关键职责是展开在 `AsmInst` 中定义的伪指令，将其转换为
//! 一条或多条真实的 RISC-V 指令。

use crate::{
    asm_emitter::ir::{AsmDirective, AsmInst, AsmItem, AsmProg},
    prelude::*,
    register_alloc::target_info::PhysicalReg,
     ssa::ir as ssa,
};
use std::fmt;
use std::io::{Result as IoResult, Write};

/// 封装了将 `AsmProg` 写入输出流的逻辑。
pub struct Writer<'a, W: Write + ?Sized> {
    writer: &'a mut W,
}

impl<'a, W: Write + ?Sized> Writer<'a, W> {
    /// 创建一个新的 Writer 实例。
    pub fn new(writer: &'a mut W) -> Self {
        Self { writer }
    }

    /// 写入整个汇编程序。
    pub fn write_prog(&mut self, prog: &AsmProg) -> CEResult<()> {
        for item in &prog.items {
            self.write_item(item)?;
        }
        Ok(())
    }

    /// 写入单个汇编条目。
    fn write_item(&mut self, item: &AsmItem) -> CEResult<()> {
        let map_io_err =
            |e: std::io::Error| CompilerError::io_error("写入汇编代码时发生 I/O 错误", e);

        match item {
            AsmItem::Inst(inst) => self.write_inst(inst).map_err(map_io_err)?,
            AsmItem::Directive(d) => writeln!(self.writer, "{}", d).map_err(map_io_err)?,
            AsmItem::Label(l) => writeln!(self.writer, "{}:", l).map_err(map_io_err)?,
            AsmItem::Comment(c) => writeln!(self.writer, "    # {}", c).map_err(map_io_err)?,
        }
        Ok(())
    }

    /// 写入单条指令，处理伪指令的展开。
    fn write_inst(&mut self, inst: &AsmInst) -> IoResult<()> {
        use AsmInst::*;
        match inst {
            // --- 伪指令展开 ---
            Li(rd, imm) => self.expand_li(*rd, *imm)?,
            La(rd, label) => self.write_real_inst("la", &[rd, &label.to_string()])?,
            Mv(rd, rs) => self.write_real_inst("addi", &[rd, rs, &0])?,
            FmvS(rd, rs) => self.write_real_inst("fsgnj.s", &[rd, rs, rs])?,
            J(label) => self.write_real_inst("jal", &[&PhysicalReg::Zero, &label.to_string()])?,
            Call(label) => self.write_real_inst("jal", &[&PhysicalReg::Ra, &label.to_string()])?,
            Ret => self.write_real_inst("jalr", &[&PhysicalReg::Zero, &PhysicalReg::Ra, &0])?,
            Seqz(rd, rs) => self.write_real_inst("sltiu", &[rd, rs, &1])?,
            Snez(rd, rs) => self.write_real_inst("sltu", &[rd, &PhysicalReg::Zero, rs])?,

            // --- 真实指令 ---
            Add(d, s1, s2) => self.write_real_inst("add", &[d, s1, s2])?,
            Sub(d, s1, s2) => self.write_real_inst("sub", &[d, s1, s2])?,
            Mul(d, s1, s2) => self.write_real_inst("mul", &[d, s1, s2])?,
            Div(d, s1, s2) => self.write_real_inst("div", &[d, s1, s2])?,
            Rem(d, s1, s2) => self.write_real_inst("rem", &[d, s1, s2])?,
            Addw(d, s1, s2) => self.write_real_inst("addw", &[d, s1, s2])?,
            Subw(d, s1, s2) => self.write_real_inst("subw", &[d, s1, s2])?,
            Mulw(d, s1, s2) => self.write_real_inst("mulw", &[d, s1, s2])?,
            Divw(d, s1, s2) => self.write_real_inst("divw", &[d, s1, s2])?,
            Remw(d, s1, s2) => self.write_real_inst("remw", &[d, s1, s2])?,
            And(d, s1, s2) => self.write_real_inst("and", &[d, s1, s2])?,
            Or(d, s1, s2) => self.write_real_inst("or", &[d, s1, s2])?,
            Xor(d, s1, s2) => self.write_real_inst("xor", &[d, s1, s2])?,
            Sll(d, s1, s2) => self.write_real_inst("sll", &[d, s1, s2])?,
            Srl(d, s1, s2) => self.write_real_inst("srl", &[d, s1, s2])?,
            Sra(d, s1, s2) => self.write_real_inst("sra", &[d, s1, s2])?,
            Sllw(d, s1, s2) => self.write_real_inst("sllw", &[d, s1, s2])?,
            Srlw(d, s1, s2) => self.write_real_inst("srlw", &[d, s1, s2])?,
            Sraw(d, s1, s2) => self.write_real_inst("sraw", &[d, s1, s2])?,
            Slt(d, s1, s2) => self.write_real_inst("slt", &[d, s1, s2])?,
            Sltu(d, s1, s2) => self.write_real_inst("sltu", &[d, s1, s2])?,

            Addi(d, s, i) => self.write_real_inst("addi", &[d, s, i])?,
            Addiw(d, s, i) => self.write_real_inst("addiw", &[d, s, i])?,
            Xori(d, s, i) => self.write_real_inst("xori", &[d, s, i])?,
            Slti(d, s, i) => self.write_real_inst("slti", &[d, s, i])?,
            Sltiu(d, s, i) => self.write_real_inst("sltiu", &[d, s, i])?,
            Slli(d, s, i) => self.write_real_inst("slli", &[d, s, i])?,
            Srli(d, s, i) => self.write_real_inst("srli", &[d, s, i])?,
            Srai(d, s, i) => self.write_real_inst("srai", &[d, s, i])?,
            Slliw(d, s, i) => self.write_real_inst("slliw", &[d, s, i])?,
            Srliw(d, s, i) => self.write_real_inst("srliw", &[d, s, i])?,
            Sraiw(d, s, i) => self.write_real_inst("sraiw", &[d, s, i])?,

            Lw(d, base, off) => self.write_mem_inst("lw", d, *off, *base)?,
            Sw(s, base, off) => self.write_mem_inst("sw", s, *off, *base)?,
            Ld(d, base, off) => self.write_mem_inst("ld", d, *off, *base)?,
            Sd(s, base, off) => self.write_mem_inst("sd", s, *off, *base)?,

            Jal(d, l) => self.write_real_inst("jal", &[d, &l.to_string()])?,
            Jalr(d, s, i) => self.write_mem_inst("jalr", d, *i, *s)?,

            Beq(s1, s2, l) => self.write_real_inst("beq", &[s1, s2, &l.to_string()])?,
            Bne(s1, s2, l) => self.write_real_inst("bne", &[s1, s2, &l.to_string()])?,
            Blt(s1, s2, l) => self.write_real_inst("blt", &[s1, s2, &l.to_string()])?,
            Bge(s1, s2, l) => self.write_real_inst("bge", &[s1, s2, &l.to_string()])?,
            Bltu(s1, s2, l) => self.write_real_inst("bltu", &[s1, s2, &l.to_string()])?,
            Bgeu(s1, s2, l) => self.write_real_inst("bgeu", &[s1, s2, &l.to_string()])?,

            FaddS(d, s1, s2) => self.write_real_inst("fadd.s", &[d, s1, s2])?,
            FsubS(d, s1, s2) => self.write_real_inst("fsub.s", &[d, s1, s2])?,
            FmulS(d, s1, s2) => self.write_real_inst("fmul.s", &[d, s1, s2])?,
            FdivS(d, s1, s2) => self.write_real_inst("fdiv.s", &[d, s1, s2])?,
            FeqS(d, s1, s2) => self.write_real_inst("feq.s", &[d, s1, s2])?,
            FltS(d, s1, s2) => self.write_real_inst("flt.s", &[d, s1, s2])?,
            FleS(d, s1, s2) => self.write_real_inst("fle.s", &[d, s1, s2])?,
            Flw(d, base, off) => self.write_mem_inst("flw", d, *off, *base)?,
            Fsw(s, base, off) => self.write_mem_inst("fsw", s, *off, *base)?,
            FnegS(d, s) => self.write_real_inst("fneg.s", &[d, s])?,

            FcvtSW(d, s) => self.write_real_inst("fcvt.s.w", &[d, s])?,
            FcvtWS(d, s, mode) => {
                // --- 捕获 mode ---
                // 根据舍入模式选择正确的汇编助记符后缀
                let mode_str = match mode {
                    ssa::RoundMode::RoundTowardZero => ", rtz",
                    ssa::RoundMode::RoundNearestEven => ", rne",
                    ssa::RoundMode::RoundDown => ", rdn",
                    ssa::RoundMode::RoundUp => ", rup",
                    ssa::RoundMode::RoundNearestMaxMagnitude => ", rmm",
                };
                // 手动格式化并写入指令
                writeln!(self.writer, "    fcvt.w.s {}, {}{}", d, s, mode_str)?;
            }
            FmvXW(d, s) => self.write_real_inst("fmv.w.x", &[d, s])?,
            FmvWX(d, s) => self.write_real_inst("fmv.x.w", &[d, s])?,
        }
        Ok(())
    }

    /// 展开 `li` 伪指令。
    /// 此实现处理 32 位立即数，这对于大多数 C 编译器是足够的。
    fn expand_li(&mut self, rd: PhysicalReg, imm: i64) -> IoResult<()> {
        let imm32 = imm as i32;

        // 检查立即数是否可以直接用一条 `addi` 加载。
        if (-(1 << 11)..(1 << 11)).contains(&imm32) {
            return self.write_real_inst("addi", &[&rd, &PhysicalReg::Zero, &imm32]);
        }

        // 否则，使用 `lui` 和 `addi` 的标准组合。
        // 计算 %hi 和 %lo。
        let hi20 = (imm32.wrapping_add(0x800)) >> 12;
        let mut lo12 = imm32 & 0xFFF;

        if lo12 >= 2048 {
            lo12 -= 4096;
        }

        // 关键：lui 的立即数必须是无符号的 20 位值。
        // 我们将计算出的 hi20 (可能为负) 转换为正确的无符号 20 位表示。
        let lui_imm = hi20 as u32 & 0xFFFFF;

        self.write_real_inst("lui", &[&rd, &lui_imm])?;
        self.write_real_inst("addi", &[&rd, &rd, &lo12])?;

        Ok(())
    }

    /// 格式化并写入一条真实指令。
    fn write_real_inst(&mut self, name: &str, args: &[&dyn std::fmt::Display]) -> IoResult<()> {
        write!(self.writer, "    {}", name)?;
        if !args.is_empty() {
            write!(self.writer, " {}", args[0])?;
            for arg in &args[1..] {
                write!(self.writer, ", {}", arg)?;
            }
        }
        writeln!(self.writer)
    }

    /// 格式化并写入一条内存访问指令。
    fn write_mem_inst(
        &mut self,
        name: &str,
        reg: &PhysicalReg,
        offset: i32,
        base: PhysicalReg,
    ) -> IoResult<()> {
        writeln!(self.writer, "    {} {}, {}({})", name, reg, offset, base)
    }
}
