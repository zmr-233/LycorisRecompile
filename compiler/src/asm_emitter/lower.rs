//! 将 Virtual RV IR 降低 (lower) 为具体的 Asm IR。
//!
//! 此模块是汇编发射器的核心，负责将高层、虚拟的 IR 转换为
//! 具体的、与目标架构紧密相关的汇编指令表示。

use crate::{
    asm_emitter::ir::{AsmDirective, AsmInst, AsmItem, AsmProg},
    prelude::*,
    // 修复 1: 在 use 语句中导入 TargetInfo
    register_alloc::target_info::{PhysicalReg, TargetInfo},
    ssa::ir as ssa,
    virtual_rv::ir as vr,
};
use std::collections::HashMap;

/// 封装降低过程的状态和逻辑。
pub struct Lowerer<'a> {
    /// 正在构建的汇编程序。
    asm_prog: AsmProg,
    /// SSA 上下文，用于获取全局变量的类型信息以计算大小。
    ssa_ctx: Option<&'a ssa::SSAContext>,
}

impl<'a> Lowerer<'a> {
    /// 创建一个新的 Lowerer 实例。
    pub fn new() -> Self {
        Self {
            asm_prog: AsmProg::default(),
            ssa_ctx: None,
        }
    }

    /// 降低的入口点，转换整个 Virtual RV 程序。
    pub fn lower_prog(
        &mut self,
        vr_prog: &'a vr::VirtRvProg,
        ssa_ctx: &'a ssa::SSAContext,
    ) -> CEResult<AsmProg> {
        self.ssa_ctx = Some(ssa_ctx);

        self.lower_globals(&vr_prog.globals)?;
        self.lower_funcs(&vr_prog.funcs)?;

        Ok(std::mem::take(&mut self.asm_prog))
    }

    /// 将 `Slot` (其值现在代表一个物理寄存器) 转换为 `PhysicalReg`。
    fn slot_to_preg(s: vr::Slot) -> CEResult<PhysicalReg> {
        PhysicalReg::try_from(s.0)
            .map_err(|_| CompilerError::lower_error(format!("无效的整数物理寄存器索引: {}", s.0)))
    }

    /// 将 `FSlot` (其值现在代表一个物理寄存器) 转换为 `PhysicalReg`。
    fn fslot_to_preg(fs: vr::FSlot) -> CEResult<PhysicalReg> {
        // FSlot 的索引是相对于浮点寄存器组的 (0-31)，需要加上 Ft0 的基础值
        // 来得到在 PhysicalReg 枚举中的正确 u32 值。
        let preg_val = fs.0 + (PhysicalReg::Ft0 as u32);
        PhysicalReg::try_from(preg_val)
            .map_err(|_| CompilerError::lower_error(format!("无效的浮点物理寄存器索引: {}", fs.0)))
    }

    /// 降低全局变量部分。
    fn lower_globals(
        &mut self,
        globals: &HashMap<vr::VirtRvGlobalLabel, vr::VirtRvGlobal>,
    ) -> CEResult<()> {
        if globals.is_empty() {
            return Ok(());
        }

        self.asm_prog.add_directive(AsmDirective::Data);

        let mut sorted_globals: Vec<_> = globals.values().collect();
        sorted_globals.sort_by_key(|g| &g.label);

        for global in sorted_globals {
            self.asm_prog.add_directive(AsmDirective::Align(3)); // 8字节对齐
            self.asm_prog
                .add_directive(AsmDirective::Globl(global.label.0.clone()));
            self.asm_prog.add_label(global.label.0.clone());

            match &global.init_data {
                Some(ssa::Value::Aggregate(vals)) => {
                    // 修改：调用新的递归辅助函数来处理可能嵌套的聚合体。
                    self.lower_aggregate_init(vals, global.ty)?;
                }
                Some(ssa::Value::Int32(i)) => {
                    self.asm_prog.add_directive(AsmDirective::Word(*i));
                }
                Some(ssa::Value::Float32(f)) => {
                    let f64_val = *f as f64;
                    self.asm_prog
                        .add_directive(AsmDirective::DWord(f64_val.to_bits() as i64));
                }
                None => {
                    let size = self.ssa_ctx.unwrap().get_type_size(global.ty);
                    self.asm_prog.add_directive(AsmDirective::Space(size));
                }
                other => {
                    return Err(CompilerError::lower_error(format!(
                        "不支持的全局初始化数据: {:?}",
                        other
                    )));
                }
            }
        }
        Ok(())
    }

