// ... (文件顶部的注释和 use 语句保持不变) ...
use crate::{
    prelude::*,
    ssa::ir::{self as ssa, Instruction, Value},
};
use std::collections::{HashMap, HashSet, VecDeque}; // 引入 VecDeque 用于工作列表

const LOOP_NEST_WEIGHT: u32 = 10;
/// 为跨函数调用活跃的变量增加的额外成本。
const CALL_LIVE_BONUS: u32 = 50;

/// 对单个函数执行溢出成本分析。
pub struct SpillCostAnalyzer<'a> {
    func: &'a ssa::Function,
    // --- CFG and Dominator Tree Analysis Results ---
    successors: RefSecMap<BlockRef, Vec<BlockRef>>,
    predecessors: RefSecMap<BlockRef, Vec<BlockRef>>,
    dominators: RefSecMap<BlockRef, HashSet<BlockRef>>,
    idom_tree: RefSecMap<BlockRef, BlockRef>,
    rpo: Vec<BlockRef>,
    block_loop_depth: RefSecMap<BlockRef, u32>,
    // --- Liveness Analysis Results ---
    /// 每个块入口处的活跃变量集合。
    live_in: RefSecMap<BlockRef, HashSet<InstRef>>,
}

impl<'a> SpillCostAnalyzer<'a> {
    pub fn new(func: &'a ssa::Function) -> Self {
        Self {
            func,
            successors: RefSecMap::new(),
            predecessors: RefSecMap::new(),
            dominators: RefSecMap::new(),
            idom_tree: RefSecMap::new(),
            rpo: Vec::new(),
            block_loop_depth: RefSecMap::new(),
            live_in: RefSecMap::new(), // 初始化新字段
        }
    }

    pub fn analyze(&mut self) -> RefSecMap<InstRef, u32> {
        // 阶段 1: CFG 和支配树分析
        self.compute_cfg();
        self.compute_dominators();
        self.compute_immediate_dominators();
        self.compute_rpo();
        self.find_loops_and_depth();

        // 新增阶段: 活跃性分析
        self.compute_liveness();

        // 最终阶段: 成本计算
        self.calculate_costs()
    }

    // ... (compute_cfg, compute_dominators, compute_immediate_dominators, compute_rpo, rpo_dfs, find_loops_and_depth 保持不变) ...
    // --- 阶段 1: 循环分析 ---

    fn compute_cfg(&mut self) {
        for (block_ref, block) in &self.func.blocks {
            if let Some(basic_block) = block.as_basic() {
                if let Some(term) = &basic_block.term {
                    let successors = term.get_successors();
                    self.successors.insert(block_ref, successors.clone());
                    for &succ_ref in &successors {
                        self.predecessors
                            .entry(succ_ref)
                            .unwrap()
                            .or_insert_with(Vec::new)
                            .push(block_ref);
                    }
                }
            }
        }
    }

    fn compute_dominators(&mut self) {
        let entry = self.func.entry;
        let block_refs: Vec<_> = self.func.blocks.keys().collect();
        let all_nodes: HashSet<BlockRef> = block_refs.iter().copied().collect();

        self.dominators.insert(entry, HashSet::from([entry]));
        for &block_ref in &block_refs {
            if block_ref != entry {
                self.dominators.insert(block_ref, all_nodes.clone());
            }
        }

        let mut changed = true;
        while changed {
            changed = false;
            for &block_ref in &block_refs {
                if block_ref == entry {
                    continue;
                }
                let mut new_doms = all_nodes.clone();
                if let Some(preds) = self.predecessors.get(block_ref) {
                    for (i, &pred_ref) in preds.iter().enumerate() {
                        if let Some(pred_doms) = self.dominators.get(pred_ref) {
                            if i == 0 {
                                new_doms = pred_doms.clone();
                            } else {
                                new_doms.retain(|d| pred_doms.contains(d));
                            }
                        }
                    }
                }
                new_doms.insert(block_ref);
                if self.dominators.get(block_ref) != Some(&new_doms) {
                    self.dominators.insert(block_ref, new_doms);
                    changed = true;
                }
            }
        }
    }

    /// 从支配节点集合计算立即支配节点。
    fn compute_immediate_dominators(&mut self) {
        for (node, doms) in &self.dominators {
            // 节点的严格支配者是 dom(n) - {n}
            let mut strict_doms = doms.clone();
            strict_doms.remove(&node);

            for &d1 in &strict_doms {
                // 检查 d1 是否是立即支配者。
                // 如果是，那么 d1 必须支配所有其他的严格支配者。
                let mut is_idom = true;
                for &d2 in &strict_doms {
                    if d1 != d2 {
                        if let Some(d2_doms) = self.dominators.get(d2) {
                            if !d2_doms.contains(&d1) {
                                is_idom = false;
                                break;
                            }
                        }
                    }
                }
                if is_idom {
                    self.idom_tree.insert(node, d1);
                    break;
                }
            }
        }
    }

