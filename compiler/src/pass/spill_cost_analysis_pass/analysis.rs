use crate::{
    pass::mem2reg_pass::DominatorTree, // 使用高效的 DominatorTree
    prelude::*,
    ssa::ir::{self as ssa, Instruction, Value},
};
use std::collections::{HashMap, HashSet};

const LOOP_NEST_WEIGHT: u32 = 10;
/// 为跨函数调用活跃的变量增加的额外成本。
const CALL_LIVE_BONUS: u32 = 50;

/// 对单个函数执行溢出成本分析。
pub struct SpillCostAnalyzer<'a> {
    func: &'a ssa::Function,
    // --- CFG and Dominator Tree Analysis Results ---
    successors: RefSecMap<BlockRef, Vec<BlockRef>>,
    predecessors: RefSecMap<BlockRef, Vec<BlockRef>>,
    dom_tree: DominatorTree, // 使用重构后的 DominatorTree
    block_loop_depth: RefSecMap<BlockRef, u32>,
    // --- Liveness Analysis Results ---
    live_in: RefSecMap<BlockRef, HashSet<InstRef>>,
}

impl<'a> SpillCostAnalyzer<'a> {
    pub fn new(func: &'a ssa::Function) -> Self {
        Self {
            func,
            successors: RefSecMap::new(),
            predecessors: RefSecMap::new(),
            dom_tree: DominatorTree::new(func), // 在构造时直接计算
            block_loop_depth: RefSecMap::new(),
            live_in: RefSecMap::new(),
        }
    }

    pub fn analyze(&mut self) -> RefSecMap<InstRef, u32> {
        // 阶段 1: CFG 和循环分析
        self.compute_cfg();
        // DominatorTree 已在 new() 中计算完毕
        self.find_loops_and_depth();

        // 阶段 2: 活跃性分析
        self.compute_liveness();

        // 阶段 3: 成本计算
        self.calculate_costs()
    }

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
                            .or_default()
                            .push(block_ref);
                    }
                }
            }
        }
    }

    /// 识别所有循环并计算嵌套深度。
    fn find_loops_and_depth(&mut self) {
        let mut back_edges = Vec::new();
        for (block_ref, succs) in &self.successors {
            for &succ_ref in succs {
                // 后向边 n -> h 的定义是 h 支配 n
                if self.dom_tree.dominates(succ_ref, block_ref) {
                    back_edges.push((block_ref, succ_ref)); // (tail -> header)
                }
            }
        }

        // 使用来自 DominatorTree 的 RPO 序来处理循环头，确保外层循环先被处理。
        let rpo_map: HashMap<_, _> = self
            .dom_tree
            .rpo
            .iter()
            .enumerate()
            .map(|(i, &b)| (b, i))
            .collect();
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

    /// 计算函数内所有值的活跃性。
    fn compute_liveness(&mut self) {
        let mut use_sets: RefSecMap<BlockRef, HashSet<InstRef>> = RefSecMap::new();
        let mut def_sets: RefSecMap<BlockRef, HashSet<InstRef>> = RefSecMap::new();

        // 1. 计算每个块的 use 和 def 集合
        for (block_ref, block) in &self.func.blocks {
            if let Some(bb) = block.as_basic() {
                let mut uses = HashSet::new();
                let mut defs = HashSet::new();
                let all_insts = bb
                    .inst
                    .iter()
                    .chain(bb.term.iter().flat_map(|t| t.get_defining_insts()));

                for inst_ref in all_insts {
                    defs.insert(*inst_ref);
                    let inst = &self.func.instructions[*inst_ref];
                    for used_val in inst.get_uses() {
                        if let Value::InstValue(def_inst) = *used_val {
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
            for &block_ref in self.dom_tree.rpo.iter().rev() {
                let mut live_out = HashSet::new();
                if let Some(succs) = self.successors.get(block_ref) {
                    for succ in succs {
                        if let Some(succ_live_in) = self.live_in.get(*succ) {
                            live_out.extend(succ_live_in);
                        }
                    }
                }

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

                let all_insts = basic_block
                    .inst
                    .iter()
                    .chain(basic_block.term.iter().flat_map(|t| t.get_defining_insts()));
                for inst_ref in all_insts {
                    let inst = &self.func.instructions[*inst_ref];
                    for used_val in inst.get_uses() {
                        if let Value::InstValue(def_inst) = *used_val {
                            *costs.entry(def_inst).unwrap().or_insert(0) += base_weight;
                        }
                    }

                    if let Instruction::CallDirect { .. } | Instruction::CallClosure { .. } = inst {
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
    fn get_defining_insts(&self) -> Vec<&InstRef> {
        vec![]
    }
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
            _ => vec![],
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