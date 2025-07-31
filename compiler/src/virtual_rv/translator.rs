use super::ir as vr;
use crate::{
    prelude::*,
    ssa::ir::{self as ssa, Instruction, Op, TypeData, Value},
};
use std::collections::{HashMap, HashSet};

/// Helper to get successors from an SSA terminator.
fn get_successors(term: &ssa::Control) -> Vec<BlockRef> {
    match term {
        ssa::Control::Jump { target, .. } => vec![*target],
        ssa::Control::Branch {
            then_block,
            else_block,
            ..
        } => vec![*then_block, *else_block],
        ssa::Control::Select {
            targets, fallback, ..
        } => {
            let mut succs = targets.clone();
            succs.push(*fallback);
            succs
        }
        ssa::Control::Return { .. } | ssa::Control::Unreachable => vec![],
    }
}

/// Computes a Reverse Post-Order (RPO) traversal of the function's CFG.
/// This ensures that we translate blocks in an order where definitions are likely
/// to precede uses, which is crucial for our single-pass translation.
// FIX: Pass ssa_ctx to access global block storage
fn compute_rpo(func: &ssa::Function, ssa_ctx: &ssa::SSAContext) -> Vec<BlockRef> {
    let mut visited = HashSet::new();
    let mut post_order = Vec::new();

    // FIX: Pass ssa_ctx to inner function
    fn post_order_traverse(
        block_ref: BlockRef,
        ssa_ctx: &ssa::SSAContext,
        visited: &mut HashSet<BlockRef>,
        post_order: &mut Vec<BlockRef>,
    ) {
        visited.insert(block_ref);
        // FIX: Use ssa_ctx to get block data
        if let Some(block) = ssa_ctx.blocks.get(block_ref).and_then(|b| b.as_basic()) {
            if let Some(term) = &block.term {
                for succ in get_successors(term) {
                    if !visited.contains(&succ) {
                        // FIX: Pass ssa_ctx in recursive call
                        post_order_traverse(succ, ssa_ctx, visited, post_order);
                    }
                }
            }
        }
        post_order.push(block_ref);
    }

    // FIX: Check block_list instead of blocks
    if !func.block_list.is_empty() {
        post_order_traverse(func.entry, ssa_ctx, &mut visited, &mut post_order);
    }

    post_order.into_iter().rev().collect()
}

/// Top-level translator, responsible for converting an entire SSAContext to a VirtRvProg.
pub struct Translator<'a> {
    ssa_ctx: &'a ssa::SSAContext,
    next_block_label_id: u32, // 1. 在顶层 Translator 中添加一个全局计数器
}

/// Encapsulates all state and logic required to translate a single function.
struct FunctionTranslator<'a> {
    ssa_ctx: &'a ssa::SSAContext,
    ssa_func: &'a ssa::Function,
    vr_func: vr::VirtRvFunc,

    /// Maps SSA values to integer/pointer virtual registers.
    value_map: HashMap<Value, vr::Slot>,
    /// Maps SSA values to floating-point virtual registers.
    fvalue_map: HashMap<Value, vr::FSlot>,
    /// Maps SSA basic block references to virtual RV block labels.
    block_map: HashMap<BlockRef, vr::VirtRvBlockLabel>,

    /// The next available integer virtual register ID.
    next_slot: u32,
    /// The next available floating-point virtual register ID.
    next_fslot: u32,
    /// A mutable reference to the program-wide block label counter.
    next_block_label_id: &'a mut u32, // 2. 添加一个对全局计数器的可变引用
}

impl<'a> Translator<'a> {
    pub fn new(ssa_ctx: &'a ssa::SSAContext) -> Self {
        Self {
            ssa_ctx,
            next_block_label_id: 0, // 3. 初始化计数器
        }
    }

    /// Executes the full translation process.
    pub fn translate(mut self) -> CEResult<vr::VirtRvProg> {
        // 4. self 需要是可变的
        let mut vr_prog = vr::VirtRvProg::default();

        // 1. Translate global variables
        for (_, ssa_symbol) in &self.ssa_ctx.globals {
            let vr_global = vr::VirtRvGlobal {
                label: vr::VirtRvGlobalLabel(ssa_symbol.name.clone()),
                ty: ssa_symbol.ty,
                init_data: ssa_symbol.data.clone(),
            };
            vr_prog
                .globals
                .insert(vr::VirtRvGlobalLabel(ssa_symbol.name.clone()), vr_global);
        }

        // 2. Translate each function
        for (_, ssa_func) in &self.ssa_ctx.functions {
            // Only translate functions that have a body
            // FIX: Check block_list instead of blocks
            if !ssa_func.block_list.is_empty() {
                // 5. 将全局计数器的可变引用传递下去
                let mut func_translator =
                    FunctionTranslator::new(self.ssa_ctx, ssa_func, &mut self.next_block_label_id);
                let vr_func = func_translator.translate_function()?;
                vr_prog
                    .funcs
                    .insert(vr::VirtRvFuncLabel(ssa_func.name.clone()), vr_func);
            }
        }

        Ok(vr_prog)
    }
}

impl<'a> FunctionTranslator<'a> {
    fn new(
        ssa_ctx: &'a ssa::SSAContext,
        ssa_func: &'a ssa::Function,
        next_block_label_id: &'a mut u32, // 6. 更新 new 函数的签名
    ) -> Self {
        Self {
            ssa_ctx,
            ssa_func,
            vr_func: vr::VirtRvFunc {
                name: vr::VirtRvFuncLabel(ssa_func.name.clone()),
                args: Vec::new(),
                fargs: Vec::new(),
                entry_block: vr::VirtRvBlockLabel(0), // Temporary value
                blocks: HashMap::new(),
                slot_count: 0,
                fslot_count: 0,
                spill_costs: vr::SpillCosts::default(),
                // 初始化新的 layout 字段
                layout: vr::FuncLayout::default(),
            },
            value_map: HashMap::new(),
            fvalue_map: HashMap::new(),
            block_map: HashMap::new(),
            next_slot: 32,
            next_fslot: 32,
            next_block_label_id, // 7. 存储引用
        }
    }

