//! Dominator Tree Analysis -- Semi-NCA

use crate::prelude::*;
use crate::ssa::ir::*;
use std::collections::{HashMap, HashSet};

/// 支配树结构
#[derive(Debug, Clone)]
pub struct DominatorTree {
    /// 立即支配者映射: 块 -> 立即支配者
    /// idom[b] = a 表示 a 是 b 的立即支配者
    pub idom: HashMap<BasicBlockRef, BasicBlockRef>,

    /// 支配树的子节点: 块 -> 被它立即支配的块集合
    pub children: HashMap<BasicBlockRef, Vec<BasicBlockRef>>,

    /// 逆后序遍历顺序
    pub rpo: Vec<BasicBlockRef>,

    /// 逆后序编号: 块 -> RPO编号
    pub rpo_number: HashMap<BasicBlockRef, usize>,

    /// 入口块
    pub entry: BasicBlockRef,
}

impl DominatorTree {
    /// 计算函数的支配树
    pub fn compute(module: &Module, func_ref: FunctionRef) -> Self {
        let func = &module.ref_pool.functions[func_ref];
        let entry = func.entry;

        // 1. 计算逆后序遍历(RPO)
        let (rpo, rpo_number) = compute_rpo(module, func, entry);

        // 2. 初始化数据结构
        let mut idom = HashMap::new();
        let mut semi = HashMap::new();
        let mut ancestor = HashMap::new();
        let mut best = HashMap::new();
        let mut bucket: HashMap<BasicBlockRef, Vec<BasicBlockRef>> = HashMap::new();

        // 设置所有块的初始semi值为自己的RPO编号
        for (i, &block) in rpo.iter().enumerate() {
            semi.insert(block, i);
            bucket.insert(block, Vec::new());
        }

        // 3. 计算半支配者(Semi-dominators)
        // 按逆RPO顺序处理（除了入口块）
        for i in (1..rpo.len()).rev() {
            let w = rpo[i];

            // 对每个前驱
            if let Some(preds) = get_predecessors(module, func_ref, w) {
                for &v in preds {
                    let u = eval(&mut ancestor, &mut best, &semi, &rpo_number, v);
                    if let Some(&semi_u) = semi.get(&u) {
                        if let Some(semi_w) = semi.get_mut(&w) {
                            if semi_u < *semi_w {
                                *semi_w = semi_u;
                            }
                        }
                    }
                }
            }

            // 将w加入其半支配者的bucket
            if let Some(&semi_w) = semi.get(&w) {
                let semi_block = rpo[semi_w];
                bucket.get_mut(&semi_block).unwrap().push(w);
            }

            // Link w to its parent in DFS tree
            if i > 0 {
                let parent = rpo[i - 1];
                link(&mut ancestor, &mut best, parent, w);
            }

            // 处理bucket中的节点
            let parent = if i > 0 { Some(rpo[i - 1]) } else { None };
            if let Some(p) = parent {
                let bucket_p = bucket.get_mut(&p).unwrap().clone();
                bucket.get_mut(&p).unwrap().clear();

                for &v in &bucket_p {
                    let u = eval(&mut ancestor, &mut best, &semi, &rpo_number, v);
                    if semi.get(&u) == semi.get(&v) {
                        idom.insert(v, p);
                    } else {
                        idom.insert(v, u);
                    }
                }
            }
        }

        // 4. 计算立即支配者
        for i in 1..rpo.len() {
            let w = rpo[i];
            if let Some(&dom_w) = idom.get(&w) {
                if semi.get(&dom_w) != semi.get(&w) {
                    if let Some(&idom_dom_w) = idom.get(&dom_w) {
                        idom.insert(w, idom_dom_w);
                    }
                }
            }
        }

        // 5. 构建支配树的children映射
        let mut children = HashMap::new();
        for (&block, &idom_block) in &idom {
            children
                .entry(idom_block)
                .or_insert_with(Vec::new)
                .push(block);
        }

        Self {
            idom,
            children,
            rpo,
            rpo_number,
            entry,
        }
    }

    /// 检查a是否支配b
    pub fn dominates(&self, a: BasicBlockRef, b: BasicBlockRef) -> bool {
        if a == b {
            return true;
        }

        let mut current = b;
        while let Some(&idom) = self.idom.get(&current) {
            if idom == a {
                return true;
            }
            current = idom;
        }

        false
    }

    /// 获取块的立即支配者
    pub fn idom(&self, block: BasicBlockRef) -> Option<BasicBlockRef> {
        self.idom.get(&block).cloned()
    }

