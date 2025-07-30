use crate::{
    compiler_log,
    prelude::*,
    register_alloc::{
        liveness::LiveReg,
        target_info::{PhysicalReg, TargetInfo},
    },
    ssa,
    virtual_rv::ir::{VirtRvFunc, VirtRvInst, VirtRvProg, VirtRvTerm},
};
use std::collections::{HashMap, HashSet};

/// 在寄存器分配后运行的清理 Pass。
///
/// 此 Pass 的主要任务是移除由寄存器分配过程产生的冗余指令，
/// 最典型的就是 `mv t0, t0` 这样的身份移动指令。
#[derive(derive_new::new, Debug)]
pub struct PostAllocCleanupPass;

impl CompilerPass for PostAllocCleanupPass {
    fn name(&self) -> &'static str {
        "post-alloc-cleanup"
    }

    fn stage(&self) -> CompilerStage {
        // 它的阶段就是我们新定义的 VirtualAsmOpt
        CompilerStage::VirtualAsmOpt
    }

    fn run(&mut self, ctx: &mut CompilerContext) -> CEResult<()> {
        let stage = self.stage();
        compiler_log!(info, stage, "--- Running Post-Allocation Cleanup Pass ---");

        let vr_prog = ctx.virtual_rv_prog.as_mut().ok_or_else(|| {
            CompilerError::pipeline_error("Virtual RV program not found for cleanup pass.")
        })?;

        let target = TargetInfo::new();

        for func in vr_prog.funcs.values_mut() {
            if func.blocks.is_empty() {
                continue;
            }
            // 步骤 1: 移除身份移动指令
            Self::cleanup_identity_moves(func);
            // 步骤 2: 生成并插入函数序言和尾声
            Self::generate_prologue_epilogue(func, &target);
        }

        compiler_log!(info, stage, "--- Finished Post-Allocation Cleanup Pass ---");
        Ok(())
    }

    // 2. 完整替换 write_output 函数
    fn write_output(&self, ctx: &CompilerContext, writer: &mut dyn std::io::Write) -> CEResult<()> {
        let prog = ctx.virtual_rv_prog.as_ref().ok_or_else(|| {
            CompilerError::pipeline_error("Virtual RV program not found for writing output.")
        })?;

        // 辅助闭包，用于统一处理 I/O 错误
        let map_io_err = |e: std::io::Error| {
            CompilerError::virtual_rv_pass_error("Failed to write cleaned IR", e)
        };

        writeln!(writer, "; Final IR with Physical Registers (post-cleanup):")
            .map_err(map_io_err)?;

        // --- 打印全局变量 ---
        if !prog.globals.is_empty() {
            writeln!(writer, "\n=== Globals ===").map_err(map_io_err)?;
            let mut sorted_globals: Vec<_> = prog.globals.values().collect();
            sorted_globals.sort_by_key(|g| &g.label);

            for global in sorted_globals {
                let ssa_ctx_ref = ctx.ssa_context.as_ref().unwrap();
                let directive = match &global.init_data {
                    Some(ssa::ir::Value::Aggregate(vals)) if vals.is_empty() => {
                        let size = ssa_ctx_ref.get_type_size(global.ty);
                        format!(".space {}", size)
                    }
                    Some(init) => format!(".word {:?}", init),
                    None => {
                        let size = ssa_ctx_ref.get_type_size(global.ty);
                        format!(".space {}", size)
                    }
                };
                writeln!(writer, "{}: {}", global.label, directive).map_err(map_io_err)?;
            }
        }

        // --- 打印函数 ---
        if !prog.funcs.is_empty() {
            writeln!(writer, "\n=== Functions ===").map_err(map_io_err)?;
            let mut sorted_funcs: Vec<_> = prog.funcs.values().collect();
            sorted_funcs.sort_by_key(|f| &f.name);

            for (i, func) in sorted_funcs.iter().enumerate() {
                if i > 0 {
                    writeln!(writer).map_err(map_io_err)?;
                }
                // VirtRvFunc 已经实现了 Display，所以可以直接打印
                write!(writer, "{}", func).map_err(map_io_err)?;
            }
        }

        Ok(())
    }
}

impl PostAllocCleanupPass {
    /// 遍历函数，移除身份移动。
    fn cleanup_identity_moves(func: &mut VirtRvFunc) {
        for block in func.blocks.values_mut() {
            block.insts.retain(|inst| !Self::is_identity_move(inst));
        }
    }