    /// Translates a single function.
    fn translate_function(&mut self) -> CEResult<vr::VirtRvFunc> {
        // --- Phase 0: Initialization ---
        self.init_blocks_and_params()?;

        // --- Phase 1: Instruction Selection ---
        // We must iterate in Reverse Post-Order (RPO) to ensure that definitions
        // are translated before their uses, especially across basic blocks.
        // FIX: Pass ssa_ctx to compute_rpo
        let rpo = compute_rpo(self.ssa_func, self.ssa_ctx);
        for block_ref in rpo {
            // We need to clone the instruction list to work around the borrow checker,
            // as translate_instruction needs mutable access to self.
            // FIX: Get block from ssa_ctx
            let inst_list = self.ssa_ctx.blocks[block_ref]
                .as_basic()
                .unwrap()
                .inst
                .clone();

            // --- 修复借用检查器错误 ---
            // 1. 创建一个临时的 Vec 来收集新生成的指令。
            let mut new_insts = Vec::new();
            for inst_ref in inst_list {
                // 2. 将指令翻译到这个临时 Vec 中。
                //    `translate_instruction` 现在可以自由地可变借用 `self`。
                self.translate_instruction(inst_ref, &mut new_insts)?;
            }

            // 3. 循环结束后，获取对块中真实指令列表的可变引用，
            //    并将新指令追加进去。
            let vr_label = self.block_map[&block_ref];
            self.vr_func
                .blocks
                .get_mut(&vr_label)
                .unwrap()
                .insts
                .append(&mut new_insts);
        }

        // --- Phase 2: Terminator Translation & Phi Node Elimination ---
        // The order here is less critical, but using RPO is consistent.
        // FIX: Pass ssa_ctx to compute_rpo
        let rpo_for_term = compute_rpo(self.ssa_func, self.ssa_ctx);
        for block_ref in rpo_for_term {
            // We need to clone the terminator to avoid borrow checker issues.
            // FIX: Get block from ssa_ctx
            let term_opt = self.ssa_ctx.blocks[block_ref]
                .as_basic()
                .unwrap()
                .term
                .clone();
            if let Some(term) = term_opt {
                self.translate_terminator(block_ref, term)?;
            }
        }

        // --- Phase 3: Finalization ---
        self.vr_func.slot_count = self.next_slot;
        self.vr_func.fslot_count = self.next_fslot;

        Ok(self.vr_func.clone())
    }

    /// Phase 0: Pre-create all blocks and allocate virtual registers for all function/block parameters.
    fn init_blocks_and_params(&mut self) -> CEResult<()> {
        // Pre-create all virtual blocks
        // FIX: Iterate over block_list
        for &block_ref in &self.ssa_func.block_list {
            let vr_label = vr::VirtRvBlockLabel(*self.next_block_label_id);
            *self.next_block_label_id += 1;

            self.block_map.insert(block_ref, vr_label);
            self.vr_func.blocks.insert(
                vr_label,
                vr::VirtRvBlock {
                    label: vr_label,
                    insts: Vec::new(),
                    term: vr::VirtRvTerm::Unreachable, // Temporary terminator
                },
            );
        }
        self.vr_func.entry_block = self.block_map[&self.ssa_func.entry];

        // Allocate virtual registers for function parameters
        let func_ty_data = &self.ssa_ctx.types[self.ssa_func.ty];
        if let TypeData::Function { params, .. } = func_ty_data {
            let mut entry_insts = Vec::new();
            let fp_slot = vr::Slot(crate::register_alloc::target_info::PhysicalReg::S0 as u32);
            let mut int_arg_count = 0;
            let mut float_arg_count = 0;
            // 修复：引入一个统一的栈偏移量计数器
            let mut stack_arg_offset = 0;

            for (i, &param_ty) in params.iter().enumerate() {
                let ssa_val = Value::FnParam(self.ssa_func.id, i);

                if self.ssa_ctx.types[param_ty].is_float() {
                    let value_fslot = self.new_fslot();
                    self.fvalue_map.insert(ssa_val, value_fslot);

                    if float_arg_count < 8 {
                        let abi_arg_fslot = self.new_fslot();
                        self.vr_func.fargs.push(abi_arg_fslot);
                        entry_insts.push(vr::VirtRvInst::FmvS(value_fslot, abi_arg_fslot));
                    } else {
                        // 修复：使用统一的栈偏移量，并为下一个参数增加偏移
                        // 注意：根据ABI，参数在栈上的位置是从 0(s0), 8(s0) ... 开始的
                        entry_insts.push(vr::VirtRvInst::Flw(
                            value_fslot,
                            fp_slot,
                            stack_arg_offset,
                        ));
                        stack_arg_offset += 8; // RV64中每个栈槽占8字节
                    }
                    float_arg_count += 1;
                } else {
                    // Integer/Pointer
                    let value_slot = self.new_slot();
                    self.value_map.insert(ssa_val, value_slot);

                    if int_arg_count < 8 {
                        let abi_arg_slot = self.new_slot();
                        self.vr_func.args.push(abi_arg_slot);
                        entry_insts.push(vr::VirtRvInst::Mv(value_slot, abi_arg_slot));
                    } else {
                        // 修复：使用统一的栈偏移量，并为下一个参数增加偏移
                        entry_insts.push(vr::VirtRvInst::Ld(value_slot, fp_slot, stack_arg_offset));
                        stack_arg_offset += 8; // RV64中每个栈槽占8字节
                    }
                    int_arg_count += 1;
                }
            }
            // 将所有入口移动指令插入到入口块的开头。
            let entry_label = self.vr_func.entry_block;
            self.vr_func
                .blocks
                .get_mut(&entry_label)
                .unwrap()
                .insts
                .splice(0..0, entry_insts);
        }

        // 为所有块参数(Phi节点)分配虚拟寄存器
        // FIX: Iterate over block_list and get block from ssa_ctx
        for &block_ref in &self.ssa_func.block_list {
            if let Some(bb) = self.ssa_ctx.blocks[block_ref].as_basic() {
                for (i, &param_ty) in bb.params.iter().enumerate() {
                    let ssa_val = Value::BlockParam(block_ref, i);
                    if self.ssa_ctx.types[param_ty].is_float() {
                        let fslot = self.new_fslot();
                        self.fvalue_map.insert(ssa_val, fslot);
                    } else {
                        let slot = self.new_slot();
                        self.value_map.insert(ssa_val, slot);
                    }
                }
            }
        }
        Ok(())
    }