    /// 新增：递归地降低聚合体（数组/结构体）的初始化列表。
    /// 此函数会扁平化嵌套的初始化列表，并为未显式初始化的部分添加零填充。
    fn lower_aggregate_init(&mut self, vals: &[ssa::Value], global_ty: TypeRef) -> CEResult<()> {
        let ssa_ctx = self.ssa_ctx.unwrap();
        let total_size = ssa_ctx.get_type_size(global_ty);
        let mut bytes_written = 0;

        // 定义一个内部的递归辅助函数来处理嵌套。
        fn emit_values(
            lowerer: &mut Lowerer,
            values: &[ssa::Value],
            bytes_written: &mut u32,
        ) -> CEResult<()> {
            for val in values {
                match val {
                    // 如果遇到嵌套的聚合体，则递归处理。
                    ssa::Value::Aggregate(inner_vals) => {
                        emit_values(lowerer, inner_vals, bytes_written)?;
                    }
                    // 处理32位整数。
                    ssa::Value::Int32(i) => {
                        lowerer.asm_prog.add_directive(AsmDirective::Word(*i));
                        *bytes_written += 4; // i32大小为4字节。
                    }
                    // 处理32位浮点数，保持其作为64位双精度存储的逻辑。
                    ssa::Value::Float32(f) => {
                        let f64_val = *f as f64;
                        lowerer
                            .asm_prog
                            .add_directive(AsmDirective::DWord(f64_val.to_bits() as i64));
                        *bytes_written += 8; // f64大小为8字节。
                    }
                    // 其他类型的值在聚合体初始化中不被支持。
                    _ => {
                        return Err(CompilerError::lower_error(format!(
                            "不支持的聚合体初始化值: {:?}",
                            val
                        )));
                    }
                }
            }
            Ok(())
        }

        // 开始递归发射值。
        emit_values(self, vals, &mut bytes_written)?;

        // C语言标准规定，如果初始化列表比聚合体短，
        // 剩余的元素会被隐式地零初始化。
        // 我们通过计算已写入的字节数和总大小的差异，
        // 并使用 .space 指令来填充剩余空间，从而实现这一点。
        if bytes_written < total_size {
            let padding = total_size - bytes_written;
            if padding > 0 {
                self.asm_prog.add_directive(AsmDirective::Space(padding));
            }
        }

        Ok(())
    }

    /// 降低所有函数。
    fn lower_funcs(
        &mut self,
        funcs: &HashMap<vr::VirtRvFuncLabel, vr::VirtRvFunc>,
    ) -> CEResult<()> {
        if funcs.is_empty() {
            return Ok(());
        }
        self.asm_prog.add_directive(AsmDirective::Text);

        let mut sorted_funcs: Vec<_> = funcs.values().collect();
        sorted_funcs.sort_by_key(|f| &f.name);

        for func in sorted_funcs {
            self.lower_func(func)?;
        }
        Ok(())
    }

    /// 降低单个函数。
    fn lower_func(&mut self, func: &vr::VirtRvFunc) -> CEResult<()> {
        self.asm_prog
            .add_directive(AsmDirective::Globl(func.name.0.clone()));
        self.asm_prog.add_label(func.name.0.clone());

        let mut sorted_blocks: Vec<_> = func.blocks.values().collect();
        sorted_blocks.sort_by_key(|b| b.label);

        for block in sorted_blocks {
            self.lower_block(block)?;
        }
        Ok(())
    }

    /// 降低单个基本块。
    fn lower_block(&mut self, block: &vr::VirtRvBlock) -> CEResult<()> {
        self.asm_prog.add_label(block.label.to_string());
        for inst in &block.insts {
            self.lower_inst(inst)?;
        }
        self.lower_term(&block.term)?;
        Ok(())
    }

