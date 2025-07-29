use crate::{prelude::*, ssa::ir::*};
use std::collections::{HashMap, HashSet};

/// 从一个块的终止指令获取其所有后继块。
fn get_successors(term: &Control) -> Vec<BlockRef> {
    match term {
        Control::Jump { target, .. } => vec![*target],
        Control::Branch {
            then_block,
            else_block,
            ..
        } => vec![*then_block, *else_block],
        Control::Select {
            targets, fallback, ..
        } => {
            let mut succs = targets.clone();
            succs.push(*fallback);
            succs
        }
        Control::Return { .. } | Control::Unreachable => vec![],
    }
}

/// 为一个函数构建前驱图。
// FIX: 此函数现在需要 SSAContext 来访问块数据。
fn get_predecessors(func: &Function, ssa_ctx: &SSAContext) -> HashMap<BlockRef, Vec<BlockRef>> {
    let mut predecessors = HashMap::<BlockRef, Vec<BlockRef>>::new();
    // FIX: 遍历函数的 block_list，而不是它自己的 blocks 映射。
    for &block_ref in &func.block_list {
        // FIX: 从全局上下文中获取块数据。
        if let Some(block_data) = ssa_ctx.blocks.get(block_ref) {
            if let Some(bb) = block_data.as_basic() {
                if let Some(term) = &bb.term {
                    for succ in get_successors(term) {
                        predecessors.entry(succ).or_default().push(block_ref);
                    }
                }
            }
        }
    }
    predecessors
}

/// 存储一个函数内所有基本块的支配关系。
#[derive(Debug, Clone)]
pub struct DominatorTree {
    /// 映射一个块到其直接支配者 (immediate dominator)。
    idoms: HashMap<BlockRef, BlockRef>,
    /// 支配树的邻接表表示（父 -> 子列表）。
    tree: HashMap<BlockRef, Vec<BlockRef>>,
    /// 块的反向后序遍历列表。
    pub rpo: Vec<BlockRef>,
}

impl DominatorTree {
    /// 为给定函数计算支配树。
    // FIX: 需要 SSAContext 来访问块数据。
    pub fn new(func: &Function, ssa_ctx: &SSAContext) -> Self {
        // FIX: 检查 block_list 而不是 blocks。
        if func.block_list.is_empty() {
            return Self {
                idoms: HashMap::new(),
                tree: HashMap::new(),
                rpo: Vec::new(),
            };
        }

        let entry = func.entry;
        let mut visited = HashSet::new();
        let mut post_order = Vec::new();

        // 1. 执行后序遍历 (DFS) 以获得反向后序 (RPO)
        // FIX: 此辅助函数也需要上下文。
        fn post_order_traverse(
            block_ref: BlockRef,
            ssa_ctx: &SSAContext, // 添加上下文用于访问块
            visited: &mut HashSet<BlockRef>,
            post_order: &mut Vec<BlockRef>,
        ) {
            visited.insert(block_ref);
            // FIX: 从全局上下文中获取块。
            if let Some(block) = ssa_ctx.blocks.get(block_ref).and_then(|b| b.as_basic()) {
                if let Some(term) = &block.term {
                    for succ in get_successors(term) {
                        if !visited.contains(&succ) {
                            post_order_traverse(succ, ssa_ctx, visited, post_order);
                        }
                    }
                }
            }
            post_order.push(block_ref);
        }

        post_order_traverse(entry, ssa_ctx, &mut visited, &mut post_order);
        let rpo: Vec<BlockRef> = post_order.into_iter().rev().collect();
        let block_to_rpo_idx: HashMap<BlockRef, usize> =
            rpo.iter().enumerate().map(|(i, &b)| (b, i)).collect();

        // 2. 构建前驱图
        // FIX: 将上下文传递给 get_predecessors。
        let predecessors = get_predecessors(func, ssa_ctx);

        // 3. 计算直接支配者 (idoms)
        let mut idoms: HashMap<BlockRef, BlockRef> = HashMap::new();
        idoms.insert(entry, entry);

        let mut changed = true;
        while changed {
            changed = false;
            // 在 RPO 序上迭代，跳过入口块
            for &b in rpo.iter().skip(1) {
                // 找到第一个已经被处理过的前驱
                let mut new_idom_opt = None;
                if let Some(preds) = predecessors.get(&b) {
                    new_idom_opt = preds.iter().find(|p| idoms.contains_key(p)).copied();
                }

                if let Some(mut new_idom) = new_idom_opt {
                    // 与其他已处理的前驱的支配者求交集
                    if let Some(preds) = predecessors.get(&b) {
                        for &p in preds {
                            if p != new_idom && idoms.contains_key(&p) {
                                new_idom = intersect(p, new_idom, &idoms, &block_to_rpo_idx);
                            }
                        }
                    }

                    if idoms.get(&b) != Some(&new_idom) {
                        idoms.insert(b, new_idom);
                        changed = true;
                    }
                }
            }
        }

        // 寻找两个块在当前支配树中的公共祖先
        fn intersect(
            mut b1: BlockRef,
            mut b2: BlockRef,
            idoms: &HashMap<BlockRef, BlockRef>,
            rpo_map: &HashMap<BlockRef, usize>,
        ) -> BlockRef {
            while b1 != b2 {
                if rpo_map[&b1] > rpo_map[&b2] {
                    b1 = idoms[&b1];
                } else {
                    b2 = idoms[&b2];
                }
            }
            b1
        }

        // 4. 从 idoms 构建支配树的邻接表表示
        let mut tree: HashMap<BlockRef, Vec<BlockRef>> = HashMap::new();
        for (&child, &parent) in &idoms {
            if child != parent {
                tree.entry(parent).or_default().push(child);
            }
        }

        Self { idoms, tree, rpo }
    }