    /// Translates a single SSA instruction.
    fn translate_instruction(
        &mut self,
        inst_ref: InstRef,
        insts: &mut Vec<vr::VirtRvInst>,
    ) -> CEResult<()> {
        let inst = &self.ssa_func.instructions[inst_ref];
        match inst {
            Instruction::Op { ty, op, vals } => {
                self.translate_op_inst(*ty, *op, &vals.0, inst_ref, insts)?;
            }
            Instruction::Alloc { ty, .. } => {
                // ：将 SSA Alloc 转换为 VirtRv StackAlloc 占位符指令。
                let dest_slot = self.get_slot_for_inst_result(inst_ref, *ty)?.as_slot();
                let pointee_ty = self.ssa_ctx.get_pointee_type(*ty)?;
                let size = self.ssa_ctx.get_type_size(pointee_ty);
                // 简化的对齐策略：至少为4字节，最大为8字节。
                let align = size.min(8).max(4);
                insts.push(vr::VirtRvInst::StackAlloc {
                    dest: dest_slot,
                    size,
                    align,
                });
            }
            Instruction::GetElemPtr { ty, base, path } => {
                self.translate_gep(*ty, base, path, inst_ref, insts)?;
            }
            Instruction::Load { ty, ptr } => {
                let dest = self.get_slot_for_inst_result(inst_ref, *ty)?;
                let ptr_slot = self.materialize_int_operand(ptr, insts)?;
                if self.ssa_ctx.types[*ty].is_float() {
                    insts.push(vr::VirtRvInst::Flw(dest.as_fslot(), ptr_slot, 0));
                } else {
                    // 关键：根据类型大小选择 Lw 或 Ld
                    let size = self.ssa_ctx.get_type_size(*ty);
                    if size == 8 {
                        insts.push(vr::VirtRvInst::Ld(dest.as_slot(), ptr_slot, 0));
                    } else {
                        insts.push(vr::VirtRvInst::Lw(dest.as_slot(), ptr_slot, 0));
                    }
                }
            }
            Instruction::Store { ptr, val, .. } => {
                let ptr_slot = self.materialize_int_operand(ptr, insts)?;
                let val_ty = self.get_value_type(val)?;
                if self.ssa_ctx.types[val_ty].is_float() {
                    let val_fslot = self.materialize_float_operand(val, insts)?;
                    insts.push(vr::VirtRvInst::Fsw(val_fslot, ptr_slot, 0));
                } else {
                    let val_slot = self.materialize_int_operand(val, insts)?;
                    // 关键：根据类型大小选择 Sw 或 Sd
                    let size = self.ssa_ctx.get_type_size(val_ty);
                    if size == 8 {
                        insts.push(vr::VirtRvInst::Sd(val_slot, ptr_slot, 0));
                    } else {
                        insts.push(vr::VirtRvInst::Sw(val_slot, ptr_slot, 0));
                    }
                }
            }
            Instruction::CallDirect { ty, func, args } => {
                let func_name = &self.ssa_ctx.functions[*func].name;
                let func_label = vr::VirtRvFuncLabel(func_name.clone());
                self.translate_call(inst_ref, *ty, func_label, &args.0, insts)?;
            }
            Instruction::LoadSymbol { ty, symbol } => {
                let dest_slot = self.get_slot_for_inst_result(inst_ref, *ty)?.as_slot();
                let symbol_name = &self.ssa_ctx.globals[*symbol].name;
                insts.push(vr::VirtRvInst::La(
                    dest_slot,
                    vr::VirtRvGlobalLabel(symbol_name.clone()),
                ));
            }
            _ => {
                return Err(CompilerError::lower_error(format!(
                    "Unimplemented SSA instruction translation: {:?}",
                    inst
                )));
            }
        }
        Ok(())
    }

