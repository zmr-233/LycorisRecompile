//! 函数级简化优化聚合 Pass
//!
//! 这个 Pass 包含一系列过程间优化，旨在简化整个程序的结构。
//! 它采用不动点迭代的方法，交替进行分析和清理，直到程序不再发生变化。
//!
//! 包含的优化:
//! 1.  **死函数消除 (Dead Function Elimination)**: 移除从 `main` 函数不可达的函数。
//! 2.  **死调用消除 (Dead Call Elimination)**: 移除没有副作用且返回值未被使用的函数调用。
//! 3.  **无用参数消除 (Unused Parameter Elimination)**: 移除在函数体内从未被使用过的参数。
//!
//! 该模块遵循分析与清理分离的设计模式：
//! - `analyzer.rs`: 负责对整个程序进行只读分析，生成一个包含所有优化所需信息的摘要。
//! - `cleaner.rs`: 负责根据分析摘要，对IR进行实际的修改。
//! - `mod.rs`: 负责驱动整个过程，进行不动点迭代。

use crate::ssa::ctx::{CoreContext, FuncContexts};
use crate::ssa::ir::FuncRef;
use crate::ssa::opts2::DCE;
use crate::{prelude::*, ssa_log}; // <--- 导入 DCE Pass

pub mod analyzer;
pub mod cleaner;

use analyzer::Analyzer;
use cleaner::Cleaner;

/// 运行函数简化系列优化。
///
/// 这是该优化 Pass 的主入口点。它会持续运行分析和清理，直到程序达到不动点。
pub fn run_function_simplification(
    func_ctxs: &mut FuncContexts,
    core_ctx: &mut CoreContext,
) -> CEResult<bool> {
    ssa_log!(info, "--- Running Function Simplification Pass ---");

    let mut total_changed = false;
    let mut iteration = 0;
    const ITERATION_LIMIT: u32 = 10;

    loop {
        iteration += 1;
        ssa_log!(debug, "Running iteration #{}", iteration);

        // **修复**: 在每次分析之前，先运行一次完整的死代码消除 (DCE)。
        // 这会清理掉像 "int a3 = a1[1];" 这样的死代码，为参数消除铺平道路。
        let mut dce_changed = false;
        // **修复借用冲突**:
        // 1. 将所有函数引用收集到一个 Vec 中。
        // 2. 迭代这个 Vec，而不是直接迭代 `ctxs.keys()`。
        // 这就解除了对 `func_ctxs.ctxs` 的持续不可变借用，允许在循环内部进行可变借用。
        let func_refs: Vec<FuncRef> = func_ctxs.ctxs.keys().collect();
        for func_ref in func_refs {
            if let Some(func_ctx) = func_ctxs.ctxs.get_mut(func_ref) {
                if DCE::run_dce(func_ctx, core_ctx)? {
                    dce_changed = true;
                }
            }
        }
        if dce_changed {
            ssa_log!(
                trace,
                "DCE pass made changes within the loop. Recomputing analyses."
            );
            func_ctxs.recompute_all_analyses(core_ctx)?;
        }

        // 步骤 1: 分析当前的 IR，生成一个包含所有所需信息的快照。
        let analyzer = Analyzer::new(func_ctxs, core_ctx);
        let analysis_result = analyzer.run()?;

        // 步骤 2: 根据分析结果清理 IR。
        let mut cleaner = Cleaner::new(func_ctxs, core_ctx, &analysis_result);
        let cleaner_changed = cleaner.run()?;

        let changed_this_iteration = dce_changed || cleaner_changed;

        if changed_this_iteration {
            total_changed = true;
            // 如果IR被修改，必须重新计算所有依赖于IR结构的分析（如CFG, DomTree等），
            // 为下一轮迭代或后续的优化 Pass 做准备。
            ssa_log!(trace, "IR changed, recomputing all analyses.");
            func_ctxs.recompute_all_analyses(core_ctx)?;
        } else {
            // 如果一轮清理没有做出任何改变，说明 IR 已经稳定，优化完成。
            ssa_log!(info, "IR stabilized after {} iterations.", iteration);
            break;
        }

        // 设置一个迭代上限，防止因逻辑错误导致的无限循环。
        if iteration >= ITERATION_LIMIT {
            ssa_log!(
                warn,
                "Function simplification reached iteration limit ({}). Bailing out.",
                ITERATION_LIMIT
            );
            break;
        }
    }

    ssa_log!(info, "--- Finished Function Simplification Pass ---");
    Ok(total_changed)
}
