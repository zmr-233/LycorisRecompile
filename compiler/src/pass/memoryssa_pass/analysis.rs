use super::{alias, builder};
use crate::{
    compiler_log,
    pass::mem2reg_pass::dominator::DominatorTree,
    prelude::*,
    // ：移除私有的 FnRef 导入，它已由 prelude::* 导入
    ssa::ir::Function,
};

/// Memory SSA 分析 Pass。
///
/// 这个 Pass 本身不进行优化，它的唯一职责是构建 Memory SSA 所需的元数据。
/// 它按顺序执行以下步骤：
/// 1. **别名分析 (Alias Analysis)**: 运行 `alias::AliasAnalysis` 来识别和划分内存访问指令到不同的别名集中。
/// 2. **支配树计算**: 为函数构建支配树，这是后续步骤的基础。
/// 3. **Memory SSA 构建**: 运行 `builder::MemorySSABuilder`，它使用别名集和支配树信息来插入内存 Phi 节点并重命名内存状态，
///    最终填充 `Function` 中的 `memory_inst_meta`, `memory_block_meta`, 和 `memory_tokens` 字段。
#[derive(Debug, derive_new::new)]
pub struct MemorySSAAnalysis;

impl CompilerPass for MemorySSAAnalysis {
    fn name(&self) -> &'static str {
        "memory-ssa-analysis"
    }

    fn stage(&self) -> CompilerStage {
        // 此 Pass 作为 SSA 优化阶段的一部分运行
        CompilerStage::SSAOpt
    }

    fn run(&mut self, ctx: &mut CompilerContext) -> CEResult<()> {
        compiler_log!(
            info,
            self.stage(),
            "--- Running Memory SSA Analysis Pass ---"
        );
        let ssa_ctx = ctx.ssa_context.as_mut().ok_or_else(|| {
            CompilerError::ssa_gen_error("SSA context not found for Memory SSA analysis pass.")
        })?;

        let func_refs: Vec<FnRef> = ssa_ctx.functions.keys().collect();
        for func_ref in func_refs {
            let func_name = ssa_ctx.functions[func_ref].name.clone();
            compiler_log!(
                info,
                self.stage(),
                "Running Memory SSA Analysis for function: '{}'",
                func_name
            );

            // 步骤 1: 运行别名分析
            let alias_sets = {
                let func = &ssa_ctx.functions[func_ref];
                 if func.block_list.is_empty() {
                    compiler_log!(
                        info,
                        self.stage(),
                        "  - Skipping function '{}' (no blocks).",
                        func_name
                    );
                    continue;
                }
                 let mut alias_analysis = alias::AliasAnalysis::new(func, ssa_ctx);
                alias_analysis.run()
            };

            if alias_sets.is_empty() {
                compiler_log!(
                    info,
                    self.stage(),
                    "  - Skipping function '{}' (no memory operations found).",
                    func_name
                );
                continue;
            }
            compiler_log!(
                info,
                self.stage(),
                "  - Step 1/3: Alias analysis complete. Found {} alias sets.",
                alias_sets.len()
            );

            // 步骤 2: 计算支配树
            let dom_tree = {
                let func = &ssa_ctx.functions[func_ref];
                DominatorTree::new(func, ssa_ctx)
            };
            compiler_log!(info, self.stage(), "  - Step 2/3: Dominator tree computed.");

            // 步骤 3: 运行构建器
            let func = &mut ssa_ctx.functions[func_ref];
            func.alias_sets = alias_sets;

            compiler_log!(
                info,
                self.stage(),
                "  - Step 3/3: Running MemorySSABuilder..."
            );
          let mut builder = builder::MemorySSABuilder::new(ssa_ctx, func_ref, &dom_tree);
            builder.run();
            compiler_log!(
                info,
                self.stage(),
                "  - MemorySSABuilder finished for '{}'.",
                func_name
            );
        }

        compiler_log!(
            info,
            self.stage(),
            "--- Finished Memory SSA Analysis Pass ---"
        );
        Ok(())
    }

    fn write_output(&self, ctx: &CompilerContext, writer: &mut dyn std::io::Write) -> CEResult<()> {
        let ssa_ctx = ctx.ssa_context.as_ref().ok_or_else(|| {
            CompilerError::ssa_gen_error(
                "No SSA Context found for writing after Memory SSA analysis.",
            )
        })?;

        // 输出带有 Memory SSA 元数据的 IR，用于调试
        write!(writer, "{}", ssa_ctx.format()).map_err(|e| {
            CompilerError::ssa_gen_error(format!(
                "Failed to write SSA IR after Memory SSA analysis: {}",
                e
            ))
        })
    }
}
