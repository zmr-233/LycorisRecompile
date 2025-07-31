use crate::pass::CFG_simplification_pass::evaluator::EvalResult;
use crate::{
    compiler_log,
    prelude::*,
    utils::{
        error::{CEResult, CompilerError},
        log::Timer,
    },
};

mod analysis;
mod evaluator;
mod simplifier;

use self::analysis::Analyzer;
use self::evaluator::Evaluator;
use self::simplifier::Simplifier;

#[derive(Debug, Default, derive_new::new)]
pub struct CFGSimplificationPass;

impl CompilerPass for CFGSimplificationPass {
    fn name(&self) -> &'static str {
        "cfg-simplification"
    }

    fn stage(&self) -> CompilerStage {
        CompilerStage::SSAOpt
    }

    fn run(&mut self, ctx: &mut CompilerContext) -> CEResult<()> {
        let _timer = Timer::new(self.stage(), self.name());
        compiler_log!(
            info,
            self.stage(),
            "--- Running CFG Simplification Pass ---"
        );

        let ssa_ctx = ctx.ssa_context.as_mut().ok_or_else(|| {
            CompilerError::ssa_gen_error("SSA context not found for CFG simplification.")
        })?;

        // 1. 运行分析以获取污点信息和程序结构。
        compiler_log!(debug, self.stage(), "Starting Analysis phase...");
        let analysis = Analyzer::new(ssa_ctx).run();
        compiler_log!(
            debug,
            self.stage(),
            "Analysis phase complete. Found {} sinks and {} taint sources.",
            analysis.sinks.len(),
            analysis.taint_sources.len()
        );

        // 2. 运行求值器以计算常量值。
        compiler_log!(debug, self.stage(), "Starting Evaluation phase...");
        let mut evaluator = Evaluator::new(ssa_ctx, &analysis);
        let eval_results = evaluator.evaluate_program();
        compiler_log!(
            debug,
            self.stage(),
            "Evaluation phase complete. Successfully evaluated {} sinks.",
            eval_results
                .values()
                .filter(|v| matches!(v, EvalResult::Success(_)))
                .count()
        );

        // 3. 运行简化器来重写和清理 IR。
        compiler_log!(debug, self.stage(), "Starting Simplification phase...");
        let mut simplifier = Simplifier::new(ssa_ctx, &analysis, eval_results);
        simplifier.run();
        compiler_log!(debug, self.stage(), "Simplification phase complete.");

        compiler_log!(
            info,
            self.stage(),
            "--- Finished CFG Simplification Pass ---"
        );
        Ok(())
    }

    fn write_output(&self, ctx: &CompilerContext, writer: &mut dyn std::io::Write) -> CEResult<()> {
        let ssa_ctx = ctx.ssa_context.as_ref().ok_or_else(|| {
            CompilerError::ssa_gen_error(
                "No SSA Context found for writing after cfg-simplification.",
            )
        })?;

        write!(writer, "{}", ssa_ctx.format()).map_err(|e| {
            CompilerError::io_error(
                format!("Failed to write SSA IR after cfg-simplification: {}", e),
                e,
            )
        })
    }
}
