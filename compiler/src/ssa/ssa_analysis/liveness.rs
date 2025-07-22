//! 活跃性分析
//!
//! 计算变量的活跃性信息，用于优化和寄存器分配

use crate::prelude::*;
use crate::ssa::ir::*;
use std::collections::{HashMap, HashSet};

/// 活跃性分析结果
#[derive(Debug, Clone)]
pub struct LivenessInfo {
    /// 每个块的live-in集合: 进入块时活跃的变量
    pub live_in: HashMap<BasicBlockRef, HashSet<String>>,

    /// 每个块的live-out集合: 离开块时活跃的变量
    pub live_out: HashMap<BasicBlockRef, HashSet<String>>,

    /// 每个块内定义的变量
    pub defs: HashMap<BasicBlockRef, HashSet<String>>,

    /// 每个块内使用的变量 -- 在定义前使用
    pub uses: HashMap<BasicBlockRef, HashSet<String>>,
}

impl LivenessInfo {
    /// 计算函数的活跃性信息
    pub fn compute(module: &Module, func_ref: FunctionRef) -> Self {
        let mut live_in: HashMap<BasicBlockRef, HashSet<String>> = HashMap::new();
        let mut live_out: HashMap<BasicBlockRef, HashSet<String>> = HashMap::new();
        let mut defs: HashMap<BasicBlockRef, HashSet<String>> = HashMap::new();
        let mut uses: HashMap<BasicBlockRef, HashSet<String>> = HashMap::new();

        // 获取SSA构造信息
        let func = &module.ref_pool.functions[func_ref];
        let construction_info = module
            .ref_pool
            .get_ssa_construct_info(func_ref)
            .expect("Missing SSA construction info for liveness analysis");

        // 1. 初始化每个块的def和use集合
        // 收集函数中的所有块
        let mut all_blocks = HashSet::new();
        all_blocks.insert(func.entry); // 添加入口块

        // 从SSA构造信息中收集所有提到的块
        for (block, preds) in &construction_info.block_predecessors {
            all_blocks.insert(*block);
            for &pred in preds {
                all_blocks.insert(pred);
            }
        }

        for &block in &all_blocks {
            let mut block_defs = HashSet::new();
            let mut block_uses = HashSet::new();

            // 从SSA构造信息中获取变量定义和使用
            // 定义: variables中该块有定义的变量
            for (var, var_defs) in &construction_info.variables {
                if var_defs.contains_key(&block) {
                    block_defs.insert(var.clone());
                }
            }

            // 使用: undef_vars中记录的未定义变量
            if let Some(undef_list) = construction_info.undef_vars.get(&block) {
                for (var, _) in undef_list {
                    // 如果变量在使用前没有被定义，则是use
                    if !block_defs.contains(var) {
                        block_uses.insert(var.clone());
                    }
                }
            }

            // 分析块内的指令，收集更多的use信息
            analyze_block_instructions(module, func, block, &mut block_uses, &block_defs);

            defs.insert(block, block_defs);
            uses.insert(block, block_uses);
            live_in.insert(block, HashSet::new());
            live_out.insert(block, HashSet::new());
        }

        // 2. 迭代计算活跃性直到不动点
        let mut changed = true;
        while changed {
            changed = false;

            // 按逆序处理块（从后向前）
            let blocks: Vec<_> = all_blocks.iter().cloned().collect();
            for block in blocks.into_iter().rev() {
                let bb = &module.ref_pool.basic_blocks[block];
                let mut new_live_out = HashSet::new();

                // live_out[B] = ∪ live_in[S] for all successors S of B
                let successors = get_successors(bb);
                for &succ in &successors {
                    if let Some(succ_live_in) = live_in.get(&succ) {
                        new_live_out.extend(succ_live_in.iter().cloned());
                    }
                }

                // 检查是否有变化
                if new_live_out != live_out[&block] {
                    live_out.insert(block, new_live_out.clone());
                    changed = true;
                }

                // live_in[B] = use[B] ∪ (live_out[B] - def[B])
                let mut new_live_in = uses[&block].clone();
                for var in &new_live_out {
                    if !defs[&block].contains(var) {
                        new_live_in.insert(var.clone());
                    }
                }

                if new_live_in != live_in[&block] {
                    live_in.insert(block, new_live_in);
                    changed = true;
                }
            }
        }

        Self {
            live_in,
            live_out,
            defs,
            uses,
        }
    }