    /// 辅助函数：生成大立即数的 addi 指令
    /// 如果立即数超出 12 位范围，则使用 li + add 的组合
    fn emit_large_addi(&mut self, rd: PhysicalReg, rs: PhysicalReg, imm: i32) -> CEResult<()> {
        if imm >= -2048 && imm <= 2047 {
            // 立即数在范围内，直接使用 addi
            self.asm_prog.add_inst(AsmInst::Addi(rd, rs, imm));
        } else {
            // 立即数超出范围，使用 li + add
            // 需要一个临时寄存器，这里使用 t6（在栈操作中应该是安全的）
            let temp_reg = PhysicalReg::T6;
            self.asm_prog.add_inst(AsmInst::Li(temp_reg, imm as i64));
            self.asm_prog.add_inst(AsmInst::Add(rd, rs, temp_reg));
        }
        Ok(())
    }

    /// 辅助函数：生成大偏移量的内存访问指令
    fn emit_large_offset_mem(
        &mut self,
        op: &str,
        reg: PhysicalReg,
        base: PhysicalReg,
        offset: i32,
    ) -> CEResult<()> {
        if offset >= -2048 && offset <= 2047 {
            // 偏移量在范围内，直接使用
            match op {
                "lw" => self.asm_prog.add_inst(AsmInst::Lw(reg, base, offset)),
                "sw" => self.asm_prog.add_inst(AsmInst::Sw(reg, base, offset)),
                "ld" => self.asm_prog.add_inst(AsmInst::Ld(reg, base, offset)),
                "sd" => self.asm_prog.add_inst(AsmInst::Sd(reg, base, offset)),
                _ => {
                    return Err(CompilerError::lower_error(format!(
                        "不支持的内存操作: {}",
                        op
                    )));
                }
            }
        } else {
            // 偏移量超出范围，计算有效地址
            let temp_reg = PhysicalReg::T6;
            self.asm_prog.add_inst(AsmInst::Li(temp_reg, offset as i64));
            self.asm_prog
                .add_inst(AsmInst::Add(temp_reg, base, temp_reg));
            match op {
                "lw" => self.asm_prog.add_inst(AsmInst::Lw(reg, temp_reg, 0)),
                "sw" => self.asm_prog.add_inst(AsmInst::Sw(reg, temp_reg, 0)),
                "ld" => self.asm_prog.add_inst(AsmInst::Ld(reg, temp_reg, 0)),
                "sd" => self.asm_prog.add_inst(AsmInst::Sd(reg, temp_reg, 0)),
                _ => {
                    return Err(CompilerError::lower_error(format!(
                        "不支持的内存操作: {}",
                        op
                    )));
                }
            }
        }
        Ok(())
    }

    /// 新增：辅助函数：生成大偏移量的浮点内存访问指令
    fn emit_large_offset_fp_mem(
        &mut self,
        op: &str,
        reg: PhysicalReg,
        base: PhysicalReg,
        offset: i32,
    ) -> CEResult<()> {
        if offset >= -2048 && offset <= 2047 {
            match op {
                "fld" => self.asm_prog.add_inst(AsmInst::Fld(reg, base, offset)),
                "fsd" => self.asm_prog.add_inst(AsmInst::Fsd(reg, base, offset)),
                _ => {
                    return Err(CompilerError::lower_error(format!(
                        "不支持的浮点内存操作: {}",
                        op
                    )));
                }
            }
        } else {
            // 偏移量超出范围，计算有效地址
            let temp_reg = PhysicalReg::T6;
            self.asm_prog.add_inst(AsmInst::Li(temp_reg, offset as i64));
            self.asm_prog
                .add_inst(AsmInst::Add(temp_reg, base, temp_reg));
            match op {
                "fld" => self.asm_prog.add_inst(AsmInst::Fld(reg, temp_reg, 0)),
                "fsd" => self.asm_prog.add_inst(AsmInst::Fsd(reg, temp_reg, 0)),
                _ => {
                    return Err(CompilerError::lower_error(format!(
                        "不支持的浮点内存操作: {}",
                        op
                    )));
                }
            }
        }
        Ok(())
    }