    /// Translates an Op instruction.
    fn translate_op_inst(
        &mut self,
        ty: TypeRef,
        op: Op,
        vals: &[Value],
        dest_inst: InstRef,
        insts: &mut Vec<vr::VirtRvInst>,
    ) -> CEResult<()> {
        let dest = self.get_slot_for_inst_result(dest_inst, ty)?;
        let is_word_op = ty == self.ssa_ctx.int32_ty;

        match op {
            Op::AddI => {
                let s1 = self.materialize_int_operand(&vals[0], insts)?;
                let s2 = self.materialize_int_operand(&vals[1], insts)?;
                let inst = if is_word_op {
                    vr::VirtRvInst::Addw(dest.as_slot(), s1, s2)
                } else {
                    vr::VirtRvInst::Add(dest.as_slot(), s1, s2)
                };
                insts.push(inst);
            }
            Op::SubI => {
                let s1 = self.materialize_int_operand(&vals[0], insts)?;
                let s2 = self.materialize_int_operand(&vals[1], insts)?;
                let inst = if is_word_op {
                    vr::VirtRvInst::Subw(dest.as_slot(), s1, s2)
                } else {
                    vr::VirtRvInst::Sub(dest.as_slot(), s1, s2)
                };
                insts.push(inst);
            }
            Op::MulI => {
                let s1 = self.materialize_int_operand(&vals[0], insts)?;
                let s2 = self.materialize_int_operand(&vals[1], insts)?;
                let inst = if is_word_op {
                    vr::VirtRvInst::Mulw(dest.as_slot(), s1, s2)
                } else {
                    vr::VirtRvInst::Mul(dest.as_slot(), s1, s2)
                };
                insts.push(inst);
            }
            Op::DivI => {
                let s1 = self.materialize_int_operand(&vals[0], insts)?;
                let s2 = self.materialize_int_operand(&vals[1], insts)?;
                let inst = if is_word_op {
                    vr::VirtRvInst::Divw(dest.as_slot(), s1, s2)
                } else {
                    vr::VirtRvInst::Div(dest.as_slot(), s1, s2)
                };
                insts.push(inst);
            }
            Op::RemI => {
                let s1 = self.materialize_int_operand(&vals[0], insts)?;
                let s2 = self.materialize_int_operand(&vals[1], insts)?;
                let inst = if is_word_op {
                    vr::VirtRvInst::Remw(dest.as_slot(), s1, s2)
                } else {
                    vr::VirtRvInst::Rem(dest.as_slot(), s1, s2)
                };
                insts.push(inst);
            }
            // --- 新增：实现移位指令的翻译 ---
            Op::Shl => {
                let s1 = self.materialize_int_operand(&vals[0], insts)?;
                let s2 = self.materialize_int_operand(&vals[1], insts)?;
                let inst = if is_word_op {
                    vr::VirtRvInst::Sllw(dest.as_slot(), s1, s2)
                } else {
                    vr::VirtRvInst::Sll(dest.as_slot(), s1, s2)
                };
                insts.push(inst);
            }
            Op::ShrI => {
                // Arithmetic Right Shift
                let s1 = self.materialize_int_operand(&vals[0], insts)?;
                let s2 = self.materialize_int_operand(&vals[1], insts)?;
                let inst = if is_word_op {
                    vr::VirtRvInst::Sraw(dest.as_slot(), s1, s2)
                } else {
                    vr::VirtRvInst::Sra(dest.as_slot(), s1, s2)
                };
                insts.push(inst);
            }
            Op::ShrU => {
                // Logical Right Shift
                let s1 = self.materialize_int_operand(&vals[0], insts)?;
                let s2 = self.materialize_int_operand(&vals[1], insts)?;
                let inst = if is_word_op {
                    vr::VirtRvInst::Srlw(dest.as_slot(), s1, s2)
                } else {
                    vr::VirtRvInst::Srl(dest.as_slot(), s1, s2)
                };
                insts.push(inst);
            }
            // ------------------------------------
            Op::AddF => {
                let s1 = self.materialize_float_operand(&vals[0], insts)?;
                let s2 = self.materialize_float_operand(&vals[1], insts)?;
                insts.push(vr::VirtRvInst::FaddS(dest.as_fslot(), s1, s2));
            }
            Op::SubF => {
                let s1 = self.materialize_float_operand(&vals[0], insts)?;
                let s2 = self.materialize_float_operand(&vals[1], insts)?;
                insts.push(vr::VirtRvInst::FsubS(dest.as_fslot(), s1, s2));
            }
            Op::MulF => {
                let s1 = self.materialize_float_operand(&vals[0], insts)?;
                let s2 = self.materialize_float_operand(&vals[1], insts)?;
                insts.push(vr::VirtRvInst::FmulS(dest.as_fslot(), s1, s2));
            }
            Op::DivF => {
                let s1 = self.materialize_float_operand(&vals[0], insts)?;
                let s2 = self.materialize_float_operand(&vals[1], insts)?;
                insts.push(vr::VirtRvInst::FdivS(dest.as_fslot(), s1, s2));
            }
            Op::Neg => {
                if self.ssa_ctx.types[ty].is_float() {
                    let s = self.materialize_float_operand(&vals[0], insts)?;
                    insts.push(vr::VirtRvInst::FnegS(dest.as_fslot(), s));
                } else {
                    let s = self.materialize_int_operand(&vals[0], insts)?;
                    insts.push(vr::VirtRvInst::Neg(dest.as_slot(), s));
                }
            }
            Op::EqI | Op::NeI | Op::LtI | Op::LeI | Op::GtI | Op::GeI => {
                let s1 = self.materialize_int_operand(&vals[0], insts)?;
                let s2 = self.materialize_int_operand(&vals[1], insts)?;
                let tmp = self.new_slot();
                let final_dest = dest.as_slot();
                match op {
                    Op::EqI => {
                        insts.push(vr::VirtRvInst::Sub(tmp, s1, s2));
                        insts.push(vr::VirtRvInst::Seqz(final_dest, tmp));
                    }
                    Op::NeI => {
                        insts.push(vr::VirtRvInst::Sub(tmp, s1, s2));
                        insts.push(vr::VirtRvInst::Snez(final_dest, tmp));
                    }
                    Op::LtI => insts.push(vr::VirtRvInst::Slt(final_dest, s1, s2)),
                    Op::LeI => {
                        insts.push(vr::VirtRvInst::Slt(tmp, s2, s1));
                        insts.push(vr::VirtRvInst::Xori(final_dest, tmp, 1));
                    }
                    Op::GtI => insts.push(vr::VirtRvInst::Slt(final_dest, s2, s1)),
                    Op::GeI => {
                        insts.push(vr::VirtRvInst::Slt(tmp, s1, s2));
                        insts.push(vr::VirtRvInst::Xori(final_dest, tmp, 1));
                    }
                    _ => unreachable!(),
                }
            }
            Op::EqF | Op::NeF | Op::LtF | Op::LeF | Op::GtF | Op::GeF => {
                let s1 = self.materialize_float_operand(&vals[0], insts)?;
                let s2 = self.materialize_float_operand(&vals[1], insts)?;
                let final_dest = dest.as_slot();
                match op {
                    Op::EqF => insts.push(vr::VirtRvInst::FeqS(final_dest, s1, s2)),
                    Op::LtF => insts.push(vr::VirtRvInst::FltS(final_dest, s1, s2)),
                    Op::LeF => insts.push(vr::VirtRvInst::FleS(final_dest, s1, s2)),
                    Op::NeF => {
                        let tmp = self.new_slot();
                        insts.push(vr::VirtRvInst::FeqS(tmp, s1, s2));
                        insts.push(vr::VirtRvInst::Seqz(final_dest, tmp));
                    }
                    Op::GtF => insts.push(vr::VirtRvInst::FltS(final_dest, s2, s1)),
                    Op::GeF => insts.push(vr::VirtRvInst::FleS(final_dest, s2, s1)),
                    _ => unreachable!(),
                }
            }
            Op::Bitcast => {
                let from_val = &vals[0];
                let from_ty = self.get_value_type(from_val)?;
                if self.ssa_ctx.types[from_ty].is_float() {
                    let s = self.materialize_float_operand(from_val, insts)?;
                    insts.push(vr::VirtRvInst::FmvWX(dest.as_slot(), s));
                } else if self.ssa_ctx.types[ty].is_float() {
                    let s = self.materialize_int_operand(from_val, insts)?;
                    insts.push(vr::VirtRvInst::FmvXW(dest.as_fslot(), s));
                } else {
                    let s = self.materialize_int_operand(from_val, insts)?;
                    insts.push(vr::VirtRvInst::Mv(dest.as_slot(), s));
                }
            }
            Op::I2D => {
                let s = self.materialize_int_operand(&vals[0], insts)?;
                insts.push(vr::VirtRvInst::FcvtSW(dest.as_fslot(), s));
            }
            Op::D2I(mode) => {
                // --- 关键修复：捕获 mode ---
                let s = self.materialize_float_operand(&vals[0], insts)?;
                // --- 关键修复：将 mode 传递给指令 ---
                insts.push(vr::VirtRvInst::FcvtWS(dest.as_slot(), s, mode));
            }
            _ => {
                return Err(CompilerError::lower_error(format!(
                    "Unimplemented Op translation: {:?}",
                    op
                )));
            }
        }
        Ok(())
    }