    /// 计算支配树的逆后序遍历。
    fn compute_rpo(&mut self) {
        let mut post_order = Vec::new();
        let mut visited = HashSet::new();
        let mut children_map: RefSecMap<BlockRef, Vec<BlockRef>> = RefSecMap::new();

        // 构建从父到子的支配树
        for (child, parent) in &self.idom_tree {
            // 修复：对 parent 进行解引用，从 &BlockRef 得到 BlockRef
            children_map
                .entry(*parent)
                .unwrap()
                .or_default()
                .push(child);
        }

        self.rpo_dfs(
            self.func.entry,
            &children_map,
            &mut visited,
            &mut post_order,
        );
        self.rpo = post_order.into_iter().rev().collect();
    }

    fn rpo_dfs(
        &self,
        node: BlockRef,
        children_map: &RefSecMap<BlockRef, Vec<BlockRef>>,
        visited: &mut HashSet<BlockRef>,
        post_order: &mut Vec<BlockRef>,
    ) {
        visited.insert(node);
        if let Some(children) = children_map.get(node) {
            for &child in children {
                if !visited.contains(&child) {
                    self.rpo_dfs(child, children_map, visited, post_order);
                }
            }
        }
        post_order.push(node);
    }

    /// 识别所有循环并计算嵌套深度。
    fn find_loops_and_depth(&mut self) {
        let mut back_edges = Vec::new();
        for (block_ref, succs) in &self.successors {
            for &succ_ref in succs {
                if self
                    .dominators
                    .get(block_ref)
                    .map_or(false, |d| d.contains(&succ_ref))
                {
                    back_edges.push((block_ref, succ_ref)); // (tail -> header)
                }
            }
        }

        // 严谨的实现：按支配树的逆后序（RPO）处理循环头，确保外层循环先被处理。
        let rpo_map: HashMap<_, _> = self.rpo.iter().enumerate().map(|(i, &b)| (b, i)).collect();
        back_edges.sort_by_key(|(_, header)| rpo_map.get(header).copied().unwrap_or(usize::MAX));

        for (tail, header) in back_edges {
            let header_depth = self.block_loop_depth.get(header).copied().unwrap_or(0);
            let loop_depth = header_depth + 1;

            let mut loop_body = HashSet::from([header, tail]);
            let mut worklist = vec![tail];
            while let Some(current) = worklist.pop() {
                if let Some(preds) = self.predecessors.get(current) {
                    for &pred in preds {
                        if loop_body.insert(pred) {
                            worklist.push(pred);
                        }
                    }
                }
            }

            for &block_in_loop in &loop_body {
                let current_depth = self
                    .block_loop_depth
                    .entry(block_in_loop)
                    .unwrap()
                    .or_insert(0);
                *current_depth = std::cmp::max(*current_depth, loop_depth);
            }
        }
    }

    /// 新增：计算函数内所有值的活跃性。
    fn compute_liveness(&mut self) {
        let mut use_sets: RefSecMap<BlockRef, HashSet<InstRef>> = RefSecMap::new();
        let mut def_sets: RefSecMap<BlockRef, HashSet<InstRef>> = RefSecMap::new();

        // 1. 计算每个块的 use 和 def 集合
        for (block_ref, block) in &self.func.blocks {
            if let Some(bb) = block.as_basic() {
                let mut uses = HashSet::new();
                let mut defs = HashSet::new();
                let all_insts = bb.inst.iter().chain(bb.term.iter().flat_map(|t| t.get_defining_insts()));
                
                for inst_ref in all_insts {
                    // 如果指令定义了一个值，它就在这个块被 def
                    defs.insert(*inst_ref);
                    // 检查指令的 use
                    let inst = &self.func.instructions[*inst_ref];
                    for used_val in inst.get_uses() {
                        if let Value::InstValue(def_inst) = *used_val {
                            // 如果一个 use 在本块中没有被 def，它就是真正的 use
                            if !defs.contains(&def_inst) {
                                uses.insert(def_inst);
                            }
                        }
                    }
                }
                use_sets.insert(block_ref, uses);
                def_sets.insert(block_ref, defs);
            }
        }

        // 2. 迭代数据流方程
        let mut changed = true;
        while changed {
            changed = false;
            // 按逆后序遍历以加快收敛
            for &block_ref in self.rpo.iter().rev() {
                // live_out[B] = U (for S in succ(B)) live_in[S]
                let mut live_out = HashSet::new();
                if let Some(succs) = self.successors.get(block_ref) {
                    for succ in succs {
                        if let Some(succ_live_in) = self.live_in.get(*succ) {
                            live_out.extend(succ_live_in);
                        }
                    }
                }

                // live_in[B] = use[B] U (live_out[B] - def[B])
                let mut new_live_in = use_sets.get(block_ref).cloned().unwrap_or_default();
                let mut live_out_minus_def = live_out;
                if let Some(defs) = def_sets.get(block_ref) {
                    live_out_minus_def.retain(|v| !defs.contains(v));
                }
                new_live_in.extend(live_out_minus_def);

                if self.live_in.get(block_ref) != Some(&new_live_in) {
                    self.live_in.insert(block_ref, new_live_in);
                    changed = true;
                }
            }
        }
    }