    /// 降低单条指令。
    fn lower_inst(&mut self, inst: &vr::VirtRvInst) -> CEResult<()> {
        use AsmInst as AI;
        use vr::VirtRvInst as VRI;

        let p = Self::slot_to_preg;
        let fp = Self::fslot_to_preg;
        let target = TargetInfo::new();

        match inst {
            // --- 整数算术 ---
            VRI::Add(d, s1, s2) => self.asm_prog.add_inst(AI::Add(p(*d)?, p(*s1)?, p(*s2)?)),
            VRI::Sub(d, s1, s2) => self.asm_prog.add_inst(AI::Sub(p(*d)?, p(*s1)?, p(*s2)?)),
            VRI::Mul(d, s1, s2) => self.asm_prog.add_inst(AI::Mul(p(*d)?, p(*s1)?, p(*s2)?)),
            VRI::Div(d, s1, s2) => self.asm_prog.add_inst(AI::Div(p(*d)?, p(*s1)?, p(*s2)?)),
            VRI::Rem(d, s1, s2) => self.asm_prog.add_inst(AI::Rem(p(*d)?, p(*s1)?, p(*s2)?)),
            VRI::Addw(d, s1, s2) => self.asm_prog.add_inst(AI::Addw(p(*d)?, p(*s1)?, p(*s2)?)),
            VRI::Subw(d, s1, s2) => self.asm_prog.add_inst(AI::Subw(p(*d)?, p(*s1)?, p(*s2)?)),
            VRI::Mulw(d, s1, s2) => self.asm_prog.add_inst(AI::Mulw(p(*d)?, p(*s1)?, p(*s2)?)),
            VRI::Divw(d, s1, s2) => self.asm_prog.add_inst(AI::Divw(p(*d)?, p(*s1)?, p(*s2)?)),
            VRI::Remw(d, s1, s2) => self.asm_prog.add_inst(AI::Remw(p(*d)?, p(*s1)?, p(*s2)?)),
            VRI::Addi(d, s, i) => {
                let rd = p(*d)?;
                let rs = p(*s)?;
                self.emit_large_addi(rd, rs, *i)?;
            }
            VRI::Addiw(d, s, i) => {
                if *i >= -2048 && *i <= 2047 {
                    self.asm_prog.add_inst(AI::Addiw(p(*d)?, p(*s)?, *i));
                } else {
                    // 对于 addiw，如果立即数太大，先用 li 加载，再用 addw
                    let temp_reg = PhysicalReg::T6;
                    self.asm_prog.add_inst(AI::Li(temp_reg, *i as i64));
                    self.asm_prog.add_inst(AI::Addw(p(*d)?, p(*s)?, temp_reg));
                }
            }

            // --- 位运算 ---
            VRI::And(d, s1, s2) => self.asm_prog.add_inst(AI::And(p(*d)?, p(*s1)?, p(*s2)?)),
            VRI::Or(d, s1, s2) => self.asm_prog.add_inst(AI::Or(p(*d)?, p(*s1)?, p(*s2)?)),
            VRI::Xor(d, s1, s2) => self.asm_prog.add_inst(AI::Xor(p(*d)?, p(*s1)?, p(*s2)?)),
            VRI::Xori(d, s, i) => self.asm_prog.add_inst(AI::Xori(p(*d)?, p(*s)?, *i)),
            VRI::Sll(d, s1, s2) => self.asm_prog.add_inst(AI::Sll(p(*d)?, p(*s1)?, p(*s2)?)),
            VRI::Srl(d, s1, s2) => self.asm_prog.add_inst(AI::Srl(p(*d)?, p(*s1)?, p(*s2)?)),
            VRI::Sra(d, s1, s2) => self.asm_prog.add_inst(AI::Sra(p(*d)?, p(*s1)?, p(*s2)?)),
            VRI::Slli(d, s, i) => self.asm_prog.add_inst(AI::Slli(p(*d)?, p(*s)?, *i)),
            VRI::Srli(d, s, i) => self.asm_prog.add_inst(AI::Srli(p(*d)?, p(*s)?, *i)),
            VRI::Srai(d, s, i) => self.asm_prog.add_inst(AI::Srai(p(*d)?, p(*s)?, *i)),
            VRI::Sllw(d, s1, s2) => self.asm_prog.add_inst(AI::Sllw(p(*d)?, p(*s1)?, p(*s2)?)),
            VRI::Srlw(d, s1, s2) => self.asm_prog.add_inst(AI::Srlw(p(*d)?, p(*s1)?, p(*s2)?)),
            VRI::Sraw(d, s1, s2) => self.asm_prog.add_inst(AI::Sraw(p(*d)?, p(*s1)?, p(*s2)?)),
            VRI::Slliw(d, s, i) => self.asm_prog.add_inst(AI::Slliw(p(*d)?, p(*s)?, *i)),
            VRI::Srliw(d, s, i) => self.asm_prog.add_inst(AI::Srliw(p(*d)?, p(*s)?, *i)),
            VRI::Sraiw(d, s, i) => self.asm_prog.add_inst(AI::Sraiw(p(*d)?, p(*s)?, *i)),

            // --- 比较 ---
            VRI::Slt(d, s1, s2) => self.asm_prog.add_inst(AI::Slt(p(*d)?, p(*s1)?, p(*s2)?)),
            VRI::Sltu(d, s1, s2) => self.asm_prog.add_inst(AI::Sltu(p(*d)?, p(*s1)?, p(*s2)?)),
            VRI::Slti(d, s, i) => self.asm_prog.add_inst(AI::Slti(p(*d)?, p(*s)?, *i)),
            VRI::Sltiu(d, s, i) => self.asm_prog.add_inst(AI::Sltiu(p(*d)?, p(*s)?, *i)),
            VRI::Seqz(d, s) => self.asm_prog.add_inst(AI::Seqz(p(*d)?, p(*s)?)),
            VRI::Snez(d, s) => self.asm_prog.add_inst(AI::Snez(p(*d)?, p(*s)?)),

            // --- 内存 ---
            VRI::Lw(d, base, off) => {
                let rd = p(*d)?;
                let base_reg = p(*base)?;
                self.emit_large_offset_mem("lw", rd, base_reg, *off)?;
            }
            VRI::Sw(s, base, off) => {
                let rs = p(*s)?;
                let base_reg = p(*base)?;
                self.emit_large_offset_mem("sw", rs, base_reg, *off)?;
            }
            // 新增对 Ld 和 Sd 的处理
            VRI::Ld(d, base, off) => {
                self.emit_large_offset_mem("ld", p(*d)?, p(*base)?, *off)?;
            }
            VRI::Sd(s, base, off) => {
                self.emit_large_offset_mem("sd", p(*s)?, p(*base)?, *off)?;
            }
            VRI::Fld(d, base, off) => {
                self.emit_large_offset_fp_mem("fld", fp(*d)?, p(*base)?, *off)?;
            }
            VRI::Fsd(s, base, off) => {
                self.emit_large_offset_fp_mem("fsd", fp(*s)?, p(*base)?, *off)?;
            }

            // --- 浮点 ---
            VRI::FaddD(d, s1, s2) => self
                .asm_prog
                .add_inst(AI::FaddD(fp(*d)?, fp(*s1)?, fp(*s2)?)),
            VRI::FsubD(d, s1, s2) => self
                .asm_prog
                .add_inst(AI::FsubD(fp(*d)?, fp(*s1)?, fp(*s2)?)),
            VRI::FmulD(d, s1, s2) => self
                .asm_prog
                .add_inst(AI::FmulD(fp(*d)?, fp(*s1)?, fp(*s2)?)),
            VRI::FdivD(d, s1, s2) => self
                .asm_prog
                .add_inst(AI::FdivD(fp(*d)?, fp(*s1)?, fp(*s2)?)),
            VRI::FeqD(d, s1, s2) => self.asm_prog.add_inst(AI::FeqD(p(*d)?, fp(*s1)?, fp(*s2)?)),
            VRI::FltD(d, s1, s2) => self.asm_prog.add_inst(AI::FltD(p(*d)?, fp(*s1)?, fp(*s2)?)),
            VRI::FleD(d, s1, s2) => self.asm_prog.add_inst(AI::FleD(p(*d)?, fp(*s1)?, fp(*s2)?)),

            // --- 转换与移动 ---
            VRI::FcvtDS(d, s) => self.asm_prog.add_inst(AI::FcvtDS(fp(*d)?, fp(*s)?)),
            VRI::SextW(d, s) => self.asm_prog.add_inst(AI::Addiw(p(*d)?, p(*s)?, 0)),
            VRI::FcvtDW(d, s) => self.asm_prog.add_inst(AI::FcvtDW(fp(*d)?, p(*s)?)),
            VRI::FcvtWD(d, s) => self.asm_prog.add_inst(AI::FcvtWD(p(*d)?, fp(*s)?)),
            VRI::Neg(d, s) => self
                .asm_prog
                .add_inst(AI::Sub(p(*d)?, PhysicalReg::Zero, p(*s)?)),
            VRI::FnegD(d, s) => self.asm_prog.add_inst(AI::FnegD(fp(*d)?, fp(*s)?)),
            VRI::Mv(d, s) => self.asm_prog.add_inst(AI::Mv(p(*d)?, p(*s)?)),
            VRI::FmvD(d, s) => self.asm_prog.add_inst(AI::FmvD(fp(*d)?, fp(*s)?)),
            VRI::FmvXW(d, s) => self.asm_prog.add_inst(AI::FmvXW(fp(*d)?, p(*s)?)),
            VRI::FmvWX(d, s) => self.asm_prog.add_inst(AI::FmvWX(p(*d)?, fp(*s)?)),
            VRI::Li(d, i) => self.asm_prog.add_inst(AI::Li(p(*d)?, *i)),
            VRI::La(d, label) => self.asm_prog.add_inst(AI::La(p(*d)?, label.0.clone())),
            VRI::Lga(d, label) => self.asm_prog.add_inst(AI::La(p(*d)?, label.0.clone())),

            // --- 调用 ---
            VRI::Call {
                func, args, fargs, ..
            } => {
                // 查找被调用函数的 SSA 定义以获取其类型签名
                let ssa_func = self
                    .ssa_ctx
                    .unwrap()
                    .functions
                    .values()
                    .find(|f| f.name == func.0)
                    .ok_or_else(|| {
                        CompilerError::lower_error(format!("在降低时未找到函数 '{}'", func.0))
                    })?;
                let func_ty = self.ssa_ctx.unwrap().types[ssa_func.ty]
                    .as_function()
                    .unwrap();

                // 1. 传递整数/指针参数 (逻辑不变)
                for (i, arg_slot) in args.iter().enumerate() {
                    if let Some(&arg_preg) = target.arg_regs.get(i) {
                        let src_preg = p(*arg_slot)?;
                        if src_preg != arg_preg {
                            self.asm_prog.add_inst(AI::Mv(arg_preg, src_preg));
                        }
                    }
                }

                // 2. 传递浮点参数 (这是关键的修复)
                for (i, farg_fslot) in fargs.iter().enumerate() {
                    if let Some(&farg_preg) = target.float_arg_regs.get(i) {
                        let src_preg = fp(*farg_fslot)?;

                        // 检查此参数在函数签名中是否为 f32
                        if let Some(&param_ty_ref) = func_ty.0.get(i + args.len()) {
                            if param_ty_ref == self.ssa_ctx.unwrap().f32_ty {
                                // 如果目标函数期望一个 float (f32)，
                                // 我们必须将内部的 double (f64) 转换为 single (f32)。
                                self.asm_prog.add_inst(AI::FcvtSD(farg_preg, src_preg));
                                continue; // 继续下一个参数
                            }
                        }

                        // 默认情况下（或如果类型不是 f32），我们传递一个 double。
                        // 仅当源和目标寄存器不同时才需要移动。
                        if src_preg != farg_preg {
                            self.asm_prog.add_inst(AI::FmvD(farg_preg, src_preg));
                        }
                    }
                }

                // 3. 最后生成调用指令
                self.asm_prog.add_inst(AI::Call(func.0.clone()));
            }
            VRI::CallIndirect {
                func_ptr,
                args,
                fargs,
                ..
            } => {
                // let target = TargetInfo::new(); // 已移到函数顶部

                // (与 Call 相同的参数传递逻辑)
                for (i, arg_slot) in args.iter().enumerate() {
                    if let Some(&arg_preg) = target.arg_regs.get(i) {
                        let src_preg = p(*arg_slot)?;
                        if src_preg != arg_preg {
                            self.asm_prog.add_inst(AI::Mv(arg_preg, src_preg));
                        }
                    }
                }
                for (i, farg_fslot) in fargs.iter().enumerate() {
                    if let Some(&farg_preg) = target.float_arg_regs.get(i) {
                        let src_preg = fp(*farg_fslot)?;
                        if src_preg != farg_preg {
                            self.asm_prog.add_inst(AI::FmvD(farg_preg, src_preg));
                        }
                    }
                }

                // 生成间接调用指令
                self.asm_prog
                    .add_inst(AI::Jalr(PhysicalReg::Ra, p(*func_ptr)?, 0));
            }

            // --- 应该已被消除的指令 ---
            VRI::StackAlloc { .. } => {
                return Err(CompilerError::lower_error(
                    " 在lower to RISC-V 阶段遇到了 StackAlloc 指令。这是一个编译器 bug。"
                        .to_string(),
                ));
            }

            // --- 暂未实现的指令 ---
            VRI::Divu(_, _, _) | VRI::Remu(_, _, _) => {
                return Err(CompilerError::lower_error(format!(
                    "暂未实现的指令降低: {:?}",
                    inst
                )));
            }
        }
        Ok(())
    }

