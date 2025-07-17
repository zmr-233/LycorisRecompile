use crate::{
    compiler_log,
    pass::{
        mem2reg_pass::Mem2RegPass,
        memoryssa_pass::{MemorySSAAnalysis, MemorySSAOptimizer},
    },
    prelude::*,
};

/// 一个聚合 Pass，它根据设置运行一系列 SSA 优化。
#[derive(Debug, derive_new::new)]
pub struct SSAOptimizerPass;

impl CompilerPass for SSAOptimizerPass {
    fn name(&self) -> &'static str {
        "ssa-optimizer"
    }

    fn stage(&self) -> CompilerStage {
        CompilerStage::SSAOpt
    }

    fn run(&mut self, ctx: &mut CompilerContext) -> CEResult<()> {
        compiler_log!(info, self.stage(), "--- Running SSA Optimizer Pass ---");

        // 阶段 1: Mem2Reg - 将栈变量提升为 SSA 寄存器。
        // 这是几乎所有其他优化的基础，必须首先运行。
        let mut mem2reg_pass = Mem2RegPass::new();
        mem2reg_pass.run(ctx)?;

        // 阶段 2: Memory SSA Analysis - 构建内存依赖图。
        // 此分析本身不修改 IR，但为后续的内存优化提供关键元数据。
        let mut memory_ssa_analysis = MemorySSAAnalysis::new();
        memory_ssa_analysis.run(ctx)?;

        // 阶段 3: Memory SSA Optimizer - 利用分析结果进行优化。
        // 例如：冗余加载消除、死存储消除等。
        // (当前 MemorySSAOptimizer 还是一个空壳，但框架已经就位)
        let mut memory_ssa_optimizer = MemorySSAOptimizer::new();
        memory_ssa_optimizer.run(ctx)?;

        compiler_log!(info, self.stage(), "--- Finished SSA Optimizer Pass ---");

        // 更新当前阶段
        ctx.cur_stage = self.stage();
        Ok(())
    }

    fn write_output(&self, ctx: &CompilerContext, writer: &mut dyn std::io::Write) -> CEResult<()> {
        let ssa_ctx = ctx.ssa_context.as_ref().ok_or_else(|| {
            CompilerError::ssa_gen_error("No SSA Context found for writing after ssa-opt.")
        })?;

        write!(writer, "{}", ssa_ctx.format()).map_err(|e| {
            CompilerError::ssa_gen_error(format!("Failed to write SSA IR after ssa-opt: {}", e))
        })
    }
}