    /// 生成能处理大立即数的栈指针调整指令
    fn emit_large_stack_adjust(
        instructions: &mut Vec<VirtRvInst>,
        sp: PhysicalReg,
        adjustment: i32,
    ) {
        if adjustment >= -2048 && adjustment <= 2047 {
            // 调整量在范围内，直接使用 addi
            instructions.push(VirtRvInst::Addi(sp.into(), sp.into(), adjustment));
        } else {
            // 调整量超出范围，使用 li + add
            let temp_reg = PhysicalReg::T6;
            instructions.push(VirtRvInst::Li(temp_reg.into(), adjustment as i64));
            instructions.push(VirtRvInst::Add(sp.into(), sp.into(), temp_reg.into()));
        }
    }

    /// 生成能处理大偏移量的内存访问指令
    fn emit_large_offset_store(
        instructions: &mut Vec<VirtRvInst>,
        reg: PhysicalReg,
        base: PhysicalReg,
        offset: i32,
    ) {
        if offset >= -2048 && offset <= 2047 {
            // ：应使用64位存储指令
            instructions.push(VirtRvInst::Sd(reg.into(), base.into(), offset));
        } else {
            let temp_reg = PhysicalReg::T6;
            instructions.push(VirtRvInst::Li(temp_reg.into(), offset as i64));
            instructions.push(VirtRvInst::Add(
                temp_reg.into(),
                base.into(),
                temp_reg.into(),
            ));
            // ：应使用64位存储指令
            instructions.push(VirtRvInst::Sd(reg.into(), temp_reg.into(), 0));
        }
    }

    fn emit_large_offset_load(
        instructions: &mut Vec<VirtRvInst>,
        reg: PhysicalReg,
        base: PhysicalReg,
        offset: i32,
    ) {
        if offset >= -2048 && offset <= 2047 {
            // ：应使用64位加载指令
            instructions.push(VirtRvInst::Ld(reg.into(), base.into(), offset));
        } else {
            let temp_reg = PhysicalReg::T6;
            instructions.push(VirtRvInst::Li(temp_reg.into(), offset as i64));
            instructions.push(VirtRvInst::Add(
                temp_reg.into(),
                base.into(),
                temp_reg.into(),
            ));
            // ：应使用64位加载指令
            instructions.push(VirtRvInst::Ld(reg.into(), temp_reg.into(), 0));
        }
    }

    /// 新增：生成能处理大偏移量的浮点存储指令
    fn emit_large_offset_float_store(
        instructions: &mut Vec<VirtRvInst>,
        reg: PhysicalReg,
        base: PhysicalReg,
        offset: i32,
    ) {
        if offset >= -2048 && offset <= 2047 {
            // 修复：使用 Fsw
            instructions.push(VirtRvInst::Fsw(reg.into(), base.into(), offset));
        } else {
            let temp_reg = PhysicalReg::T6;
            instructions.push(VirtRvInst::Li(temp_reg.into(), offset as i64));
            instructions.push(VirtRvInst::Add(
                temp_reg.into(),
                base.into(),
                temp_reg.into(),
            ));
            // 修复：使用 Fsw
            instructions.push(VirtRvInst::Fsw(reg.into(), temp_reg.into(), 0));
        }
    }

    /// 新增：生成能处理大偏移量的浮点加载指令
    fn emit_large_offset_float_load(
        instructions: &mut Vec<VirtRvInst>,
        reg: PhysicalReg,
        base: PhysicalReg,
        offset: i32,
    ) {
        if offset >= -2048 && offset <= 2047 {
            // 修复：使用 Flw
            instructions.push(VirtRvInst::Flw(reg.into(), base.into(), offset));
        } else {
            let temp_reg = PhysicalReg::T6;
            instructions.push(VirtRvInst::Li(temp_reg.into(), offset as i64));
            instructions.push(VirtRvInst::Add(
                temp_reg.into(),
                base.into(),
                temp_reg.into(),
            ));
            // 修复：使用 Flw
            instructions.push(VirtRvInst::Flw(reg.into(), temp_reg.into(), 0));
        }
    }