    /// 获取块在支配树中的深度
    pub fn depth(&self, block: BasicBlockRef) -> usize {
        let mut depth = 0;
        let mut current = block;

        while let Some(&idom) = self.idom.get(&current) {
            depth += 1;
            current = idom;
        }

        depth
    }

    /// 获取两个块的最近公共支配者(LCA)
    pub fn lca(&self, mut a: BasicBlockRef, mut b: BasicBlockRef) -> BasicBlockRef {
        // 使用RPO编号快速找到LCA
        while a != b {
            let a_num = self.rpo_number[&a];
            let b_num = self.rpo_number[&b];

            if a_num > b_num {
                if let Some(&idom_a) = self.idom.get(&a) {
                    a = idom_a;
                } else {
                    return self.entry;
                }
            } else {
                if let Some(&idom_b) = self.idom.get(&b) {
                    b = idom_b;
                } else {
                    return self.entry;
                }
            }
        }

        a
    }
}

/// 计算逆后序遍历
fn compute_rpo(
    module: &Module,
    func: &Function,
    entry: BasicBlockRef,
) -> (Vec<BasicBlockRef>, HashMap<BasicBlockRef, usize>) {
    let mut visited = HashSet::new();
    let mut post_order = Vec::new();

    // DFS后序遍历
    fn dfs(
        module: &Module,
        func: &Function,
        block: BasicBlockRef,
        visited: &mut HashSet<BasicBlockRef>,
        post_order: &mut Vec<BasicBlockRef>,
    ) {
        if !visited.insert(block) {
            return;
        }

        // 访问后继
        let successors = get_successors(module, func, block);
        for &succ in &successors {
            dfs(module, func, succ, visited, post_order);
        }

        post_order.push(block);
    }

    dfs(module, func, entry, &mut visited, &mut post_order);

    // 逆转得到逆后序
    post_order.reverse();

    // 构建RPO编号映射
    let mut rpo_number = HashMap::new();
    for (i, &block) in post_order.iter().enumerate() {
        rpo_number.insert(block, i);
    }

    (post_order, rpo_number)
}

/// 获取块的前驱
fn get_predecessors(
    module: &Module,
    func_ref: FunctionRef,
    block: BasicBlockRef,
) -> Option<&Vec<BasicBlockRef>> {
    module
        .ref_pool
        .get_ssa_construction_info(func_ref)?
        .block_predecessors
        .get(&block)
}

/// 获取块的后继
fn get_successors(module: &Module, _func: &Function, block: BasicBlockRef) -> Vec<BasicBlockRef> {
    let bb = &module.ref_pool.basic_blocks[block];
    match &bb.terminator {
        Terminator::Jump { target, .. } => vec![*target],
        Terminator::Branch {
            then_target,
            else_target,
            ..
        } => vec![*then_target, *else_target],
        Terminator::Return { .. } | Terminator::Unreachable => vec![],
    }
}

/// Semi-NCA算法的辅助函数
fn eval(
    ancestor: &mut HashMap<BasicBlockRef, BasicBlockRef>,
    best: &mut HashMap<BasicBlockRef, BasicBlockRef>,
    semi: &HashMap<BasicBlockRef, usize>,
    rpo_number: &HashMap<BasicBlockRef, usize>,
    v: BasicBlockRef,
) -> BasicBlockRef {
    if !ancestor.contains_key(&v) {
        return v;
    }

    compress(ancestor, best, semi, rpo_number, v);
    best.get(&v).cloned().unwrap_or(v)
}

fn compress(
    ancestor: &mut HashMap<BasicBlockRef, BasicBlockRef>,
    best: &mut HashMap<BasicBlockRef, BasicBlockRef>,
    semi: &HashMap<BasicBlockRef, usize>,
    rpo_number: &HashMap<BasicBlockRef, usize>,
    v: BasicBlockRef,
) {
    if let Some(&a) = ancestor.get(&v) {
        if ancestor.contains_key(&a) {
            compress(ancestor, best, semi, rpo_number, a);

            let best_v = best.get(&v).cloned().unwrap_or(v);
            let best_a = best.get(&a).cloned().unwrap_or(a);

            if semi[&best_a] < semi[&best_v] {
                best.insert(v, best_a);
            }

            if let Some(&ancestor_a) = ancestor.get(&a) {
                ancestor.insert(v, ancestor_a);
            }
        }
    }
}

fn link(
    ancestor: &mut HashMap<BasicBlockRef, BasicBlockRef>,
    best: &mut HashMap<BasicBlockRef, BasicBlockRef>,
    v: BasicBlockRef,
    w: BasicBlockRef,
) {
    ancestor.insert(w, v);
    best.insert(w, w);
}
