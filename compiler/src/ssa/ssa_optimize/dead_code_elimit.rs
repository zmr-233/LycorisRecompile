//! 死代码消除Pass
//!
//! 通用pass，同时用于PSSA/SSA
//! 主要是为了解决:
//! - 21_if_test2.sy
//! - 32_while_if_test2.sy
//! 这些不可达块的 @placeholder 占位符问题，否则无法通过 self.validate_no_placeholders 严格性SSA检查
//! 因为在死代码中生成占位符，根本不可能有控制流会去填充，这也是为什么 PSSA 上必须先死代码消除再转 SSA

use crate::BasicBlockRef;
use crate::FunctionRef;
use crate::ssa::ir::*;
use crate::ssa::ssa_analysis::SSAAnalysisContext;
use std::collections::{HashSet, VecDeque};

/// 死代码消除优化器
pub struct DeadCodeEliminator;

impl DeadCodeEliminator {
    /// 对整个模块执行死代码消除
    pub fn eliminate_module(module: &mut Module) -> Result<bool, String> {
        let mut changed = false;

        // 收集所有非外部函数的引用，避免借用冲突
        let func_refs: Vec<_> = module
            .ref_pool
            .functions
            .iter()
            .filter(|(_, func)| !func.is_external)
            .map(|(func_ref, _)| func_ref)
            .collect();

        // 对每个函数执行死代码消除
        for func_ref in func_refs {
            if Self::eliminate_function(module, func_ref)? {
                changed = true;
            }
        }

        Ok(changed)
    }

    /// 对单个函数执行死代码消除
    fn eliminate_function(module: &mut Module, func_ref: FunctionRef) -> Result<bool, String> {
        // 1. 计算可达块
        let reachable_blocks = Self::compute_reachable_blocks(module, func_ref)?;

        // 2. 收集不可达块
        let all_blocks: Vec<BasicBlockRef> = {
            let func = &module.ref_pool.functions[func_ref];
            let mut blocks = HashSet::new();
            blocks.insert(func.entry);

            // 从SSA构造信息收集所有块
            if let Some(info) = &func.ssa_construction_info {
                for (block, preds) in &info.block_predecessors {
                    blocks.insert(*block);
                    for &pred in preds {
                        blocks.insert(pred);
                    }
                }
            }
            blocks.into_iter().collect()
        };

        let unreachable_blocks: Vec<BasicBlockRef> = all_blocks
            .iter()
            .filter(|&block| !reachable_blocks.contains(block))
            .cloned()
            .collect();

        if unreachable_blocks.is_empty() {
            return Ok(false);
        }

        let func_name = module.ref_pool.functions[func_ref].name.clone();
        log::debug!(
            "Function '{}': found {} unreachable blocks out of {} total blocks",
            func_name,
            unreachable_blocks.len(),
            all_blocks.len()
        );

        // 3. 删除不可达块
        for &block_ref in &unreachable_blocks {
            log::debug!(
                "Removing unreachable block {} from function '{}'",
                block_ref,
                func_name
            );
            module.ref_pool.basic_blocks.remove(block_ref);
        }

        // 4. 清理引用到不可达块的跳转
        Self::cleanup_block_references(module, func_ref, &unreachable_blocks)?;

        // 5. 清理SSA构造信息中的不可达块相关数据
        if let Some(construction_info) =
            &mut module.ref_pool.functions[func_ref].ssa_construction_info
        {
            // 清理placeholder_values中引用不可达块的条目
            construction_info
                .placeholder_values
                .retain(|(block, _), _| !unreachable_blocks.contains(block));

            // 清理variables中引用不可达块的定义
            for (_, defs) in &mut construction_info.variables {
                defs.retain(|block, _| !unreachable_blocks.contains(block));
            }

            // 清理undef_vars中的不可达块
            construction_info
                .undef_vars
                .retain(|block, _| !unreachable_blocks.contains(block));
        }

        Ok(true)
    }

    /// 计算从入口块开始的所有可达块
    fn compute_reachable_blocks(
        module: &Module,
        func_ref: FunctionRef,
    ) -> Result<HashSet<BasicBlockRef>, String> {
        let mut reachable = HashSet::new();
        let mut worklist = VecDeque::new();

        let func = &module.ref_pool.functions[func_ref];

        // 从入口块开始
        worklist.push_back(func.entry);
        reachable.insert(func.entry);

        // BFS遍历可达块
        while let Some(current_block) = worklist.pop_front() {
            if let Some(block) = module.ref_pool.basic_blocks.get(current_block) {
                // 获取后继块
                let successors = match &block.terminator {
                    Terminator::Jump { target, .. } => vec![*target],
                    Terminator::Branch {
                        then_target,
                        else_target,
                        ..
                    } => {
                        vec![*then_target, *else_target]
                    }
                    Terminator::Return { .. } => vec![],
                    Terminator::Unreachable => vec![],
                };

                // 将未访问的后继块加入工作列表
                for successor in successors {
                    if reachable.insert(successor) {
                        worklist.push_back(successor);
                    }
                }
            }
        }

        Ok(reachable)
    }

    /// 清理对不可达块的引用
    fn cleanup_block_references(
        module: &Module,
        func_ref: FunctionRef,
        unreachable_blocks: &[BasicBlockRef],
    ) -> Result<(), String> {
        let func = &module.ref_pool.functions[func_ref];

        // 检查是否有可达块引用了不可达块
        for (block_ref, block) in module.ref_pool.basic_blocks.iter() {
            match &block.terminator {
                Terminator::Jump { target, .. } => {
                    if unreachable_blocks.contains(&target) {
                        return Err(format!(
                            "Reachable block {} jumps to unreachable block {} in function '{}'",
                            block_ref, target, func.name
                        ));
                    }
                }
                Terminator::Branch {
                    then_target,
                    else_target,
                    ..
                } => {
                    if unreachable_blocks.contains(&then_target) {
                        return Err(format!(
                            "Reachable block {} branches to unreachable then-block {} in function '{}'",
                            block_ref, then_target, func.name
                        ));
                    }
                    if unreachable_blocks.contains(&else_target) {
                        return Err(format!(
                            "Reachable block {} branches to unreachable else-block {} in function '{}'",
                            block_ref, else_target, func.name
                        ));
                    }
                }
                Terminator::Return { .. } => {}
                Terminator::Unreachable => {}
            }
        }

        Ok(())
    }

    /// 执行带分析上下文的死代码消除（可选）
    pub fn eliminate_with_analysis(
        module: &mut Module,
        analysis_ctx: &mut SSAAnalysisContext,
    ) -> Result<bool, String> {
        let changed = Self::eliminate_module(module)?;

        // 如果有改变，使分析信息无效
        if changed {
            analysis_ctx.invalidate_cache();
        }

        Ok(changed)
    }
}