    /// 最终阶段: 成本计算
    fn calculate_costs(&self) -> RefSecMap<InstRef, u32> {
        let mut costs: RefSecMap<InstRef, u32> = RefSecMap::new();

        for (block_ref, block) in &self.func.blocks {
            if let Some(basic_block) = block.as_basic() {
                let depth = self.block_loop_depth.get(block_ref).copied().unwrap_or(0);
                let base_weight = if depth > 0 {
                    LOOP_NEST_WEIGHT.pow(depth)
                } else {
                    1
                };

                let all_insts = basic_block.inst.iter().chain(basic_block.term.iter().flat_map(|t| t.get_defining_insts()));
                for inst_ref in all_insts {
                    // 1. 累加基于使用次数的成本
                    let inst = &self.func.instructions[*inst_ref];
                    for used_val in inst.get_uses() {
                        if let Value::InstValue(def_inst) = *used_val {
                            *costs.entry(def_inst).unwrap().or_insert(0) += base_weight;
                        }
                    }

                    // 2. 检查是否是 Call 指令，并为跨调用活跃变量增加额外成本
                    if let Instruction::CallDirect { .. } | Instruction::CallClosure { .. } = inst {
                        // live_out(B) = U live_in(S) for S in succ(B)
                        let mut live_at_call = HashSet::new();
                        if let Some(succs) = self.successors.get(block_ref) {
                             for succ in succs {
                                if let Some(succ_live_in) = self.live_in.get(*succ) {
                                    live_at_call.extend(succ_live_in);
                                }
                            }
                        }
                        for live_inst in live_at_call {
                             *costs.entry(live_inst).unwrap().or_insert(0) += CALL_LIVE_BONUS;
                        }
                    }
                }
            }
        }
        costs
    }
}

// --- 为 IR 指令添加辅助方法 ---
trait GetUses {
    fn get_uses(&self) -> Vec<&Value>;
    fn get_defining_insts(&self) -> Vec<&InstRef> { vec![] }
}

impl GetUses for Instruction {
    fn get_uses(&self) -> Vec<&Value> {
        match self {
            Instruction::Op { vals, .. } => vals.0.iter().collect(),
            Instruction::CallDirect { args, .. } | Instruction::CallClosure { args, .. } => {
                args.0.iter().collect()
            }
            Instruction::GetElemPtr { base, path, .. } => {
                let mut uses = vec![base];
                for step in path {
                    if let ssa::GepStep::Index { idx, .. } = step {
                        uses.push(idx);
                    }
                }
                uses
            }
            Instruction::Load { ptr, .. } => vec![ptr],
            Instruction::Store { ptr, val, .. } => vec![ptr, val],
            _ => vec![],
        }
    }
}

impl GetUses for ssa::Control {
    fn get_uses(&self) -> Vec<&Value> {
        match self {
            ssa::Control::Jump { args, .. } => args.0.iter().collect(),
            ssa::Control::Branch {
                cond,
                then_args,
                else_args,
                ..
            } => {
                let mut uses = vec![cond];
                uses.extend(then_args.0.iter());
                uses.extend(else_args.0.iter());
                uses
            }
            ssa::Control::Return { val } => val.as_ref().map_or(vec![], |v| vec![v]),
            _ => vec![],
        }
    }
    
    fn get_defining_insts(&self) -> Vec<&InstRef> {
        match self {
            // In a real compiler, some terminators might define values (e.g. invoke).
            _ => vec![]
        }
    }
}

impl ssa::Control {
    fn get_successors(&self) -> Vec<BlockRef> {
        match self {
            ssa::Control::Jump { target, .. } => vec![*target],
            ssa::Control::Branch {
                then_block,
                else_block,
                ..
            } => vec![*then_block, *else_block],
            ssa::Control::Return { .. } | ssa::Control::Unreachable => vec![],
            ssa::Control::Select {
                targets, fallback, ..
            } => {
                let mut succs = targets.clone();
                succs.push(*fallback);
                succs
            }
        }
    }
}