    /// Translates a GetElemPtr instruction.
    fn translate_gep(
        &mut self,
        ty: TypeRef,
        base: &Value,
        path: &[ssa::GepStep],
        dest_inst: InstRef,
        insts: &mut Vec<vr::VirtRvInst>,
    ) -> CEResult<()> {
        let mut current_addr = self.materialize_int_operand(base, insts)?;
        for step in path {
            match step {
                ssa::GepStep::Index { scale, idx } => {
                    let offset = self.new_slot();
                    let idx_slot = self.materialize_int_operand(idx, insts)?;
                    let scale_slot = self.new_slot();
                    insts.push(vr::VirtRvInst::Li(scale_slot, *scale as i64));
                    insts.push(vr::VirtRvInst::Mulw(offset, scale_slot, idx_slot));
                    let new_addr = self.new_slot();
                    insts.push(vr::VirtRvInst::Add(new_addr, current_addr, offset));
                    current_addr = new_addr;
                }
                ssa::GepStep::Field { offset } => {
                    let new_addr = self.new_slot();
                    insts.push(vr::VirtRvInst::Addi(new_addr, current_addr, *offset as i32));
                    current_addr = new_addr;
                }
                _ => {
                    return Err(CompilerError::lower_error(
                        "Unsupported GEP step".to_string(),
                    ));
                }
            }
        }
        let dest_slot = self.get_slot_for_inst_result(dest_inst, ty)?.as_slot();
        insts.push(vr::VirtRvInst::Mv(dest_slot, current_addr));
        Ok(())
    }

    fn translate_call(
        &mut self,
        inst_ref: InstRef,
        ty: TypeRef,
        func: vr::VirtRvFuncLabel,
        args: &[Value],
        insts: &mut Vec<vr::VirtRvInst>,
    ) -> CEResult<()> {
        // 1. 准备参数：将 SSA 参数值物化，并为调用接口创建临时寄存器。
        let (arg_slots, farg_slots) = self.prepare_call_args(args, insts)?;

        // 2. 准备返回值目标：为调用创建一个临时的返回寄存器。
        let temp_dest = if self.ssa_ctx.types[ty].is_unit() {
            vr::CallDest::None
        } else if self.ssa_ctx.types[ty].is_float() {
            vr::CallDest::Float(self.new_fslot())
        } else {
            vr::CallDest::Int(self.new_slot())
        };

        // 3. 生成 Call 指令，它使用我们准备好的临时寄存器。
        insts.push(vr::VirtRvInst::Call {
            dest: temp_dest,
            func,
            args: arg_slots,
            fargs: farg_slots,
        });

        // 4. 处理返回值：将结果从临时返回寄存器移动到最终的目标寄存器。
        if !self.ssa_ctx.types[ty].is_unit() {
            let final_dest_reg = self.get_slot_for_inst_result(inst_ref, ty)?;
            match temp_dest {
                vr::CallDest::Int(temp_slot) => {
                    insts.push(vr::VirtRvInst::Mv(final_dest_reg.as_slot(), temp_slot));
                }
                vr::CallDest::Float(temp_fslot) => {
                    // 我们现在直接将返回的单精度浮点值移动到最终目标寄存器。
                    insts.push(vr::VirtRvInst::FmvS(final_dest_reg.as_fslot(), temp_fslot));
                }
                vr::CallDest::None => {}
            }
        }
        Ok(())
    }

