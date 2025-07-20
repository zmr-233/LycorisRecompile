//! 支配边界计算
//!
//! 基于支配树计算支配边界，用于确定Phi节点插入位置

use super::dominator::DominatorTree;
use crate::prelude::*;
use crate::ssa::ir::*;
use std::collections::{HashMap, HashSet};

/// 支配边界信息
#[derive(Debug, Clone)]
pub struct DominanceFrontiers {
    /// 支配边界映射: 块 -> 支配边界集合
    /// DF[n] = {块b | n支配b的某个前驱，但n不严格支配b}
    pub frontiers: HashMap<BasicBlockRef, HashSet<BasicBlockRef>>,
}

impl DominanceFrontiers {
    /// 基于支配树计算支配边界
    pub fn compute(module: &Module, func_ref: FunctionRef, dom_tree: &DominatorTree) -> Self {
        let mut frontiers: HashMap<BasicBlockRef, HashSet<BasicBlockRef>> = HashMap::new();

        // 初始化所有块的空边界集合
        // 不仅要初始化RPO中的块，还要确保所有可能涉及的块都被初始化
        for &block in &dom_tree.rpo {
            frontiers.insert(block, HashSet::new());
        }

        // 额外确保所有前驱关系中提到的块都被初始化
        if let Some(construction_info) = module.ref_pool.get_ssa_construction_info(func_ref) {
            for (block, preds) in &construction_info.block_predecessors {
                frontiers.entry(*block).or_insert_with(HashSet::new);
                for &pred in preds {
                    frontiers.entry(pred).or_insert_with(HashSet::new);
                }
            }
        }

        // 对每个块计算支配边界
        for &block in &dom_tree.rpo {
            // 获取块的前驱
            if let Some(construction_info) = module.ref_pool.get_ssa_construction_info(func_ref) {
                if let Some(preds) = construction_info.block_predecessors.get(&block) {
                    // 如果块有多个前驱，可能是join点
                    if preds.len() > 1 {
                        for &pred in preds {
                            // 从前驱开始，沿着支配树向上走
                            let mut runner = pred;

                            // 当runner不严格支配block时停止
                            while runner
                                != dom_tree.idom.get(&block).cloned().unwrap_or(dom_tree.entry)
                            {
                                // block在runner的支配边界中
                                // 使用更安全的方法确保runner在frontiers中
                                if let Some(runner_frontier) = frontiers.get_mut(&runner) {
                                    runner_frontier.insert(block);
                                } else {
                                    log::warn!(
                                        "Block {} not found in frontiers during DF computation",
                                        runner
                                    );
                                    frontiers.insert(runner, {
                                        let mut set = HashSet::new();
                                        set.insert(block);
                                        set
                                    });
                                }

                                // 沿支配树向上
                                if let Some(&idom) = dom_tree.idom.get(&runner) {
                                    runner = idom;
                                } else {
                                    break;
                                }
                            }
                        }
                    }
                }
            }
        }

        Self { frontiers }
    }

    /// 获取块的支配边界
    pub fn get_frontier(&self, block: BasicBlockRef) -> Option<&HashSet<BasicBlockRef>> {
        self.frontiers.get(&block)
    }

    /// 计算迭代支配边界IDF -- 用于Phi插入
    /// 给定一组定义块，计算需要插入Phi的所有块
    pub fn iterated_dominance_frontier(
        &self,
        def_blocks: &HashSet<BasicBlockRef>,
    ) -> HashSet<BasicBlockRef> {
        let mut idf = HashSet::new();
        let mut worklist: Vec<_> = def_blocks.iter().cloned().collect();
        let mut visited = HashSet::new();

        while let Some(block) = worklist.pop() {
            if !visited.insert(block) {
                continue;
            }

            // 添加block的支配边界到IDF
            if let Some(df) = self.frontiers.get(&block) {
                for &df_block in df {
                    if idf.insert(df_block) {
                        // 如果df_block不在原始定义块中，加入worklist
                        if !def_blocks.contains(&df_block) {
                            worklist.push(df_block);
                        }
                    }
                }
            }
        }

        idf
    }

    /// 验证支配边界的正确性（用于调试）
    #[cfg(debug_assertions)]
    pub fn verify(
        &self,
        module: &Module,
        func_ref: FunctionRef,
        dom_tree: &DominatorTree,
    ) -> Result<(), String> {
        for (&block, frontier) in &self.frontiers {
            for &df_block in frontier {
                // 验证定义：block应该支配df_block的某个前驱，但不严格支配df_block

                // 1. block不应该严格支配df_block
                if block != df_block && dom_tree.dominates(block, df_block) {
                    return Err(format!(
                        "Invalid DF: {} strictly dominates {} but {} is in DF[{}]",
                        block, df_block, df_block, block
                    ));
                }

                // 2. block应该支配df_block的至少一个前驱
                let mut dominates_pred = false;
                if let Some(construction_info) = module.ref_pool.get_ssa_construction_info(func_ref)
                {
                    if let Some(preds) = construction_info.block_predecessors.get(&df_block) {
                        for &pred in preds {
                            if dom_tree.dominates(block, pred) {
                                dominates_pred = true;
                                break;
                            }
                        }
                    }
                }

                if !dominates_pred {
                    return Err(format!(
                        "Invalid DF: {} does not dominate any predecessor of {}",
                        block, df_block
                    ));
                }
            }
        }

        Ok(())
    }
}

/// 支配边界增量更新 -- 用于优化
pub struct DominanceFrontierUpdater {
    frontiers: DominanceFrontiers,
}

impl DominanceFrontierUpdater {
    pub fn new(frontiers: DominanceFrontiers) -> Self {
        Self { frontiers }
    }

    /// 添加新边时更新支配边界
    pub fn add_edge(&mut self, from: BasicBlockRef, to: BasicBlockRef, dom_tree: &DominatorTree) {
        // 如果to变成了join点，需要更新支配边界
        // 简化实现：重新计算受影响块的支配边界
        let mut runner = from;

        // 从from开始，沿支配树向上，直到to的立即支配者
        while runner != dom_tree.idom.get(&to).cloned().unwrap_or(dom_tree.entry) {
            self.frontiers
                .frontiers
                .entry(runner)
                .or_insert_with(HashSet::new)
                .insert(to);

            if let Some(&idom) = dom_tree.idom.get(&runner) {
                runner = idom;
            } else {
                break;
            }
        }
    }

    /// 删除边时更新支配边界
    pub fn remove_edge(
        &mut self,
        from: BasicBlockRef,
        to: BasicBlockRef,
        module: &Module,
        func_ref: FunctionRef,
        _dom_tree: &DominatorTree,
    ) {
        // 检查to是否还有其他前驱
        let mut other_preds = 0;
        if let Some(construction_info) = module.ref_pool.get_ssa_construction_info(func_ref) {
            if let Some(preds) = construction_info.block_predecessors.get(&to) {
                other_preds = preds.iter().filter(|&&p| p != from).count();
            }
        }

        // 如果to不再是join点，需要从支配边界中移除
        if other_preds <= 1 {
            for (_, frontier) in self.frontiers.frontiers.iter_mut() {
                frontier.remove(&to);
            }
        }
    }
}
