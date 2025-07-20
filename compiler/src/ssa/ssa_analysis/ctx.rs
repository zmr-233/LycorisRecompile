//! SSA分析上下文
//!
//! 封装所有SSA分析结果
//! 缓存 / lazy计算

use super::{DominanceFrontiers, DominatorTree, LivenessInfo};
use crate::prelude::*;
use crate::ssa::ir::*;
use std::collections::{HashMap, HashSet};

/// SSA分析上下文 - 管理所有分析结果
pub struct SSAAnalysisContext {
    /// 支配树分析结果
    pub dominator_tree: Option<DominatorTree>,

    /// 支配边界分析结果
    pub dominance_frontiers: Option<DominanceFrontiers>,

    /// 活跃性分析结果
    pub liveness_info: Option<LivenessInfo>,

    /// 当前分析的函数引用
    pub function: FunctionRef,
}

impl SSAAnalysisContext {
    pub fn new(function: FunctionRef) -> Self {
        Self {
            dominator_tree: None,
            dominance_frontiers: None,
            liveness_info: None,
            function,
        }
    }

    /// 获取支配树 -- 延迟计算
    pub fn dominator_tree(&mut self, module: &Module) -> &DominatorTree {
        if self.dominator_tree.is_none() {
            let func = &module.ref_pool.functions[self.function];
            self.dominator_tree = Some(DominatorTree::compute(module, func));
        }
        self.dominator_tree.as_ref().unwrap()
    }

    /// 获取可变支配树引用
    pub fn dominator_tree_mut(&mut self) -> Option<&mut DominatorTree> {
        self.dominator_tree.as_mut()
    }

    /// 获取支配边界 -- 延迟计算
    pub fn dominance_frontiers(&mut self, module: &Module) -> &DominanceFrontiers {
        // 确保支配树已计算
        let _ = self.dominator_tree(module);

        if self.dominance_frontiers.is_none() {
            let func = &module.ref_pool.functions[self.function];
            let dom_tree = self.dominator_tree.as_ref().unwrap();
            self.dominance_frontiers = Some(DominanceFrontiers::compute(func, dom_tree));
        }
        self.dominance_frontiers.as_ref().unwrap()
    }

    /// 获取活跃性分析结果 -- 延迟计算
    pub fn liveness_info(&mut self, module: &Module) -> &LivenessInfo {
        if self.liveness_info.is_none() {
            let func = &module.ref_pool.functions[self.function];
            self.liveness_info = Some(LivenessInfo::compute(module, func));
        }
        self.liveness_info.as_ref().unwrap()
    }

    /// 使缓存失效
    pub fn invalidate_cache(&mut self) {
        self.dominator_tree = None;
        self.dominance_frontiers = None;
        self.liveness_info = None;
    }

    /// 计算需要插入Phi节点的位置
    /// 返回: 变量名 -> 需要插入Phi的块集合
    pub fn compute_phi_locations(
        &mut self,
        module: &Module,
    ) -> HashMap<String, HashSet<BasicBlockRef>> {
        let func = &module.ref_pool.functions[self.function];
        let construction_info = func
            .ssa_construction_info
            .as_ref()
            .expect("Missing SSA construction info");

        let dom_frontiers = self.dominance_frontiers(module);
        let mut phi_locations = HashMap::new();

        // 对每个变量计算需要插入Phi的位置
        for (var, var_defs) in &construction_info.variables {
            let mut worklist: Vec<_> = var_defs.keys().cloned().collect();
            let mut phi_blocks = HashSet::new();
            let mut processed = HashSet::new();

            // 迭代计算支配边界的不动点
            while let Some(block) = worklist.pop() {
                if !processed.insert(block) {
                    continue;
                }

                // 对于每个定义块的支配边界中的块
                if let Some(df_blocks) = dom_frontiers.frontiers.get(&block) {
                    for &df_block in df_blocks {
                        if phi_blocks.insert(df_block) {
                            // 如果这个块还没有该变量的定义，加入工作列表
                            if !var_defs.contains_key(&df_block) {
                                worklist.push(df_block);
                            }
                        }
                    }
                }
            }

            if !phi_blocks.is_empty() {
                phi_locations.insert(var.clone(), phi_blocks);
            }
        }

        phi_locations
    }
}

/// Phi插入算法的辅助结构
pub struct PhiInsertion {
    /// 需要插入Phi的位置: 变量 -> 块集合
    pub locations: HashMap<String, HashSet<BasicBlockRef>>,
}

impl PhiInsertion {
    /// 基于支配边界计算Phi插入位置
    pub fn compute(
        variables: &HashMap<String, HashMap<BasicBlockRef, Value>>,
        dominance_frontiers: &DominanceFrontiers,
    ) -> Self {
        let mut locations = HashMap::new();

        for (var, defs) in variables {
            let mut phi_blocks = HashSet::new();
            let mut worklist: Vec<_> = defs.keys().cloned().collect();
            let mut visited = HashSet::new();

            while let Some(block) = worklist.pop() {
                if !visited.insert(block) {
                    continue;
                }

                if let Some(df) = dominance_frontiers.frontiers.get(&block) {
                    for &frontier_block in df {
                        if phi_blocks.insert(frontier_block) {
                            // 如果frontier_block不在定义块中，加入worklist
                            if !defs.contains_key(&frontier_block) {
                                worklist.push(frontier_block);
                            }
                        }
                    }
                }
            }

            if !phi_blocks.is_empty() {
                locations.insert(var.clone(), phi_blocks);
            }
        }

        Self { locations }
    }
}