    /// 为函数生成序言和尾声。
    fn generate_prologue_epilogue(func: &mut VirtRvFunc, target: &TargetInfo) {
        // --- 1. 收集需要保存的寄存器 和 新增：计算传出参数所需的最大栈空间 ---
        let mut used_int_callee_saved = HashSet::new();
        let mut used_float_callee_saved = HashSet::new();
        let mut has_call = false;
        let mut max_outgoing_arg_stack_size = 0u32;

        for block in func.blocks.values() {
            let mut current_outgoing_size = 0;
            for inst in &block.insts {
                // 在遇到 call 指令时，重置当前调用所需的栈空间
                if let VirtRvInst::Call { .. } | VirtRvInst::CallIndirect { .. } = inst {
                    has_call = true;
                    max_outgoing_arg_stack_size =
                        max_outgoing_arg_stack_size.max(current_outgoing_size);
                    current_outgoing_size = 0; // Reset for next call
                }
                // 累加 sd/fsw 到 sp 的指令，计算传出参数大小
                // 修复：使用 Fsw
                if let VirtRvInst::Sd(_, base, _) | VirtRvInst::Fsw(_, base, _) = inst {
                    if base.0 == target.stack_pointer_reg as u32 {
                        current_outgoing_size += 8;
                    }
                }
                let (uses, defs) = crate::register_alloc::liveness::get_inst_use_def(inst, target);
                for reg in uses.into_iter().chain(defs) {
                    if let Some(preg) = reg.to_physical_reg() {
                        if target.callee_saved_general.contains(&preg) {
                            used_int_callee_saved.insert(preg);
                        } else if target.callee_saved_float.contains(&preg) {
                            used_float_callee_saved.insert(preg);
                        }
                    }
                }
            }
        }

        if has_call {
            used_int_callee_saved.insert(PhysicalReg::Ra);
        }

        let locals_size = func.layout.locals_total_size;
        // 关键：从正确的字段 `spill_area_size` 读取溢出区大小。
        let spill_size = func.layout.spill_area_size;

        let needs_stack_frame = !used_int_callee_saved.is_empty()
            || !used_float_callee_saved.is_empty()
            || locals_size > 0
            || spill_size > 0
            || max_outgoing_arg_stack_size > 0; // 新增条件

        if !needs_stack_frame {
            return;
        }

        used_int_callee_saved.insert(target.frame_pointer_reg);
        let mut int_regs_to_save: Vec<_> = used_int_callee_saved.into_iter().collect();
        int_regs_to_save.sort_unstable();
        let mut float_regs_to_save: Vec<_> = used_float_callee_saved.into_iter().collect();
        float_regs_to_save.sort_unstable();

        // --- 2. 计算最终栈帧布局 ---
        let saved_int_regs_size = (int_regs_to_save.len() * 8) as u32;
        let saved_float_regs_size = (float_regs_to_save.len() * 8) as u32;
        let saved_regs_total_size = saved_int_regs_size + saved_float_regs_size;

        // --- 修改开始: 在总栈大小中包含传出参数空间 ---
        let total_stack_size =
            (saved_regs_total_size + locals_size + spill_size + max_outgoing_arg_stack_size + 15)
                & !15;
        // --- 修改结束 ---
        func.layout.stack_size = total_stack_size;

        // --- 3. 修正局部变量和溢出槽的偏移量 ---
        // 局部变量和溢出槽需要向下移动，为保存寄存器的区域腾出空间。
        Self::patch_variable_offsets(func, target, saved_regs_total_size as i32);

        // --- 4. 生成序言 ---
        let mut prologue = Vec::new();
        let sp = target.stack_pointer_reg;
        let fp = target.frame_pointer_reg;
        Self::emit_large_stack_adjust(&mut prologue, sp, -(total_stack_size as i32));

        let mut saved_int_reg_offsets = HashMap::new();
        let mut saved_float_reg_offsets = HashMap::new();
        let mut current_offset = total_stack_size as i32;

        for &preg in &int_regs_to_save {
            current_offset -= 8;
            saved_int_reg_offsets.insert(preg, current_offset);
            Self::emit_large_offset_store(&mut prologue, preg, sp, current_offset);
        }
        for &preg in &float_regs_to_save {
            current_offset -= 8;
            saved_float_reg_offsets.insert(preg, current_offset);
            Self::emit_large_offset_float_store(&mut prologue, preg, sp, current_offset);
        }

        prologue.push(VirtRvInst::Addi(
            fp.into(),
            sp.into(),
            total_stack_size as i32,
        ));
        let entry_block = func.blocks.get_mut(&func.entry_block).unwrap();
        let original_insts = std::mem::take(&mut entry_block.insts);
        prologue.extend(original_insts);
        entry_block.insts = prologue;

        // --- 5. 生成尾声 ---
        for (_label, block) in &mut func.blocks {
            if let VirtRvTerm::Ret { .. } = &block.term {
                // 1. 改为非可变借用，因为我们不再修改它
                let mut epilogue_insts = Vec::new();

                // --- 2. 关键删除：移除这段逻辑 ---
                // translator.rs 和 rewriter.rs 已经保证了返回值在正确的物理寄存器中。
                // 这段代码现在是多余的，并且会错误地清除 Ret 指令中的值。
                /*
                if let Some(val_slot) = *int_val {
                    let ret_preg = target.return_val_reg;
                    if val_slot.0 != ret_preg as u32 {
                        epilogue_insts.push(VirtRvInst::Mv(ret_preg.into(), val_slot.into()));
                    }
                }
                if let Some(val_fslot) = *float_val {
                    let ret_preg = target.float_return_val_reg;
                    if val_fslot.to_physical_reg().map_or(false, |p| p != ret_preg) {
                        epilogue_insts.push(VirtRvInst::FmvS(ret_preg.into(), val_fslot.into()));
                    }
                }
                */

                for &preg in float_regs_to_save.iter().rev() {
                    let offset = saved_float_reg_offsets[&preg];
                    Self::emit_large_offset_float_load(&mut epilogue_insts, preg, sp, offset);
                }
                for &preg in int_regs_to_save.iter().rev() {
                    let offset = saved_int_reg_offsets[&preg];
                    Self::emit_large_offset_load(&mut epilogue_insts, preg, sp, offset);
                }

                Self::emit_large_stack_adjust(&mut epilogue_insts, sp, total_stack_size as i32);

                let term_pos = block.insts.len();
                block.insts.splice(term_pos..term_pos, epilogue_insts);

                // --- 3. 关键删除：不要清除 Ret 指令中的值 ---
                /*
                 *int_val = None;
                 *float_val = None;
                 */
            }
        }
    }