    /// 检查变量在块中是否活跃
    pub fn is_live_at_block_entry(&self, var: &str, block: BasicBlockRef) -> bool {
        self.live_in
            .get(&block)
            .map(|set| set.contains(var))
            .unwrap_or(false)
    }

    /// 检查变量在块出口是否活跃
    pub fn is_live_at_block_exit(&self, var: &str, block: BasicBlockRef) -> bool {
        self.live_out
            .get(&block)
            .map(|set| set.contains(var))
            .unwrap_or(false)
    }

    /// 获取所有活跃变量的集合
    pub fn all_live_variables(&self) -> HashSet<String> {
        let mut all_vars = HashSet::new();

        for vars in self.live_in.values() {
            all_vars.extend(vars.iter().cloned());
        }

        for vars in self.live_out.values() {
            all_vars.extend(vars.iter().cloned());
        }

        all_vars
    }

    /// 检查变量是否在任何地方活跃（用于死代码消除）
    pub fn is_variable_live_anywhere(&self, var: &str) -> bool {
        // 检查是否在任何块的live_in或live_out中
        for vars in self.live_in.values() {
            if vars.contains(var) {
                return true;
            }
        }

        for vars in self.live_out.values() {
            if vars.contains(var) {
                return true;
            }
        }

        false
    }
}

/// 分析块内的指令，收集变量使用信息
fn analyze_block_instructions(
    module: &Module,
    _func: &Function,
    block: BasicBlockRef,
    _uses: &mut HashSet<String>,
    _defs: &HashSet<String>,
) {
    // TODO: 这里需要更详细的指令分析
    // 当前实现依赖于SSA构造信息中的undef_vars
    // 在完整实现中，应该遍历块内的所有指令，分析Value的使用

    // 分析终结指令中的变量使用
    let bb = &module.ref_pool.basic_blocks[block];
    match &bb.terminator {
        Terminator::Branch { .. } => {
            // 条件变量被使用
            // TODO: 需要从Value追溯到变量名 如果可能?
        }
        Terminator::Return { returns } => {
            // 返回值被使用
            let _return_values = &module.ref_pool.value_vecs[*returns];
            // TODO: 分析返回值中的变量使用
        }
        _ => {}
    }
}

/// 获取块的后继
fn get_successors(bb: &BasicBlock) -> Vec<BasicBlockRef> {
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

/// 扩展活跃性分析
pub struct ExtendedLivenessAnalysis {
    /// 基本活跃性信息
    pub basic: LivenessInfo,

    /// 变量的定义-使用链
    pub def_use_chains: HashMap<String, DefUseChain>,

    /// 变量的活跃区间
    pub live_intervals: HashMap<String, Vec<LiveInterval>>,
}

/// 定义-使用链
#[derive(Debug, Clone)]
pub struct DefUseChain {
    /// 变量的所有定义位置
    pub defs: Vec<(BasicBlockRef, usize)>, // (块, 指令索引)

    /// 变量的所有使用位置
    pub uses: Vec<(BasicBlockRef, usize)>, // (块, 指令索引)
}

/// 活跃区间
#[derive(Debug, Clone)]
pub struct LiveInterval {
    /// 区间开始位置
    pub start: usize,

    /// 区间结束位置
    pub end: usize,

    /// 区间内的使用位置
    pub use_positions: Vec<usize>,
}
