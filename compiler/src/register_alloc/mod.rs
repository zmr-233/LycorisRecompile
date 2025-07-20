//! 基于图着色的寄存器分配器。
//!
//! 此模块是寄存器分配过程的入口和总控制器。它协调以下几个子模块来完成任务：
//! 1. `target_info`: 提供目标架构（RISC-V）的寄存器信息和调用约定。
//! 2. `liveness`: 执行活跃性分析，计算每个程序点的活跃虚拟寄存器。
//! 3. `interference`: 根据活跃性分析结果构建干扰图。
//! 4. `color`: 实现分支限界图着色算法，找到最优分配方案。
//! 5. `rewriter`: 根据分配结果重写代码，用物理寄存器替换虚拟寄存器，并插入溢出代码。

pub mod greedy;
pub mod interference;
pub mod live_interval;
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
        CompilerStage::VirtualAsmOpt
    }

    /// 执行寄存器分配的核心逻辑。
    fn run(&mut self, ctx: &mut CompilerContext) -> CEResult<()> {
        let stage = self.stage();
        compiler_log!(
            info,
            stage,
            "--- Running Register Allocation Pass (Greedy) ---"
        );

        let vr_prog = ctx.virtual_rv_prog.as_mut().ok_or_else(|| {
            CompilerError::pipeline_error("在寄存器分配阶段未找到 Virtual RV 程序。")
        })?;

        let target = TargetInfo::new();

        for func in vr_prog.funcs.values_mut() {
            if func.blocks.is_empty() {
                continue;
            }
            regalloc_log!(info, "Allocating registers for function '{}'", func.name);

            // --- 参数虚拟化 (保持不变) ---
            let mut initial_moves = Vec::new();
            let entry_block = func.blocks.get_mut(&func.entry_block).unwrap();
            for (i, &vreg) in func.args.iter().enumerate() {
                if let Some(&preg) = target.arg_regs.get(i) {
                    let phys_slot = vr::Slot(preg as u32);
                    initial_moves.push(vr::VirtRvInst::Mv(vreg, phys_slot));
                }
            }
            for (i, &vreg) in func.fargs.iter().enumerate() {
                if let Some(&preg) = target.float_arg_regs.get(i) {
                    let phys_fslot =
                        vr::FSlot(preg as u32 - (target_info::PhysicalReg::Ft0 as u32));
                    initial_moves.push(vr::VirtRvInst::FmvD(vreg, phys_fslot));
                }
            }
            let original_insts = std::mem::take(&mut entry_block.insts);
            initial_moves.extend(original_insts);
            entry_block.insts = initial_moves;

            // 彻底修复：增加一个循环计数器，作为打破无限循环的最终保障。
            let mut loop_count = 0;
            const MAX_ALLOC_ITERATIONS: u32 = 500; // 一个合理的上限，防止无限循环

                    'alloc: loop {
                loop_count += 1;
                if loop_count > MAX_ALLOC_ITERATIONS {
                    regalloc_log!(
                        error,
                        "Register allocator has iterated {} times for function '{}'. Forcing spill of all unhandled registers to break potential infinite loop.",
                        loop_count,
                        func.name
                    );

                    let liveness = liveness::analyze(func, &target);
                    let intervals = live_interval::analyze(func, &liveness, &target);
                    let mut hints = interference::analyze_optimization_hints(func);
                    let allocator = greedy::GreedyAllocator::new(
                        &target,
                        &intervals,
                        &func.spill_costs,
                        &mut hints,
                    );
                    let (_, unhandled) = allocator.run_with_splitting_support();

                    if !unhandled.is_empty() {
                        rewriter::rewrite_for_spill(func, &unhandled, &target);
                        
                        // 关键修复：重置循环计数器，给分配器一个全新的机会。
                        loop_count = 0; 
                        
                        continue 'alloc;
                    } else {
                        // 理论上，如果 unhandled 为空，我们应该已经成功了，
                        // 但为了安全起见，我们在这里应用最终分配并退出。
                        let (final_alloc, _) = greedy::GreedyAllocator::new(
                            &target,
                            &intervals,
                            &func.spill_costs,
                            &mut hints,
                        ).run_with_splitting_support();
                        rewriter::apply_allocation(func, &final_alloc);
                        break 'alloc;
                    }
                }

                // --- 步骤 1, 2, 3: 分析、构建区间、Greedy 分配 (保持不变) ---
                let liveness = liveness::analyze(func, &target);
                let intervals = live_interval::analyze(func, &liveness, &target);
                let mut hints = interference::analyze_optimization_hints(func);

                let allocator = greedy::GreedyAllocator::new(
                    &target,
                    &intervals,
                    &func.spill_costs,
                    &mut hints,
                );
                let (allocation, unhandled) = allocator.run_with_splitting_support();

                // --- 步骤 4: 决策：成功、分割还是溢出？ ---
                if unhandled.is_empty() {
                    regalloc_log!(info, "Allocation successful for '{}'.", func.name);
                    rewriter::apply_allocation(func, &allocation);
                    break 'alloc;
                }

                regalloc_log!(
                    warn,
                    "Allocation failed for {} intervals. Attempting to split and/or spill.",
                    unhandled.len()
                );

                let mut ir_modified_this_cycle = false;
                let mut regs_to_spill = Vec::new();

                // 阶段 4a: 尝试分割所有未处理的区间
                for reg in unhandled {
                    let interval = &intervals[&reg];
                    let total_length: u32 = interval.ranges.iter().map(|r| r.end - r.start).sum();
                    const MIN_SPLIT_LENGTH_THRESHOLD: u32 = 30;

                    if total_length < MIN_SPLIT_LENGTH_THRESHOLD {
                        regalloc_log!(
                            warn,
                            "Interval for {:?} is too short (len={}) to split further. Forcing spill.",
                            reg,
                            total_length
                        );
                        regs_to_spill.push(reg);
                        continue;
                    }

                    let success = if interval.ranges.len() > 1 {
                        rewriter::try_split_global_interval(func, reg, interval, &target)
                    } else {
                        rewriter::try_split_local_interval(func, reg, interval, &target)
                    };

                    if success {
                        ir_modified_this_cycle = true;
                    } else {
                        regs_to_spill.push(reg);
                    }
                }

                // 阶段 4b: 溢出所有无法分割或不值得分割的区间
                if !regs_to_spill.is_empty() {
                    regalloc_log!(
                        warn,
                        "Could not split (or chose not to split) {} intervals. Spilling them.",
                        regs_to_spill.len()
                    );
                    rewriter::rewrite_for_spill(func, &regs_to_spill, &target);
                    ir_modified_this_cycle = true;
                }

                // 阶段 4c: 决策是否重启循环
                if ir_modified_this_cycle {
                    regalloc_log!(
                        info,
                        "IR rewritten for splitting/spilling. Restarting allocation cycle."
                    );
                    continue 'alloc;
                } else {
                    panic!(
                        "Register allocator stuck: unhandled intervals exist but no rewrite occurred."
                    );
                }
            }
        }

        ctx.cur_stage = stage;
        compiler_log!(
            info,
            stage,
            "--- Finished Register Allocation Pass (Greedy) ---"
        );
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
