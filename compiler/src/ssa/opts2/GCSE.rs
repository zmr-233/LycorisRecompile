//! 全局公共子表达式消除 (Global Common Subexpression Elimination) - 安全版
//!
//! 此优化过程在支配树上进行，专注于消除真正的纯计算。
//!
//! 算法流程:
//! 1. 按照支配树的前序遍历所有基本块。
//! 2. 维护一个哈希表 `available_exprs` 用于缓存纯计算的结果。
//! 3. 遍历块内指令：
//!    a. 如果指令是纯计算，在哈希表中查找。
//!       - 如果找到，则为公共子表达式。替换并移除当前指令。
//!       - 如果未找到，添加到哈希表中。
//!    b. 如果指令有副作用：
//!       - 强副作用 (如 `Call`): 清空整个哈希表。
//!       - 内存写操作 (如 `Store`): 清除所有地址计算 (`GlobalAddr`, `StackAddr`) 的缓存，
//!         因为它们产生的令牌已失效。
//! 4. 递归地访问当前块在支配树中的所有子节点。
//!
//! 注意: 此版本不再处理 `Load` 指令，该任务由更精确的 RLE 通道负责。

use crate::prelude::*;
use crate::ssa::{
    ctx::{CoreContext, FuncContext},
    ir::*,
};
use std::collections::HashMap;

/// GCSE 优化的主入口函数
pub fn run_gcse(func_ctx: &mut FuncContext, _core_ctx: &mut CoreContext) {
    let mut gcse = GlobalCSE::new(func_ctx);
    gcse.run();
}

/// GCSE 优化过程的结构体
struct GlobalCSE<'a> {
    func_ctx: &'a mut FuncContext,
}

impl<'a> GlobalCSE<'a> {
    /// 创建一个新的 GCSE 实例
    fn new(func_ctx: &'a mut FuncContext) -> Self {
        Self { func_ctx }
    }

    /// 运行优化
    pub fn run(&mut self) {
        let entry_block = if let Some(block) = self.func_ctx.func.layout.entry_block() {
            block
        } else {
            return;
        };

        let mut available_exprs = HashMap::new();
        self.visit_block(entry_block, &mut available_exprs);
    }

    /// 递归访问支配树中的块
    fn visit_block(&mut self, block: Block, available_exprs: &mut HashMap<InstructionData, Value>) {
        let mut local_exprs = available_exprs.clone();
        let mut insts_to_remove = Vec::new();

        for inst in self
            .func_ctx
            .func
            .layout
            .block_insts(block)
            .collect::<Vec<_>>()
        {
            let original_inst_data = self.func_ctx.func.dfg.insts[inst];
            let canonical_inst_data = self.canonicalize_inst(&original_inst_data);

            if self.is_pure_candidate(&canonical_inst_data) {
                if let Some(&original_value) = local_exprs.get(&canonical_inst_data) {
                    self.replace_inst_with_aliases(inst, original_value);
                    insts_to_remove.push(inst);
                } else {
                    let results = self.func_ctx.func.dfg.inst_results(inst);
                    if !results.is_empty() {
                        local_exprs.insert(canonical_inst_data, results[0]);
                    }
                }
            } else if self.has_strong_side_effects(&original_inst_data) {
                // 强副作用（如函数调用）会使所有缓存失效
                local_exprs.clear();
            } else if self.has_memory_write_side_effects(&original_inst_data) {
                // 内存写操作会使地址计算缓存失效
                local_exprs.retain(|inst_data, _| {
                    !matches!(
                        inst_data,
                        InstructionData::GlobalAddr { .. } | InstructionData::StackAddr { .. }
                    )
                });
            }
        }

        for inst in insts_to_remove {
            self.func_ctx.func.layout.remove_inst(inst);
        }

        for child_block in self
            .func_ctx
            .domtree_preorder
            .children(block)
            .collect::<Vec<_>>()
        {
            self.visit_block(child_block, &mut local_exprs);
        }
    }

