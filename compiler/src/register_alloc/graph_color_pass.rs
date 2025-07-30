use crate::{
    compiler_log,
    pipeline::{CompilerContext, CompilerPass, CompilerStage},
    prelude::*,
    register_alloc::{
        graph_color,
        live_interval::LiveIntervals,
        liveness::{LiveReg, LivenessAnalysis},
        target_info::{PhysicalReg, TargetInfo},
    },
    virtual_rv::ir::{CallDest, FSlot, Slot, VirtRvFunc, VirtRvInst, VirtRvTerm},
};
use std::collections::{HashMap, HashSet};
use std::io::Write;

#[derive(derive_new::new, Debug)]
pub struct GraphColorAllocPass;

impl CompilerPass for GraphColorAllocPass {
    fn name(&self) -> &'static str {
        "graph-coloring-register-allocator"
    }

    fn stage(&self) -> CompilerStage {
        CompilerStage::VirtualAsmOpt
    }

    /// 对整个程序执行寄存器分配。
    fn run(&mut self, ctx: &mut CompilerContext) -> CEResult<()> {
        let stage = self.stage();
        compiler_log!(
            info,
            stage,
            "--- Running Graph Coloring Register Allocator ---"
        );

        let prog = ctx.virtual_rv_prog.as_mut().ok_or_else(|| {
            CompilerError::pipeline_error("在寄存器分配阶段未找到 Virtual RV 程序。")
        })?;

        let target_info = TargetInfo::new();

        for func in prog.funcs.values_mut() {
            // 只为有函数体的函数分配寄存器
            if func.blocks.is_empty() {
                continue;
            }
            compiler_log!(
                trace,
                stage,
                "Allocating registers for function '{}'",
                func.name
            );
            self.run_on_function(func, &target_info, stage)?;
        }

        ctx.cur_stage = stage;
        compiler_log!(
            info,
            stage,
            "--- Finished Graph Coloring Register Allocator ---"
        );
        Ok(())
    }

    /// 将分配后的代码写入输出流，用于调试。
    fn write_output(&self, ctx: &CompilerContext, writer: &mut dyn Write) -> CEResult<()> {
        let prog = ctx
            .virtual_rv_prog
            .as_ref()
            .ok_or_else(|| CompilerError::pipeline_error("在写入输出时未找到 Virtual RV 程序。"))?;

        let map_io_err =
            |e: std::io::Error| CompilerError::io_error("Failed to write allocation output", e);

        writeln!(writer, "--- Code After Register Allocation ---").map_err(map_io_err)?;

        let mut sorted_funcs: Vec<_> = prog.funcs.values().collect();
        sorted_funcs.sort_by_key(|f| &f.name);

        for (i, func) in sorted_funcs.iter().enumerate() {
            if i > 0 {
                writeln!(writer).map_err(map_io_err)?;
            }
            writeln!(writer, "fn {} {{", func.name).map_err(map_io_err)?;

            let mut sorted_blocks: Vec<_> = func.blocks.values().collect();
            sorted_blocks.sort_by_key(|b| b.label);

            for block in sorted_blocks {
                writeln!(writer, "{}:", block.label).map_err(map_io_err)?;
                for inst in &block.insts {
                    writeln!(writer, "    {}", inst).map_err(map_io_err)?;
                }
                writeln!(writer, "    {}", block.term).map_err(map_io_err)?;
            }
            writeln!(writer, "}}").map_err(map_io_err)?;
        }

        Ok(())
    }
}

