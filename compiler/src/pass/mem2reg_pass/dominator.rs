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
            // 修复: fallback 是 BlockRef, 不是 Option<BlockRef>
            succs.push(*fallback);
            succs
        }
        Control::Return { .. } | Control::Unreachable => vec![],
    }
}

/// 为一个函数构建前驱图。
fn get_predecessors(func: &Function) -> HashMap<BlockRef, Vec<BlockRef>> {
    let mut predecessors = HashMap::<BlockRef, Vec<BlockRef>>::new();
    for (block_ref, block_data) in &func.blocks {
        if let Some(bb) = block_data.as_basic() {
            if let Some(term) = &bb.term {
                for succ in get_successors(term) {
                    predecessors.entry(succ).or_default().push(block_ref);
                }
            }
        }
    }
    predecessors
}

/// 存储一个函数内所有基本块的支配关系。
#[derive(Debug)]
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
    ///
    /// 此实现基于 Cooper, Harvey, Kennedy 的 "A Simple, Fast Dominance Algorithm"。
    /// 它在反向后序（RPO）上迭代，直到不动点。
    pub fn new(func: &Function) -> Self {
        if func.blocks.is_empty() {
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
        fn post_order_traverse(
            block_ref: BlockRef,
            func: &Function,
            visited: &mut HashSet<BlockRef>,
            post_order: &mut Vec<BlockRef>,
        ) {
            visited.insert(block_ref);
            if let Some(block) = func.blocks.get(block_ref).and_then(|b| b.as_basic()) {
                if let Some(term) = &block.term {
                    for succ in get_successors(term) {
                        if !visited.contains(&succ) {
                            post_order_traverse(succ, func, visited, post_order);
                        }
                    }
                }
            }
            post_order.push(block_ref);
        }

        post_order_traverse(entry, func, &mut visited, &mut post_order);
        let rpo: Vec<BlockRef> = post_order.into_iter().rev().collect();
        let block_to_rpo_idx: HashMap<BlockRef, usize> =
            rpo.iter().enumerate().map(|(i, &b)| (b, i)).collect();

        // 2. 构建前驱图
        let predecessors = get_predecessors(func);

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
                    for &p in predecessors.get(&b).unwrap() {
                        if idoms.contains_key(&p) {
                            new_idom = intersect(p, new_idom, &idoms, &block_to_rpo_idx);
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
                // 支配者的 RPO 索引总是小于被支配者。
                // 我们需要移动 RPO 索引较大的那个（即在支配树中更深的那个）。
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
    pub fn new(func: &Function, dom_tree: &DominatorTree) -> Self {
        let mut frontiers = HashMap::new();
        if func.blocks.is_empty() {
            return Self { frontiers };
        }

        let predecessors = get_predecessors(func);

        // 遍历所有块来计算支配边界
        for b in func.blocks.keys() {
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
