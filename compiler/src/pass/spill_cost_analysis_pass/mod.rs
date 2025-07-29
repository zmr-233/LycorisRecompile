//! 溢出成本分析的编译遍 (Pass) 外壳。
//!
//! 此模块实现了 `CompilerPass` trait，将 `analysis.rs` 中的核心逻辑
//! 集成到编译管线中。它会遍历 SSA 上下文中的所有函数，为每个函数
//! 运行溢出成本分析，并将计算出的成本存储回函数对象中，以供后续
//! 的寄存器分配阶段使用。

// 1. 声明 analysis.rs 是一个子模块
mod analysis;

// 2. 使用正确的相对路径导入
use self::analysis::SpillCostAnalyzer;
use crate::{
    compiler_log,
    pipeline::{CompilerContext, CompilerPass, CompilerStage},
    prelude::*,
};
use std::io::Write;

#[derive(derive_new::new, Debug)]
pub struct SpillCostAnalysisPass;

impl CompilerPass for SpillCostAnalysisPass {
    fn name(&self) -> &'static str {
        "spill-cost-analysis"
    }

    fn stage(&self) -> CompilerStage {
        // 这是一个分析 Pass，它在 SSA 优化阶段运行，但本身不改变阶段。
        CompilerStage::SSAOpt
    }

    fn run(&mut self, ctx: &mut CompilerContext) -> CEResult<()> {
        let stage = self.stage();
        compiler_log!(info, stage, "--- Running Spill Cost Analysis Pass ---");

        let ssa_ctx = ctx.ssa_context.as_mut().ok_or_else(|| {
            CompilerError::pipeline_error("在溢出成本分析阶段未找到 SSA 上下文。")
        })?;

        // FIX: 遍历函数键的集合以避免借用冲突
        let func_refs: Vec<FnRef> = ssa_ctx.functions.keys().collect();
        for func_ref in func_refs {
            // 先获取不可变引用进行分析
            let func = &ssa_ctx.functions[func_ref];

            // 只分析有函数体的函数
            if func.block_list.is_empty() {
                continue;
            }

            compiler_log!(trace, stage, "Analyzing function '{}'...", func.name);
            // FIX: 将 ssa_ctx 传递给分析器
            let mut analyzer = SpillCostAnalyzer::new(func, ssa_ctx);
            let costs = analyzer.analyze();

            // 分析完成后，再获取可变引用来写入结果
            let func_mut = ssa_ctx.functions.get_mut(func_ref).unwrap();
            func_mut.spill_costs = costs;
        }

        compiler_log!(info, stage, "--- Finished Spill Cost Analysis Pass ---");
        // 注意：我们不改变 ctx.cur_stage，因为这只是一个子 Pass。
        Ok(())
    }

    /// 将分析结果写入输出，用于调试。
    fn write_output(&self, ctx: &CompilerContext, writer: &mut dyn Write) -> CEResult<()> {
        let ssa_ctx = ctx
            .ssa_context
            .as_ref()
            .ok_or_else(|| CompilerError::pipeline_error("在写入溢出成本时未找到 SSA 上下文。"))?;

        writeln!(writer, "--- Spill Cost Analysis Results ---")
            .map_err(|e| CompilerError::pipeline_error(e))?;

        for func in ssa_ctx.functions.values() {
            if func.spill_costs.is_empty() {
                continue;
            }
            writeln!(writer, "\nFunction: {}", func.name)
                .map_err(|e| CompilerError::pipeline_error(e))?;

            // 为了确定性输出，对结果进行排序
            let mut sorted_costs: Vec<_> = func.spill_costs.iter().collect();
            sorted_costs.sort_by_key(|(inst_ref, _)| *inst_ref);

            for (inst_ref, cost) in sorted_costs {
                writeln!(writer, "  Inst {:?}: cost = {}", inst_ref, cost)
                    .map_err(|e| CompilerError::pipeline_error(e))?;
            }
        }
        Ok(())
    }
}