    /// 返回给定块的直接支配者。
    pub fn idom(&self, block: BlockRef) -> Option<BlockRef> {
        self.idoms.get(&block).copied()
    }

    /// 检查 `a` 是否支配 `b`。
    pub fn dominates(&self, a: BlockRef, b: BlockRef) -> bool {
        if a == b {
            return true;
        }
        let mut current = b;
        // 从 b 向上遍历支配树，看是否能遇到 a
        while let Some(&idom) = self.idoms.get(&current) {
            if idom == a {
                return true;
            }
            // 到达根节点（入口块是自身的支配者）
            if idom == current {
                break;
            }
            current = idom;
        }
        false
    }

    /// 返回支配树中一个节点的所有直接子节点。
    pub fn children_of(&self, block: BlockRef) -> &[BlockRef] {
        self.tree.get(&block).map_or(&[], |v| v.as_slice())
    }
}

/// 存储支配边界信息。
#[derive(Debug)]
pub struct DominanceFrontier {
    /// 映射一个块到它的支配边界集合。
    pub frontiers: HashMap<BlockRef, HashSet<BlockRef>>,
}

impl DominanceFrontier {
    /// 基于支配树计算支配边界。
    // FIX: 需要 SSAContext。
    pub fn new(func: &Function, dom_tree: &DominatorTree, ssa_ctx: &SSAContext) -> Self {
        let mut frontiers = HashMap::new();
        // FIX: 检查 block_list。
        if func.block_list.is_empty() {
            return Self { frontiers };
        }

        // FIX: 传递上下文。
        let predecessors = get_predecessors(func, ssa_ctx);

        // 遍历所有块来计算支配边界
        // FIX: 遍历 block_list。
        for &b in &func.block_list {
            let preds = match predecessors.get(&b) {
                Some(p) if p.len() >= 2 => p,
                _ => continue, // 只关心有多个前驱的“汇合点”
            };

            let b_idom = match dom_tree.idom(b) {
                Some(idom) => idom,
                None => continue, // 不可达块
            };

            // 对于每个前驱 p，向上遍历支配树直到到达 b 的直接支配者
            for &p in preds {
                let mut runner = p;
                while runner != b_idom {
                    // 将 b 添加到 runner 的支配边界集合中
                    frontiers.entry(runner).or_default().insert(b);
                    runner = match dom_tree.idom(runner) {
                        Some(idom) if idom != runner => idom,
                        _ => break, // 到达根节点或发生错误
                    };
                }
            }
        }

        Self { frontiers }
    }
}
