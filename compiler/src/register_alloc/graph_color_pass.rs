//! 编译器遍 (Pass)，用于图着色寄存器分配器。
//!
//! 此遍 (Pass) 为虚拟 RV 程序中的每个函数协调整个寄存器分配过程。
//! 它遵循迭代式寄存器合并 (Iterated Register Coalescing, IRC) 算法，
//! 该算法包含一个循环，直到不再发生溢出为止：
//! 1. 构建活跃区间和干扰图。
//! 2. 尝试对着色图进行着色（分配物理寄存器）。
//! 3. 如果需要溢出，则重写函数以包含溢出代码（加载/存储）。
//! 4. 在重写后的代码上重复此过程。
//!
//! 一旦分配成功，它将执行最终的重写，将所有虚拟寄存器替换为
//! 其分配到的物理寄存器。

use crate::{
    compiler_log,
    pipeline::{CompilerContext, CompilerPass, CompilerStage},
    prelude::*,
    register_alloc::{
        // 假设的核心分配器模块，将在后续步骤中创建
        graph_color,
        live_interval::LiveIntervals,
        liveness::{LiveReg, LivenessAnalysis},
        target_info::{PhysicalReg, TargetInfo},
    },
    virtual_rv::ir::{CallDest, VirtRvFunc, VirtRvInst, VirtRvTerm}, // 确保导入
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

        // 修正：添加一个辅助闭包来将 std::io::Error 映射到 CompilerError
        let map_io_err =
            |e: std::io::Error| CompilerError::io_error("Failed to write allocation output", e);

        writeln!(writer, "--- Code After Register Allocation ---").map_err(map_io_err)?;

        let mut sorted_funcs: Vec<_> = prog.funcs.values().collect();
        sorted_funcs.sort_by_key(|f| &f.name);

        for (i, func) in sorted_funcs.iter().enumerate() {
            if i > 0 {
                writeln!(writer).map_err(map_io_err)?;
            }
            // 假设函数签名保持不变，打印函数名
            writeln!(writer, "fn {} {{", func.name).map_err(map_io_err)?;

            // 假设 Rewriter 已经修改了指令，并且 Display trait 能够正确打印它们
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
        // --- 关键修复：在循环开始前克隆函数名 ---
        let func_name = func.name.clone();

        loop {
            iteration += 1;
            // 设置一个安全断言，防止因意外的 bug 导致无限循环
            if iteration > 20 {
                return Err(CompilerError::register_alloc_error(format!(
                    "寄存器分配在函数 '{}' 上未能收敛。",
                    func_name // 使用克隆的名称
                )));
            }

            // 1. 活跃性分析：为当前版本的函数代码计算活跃区间
            let liveness = LivenessAnalysis::compute(func);
            let live_intervals = LiveIntervals::compute(func, &liveness);

            // =================================================================
            // === 新增：收集预着色约束 ===
            // =================================================================
            let mut precolored_map = HashMap::new();

            // 1. 为函数的入口参数预着色 (函数被调用时，参数已经在a0, a1...里了)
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

            // 2. 为函数调用点的传出参数预着色
            for block in func.blocks.values() {
                for inst in &block.insts {
                    if let VirtRvInst::Call {
                        dest, args, fargs, ..
                    }
                    | VirtRvInst::CallIndirect {
                        dest, args, fargs, ..
                    } = inst
                    {
                        // 为传出参数预着色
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
                        // 为返回值预着色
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
            }

            // =================================================================
            // === 新增：为尾调用终结符的参数预着色 ===
            // =================================================================
            for block in func.blocks.values() {
                if let VirtRvTerm::TailCall { args, fargs, .. }
                | VirtRvTerm::TailCallIndirect { args, fargs, .. } = &block.term
                {
                    // 尾调用的参数传递规则与普通调用相同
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
                    // 注意：尾调用没有返回值 (dest)，因为它直接跳转，
                    // 所以不需要处理返回值预着色。
                }
            }
            // =================================================================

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
            // =================================================================

            // 将约束传递给分配器
            let mut allocator =
                graph_color::Allocator::new(func, &live_intervals, target_info, precolored_map);
            let result = allocator.run();

            // 3. 检查溢出
            if result.spills.is_empty() {
                // 4a. 成功：没有溢出，分配完成
                compiler_log!(
                    trace,
                    stage,
                    "Function '{}' allocated successfully in {} iterations.",
                    func_name, // 使用克隆的名称
                    iteration
                );

                // =================================================================
                // === 新增调试信息：打印物理寄存器使用报告 ===
                // =================================================================
                compiler_log!(
                    info,
                    stage,
                    "Register Usage Report for function '{}':",
                    func_name
                );
                let mut usage_map: HashMap<PhysicalReg, Vec<LiveReg>> = HashMap::new();
                for (vreg, preg) in &result.allocations {
                    // 只报告真正的虚拟寄存器，忽略预着色节点
                    if vreg.is_virtual() {
                        usage_map.entry(*preg).or_default().push(*vreg);
                    }
                }

                let mut sorted_usage: Vec<_> = usage_map.into_iter().collect();
                // 按物理寄存器排序以获得确定性输出
                sorted_usage.sort_by_key(|(preg, _)| *preg);

                for (preg, vregs) in sorted_usage {
                    let mut sorted_vregs = vregs;
                    sorted_vregs.sort(); // 按虚拟寄存器排序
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
                // =================================================================
                // === 调试信息结束 ===
                // =================================================================

                // 最终代码重写：将虚拟寄存器替换为物理寄存器，并移除已合并的移动指令
                // (这部分逻辑将在 graph_color/rewriter.rs 中实现)
                let mut rewriter = graph_color::Rewriter::new(&result.allocations, target_info);
                rewriter.rewrite_function(func);

                // 4b. 更新函数布局，记录使用了哪些被调用者保存寄存器
                // 尽管 post_alloc_cleanup_pass 会重新计算，但在这里记录是良好实践
                self.update_func_layout(func, &result.allocations, target_info);

                break; // 退出循环，此函数处理完毕
            } else {
                // 5. 失败：发生溢出，需要重写代码并再次尝试
                // --- 增强日志：使用 WARN 级别并提供详细的溢出上下文 ---
                compiler_log!(
                    warn,
                    stage,
                    "Spilling {} registers for '{}' on iteration {}.",
                    result.spills.len(),
                    func_name, // 使用克隆的名称
                    iteration
                );
                // 打印每个被溢出节点的详细信息
                let mut sorted_spills: Vec<_> = result.spills.iter().collect();
                sorted_spills.sort(); // 为了确定性输出
                for &spill in sorted_spills {
                    // 从这一轮的分配器中获取节点信息
                    if let Some(node) = allocator.graph.nodes.get(&spill) {
                        compiler_log!(
                            warn,
                            stage,
                            "  - Spilling {:?}: degree={}, cost={}, cost/degree={:.2}",
                            spill,
                            node.degree,
                            node.spill_cost,
                            node.spill_cost / (node.degree as f32).max(1.0)
                        );
                    } else {
                        compiler_log!(
                            warn,
                            stage,
                            "  - Spilling {:?} (node info not found)",
                            spill
                        );
                    }
                }

                graph_color::Rewriter::rewrite_for_spills(func, &result.spills, target_info);
            }
        }
        Ok(())
    }

    /// 在成功分配后，更新函数的布局信息。
    /// 主要记录哪些被调用者保存的寄存器被使用，以便在函数序言/尾声中保存和恢复它们。
    fn update_func_layout(
        &self,
        func: &mut VirtRvFunc,
        allocations: &HashMap<LiveReg, PhysicalReg>,
        target_info: &TargetInfo,
    ) {
        let mut used_callee_saved = HashSet::<PhysicalReg>::new();
        for phys_reg in allocations.values() {
            if target_info.callee_saved_general.contains(phys_reg)
                || target_info.callee_saved_float.contains(phys_reg)
            {
                used_callee_saved.insert(*phys_reg);
            }
        }

        // 注意：后续的 `post_alloc_cleanup_pass` 会根据最终代码重新计算这个集合
        // 来生成序言和尾声。因此，我们在这里不需要将 `used_callee_saved`
        // 存储到 `func.layout` 中，但这个函数本身展示了如何从分配结果中
        // 提取这些信息，这是一个重要的概念。
        //
        // 如果要存储，需要像这样在 `FuncLayout` 中添加一个字段：
        // `pub used_callee_saved: Vec<PhysicalReg>`
        // 然后执行:
        // func.layout.used_callee_saved = used_callee_saved.into_iter().collect();
    }
}