    /// Translates a terminator instruction and handles Phi nodes.
    fn translate_terminator(
        &mut self,
        current_block_ref: BlockRef,
        term: ssa::Control,
    ) -> CEResult<()> {
        // First, handle Phi nodes for all successors. This places the required `Mv`
        // instructions at the end of the current (predecessor) block.
        match &term {
            ssa::Control::Jump { target, args } => {
                self.handle_phi_nodes(current_block_ref, *target, &args.0)?;
            }
            ssa::Control::Branch {
                then_block,
                then_args,
                else_block,
                else_args,
                ..
            } => {
                self.handle_phi_nodes(current_block_ref, *then_block, &then_args.0)?;
                self.handle_phi_nodes(current_block_ref, *else_block, &else_args.0)?;
            }
            _ => {} // Return and Unreachable have no successors with args.
        }

        // Now, generate the terminator. Any instructions needed to materialize operands
        // (like constants) will be placed in a temporary vector to avoid borrow checker issues.
        let mut temp_insts = Vec::new();
        let vr_term = match term {
            ssa::Control::Jump { target, .. } => vr::VirtRvTerm::J(self.block_map[&target]),
            ssa::Control::Branch {
                cond,
                then_block,
                else_block,
                ..
            } => {
                let cond_slot = self.materialize_int_operand(&cond, &mut temp_insts)?;
                vr::VirtRvTerm::Branch {
                    cond: cond_slot,
                    then_target: self.block_map[&then_block],
                    else_target: self.block_map[&else_block],
                }
            }
            ssa::Control::Return { val } => {
                let (int_val, float_val) = if let Some(v) = val {
                    let ty = self.get_value_type(&v)?;
                    if self.ssa_ctx.types[ty].is_float() {
                        // --- 为浮点返回值引入显式移动 ---
                        // 1. 物化原始的返回值，它具有较长的生命周期。
                        let src_fslot = self.materialize_float_operand(&v, &mut temp_insts)?;
                        // 2. 创建一个新的、生命周期极短的虚拟寄存器，专门用于 ret 指令。
                        let ret_fslot = self.new_fslot();
                        // 3. 在返回前，插入一个 mv 指令。
                        temp_insts.push(vr::VirtRvInst::FmvS(ret_fslot, src_fslot));
                        (None, Some(ret_fslot))
                    } else {
                        // --- 关键修复：为整数返回值引入显式移动 ---
                        // 1. 物化原始的返回值，它具有较长的生命周期。
                        let src_slot = self.materialize_int_operand(&v, &mut temp_insts)?;
                        // 2. 创建一个新的、生命周期极短的虚拟寄存器，专门用于 ret 指令。
                        let ret_slot = self.new_slot();
                        // 3. 在返回前，插入一个 mv 指令。
                        temp_insts.push(vr::VirtRvInst::Mv(ret_slot, src_slot));
                        (Some(ret_slot), None)
                    }
                } else {
                    (None, None)
                };
                vr::VirtRvTerm::Ret { int_val, float_val }
            }
            ssa::Control::Unreachable => vr::VirtRvTerm::Unreachable,
            _ => {
                return Err(CompilerError::lower_error(format!(
                    "Unimplemented terminator translation: {:?}",
                    term
                )));
            }
        };

        // Finally, get a mutable reference to the block and apply the changes.
        let current_vr_label = self.block_map[&current_block_ref];
        let current_block = self.vr_func.blocks.get_mut(&current_vr_label).unwrap();

        // Append the instructions generated during operand materialization.
        current_block.insts.append(&mut temp_insts);

        // Set the final terminator for the block.
        current_block.term = vr_term;

        Ok(())
    }

    fn handle_phi_nodes(
        &mut self,
        predecessor_ref: BlockRef,
        successor_ref: BlockRef,
        args: &[Value],
    ) -> CEResult<()> {
        // 如果没有参数需要传递，直接返回。
        if args.is_empty() {
            return Ok(());
        }

        // FIX: Get block from ssa_ctx
        let successor_block_data = self.ssa_ctx.blocks[successor_ref].as_basic().unwrap();
        let predecessor_vr_label = self.block_map[&predecessor_ref];

        // 创建一个临时的指令列表，以避免在循环中可变地借用 self。
        let mut insts_to_insert = Vec::new();

        // 对每个传入的参数（Phi 节点的源）...
        for (i, ssa_phi_src) in args.iter().enumerate() {
            // 确定 Phi 节点的目标虚拟寄存器。
            let ssa_phi_dest = Value::BlockParam(successor_ref, i);
            let param_ty = successor_block_data.params[i];

            if self.ssa_ctx.types[param_ty].is_float() {
                // 处理浮点值
                let dest_fslot = self.fvalue_map.get(&ssa_phi_dest).copied().ok_or_else(|| {
                    CompilerError::lower_error(format!(
                        "Destination fslot not found for phi {:?}",
                        ssa_phi_dest
                    ))
                })?;
                // 将源 SSA 值物化为一个虚拟寄存器
                let src_fslot =
                    self.materialize_float_operand(ssa_phi_src, &mut insts_to_insert)?;

                // 生成一个 `fmv.s` 指令，除非源和目标是同一个寄存器。
                if dest_fslot != src_fslot {
                    insts_to_insert.push(vr::VirtRvInst::FmvS(dest_fslot, src_fslot));
                }
            } else {
                // 处理整数/指针值
                let dest_slot = self.value_map.get(&ssa_phi_dest).copied().ok_or_else(|| {
                    CompilerError::lower_error(format!(
                        "Destination slot not found for phi {:?}",
                        ssa_phi_dest
                    ))
                })?;
                // 将源 SSA 值物化为一个虚拟寄存器
                let src_slot = self.materialize_int_operand(ssa_phi_src, &mut insts_to_insert)?;

                // 生成一个 `mv` 指令，除非源和目标是同一个寄存器。
                if dest_slot != src_slot {
                    insts_to_insert.push(vr::VirtRvInst::Mv(dest_slot, src_slot));
                }
            }
        }

        // 将所有新生成的 `mv` 指令追加到前驱块的末尾（在终结符之前）。
        self.vr_func
            .blocks
            .get_mut(&predecessor_vr_label)
            .unwrap()
            .insts
            .append(&mut insts_to_insert);

        Ok(())
    }

