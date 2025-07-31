//! 将 Virtual RV IR 降低 (lower) 为具体的 Asm IR。
//!
//! 此模块是汇编发射器的核心，负责将高层、虚拟的 IR 转换为
//! 具体的、与目标架构紧密相关的汇编指令表示。

use crate::{
    asm_emitter::ir::{AsmDirective, AsmInst, AsmItem, AsmProg},
    prelude::*,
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
        PhysicalReg::try_from(fs.0 + PhysicalReg::Ft0 as u32)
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
                Some(init_val) => {
                    self.lower_initializer(init_val, global.ty)?;
                }
                None => {
                    let size = self.ssa_ctx.unwrap().get_type_size(global.ty);
                    self.asm_prog.add_directive(AsmDirective::Space(size));
                }
            }
        }
        Ok(())
    }

    /// --- 强壮的递归初始化器降低函数 ---
    /// 此函数通过同时遍历类型树和值树来正确处理嵌套和填充。
    /// 它返回发射的总字节数，以便上层调用者可以计算填充。
    fn lower_initializer(&mut self, value: &ssa::Value, ty: TypeRef) -> CEResult<u32> {
        let ssa_ctx = self.ssa_ctx.unwrap();
        let type_info = &ssa_ctx.types[ty];

        match (type_info, value) {
            // (新) Case 0: 处理用单个标量值初始化整个数组的情况。
            // 这对应于 C 语言中的 `int arr[10] = {1};` 或 `int arr[10] = 0;` 等语法。
            // 其语义是：用给定值初始化第一个元素，其余元素用零填充。
            (
                ssa::TypeData::Aggregate(ssa::AggType {
                    kind: ssa::AggKind::Array(ssa::ArrayLen::Const(_)),
                    fields,
                }),
                // 匹配任何可以作为初始化器的非聚合值
                val @ (ssa::Value::Int32(_) | ssa::Value::Float32(_)),
            ) => {
                // 获取数组的基类型。
                let base_ty = *fields.get(0).ok_or_else(|| {
                    CompilerError::lower_error("SSA 中的数组类型没有基类型".to_string())
                })?;

                // 1. 用提供的标量值初始化第一个元素。
                let first_elem_size = self.lower_initializer(val, base_ty)?;

                // 2. 用零填充数组的剩余部分。
                let total_size = ssa_ctx.get_type_size(ty);
                if first_elem_size < total_size {
                    let padding_bytes = total_size - first_elem_size;
                    if padding_bytes > 0 {
                        self.asm_prog
                            .add_directive(AsmDirective::Space(padding_bytes));
                    }
                }
                // 返回整个数组的总大小。
                Ok(total_size)
            }
            // Case 1: 数组初始化
            (
                ssa::TypeData::Aggregate(ssa::AggType {
                    kind: ssa::AggKind::Array(ssa::ArrayLen::Const(_)),
                    fields,
                }),
                ssa::Value::Aggregate(values),
            ) => {
                // 数组的基类型是其字段列表中的第一个（也是唯一一个）元素。
                let base = *fields.get(0).ok_or_else(|| {
                    CompilerError::lower_error("Array type in SSA has no base type".to_string())
                })?;

                let mut bytes_written = 0;
                // 遍历提供的初始化列表中的每个元素（或子聚合体）。
                for val in values {
                    // 针对数组的基类型，递归地降低每个初始化器。
                    bytes_written += self.lower_initializer(val, base)?;
                }

                // 在发射完所有提供的初始化器后，检查此数组是否被部分填充。
                let total_size = ssa_ctx.get_type_size(ty);
                if bytes_written < total_size {
                    let padding_bytes = total_size - bytes_written;
                    if padding_bytes > 0 {
                        self.asm_prog
                            .add_directive(AsmDirective::Space(padding_bytes));
                    }
                }
                // 此函数调用负责整个数组，因此返回其总大小。
                Ok(total_size)
            }
            // Case 2: 原始类型初始化器
            (ssa::TypeData::Int32, ssa::Value::Int32(i)) => {
                self.asm_prog.add_directive(AsmDirective::Word(*i));
                Ok(4)
            }
            (ssa::TypeData::Float32, ssa::Value::Float32(f)) => {
                self.asm_prog
                    .add_directive(AsmDirective::Word(f.to_bits() as i32));
                Ok(4)
            }
            // Case 3: 类型与值不匹配或不支持的组合
            _ => {
                // 特殊情况：如果值是聚合体但类型不是，我们尝试“压平”它。
                // 这可以处理 `int x = {10};` 这样的 SysY 语法。
                if let ssa::Value::Aggregate(vals) = value {
                    if !vals.is_empty() {
                        return self.lower_initializer(&vals[0], ty);
                    } else {
                        // 处理空初始化器，例如 `int x = {};`，应为零初始化。
                        let size = ssa_ctx.get_type_size(ty);
                        if size > 0 {
                            self.asm_prog.add_directive(AsmDirective::Space(size));
                        }
                        return Ok(size);
                    }
                }
                Err(CompilerError::lower_error(format!(
                    "Mismatched or unsupported global initializer: type {:?} with value {:?}",
                    type_info, value
                )))
            }
        }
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
        self.asm_prog
            .add_directive(AsmDirective::TypeFunction(func.name.0.clone()));
        self.asm_prog.add_label(func.name.0.clone());

        let mut sorted_blocks: Vec<_> = func.blocks.values().collect();
        sorted_blocks.sort_by_key(|b| b.label);

        for block in sorted_blocks {
            self.lower_block(block)?;
        }
        self.asm_prog
            .add_label(format!(".END_{}", func.name.0.clone()));
        self.asm_prog
            .add_directive(AsmDirective::Size(func.name.0.clone()));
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
    fn emit_large_addi(&mut self, rd: PhysicalReg, rs: PhysicalReg, imm: i32) -> CEResult<()> {
        if (-2048..=2047).contains(&imm) {
            self.asm_prog.add_inst(AsmInst::Addi(rd, rs, imm));
        } else {
            // 正确做法：生成 li 伪指令，把展开工作留给 writer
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
        if (-2048..=2047).contains(&offset) {
            match op {
                "lw" => self.asm_prog.add_inst(AsmInst::Lw(reg, base, offset)),
                "sw" => self.asm_prog.add_inst(AsmInst::Sw(reg, base, offset)),
                "ld" => self.asm_prog.add_inst(AsmInst::Ld(reg, base, offset)),
                "sd" => self.asm_prog.add_inst(AsmInst::Sd(reg, base, offset)),
                _ => unreachable!(), // 假设 op 总是合法的
            }
        } else {
            // 正确做法：生成 li 伪指令加载偏移量，然后 add 到基地址
            let temp_reg = PhysicalReg::T6;
            self.asm_prog.add_inst(AsmInst::Li(temp_reg, offset as i64));
            self.asm_prog
                .add_inst(AsmInst::Add(temp_reg, base, temp_reg));
            match op {
                "lw" => self.asm_prog.add_inst(AsmInst::Lw(reg, temp_reg, 0)),
                "sw" => self.asm_prog.add_inst(AsmInst::Sw(reg, temp_reg, 0)),
                "ld" => self.asm_prog.add_inst(AsmInst::Ld(reg, temp_reg, 0)),
                "sd" => self.asm_prog.add_inst(AsmInst::Sd(reg, temp_reg, 0)),
                _ => unreachable!(), // 假设 op 总是合法的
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
        if (-2048..=2047).contains(&offset) {
            match op {
                "flw" => self.asm_prog.add_inst(AsmInst::Flw(reg, base, offset)),
                "fsw" => self.asm_prog.add_inst(AsmInst::Fsw(reg, base, offset)),
                _ => {
                    return Err(CompilerError::lower_error(format!(
                        "不支持的浮点内存操作: {}",
                        op
                    )));
                }
            }
        } else {
            let temp_reg = PhysicalReg::T6;
            self.asm_prog.add_inst(AsmInst::Li(temp_reg, offset as i64));
            self.asm_prog
                .add_inst(AsmInst::Add(temp_reg, base, temp_reg));
            match op {
                "flw" => self.asm_prog.add_inst(AsmInst::Flw(reg, temp_reg, 0)),
                "fsw" => self.asm_prog.add_inst(AsmInst::Fsw(reg, temp_reg, 0)),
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
            VRI::Addi(d, s, i) => self.emit_large_addi(p(*d)?, p(*s)?, *i)?,
            VRI::Addiw(d, s, i) => {
                if (-2048..=2047).contains(i) {
                    self.asm_prog.add_inst(AI::Addiw(p(*d)?, p(*s)?, *i));
                } else {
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
            VRI::Lw(d, base, off) => self.emit_large_offset_mem("lw", p(*d)?, p(*base)?, *off)?,
            VRI::Sw(s, base, off) => self.emit_large_offset_mem("sw", p(*s)?, p(*base)?, *off)?,
            VRI::Ld(d, base, off) => self.emit_large_offset_mem("ld", p(*d)?, p(*base)?, *off)?,
            VRI::Sd(s, base, off) => self.emit_large_offset_mem("sd", p(*s)?, p(*base)?, *off)?,
            VRI::Flw(d, base, off) => {
                self.emit_large_offset_fp_mem("flw", fp(*d)?, p(*base)?, *off)?
            }
            VRI::Fsw(s, base, off) => {
                self.emit_large_offset_fp_mem("fsw", fp(*s)?, p(*base)?, *off)?
            }

            // --- 浮点 (单精度) ---
            VRI::FaddS(d, s1, s2) => self
                .asm_prog
                .add_inst(AI::FaddS(fp(*d)?, fp(*s1)?, fp(*s2)?)),
            VRI::FsubS(d, s1, s2) => self
                .asm_prog
                .add_inst(AI::FsubS(fp(*d)?, fp(*s1)?, fp(*s2)?)),
            VRI::FmulS(d, s1, s2) => self
                .asm_prog
                .add_inst(AI::FmulS(fp(*d)?, fp(*s1)?, fp(*s2)?)),
            VRI::FdivS(d, s1, s2) => self
                .asm_prog
                .add_inst(AI::FdivS(fp(*d)?, fp(*s1)?, fp(*s2)?)),
            VRI::FeqS(d, s1, s2) => self.asm_prog.add_inst(AI::FeqS(p(*d)?, fp(*s1)?, fp(*s2)?)),
            VRI::FltS(d, s1, s2) => self.asm_prog.add_inst(AI::FltS(p(*d)?, fp(*s1)?, fp(*s2)?)),
            VRI::FleS(d, s1, s2) => self.asm_prog.add_inst(AI::FleS(p(*d)?, fp(*s1)?, fp(*s2)?)),

            // --- 转换与移动 ---
            VRI::SextW(d, s) => self.asm_prog.add_inst(AI::Addiw(p(*d)?, p(*s)?, 0)),
            VRI::FcvtSW(d, s) => self.asm_prog.add_inst(AI::FcvtSW(fp(*d)?, p(*s)?)),
            VRI::FcvtWS(d, s, mode) => {
                // 捕获 mode ---
                self.asm_prog.add_inst(AI::FcvtWS(p(*d)?, fp(*s)?, *mode)) // --- 传递 mode ---
            }
            VRI::Neg(d, s) => self
                .asm_prog
                .add_inst(AI::Sub(p(*d)?, PhysicalReg::Zero, p(*s)?)),
            VRI::FnegS(d, s) => self.asm_prog.add_inst(AI::FnegS(fp(*d)?, fp(*s)?)),
            VRI::Mv(d, s) => self.asm_prog.add_inst(AI::Mv(p(*d)?, p(*s)?)),
            VRI::FmvS(d, s) => self.asm_prog.add_inst(AI::FmvS(fp(*d)?, fp(*s)?)),
            VRI::FmvXW(d, s) => self.asm_prog.add_inst(AI::FmvXW(fp(*d)?, p(*s)?)),
            VRI::FmvWX(d, s) => self.asm_prog.add_inst(AI::FmvWX(p(*d)?, fp(*s)?)),
            VRI::Li(d, i) => self.asm_prog.add_inst(AI::Li(p(*d)?, *i)),
            VRI::La(d, label) => self.asm_prog.add_inst(AI::La(p(*d)?, label.0.clone())),
            VRI::Lga(d, label) => self.asm_prog.add_inst(AI::La(p(*d)?, label.0.clone())),

            // --- 调用 ---
            VRI::Call { func, .. } => self.asm_prog.add_inst(AI::Call(func.0.clone())),
            VRI::CallIndirect { func_ptr, .. } => {
                self.asm_prog
                    .add_inst(AI::Jalr(PhysicalReg::Ra, p(*func_ptr)?, 0))
            }

            // --- 应该已被消除的指令 ---
            VRI::StackAlloc { .. } => {
                return Err(CompilerError::lower_error(
                    "在 lower to RISC-V 阶段遇到了 StackAlloc 指令。这是一个编译器 bug。"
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
                self.asm_prog.add_inst(AI::Bne(
                    Self::slot_to_preg(*cond)?,
                    PhysicalReg::Zero,
                    then_target.to_string(),
                ));
                self.asm_prog.add_inst(AI::J(else_target.to_string()));
            }
            VRT::Ret { .. } => {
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