impl GraphColorAllocPass {
    /// 对单个函数运行完整的 IRC 算法。
    fn run_on_function(
        &self,
        func: &mut VirtRvFunc,
        target_info: &TargetInfo,
        stage: CompilerStage,
    ) -> CEResult<()> {
        let mut iteration = 0;
        let func_name = func.name.clone();

        loop {
            iteration += 1;
            if iteration > 20 {
                return Err(CompilerError::register_alloc_error(format!(
                    "寄存器分配在函数 '{}' 上未能收敛。",
                    func_name
                )));
            }

            let liveness = LivenessAnalysis::compute(func);
            let live_intervals = LiveIntervals::compute(func, &liveness);

            let mut precolored_map = HashMap::new();

            // 1. 为函数的入口参数预着色
            for (i, &arg_slot) in func.args.iter().enumerate() {
                if let Some(&preg) = target_info.arg_regs.get(i) {
                    precolored_map.insert(LiveReg::from(arg_slot), preg);
                }
            }
            for (i, &farg_slot) in func.fargs.iter().enumerate() {
                if let Some(&preg) = target_info.float_arg_regs.get(i) {
                    precolored_map.insert(LiveReg::from(farg_slot), preg);
                }
            }

            // 2. 为函数调用点和尾调用的传出参数和返回值预着色
            for block in func.blocks.values() {
                // 处理普通调用
                for inst in &block.insts {
                    if let VirtRvInst::Call {
                        dest, args, fargs, ..
                    }
                    | VirtRvInst::CallIndirect {
                        dest, args, fargs, ..
                    } = inst
                    {
                        for (i, &arg_slot) in args.iter().enumerate() {
                            if let Some(&preg) = target_info.arg_regs.get(i) {
                                precolored_map.insert(LiveReg::from(arg_slot), preg);
                            }
                        }
                        for (i, &farg_slot) in fargs.iter().enumerate() {
                            if let Some(&preg) = target_info.float_arg_regs.get(i) {
                                precolored_map.insert(LiveReg::from(farg_slot), preg);
                            }
                        }
                        match dest {
                            CallDest::Int(s) => {
                                precolored_map
                                    .insert(LiveReg::from(*s), target_info.return_val_reg);
                            }
                            CallDest::Float(f) => {
                                precolored_map
                                    .insert(LiveReg::from(*f), target_info.float_return_val_reg);
                            }
                            CallDest::None => {}
                        }
                    }
                }
                // 处理尾调用
                if let VirtRvTerm::TailCall { args, fargs, .. }
                | VirtRvTerm::TailCallIndirect { args, fargs, .. } = &block.term
                {
                    for (i, &arg_slot) in args.iter().enumerate() {
                        if let Some(&preg) = target_info.arg_regs.get(i) {
                            precolored_map.insert(LiveReg::from(arg_slot), preg);
                        }
                    }
                    for (i, &farg_slot) in fargs.iter().enumerate() {
                        if let Some(&preg) = target_info.float_arg_regs.get(i) {
                            precolored_map.insert(LiveReg::from(farg_slot), preg);
                        }
                    }
                }
            }

            // 3. 为 return 指令的返回值预着色
            for block in func.blocks.values() {
                if let VirtRvTerm::Ret { int_val, float_val } = &block.term {
                    if let Some(s) = int_val {
                        precolored_map.insert(LiveReg::from(*s), target_info.return_val_reg);
                    }
                    if let Some(f) = float_val {
                        precolored_map.insert(LiveReg::from(*f), target_info.float_return_val_reg);
                    }
                }
            }

            let mut allocator =
                graph_color::Allocator::new(func, &live_intervals, target_info, precolored_map);
            let result = allocator.run();

            if result.spills.is_empty() {
                compiler_log!(
                    trace,
                    stage,
                    "Function '{}' allocated successfully in {} iterations.",
                    func_name,
                    iteration
                );

                // 调试信息：打印物理寄存器使用报告
                compiler_log!(
                    info,
                    stage,
                    "Register Usage Report for function '{}':",
                    func_name
                );
                let mut usage_map: HashMap<PhysicalReg, Vec<LiveReg>> = HashMap::new();
                // 优化：迭代 Vec-based 的分配结果
                for (i, preg_opt) in result.int_allocations.iter().enumerate() {
                    if let Some(preg) = preg_opt {
                        let vreg = LiveReg::Int(Slot(i as u32));
                        if vreg.is_virtual() {
                            usage_map.entry(*preg).or_default().push(vreg);
                        }
                    }
                }
                for (i, preg_opt) in result.float_allocations.iter().enumerate() {
                    if let Some(preg) = preg_opt {
                        let vreg = LiveReg::Float(FSlot(i as u32));
                        if vreg.is_virtual() {
                            usage_map.entry(*preg).or_default().push(vreg);
                        }
                    }
                }

                let mut sorted_usage: Vec<_> = usage_map.into_iter().collect();
                sorted_usage.sort_by_key(|(preg, _)| *preg);

                for (preg, vregs) in sorted_usage {
                    let mut sorted_vregs = vregs;
                    sorted_vregs.sort();
                    let vregs_str: Vec<String> =
                        sorted_vregs.iter().map(|vr| vr.to_string()).collect();
                    compiler_log!(
                        info,
                        stage,
                        "  - Physical Reg {:<4} -> Used for {} virtual regs: {{{}}}",
                        preg.to_string(),
                        vregs_str.len(),
                        vregs_str.join(", ")
                    );
                }

                // 最终代码重写
                // 优化：将两个 Vec 切片传递给 Rewriter
                let mut rewriter = graph_color::Rewriter::new(
                    &result.int_allocations,
                    &result.float_allocations,
                    target_info,
                );
                rewriter.rewrite_function(func);

                // 更新函数布局
                self.update_func_layout(
                    func,
                    &result.int_allocations,
                    &result.float_allocations,
                    target_info,
                );

                break;
            } else {
                // 发生溢出
                compiler_log!(
                    warn,
                    stage,
                    "Spilling {} registers for '{}' on iteration {}.",
                    result.spills.len(),
                    func_name,
                    iteration
                );
                let mut sorted_spills: Vec<_> = result.spills.iter().collect();
                sorted_spills.sort();
                for &spill in sorted_spills {
                    // 优化：使用 get_node
                    let node = allocator.graph.get_node(spill);
                    compiler_log!(
                        warn,
                        stage,
                        "  - Spilling {:?}: degree={}, cost={}, cost/degree={:.2}",
                        spill,
                        node.degree,
                        node.spill_cost,
                        node.spill_cost / (node.degree as f32).max(1.0)
                    );
                }

                graph_color::Rewriter::rewrite_for_spills(func, &result.spills, target_info);
            }
        }
        Ok(())
    }