    // --- 辅助函数 ---

    fn new_slot(&mut self) -> vr::Slot {
        let s = vr::Slot(self.next_slot);
        self.next_slot += 1;
        s
    }
    fn new_fslot(&mut self) -> vr::FSlot {
        let s = vr::FSlot(self.next_fslot);
        self.next_fslot += 1;
        s
    }

    fn get_slot_for_val(&mut self, val: &Value) -> CEResult<vr::Slot> {
        self.value_map.get(val).copied().ok_or_else(|| {
            CompilerError::lower_error(format!(
                "Virtual register not found for SSA value {:?}",
                val
            ))
        })
    }

    fn get_fslot_for_val(&mut self, val: &Value) -> CEResult<vr::FSlot> {
        self.fvalue_map.get(val).copied().ok_or_else(|| {
            CompilerError::lower_error(format!(
                "Floating-point virtual register not found for SSA value {:?}",
                val
            ))
        })
    }

    fn materialize_int_operand(
        &mut self,
        val: &Value,
        insts: &mut Vec<vr::VirtRvInst>,
    ) -> CEResult<vr::Slot> {
        match val {
            Value::Int32(i) => {
                let s = self.new_slot();
                insts.push(vr::VirtRvInst::Li(s, *i as i64));
                Ok(s)
            }
            Value::Bool(b) => {
                let s = self.new_slot();
                insts.push(vr::VirtRvInst::Li(s, *b as i64));
                Ok(s)
            }
            _ => self.get_slot_for_val(val),
        }
    }

    fn materialize_float_operand(
        &mut self,
        val: &Value,
        insts: &mut Vec<vr::VirtRvInst>,
    ) -> CEResult<vr::FSlot> {
        match val {
            Value::Float32(f) => {
                // 1. 将 32 位浮点数的位模式加载到一个整数寄存器中。
                let temp_slot = self.new_slot();
                insts.push(vr::VirtRvInst::Li(temp_slot, f.to_bits() as i64));

                // 2. 将这些位从整数寄存器移动到一个浮点寄存器。
                //    这个寄存器现在持有单精度浮点值的位模式。
                let final_fslot = self.new_fslot();
                insts.push(vr::VirtRvInst::FmvXW(final_fslot, temp_slot));

                // 3. 移除到双精度的转换，直接使用单精度值。
                Ok(final_fslot)
            }
            _ => self.get_fslot_for_val(val),
        }
    }

    fn get_slot_for_inst_result(&mut self, inst_ref: InstRef, ty: TypeRef) -> CEResult<Reg> {
        let val = Value::InstValue(inst_ref);

        // 关键修改：在这里传递溢出成本
        let cost = self
            .ssa_func
            .spill_costs
            .get(inst_ref)
            .copied()
            .unwrap_or(0);

        if self.ssa_ctx.types[ty].is_float() {
            let fslot = self.new_fslot();
            self.fvalue_map.insert(val, fslot);
            if cost > 0 {
                self.vr_func.spill_costs.float_costs.insert(fslot, cost);
            }
            Ok(Reg::F(fslot))
        } else {
            let slot = self.new_slot();
            self.value_map.insert(val, slot);
            if cost > 0 {
                self.vr_func.spill_costs.int_costs.insert(slot, cost);
            }
            Ok(Reg::I(slot))
        }
    }