    /// 降低终结符指令。
    fn lower_term(&mut self, term: &vr::VirtRvTerm) -> CEResult<()> {
        use AsmInst as AI;
        use vr::VirtRvTerm as VRT;

        match term {
            VRT::J(label) => self.asm_prog.add_inst(AI::J(label.to_string())),
            VRT::Branch {
                cond,
                then_target,
                else_target,
            } => {
                // 降低为 `bne cond, zero, then_target` 后跟 `j else_target`
                self.asm_prog.add_inst(AI::Bne(
                    Self::slot_to_preg(*cond)?,
                    PhysicalReg::Zero,
                    then_target.to_string(),
                ));
                self.asm_prog.add_inst(AI::J(else_target.to_string()));
            }
            VRT::Ret { int_val, float_val } => {
                // --- 这是关键的修复 ---
                // 在发出 ret 指令前，先将返回值移动到 ABI 指定的返回寄存器。

                if let Some(val_slot) = int_val {
                    let src_preg = Self::slot_to_preg(*val_slot)?;
                    let ret_preg = PhysicalReg::A0; // ABI 规定
                    if src_preg != ret_preg {
                        self.asm_prog.add_inst(AI::Mv(ret_preg, src_preg));
                    }
                }

                if let Some(val_fslot) = float_val {
                    let src_preg = Self::fslot_to_preg(*val_fslot)?;
                    let ret_preg = PhysicalReg::Fa0; // ABI 规定
                    if src_preg != ret_preg {
                        self.asm_prog.add_inst(AI::FmvD(ret_preg, src_preg));
                    }
                }

                // 最后，发出 ret 伪指令。
                self.asm_prog.add_inst(AI::Ret);
            }
            VRT::Unreachable => { /* 不生成任何代码 */ }
            VRT::TailCall { .. } | VRT::TailCallIndirect { .. } => {
                return Err(CompilerError::lower_error(
                    "尾调用降低尚未实现。".to_string(),
                ));
            }
        }
        Ok(())
    }
}
