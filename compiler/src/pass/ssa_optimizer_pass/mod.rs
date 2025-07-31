use crate::{
    compiler_log,
    pass::{
        CFG_simplification_pass::CFGSimplificationPass,
        dce_pass::DcePass,
        function_simplification_pass::FunctionSimplificationPass,
        builtin_fix_pass::SysyTimePass,
        inst_combine_pass::InstCombinePass,
        mem2reg_pass::Mem2RegPass,
        reassociation_pass::ReassociationPass,
        memoryssa_pass::{MemorySSAAnalysis, MemorySSAOptimizer},
        spill_cost_analysis_pass::SpillCostAnalysisPass,
        CSE_pass::CsePass,
        inlining_pass::InliningPass,
        compile_eval_pass::CompileTimeEvaluatorPass,
    },
    prelude::*,
};
use std::fmt; // 1. 导入 fmt 模块以手动实现 Debug
use std::io::Write;

/// 一个聚合 Pass，它按顺序运行一系列 SSA 优化。
/// 这种设计将优化流程的编排与具体的优化实现解耦，使其更易于管理和扩展。
#[derive(Default)]
pub struct SSAOptimizerPass {
    passes: Vec<Box<dyn CompilerPass>>,
}

// 手动为 SSAOptimizerPass 实现 Debug trait，以提供更有意义的输出。
impl fmt::Debug for SSAOptimizerPass {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SSAOptimizerPass [")?;
        for (i, pass) in self.passes.iter().enumerate() {
            if i > 0 {
                f.write_str(", ")?;
            }
            f.write_str(pass.name())?;
        }
        f.write_str("]")
    }
}

impl SSAOptimizerPass {
    /// 创建一个新的 SSAOptimizerPass，并按最佳实践顺序初始化所有子 Pass。
    ///
    /// 优化顺序 (方案 B):
    /// 1. Mem2Reg: 将栈变量提升为 SSA 寄存器。
    /// 2. DCE: 清理 Mem2Reg 产生的死代码（如无用的 Alloc 指令）。
    /// 3. MemorySSAAnalysis: 构建内存依赖图。
    /// 4. MemorySSAOptimizer: 利用内存依赖图进行优化。
    /// 5. DCE: 清理内存优化可能产生的死代码（如冗余的 Load/Store）。
    /// 6. SpillCostAnalysis: 分析溢出成本，为寄存器分配做准备。
    pub fn new() -> Self {
        Self {
            passes: vec![
                // 阶段 1: 将栈变量提升为 SSA 寄存器。这是几乎所有其他优化的基础。
                // --- 1. 规范化 ---
                Box::new(SysyTimePass::new()),
                Box::new(Mem2RegPass::new()),
                Box::new(DcePass::new()),

                // --- 2. 表达式优化 ---
               // Box::new(InstCombinePass::new()),
                //Box::new(ReassociationPass::new()),
                Box::new(CsePass::new()),
                Box::new(DcePass::new()),

                // --- 3. 控制流图优化 ---
            
              Box::new(InliningPass::new()),
               Box::new(FunctionSimplificationPass::new()),
             //  Box::new(CompileTimeEvaluatorPass::new()),
                // Box::new(CFGSimplificationPass::new()),


               // Box::new(CFGSimplificationPass::new()),

                // --- 4. 内存优化 ---
                Box::new(MemorySSAAnalysis::new()),
               Box::new(MemorySSAOptimizer::new()),
               // Box::new(InstCombinePass::new()),
                Box::new(DcePass::new()),

                // --- 5. 代码生成准备 ---
                Box::new(SpillCostAnalysisPass::new()),
            ],
        }
    }
}

impl CompilerPass for SSAOptimizerPass {
    fn name(&self) -> &'static str {
        "ssa-optimizer"
    }

    fn stage(&self) -> CompilerStage {
        CompilerStage::SSAOpt
    }

    fn run(&mut self, ctx: &mut CompilerContext) -> CEResult<()> {
        //  2: 先获取 stage，避免在循环中同时进行可变和不可变借用。
        let stage = self.stage();
        compiler_log!(info, stage, "--- Running SSA Optimizer Aggregate Pass ---");

        // 如果 passes 列表是空的（例如通过 Default::default() 创建），则先初始化。
        if self.passes.is_empty() {
            *self = Self::new();
        }

        // 按顺序执行所有注册的子 Pass
        for pass in &mut self.passes {
            compiler_log!(
                info,
                stage, // 使用局部变量 stage
                "  - Running sub-pass: {}",
                pass.name()
            );
            pass.run(ctx)?;
        }

        compiler_log!(
            info,
            stage, // 使用局部变量 stage
            "--- Finished SSA Optimizer Aggregate Pass ---"
        );

        ctx.cur_stage = stage;
        Ok(())
    }

    fn write_output(&self, ctx: &CompilerContext, writer: &mut dyn Write) -> CEResult<()> {
        let ssa_ctx = ctx.ssa_context.as_ref().ok_or_else(|| {
            CompilerError::ssa_gen_error("No SSA Context found for writing after ssa-opt.")
        })?;

        write!(writer, "{}", ssa_ctx.format()).map_err(|e| {
            CompilerError::pipeline_error(format!("Failed to write SSA IR after ssa-opt: {}", e))
        })
    }
}