    fn patch_variable_offsets(func: &mut VirtRvFunc, target: &TargetInfo, adjustment: i32) {
        let fp_slot = crate::virtual_rv::ir::Slot(target.frame_pointer_reg as u32);

        for block in func.blocks.values_mut() {
            for inst in &mut block.insts {
                match inst {
                    // 局部变量的 addi 指令 (偏移量为负)
                    VirtRvInst::Addi(d, s, off) if *s == fp_slot && *off < 0 => {
                        *off -= adjustment;
                    }
                    // 溢出槽或局部变量的 ld/sd 指令 (偏移量为负)
                    VirtRvInst::Ld(_, base, off) if *base == fp_slot && *off < 0 => {
                        *off -= adjustment
                    }
                    VirtRvInst::Sd(_, base, off) if *base == fp_slot && *off < 0 => {
                        *off -= adjustment
                    }
                    // 修复：使用 Flw 和 Fsw
                    VirtRvInst::Flw(_, base, off) if *base == fp_slot && *off < 0 => {
                        *off -= adjustment
                    }
                    VirtRvInst::Fsw(_, base, off) if *base == fp_slot && *off < 0 => {
                        *off -= adjustment
                    }
                    // 其他指令，或偏移量为正的指令（传入参数），保持不变
                    _ => {}
                }
            }
        }
    }

    /// 判断一条指令是否是 `mv reg, reg` 或 `fmv.s freg, freg`。
    fn is_identity_move(inst: &VirtRvInst) -> bool {
        match inst {
            VirtRvInst::Mv(d, s) => d == s,
            // 修复：使用 FmvS
            VirtRvInst::FmvS(d, s) => d == s,
            _ => false,
        }
    }
}
impl crate::virtual_rv::ir::FSlot {
    fn to_physical_reg(self) -> Option<PhysicalReg> {
        if self.0 < 32 {
            let preg_val = self.0 + (PhysicalReg::Ft0 as u32);
            PhysicalReg::try_from(preg_val).ok()
        } else {
            None
        }
    }
}

impl LiveReg {
    fn to_physical_reg(self) -> Option<PhysicalReg> {
        match self {
            LiveReg::Int(s) => {
                if s.0 < 32 {
                    PhysicalReg::try_from(s.0).ok()
                } else {
                    None
                }
            }
            LiveReg::Float(fs) => fs.to_physical_reg(),
        }
    }
}
// 辅助转换
impl From<PhysicalReg> for crate::virtual_rv::ir::Slot {
    fn from(preg: PhysicalReg) -> Self {
        Self(preg as u32)
    }
}

impl From<PhysicalReg> for crate::virtual_rv::ir::FSlot {
    fn from(preg: PhysicalReg) -> Self {
        use crate::register_alloc::target_info::PhysicalReg::*;
        let preg_val = preg as u32;
        // 确保这是一个浮点寄存器
        assert!(
            preg_val >= Ft0 as u32,
            "Cannot convert a non-float physical register to FSlot"
        );
        // 将其值转换为相对于浮点寄存器组的 0-31 索引
        Self(preg_val - (Ft0 as u32))
    }
}
