//! 基于图着色的寄存器分配器。
//!
//! 此模块是寄存器分配过程的入口和总控制器。它协调以下几个子模块来完成任务：
//! 1. `target_info`: 提供目标架构（RISC-V）的寄存器信息和调用约定。
//! 2. `liveness`: 执行活跃性分析，计算每个程序点的活跃虚拟寄存器。
//! 3. `interference`: 根据活跃性分析结果构建干扰图。
//! 4. `color`: 实现分支限界图着色算法，找到最优分配方案。
//! 5. `rewriter`: 根据分配结果重写代码，用物理寄存器替换虚拟寄存器，并插入溢出代码。

pub mod color;
pub mod interference;
pub mod liveness;
pub mod rewriter;
pub mod target_info;

use crate::{
    compiler_log,
    pipeline::{CompilerContext, CompilerPass, CompilerStage},
    prelude::*,
    regalloc_log,
    virtual_rv::ir as vr,
};
use target_info::TargetInfo;

/// 基于图着色的寄存器分配编译遍 (Pass)。
#[derive(derive_new::new, Debug)]
pub struct RegisterAllocPass;

impl CompilerPass for RegisterAllocPass {
    fn name(&self) -> &'static str {
        "register-allocation"
    }

    fn stage(&self) -> CompilerStage {
        // 寄存器分配是生成最终汇编代码前的最后一步 IR 转换。
        CompilerStage::VirtualASM
    }

    /// 执行寄存器分配的核心逻辑。
    fn run(&mut self, ctx: &mut CompilerContext) -> CEResult<()> {
        let stage = self.stage();
        compiler_log!(info, stage, "--- Running Register Allocation Pass ---");

        let vr_prog = ctx.virtual_rv_prog.as_mut().ok_or_else(|| {
            CompilerError::pipeline_error("在寄存器分配阶段未找到 Virtual RV 程序。")
        })?;

        let target = TargetInfo::new();

        for func in vr_prog.funcs.values_mut() {
            if func.blocks.is_empty() {
                continue;
            }
            regalloc_log!(info, "Allocating registers for function '{}'", func.name);

            // --- 关键修复：参数虚拟化 ---
            // 在分配开始前，为函数参数生成从物理寄存器到虚拟寄存器的 Mv 指令。
            let mut initial_moves = Vec::new();
            let entry_block = func.blocks.get_mut(&func.entry_block).unwrap();

            // 处理整数参数
            for (i, &vreg) in func.args.iter().enumerate() {
                if let Some(&preg) = target.arg_regs.get(i) {
                    let phys_slot = vr::Slot(preg as u32);
                    initial_moves.push(vr::VirtRvInst::Mv(vreg, phys_slot));
                }
            }
            // 处理浮点参数
            for (i, &vreg) in func.fargs.iter().enumerate() {
                if let Some(&preg) = target.float_arg_regs.get(i) {
                    // 浮点寄存器需要特殊转换
                    let phys_fslot =
                        vr::FSlot(preg as u32 - (target_info::PhysicalReg::Ft0 as u32));
                    initial_moves.push(vr::VirtRvInst::FmvD(vreg, phys_fslot));
                }
            }
            // 将这些 Mv 指令插入到函数入口块的开头
            initial_moves.append(&mut entry_block.insts);
            entry_block.insts = initial_moves;

            // 为每个函数启动一个分配循环。
            'alloc: loop {
                // --- 步骤 1: 活跃性分析 ---
                let liveness = liveness::analyze(func, &target);

                // --- 步骤 2: 构建干扰图 ---
                let (interference_graph, _) = interference::build(func, &liveness, &target);

                // --- 步骤 3: 图着色 ---
                let (allocation, spills) =
                    color::colorize(&interference_graph, &func.spill_costs, &target);

                // --- 步骤 4: 处理着色结果 ---
                if spills.is_empty() {
                    regalloc_log!(
                        info,
                        "Allocation successful for '{}', applying final solution.",
                        func.name
                    );
                    rewriter::apply_allocation(func, &allocation);
                    break 'alloc;
                } else {
                    regalloc_log!(
                        warn,
                        "Spills occurred for '{}'. Rewriting IR and retrying.",
                        func.name
                    );
                    rewriter::rewrite_for_spill(func, &spills, &target);
                    continue 'alloc;
                }
            }
        }

        ctx.cur_stage = stage;
        compiler_log!(info, stage, "--- Finished Register Allocation Pass ---");
        Ok(())
    }

    /// 将分配了物理寄存器的最终汇编代码写入指定的输出流。
    fn write_output(&self, ctx: &CompilerContext, writer: &mut dyn std::io::Write) -> CEResult<()> {
        let prog = ctx
            .virtual_rv_prog
            .as_ref()
            .ok_or_else(|| CompilerError::pipeline_error("在写入输出时未找到 Virtual RV 程序。"))?;

        let map_io_err = |e: std::io::Error| {
            CompilerError::pipeline_error(format!("I/O error during write: {}", e))
        };

        writeln!(
            writer,
            "; Final IR with Physical Registers (pre-assembly emission):"
        )
        .map_err(map_io_err)?;

        // --- 1. 输出全局变量 (关键修复) ---
        if !prog.globals.is_empty() {
            writeln!(writer, "\n=== Globals ===").map_err(map_io_err)?;
            let mut sorted_globals: Vec<_> = prog.globals.values().collect();
            sorted_globals.sort_by_key(|g| &g.label);

            for global in sorted_globals {
                let ssa_ctx_ref = ctx.ssa_context.as_ref().unwrap();
                // 根据初始化数据生成不同的汇编伪指令
                let directive = match &global.init_data {
                    // 新增逻辑：如果初始化数据是空的聚合体，并且类型是数组，
                    // 那么我们应该将其视为 .space/.bss 分配。
                    Some(crate::ssa::ir::Value::Aggregate(vals)) if vals.is_empty() => {
                        let size = ssa_ctx_ref.get_type_size(global.ty);
                        format!(".space {}", size)
                    }
                    // 对于有具体初始化数据的，继续使用 .word
                    Some(init) => {
                        format!(".word {:?}", init)
                    }
                    // 对于完全没有初始化数据的，也使用 .space
                    None => {
                        let size = ssa_ctx_ref.get_type_size(global.ty);
                        format!(".space {}", size)
                    }
                };
                writeln!(writer, "{}: {}", global.label, directive).map_err(map_io_err)?;
            }
        }

        // --- 2. 输出函数 ---
        writeln!(writer, "\n=== Functions ===").map_err(map_io_err)?;
        let mut sorted_funcs: Vec<_> = prog.funcs.values().collect();
        sorted_funcs.sort_by_key(|f| &f.name);

        for (i, func) in sorted_funcs.iter().enumerate() {
            if i > 0 {
                writeln!(writer).map_err(map_io_err)?;
            }
            write!(writer, "{}", func).map_err(map_io_err)?;
        }

        Ok(())
    }
}
