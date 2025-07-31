use crate::{
    compiler_log,
    prelude::*,
    ssa::ir::{self as ssa, Instruction},
};
use std::collections::HashSet;
use std::io::Write;

// 声明子模块，这两个模块将分别包含解释器和重写器的逻辑。
pub mod eval;
pub mod rewriter;

// 从子模块导入核心组件。
use eval::{EvaluationResult, Evaluator};
use rewriter::Rewriter;

/// 一个在编译期对 SSA IR 进行求值的 Pass。
///
/// 该 Pass 的工作流程如下：
/// 1. **纯度检查**: 遍历整个程序，检查是否存在任何依赖运行时输入的函数调用
///    （如 `getint`, `getch` 等）。如果存在，则该程序无法在编译期完全求值，
///    Pass 会立即中止。
///
/// 2. **解释执行**: 如果程序是纯粹的，则调用一个内置的 SSA 解释器 (`Evaluator`)
///    从 `main` 函数开始执行。解释器会：
///    - 模拟程序的控制流和计算。
///    - 捕获所有对 `put*` 系列函数和计时函数的调用，将函数名和参数值按顺序
///      记录下来，形成一个“执行轨迹”。
///    - 记录 `main` 函数的最终返回值。
///
/// 3. **函数重写**: 解释执行完毕后，调用 `Rewriter` 来彻底重写 `main` 函数。
///    新的 `main` 函数体将被清空，然后根据记录的“执行轨迹”生成一系列新的、
///    使用立即数作为参数的函数调用，最后返回记录的最终值。
///
/// 这使得一个原本可能包含复杂计算和循环的程序，被优化成一个简单的、线性的
/// 指令序列，极大地提升了最终代码的性能。
#[derive(Debug, Default, derive_new::new)]
pub struct CompileTimeEvaluatorPass;

impl CompilerPass for CompileTimeEvaluatorPass {
    fn name(&self) -> &'static str {
        "compile-time-evaluator"
    }

    fn stage(&self) -> CompilerStage {
        CompilerStage::SSAOpt
    }

    fn run(&mut self, ctx: &mut CompilerContext) -> CEResult<()> {
        let stage = self.stage();
        compiler_log!(info, stage, "Running Compile-Time Evaluator Pass...");

        let ssa_ctx = ctx.ssa_context.as_mut().ok_or_else(|| {
            CompilerError::ssa_gen_error("SSA context not found for compile-time evaluation.")
        })?;

        // 1. 纯度检查：检查程序是否包含任何无法在编译期模拟的输入函数。
        if !is_evaluatable(ssa_ctx) {
            compiler_log!(
                info,
                stage,
                "Program contains runtime inputs (e.g., getint). Skipping compile-time evaluation."
            );
            return Ok(());
        }

        compiler_log!(
            info,
            stage,
            "Program is pure. Proceeding with compile-time evaluation."
        );

        // 查找 main 函数的引用
        let main_fn_ref = match ssa_ctx
            .functions
            .iter()
            .find(|(_, func)| func.name == "main")
        {
            Some((fn_ref, _)) => fn_ref,
            None => {
                compiler_log!(
                    warn,
                    stage,
                    "No 'main' function found. Skipping evaluation."
                );
                return Ok(());
            }
        };

        // 2. 解释执行
        let eval_result = {
            compiler_log!(trace, stage, "Starting SSA interpreter...");
            let mut evaluator = Evaluator::new(ssa_ctx);
            match evaluator.run(main_fn_ref) {
                Ok(result) => {
                    compiler_log!(
                        trace,
                        stage,
                        "Interpreter finished. Found {} output events.",
                        result.trace.len()
                    );
                    result
                }
                Err(e) => {
                    compiler_log!(
                        warn,
                        stage,
                        "Interpreter failed with error: {:?}. Aborting evaluation.",
                        e
                    );
                    return Ok(()); // 解释失败，不进行重写
                }
            }
        };

        // 3. 函数重写
        compiler_log!(
            trace,
            stage,
            "Rewriting 'main' function based on evaluation results..."
        );
        let mut rewriter = Rewriter::new(ssa_ctx);
        rewriter.run(main_fn_ref, &eval_result)?;
        compiler_log!(info, stage, "Successfully rewrote 'main' function.");

        Ok(())
    }

    fn write_output(&self, _ctx: &CompilerContext, _writer: &mut dyn Write) -> CEResult<()> {
        // 这个 Pass 直接修改 SSA IR，不产生独立的输出。
        Ok(())
    }
}

/// 检查整个 SSA 上下文是否不包含任何运行时输入函数。
fn is_evaluatable(ssa_ctx: &ssa::SSAContext) -> bool {
    // 定义一组无法在编译期模拟的“不纯”函数
    let impure_functions: HashSet<&str> = ["getint", "getch", "getarray", "getfloat", "getfarray"]
        .iter()
        .cloned()
        .collect();

    // 遍历所有函数的所有指令
    for func in ssa_ctx.functions.values() {
        for inst in func.instructions.values() {
            // 只关心直接函数调用
            if let Instruction::CallDirect {
                func: callee_ref, ..
            } = inst
            {
                let callee_name = &ssa_ctx.functions[*callee_ref].name;
                // 如果调用了任何一个不纯的函数，则整个程序都无法在编译期求值
                if impure_functions.contains(callee_name.as_str()) {
                    return false;
                }
            }
        }
    }

    // 如果没有找到任何不纯的函数调用，则程序是可求值的
    true
}
