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
            instructions.push(VirtRvInst::Sw(reg.into(), base.into(), offset));
        } else {
            let temp_reg = PhysicalReg::T6;
            instructions.push(VirtRvInst::Li(temp_reg.into(), offset as i64));
            instructions.push(VirtRvInst::Add(
                temp_reg.into(),
                base.into(),
                temp_reg.into(),
            ));
            instructions.push(VirtRvInst::Sw(reg.into(), temp_reg.into(), 0));
        }
    }

    fn emit_large_offset_load(
        instructions: &mut Vec<VirtRvInst>,
        reg: PhysicalReg,
        base: PhysicalReg,
        offset: i32,
    ) {
        if offset >= -2048 && offset <= 2047 {
            instructions.push(VirtRvInst::Lw(reg.into(), base.into(), offset));
        } else {
            let temp_reg = PhysicalReg::T6;
            instructions.push(VirtRvInst::Li(temp_reg.into(), offset as i64));
            instructions.push(VirtRvInst::Add(
                temp_reg.into(),
                base.into(),
                temp_reg.into(),
            ));
            instructions.push(VirtRvInst::Lw(reg.into(), temp_reg.into(), 0));
        }
    }

    /// 为函数生成序言和尾声。
    fn generate_prologue_epilogue(func: &mut VirtRvFunc, target: &TargetInfo) {
        // --- 1. 计算最终栈帧布局 ---
        let mut used_callee_saved = HashSet::new();
        let mut has_call = false;
        for block in func.blocks.values() {
            for inst in &block.insts {
                if let VirtRvInst::Call { .. } = inst {
                    has_call = true;
                }
                let (uses, defs) = crate::register_alloc::liveness::get_inst_use_def(inst, target);
                for reg in uses.into_iter().chain(defs) {
                    if let LiveReg::Int(slot) = reg {
                        if slot.0 < 32 {
                            let preg = PhysicalReg::try_from(slot.0).unwrap();
                            if target.callee_saved_general.contains(&preg) {
                                used_callee_saved.insert(preg);
                            }
                        }
                    }
                }
            }
        }

        // 如果有函数调用，返回地址寄存器 `ra` 也需要保存。
        if has_call {
            used_callee_saved.insert(PhysicalReg::Ra);
        }

        // 如果使用了帧指针或有任何需要保存的寄存器，则必须保存旧的帧指针。
        if !used_callee_saved.is_empty() {
            used_callee_saved.insert(target.frame_pointer_reg);
        }

        let mut saved_regs: Vec<_> = used_callee_saved.into_iter().collect();
        saved_regs.sort_unstable(); // 确保确定性顺序

        let saved_regs_size = (saved_regs.len() * 8) as u32;
        let locals_size = func
            .layout
            .local_offsets
            .values()
            .map(|&v| v.abs() as u32)
            .max()
            .unwrap_or(0);
        let spill_size = func.layout.stack_size; // 来自溢出重写器

        let total_stack_size = (locals_size + spill_size + saved_regs_size + 15) & !15; // 16字节对齐
        func.layout.stack_size = total_stack_size;

        // --- 2. 生成序言 ---
        if total_stack_size > 0 {
            let mut prologue = Vec::new();
            let sp = target.stack_pointer_reg;
            let fp = target.frame_pointer_reg;

            // 修复：使用大立即数处理函数
            Self::emit_large_stack_adjust(&mut prologue, sp, -(total_stack_size as i32));

            let mut current_offset = total_stack_size as i32;
            for &reg in &saved_regs {
                current_offset -= 8;
                // 修复：使用大偏移量处理函数
                Self::emit_large_offset_store(&mut prologue, reg, sp, current_offset);
            }

            prologue.push(VirtRvInst::Mv(fp.into(), sp.into()));
            let entry_block = func.blocks.get_mut(&func.entry_block).unwrap();
            prologue.append(&mut entry_block.insts);
            entry_block.insts = prologue;
        }

        // --- 3. 生成尾声 ---
        if total_stack_size > 0 {
            let mut epilogues = HashMap::new();
            for (label, block) in &func.blocks {
                if let VirtRvTerm::Ret { .. } = &block.term {
                    let mut epilogue = Vec::new();
                    let sp = target.stack_pointer_reg;
                    let mut current_offset = total_stack_size as i32;

                    for &reg in &saved_regs {
                        current_offset -= 8;
                        Self::emit_large_offset_load(&mut epilogue, reg, sp, current_offset);
                    }
                    Self::emit_large_stack_adjust(&mut epilogue, sp, total_stack_size as i32);
                    epilogues.insert(*label, epilogue);
                }
            }

            for (label, mut epilogue_insts) in epilogues {
                let block = func.blocks.get_mut(&label).unwrap();
                let original_term = std::mem::replace(&mut block.term, VirtRvTerm::Unreachable);
                epilogue_insts.append(&mut block.insts);
                block.insts = epilogue_insts;
                block.term = original_term;
            }
        }
    }

    /// 判断一条指令是否是 `mv reg, reg` 或 `fmv.d freg, freg`。
    fn is_identity_move(inst: &VirtRvInst) -> bool {
        match inst {
            VirtRvInst::Mv(d, s) => d == s,
            VirtRvInst::FmvD(d, s) => d == s,
            _ => false,
        }
    }
}

// 辅助转换
impl From<PhysicalReg> for crate::virtual_rv::ir::Slot {
    fn from(preg: PhysicalReg) -> Self {
        Self(preg as u32)
    }
}