    /// 在成功分配后，更新函数的布局信息。
    fn update_func_layout(
        &self,
        func: &mut VirtRvFunc,
        // 优化：接收 Vec 切片
        int_allocations: &[Option<PhysicalReg>],
        float_allocations: &[Option<PhysicalReg>],
        target_info: &TargetInfo,
    ) {
        let mut used_callee_saved = HashSet::<PhysicalReg>::new();

        // 关键修复：只检查分配给 *真实* 虚拟寄存器的物理寄存器。
        // 我们通过 `vreg.is_virtual()` 来过滤掉那些代表物理寄存器本身的节点。
        // 这可以防止因将物理寄存器建模为图节点而导致所有被调用者保存寄存器
        // 都被错误地保存到栈上。

        // 迭代整数分配
        for (i, preg_opt) in int_allocations.iter().enumerate() {
            let vreg = LiveReg::Int(Slot(i as u32));
            if vreg.is_virtual() {
                if let Some(phys_reg) = preg_opt {
                    if target_info.callee_saved_general.contains(phys_reg) {
                        used_callee_saved.insert(*phys_reg);
                    }
                }
            }
        }
        // 迭代浮点分配
        for (i, preg_opt) in float_allocations.iter().enumerate() {
            let vreg = LiveReg::Float(FSlot(i as u32));
            if vreg.is_virtual() {
                if let Some(phys_reg) = preg_opt {
                    if target_info.callee_saved_float.contains(phys_reg) {
                        used_callee_saved.insert(*phys_reg);
                    }
                }
            }
        }

        func.layout.used_callee_saved = used_callee_saved;
    }
}