    fn translate_args(
        &mut self,
        args: &[Value],
        insts: &mut Vec<vr::VirtRvInst>,
    ) -> CEResult<(Vec<vr::Slot>, Vec<vr::FSlot>)> {
        let mut arg_slots = Vec::new();
        let mut farg_slots = Vec::new();
        for arg in args {
            let ty = self.get_value_type(arg)?;
            if self.ssa_ctx.types[ty].is_float() {
                farg_slots.push(self.materialize_float_operand(arg, insts)?);
            } else {
                arg_slots.push(self.materialize_int_operand(arg, insts)?);
            }
        }
        Ok((arg_slots, farg_slots))
    }
    /// 新增：为函数调用准备参数，返回用于 Call 指令的临时寄存器列表。
    /// 这个函数会生成必要的 `mv` 和 `sd`/`fsd` 指令。
    fn prepare_call_args(
        &mut self,
        args: &[Value],
        insts: &mut Vec<vr::VirtRvInst>,
    ) -> CEResult<(Vec<vr::Slot>, Vec<vr::FSlot>)> {
        let mut call_reg_args = Vec::new();
        let mut call_freg_args = Vec::new();
        let mut int_arg_count = 0;
        let mut float_arg_count = 0;
        // 修复：引入一个统一的栈偏移量计数器 (以字节为单位)
        let mut stack_arg_offset = 0;
        let sp_slot = vr::Slot(crate::register_alloc::target_info::PhysicalReg::Sp as u32);

        for arg in args {
            let ty = self.get_value_type(arg)?;
            if self.ssa_ctx.types[ty].is_float() {
                let src_fslot = self.materialize_float_operand(arg, insts)?;
                if float_arg_count < 8 {
                    // 参数通过寄存器传递
                    let temp_fslot = self.new_fslot();
                    insts.push(vr::VirtRvInst::FmvS(temp_fslot, src_fslot));
                    call_freg_args.push(temp_fslot);
                } else {
                    // 参数通过栈传递
                    // 修复：使用统一的偏移量，并为下一个参数增加偏移
                    insts.push(vr::VirtRvInst::Fsw(src_fslot, sp_slot, stack_arg_offset));
                    stack_arg_offset += 8; // 在 RV64 中，每个栈槽占8字节
                }
                float_arg_count += 1;
            } else {
                let src_slot = self.materialize_int_operand(arg, insts)?;
                if int_arg_count < 8 {
                    // 参数通过寄存器传递
                    let temp_slot = self.new_slot();
                    insts.push(vr::VirtRvInst::Mv(temp_slot, src_slot));
                    call_reg_args.push(temp_slot);
                } else {
                    // 参数通过栈传递
                    // 修复：使用统一的偏移量，并为下一个参数增加偏移
                    insts.push(vr::VirtRvInst::Sd(src_slot, sp_slot, stack_arg_offset));
                    stack_arg_offset += 8; // 在 RV64 中，每个栈槽占8字节
                }
                int_arg_count += 1;
            }
        }
        Ok((call_reg_args, call_freg_args))
    }
    fn translate_args_with_stack_passing(
        &mut self,
        args: &[Value],
        insts: &mut Vec<vr::VirtRvInst>,
    ) -> CEResult<(Vec<vr::Slot>, Vec<vr::FSlot>)> {
        let mut register_args = Vec::new();
        let mut fregister_args = Vec::new();
        let mut int_arg_count = 0;
        let mut float_arg_count = 0;
        let sp_slot = vr::Slot(crate::register_alloc::target_info::PhysicalReg::Sp as u32);

        for arg in args {
            let ty = self.get_value_type(arg)?;
            if self.ssa_ctx.types[ty].is_float() {
                let farg_slot = self.materialize_float_operand(arg, insts)?;
                if float_arg_count < 8 {
                    fregister_args.push(farg_slot);
                } else {
                    // 第9个及以后的浮点参数，存入栈中
                    // 注意：偏移量是相对于当前 sp 的
                    let stack_offset = ((float_arg_count - 8) * 8) as i32;
                    // 修复：使用 Fsw (Store Word) 而不是 Fsd (Store Double)
                    insts.push(vr::VirtRvInst::Fsw(farg_slot, sp_slot, stack_offset));
                }
                float_arg_count += 1;
            } else {
                let arg_slot = self.materialize_int_operand(arg, insts)?;
                if int_arg_count < 8 {
                    register_args.push(arg_slot);
                } else {
                    // 第9个及以后的整数/指针参数，存入栈中
                    let stack_offset = ((int_arg_count - 8) * 8) as i32;
                    insts.push(vr::VirtRvInst::Sd(arg_slot, sp_slot, stack_offset));
                }
                int_arg_count += 1;
            }
        }
        Ok((register_args, fregister_args))
    }

    fn get_call_dest(&mut self, inst_ref: InstRef, ty: TypeRef) -> CEResult<vr::CallDest> {
        if self.ssa_ctx.types[ty].is_unit() {
            Ok(vr::CallDest::None)
        } else {
            let reg = self.get_slot_for_inst_result(inst_ref, ty)?;
            if self.ssa_ctx.types[ty].is_float() {
                Ok(vr::CallDest::Float(reg.as_fslot()))
            } else {
                Ok(vr::CallDest::Int(reg.as_slot()))
            }
        }
    }

    fn get_value_type(&self, val: &Value) -> CEResult<TypeRef> {
        match val {
            Value::Int32(_) => Ok(self.ssa_ctx.int32_ty),
            Value::Float32(_) => Ok(self.ssa_ctx.f32_ty),
            Value::Bool(_) => Ok(self.ssa_ctx.bool_ty),
            Value::Unit => Ok(self.ssa_ctx.unit_ty),
            Value::InstValue(inst_ref) => self.ssa_func.instructions[*inst_ref]
                .result_type()
                .ok_or_else(|| {
                    CompilerError::lower_error("Instruction produces no value".to_string())
                }),
            Value::FnParam(_, idx) => Ok(self.ssa_ctx.types[self.ssa_func.ty]
                .as_function()
                .unwrap()
                .0[*idx]),
            Value::BlockParam(block_ref, idx) => {
                // FIX: Get block from ssa_ctx
                Ok(self.ssa_ctx.blocks[*block_ref].as_basic().unwrap().params[*idx])
            }
            Value::Symbol(symbol_ref) => Ok(self.ssa_ctx.globals[*symbol_ref].ty),
            _ => Err(CompilerError::lower_error(format!(
                "Could not determine type for value: {:?}",
                val
            ))),
        }
    }
}

/// Helper enum to handle both Slot and FSlot uniformly.
#[derive(Debug, Clone, Copy)]
enum Reg {
    I(vr::Slot),
    F(vr::FSlot),
}
impl Reg {
    fn as_slot(self) -> vr::Slot {
        if let Reg::I(s) = self {
            s
        } else {
            panic!("Expected a Slot, but got FSlot")
        }
    }
    fn as_fslot(self) -> vr::FSlot {
        if let Reg::F(s) = self {
            s
        } else {
            panic!("Expected an FSlot, but got Slot")
        }
    }
}
