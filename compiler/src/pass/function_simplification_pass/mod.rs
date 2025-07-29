pub mod analyzer;
pub mod cleaner;

use crate::{compiler_log, prelude::*};
use analyzer::Analyzer;
use cleaner::Cleaner;
use std::io::Write;

/// 一个聚合 Pass，它按顺序运行一系列函数级简化优化。
///
/// 这个 Pass 包含以下子优化：
/// 1. 死函数消除 (Dead Function Elimination)
/// 2. 死调用消除 (Dead Call Elimination)
/// 3. 无用参数消除 (Unused Parameter Elimination)
///
/// 它通过迭代分析和清理来工作，直到 IR 达到不动点（即没有更多可应用的简化）。
#[derive(Debug, Default, derive_new::new)]
pub struct FunctionSimplificationPass;

impl CompilerPass for FunctionSimplificationPass {
    fn name(&self) -> &'static str {
        "function-simplification"
    }

    fn stage(&self) -> CompilerStage {
        CompilerStage::SSAOpt
    }

    fn run(&mut self, ctx: &mut CompilerContext) -> CEResult<()> {
        let stage = self.stage();
        compiler_log!(
            info,
            stage,
            "--- Running Function Simplification Pass ---"
        );

        let ssa_ctx = ctx.ssa_context.as_mut().ok_or_else(|| {
            CompilerError::ssa_gen_error("SSA context not found for function simplification pass.")
        })?;

        let mut iteration = 0;
        loop {
            iteration += 1;
            compiler_log!(info, stage, "Running iteration #{}", iteration);

            // 步骤 1: 分析当前的 IR
            let analyzer = Analyzer::new(ssa_ctx);
            let analysis_result = analyzer.run();

            // 步骤 2: 根据分析结果清理 IR
            let mut cleaner = Cleaner::new(ssa_ctx, &analysis_result);
            let changed = cleaner.run();

            // 如果一轮清理没有做出任何改变，说明 IR 已经稳定，优化完成。
            if !changed {
                compiler_log!(info, stage, "IR stabilized after {} iterations.", iteration);
                break;
            }

            // 设置一个迭代上限，防止无限循环（尽管在正常情况下不应发生）
            if iteration > 10 {
                compiler_log!(warn, stage, "Function simplification reached iteration limit (10). Bailing out.");
                break;
            }
        }

        compiler_log!(
            info,
            stage,
            "--- Finished Function Simplification Pass ---"
        );

        ctx.cur_stage = stage;
        Ok(())
    }

    fn write_output(&self, ctx: &CompilerContext, writer: &mut dyn Write) -> CEResult<()> {
        let ssa_ctx = ctx.ssa_context.as_ref().ok_or_else(|| {
            CompilerError::ssa_gen_error(
                "No SSA Context found for writing after function-simplification.",
            )
        })?;

        write!(writer, "{}", ssa_ctx.format()).map_err(|e| {
            CompilerError::pipeline_error(format!(
                "Failed to write SSA IR after function-simplification: {}",
                e
            ))
        })
    }
}