    /// 将指令的所有结果替换为别名
    fn replace_inst_with_aliases(&mut self, inst: Inst, original_value: Value) {
        let redundant_results = self.func_ctx.func.dfg.inst_results(inst).to_vec();
        if redundant_results.is_empty() {
            return;
        }

        let original_inst = self
            .func_ctx
            .func
            .dfg
            .valuedata(original_value)
            .as_inst()
            .expect("GCSE: Expected original value to be an instruction result")
            .0;
        let original_results = self.func_ctx.func.dfg.inst_results(original_inst).to_vec();

        assert!(redundant_results.len() <= original_results.len());

        for i in 0..redundant_results.len() {
            self.func_ctx
                .func
                .dfg
                .change_to_alias(redundant_results[i], original_results[i]);
        }
    }

    /// 判断指令是否为纯计算候选者
    fn is_pure_candidate(&self, inst_data: &InstructionData) -> bool {
        matches!(
            inst_data,
            InstructionData::Binary { .. }
                | InstructionData::Unary { .. }
                | InstructionData::Cast { .. }
                | InstructionData::ArraySlice { .. }
                | InstructionData::GlobalAddr { .. }
                | InstructionData::StackAddr { .. }
        )
    }

    /// 判断指令是否有强副作用（清空所有缓存）
    fn has_strong_side_effects(&self, inst_data: &InstructionData) -> bool {
        matches!(
            inst_data,
            InstructionData::Call { .. } | InstructionData::ReturnCall { .. }
        )
    }

    /// 判断指令是否为内存写操作（清空地址计算缓存）
    fn has_memory_write_side_effects(&self, inst_data: &InstructionData) -> bool {
        matches!(
            inst_data,
            InstructionData::Store { .. }
                | InstructionData::ArrayAlloc { .. }
                | InstructionData::ArrayPut { .. }
                | InstructionData::GlobalScalarSet { .. }
        )
    }

    /// 判断二元操作是否可交换
    fn is_commutative(&self, op: BinOp) -> bool {
        matches!(
            op,
            BinOp::IAdd | BinOp::IMul | BinOp::And | BinOp::Or |  BinOp::Eq | BinOp::Ne
        )
    }

    /// 解析指令中的别名并进行规范化（例如，排序可交换操作的操作数）
    fn canonicalize_inst(&mut self, inst_data: &InstructionData) -> InstructionData {
        let dfg = &mut self.func_ctx.func.dfg;
        match *inst_data {
            InstructionData::Binary {
                op,
                mut lhs,
                mut rhs,
            } => {
                lhs = dfg.resolve_aliases(lhs);
                rhs = dfg.resolve_aliases(rhs);
                if self.is_commutative(op) && rhs.index() < lhs.index() {
                    std::mem::swap(&mut lhs, &mut rhs);
                }
                InstructionData::Binary { op, lhs, rhs }
            }
            InstructionData::Unary { op, val } => InstructionData::Unary {
                op,
                val: dfg.resolve_aliases(val),
            },
            InstructionData::Cast { val, to } => InstructionData::Cast {
                val: dfg.resolve_aliases(val),
                to,
            },
            InstructionData::ArraySlice { ptr, sdims } => {
                let resolved_sdims = dfg
                    .valuevec(sdims)
                    .iter()
                    .map(|&v| dfg.resolve_aliases(v))
                    .collect::<Vec<_>>();
                let new_sdims_vec = dfg.value_vecs.insert(resolved_sdims);
                InstructionData::ArraySlice {
                    ptr: dfg.resolve_aliases(ptr),
                    sdims: new_sdims_vec,
                }
            }
            // 对于 GlobalAddr 和 StackAddr，我们只关心它们本身，操作数是常量
            InstructionData::GlobalAddr { .. } | InstructionData::StackAddr { .. } => *inst_data,
            // 其他指令类型不进行规范化
            _ => *inst_data,
        }
    }
}
