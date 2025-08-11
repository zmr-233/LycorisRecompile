//! 全局公共子表达式消除 (Global Common Subexpression Elimination)
//!
//! 此优化过程在支配树上进行，消除在不同基本块中的冗余纯计算。
//!
//! 算法流程:
//! 1. 按照支配树的前序遍历所有基本块。
//! 2. 维护两个独立的哈希表：
//!    - `available_pure_exprs`: 用于纯算术和地址计算。
//!    - `available_loads`: 专门用于 `Load` 指令。
//! 3. 遍历块内指令：
//!    a. 如果指令是可消除的纯计算或Load，在对应的哈希表中查找。
//!       - 如果找到，则为公共子表达式。替换并移除当前指令。
//!       - 如果未找到，添加到对应的哈希表中。
//!    b. 如果指令有副作用：
//!       - 强副作用 (如 `Call`): 清空两个哈希表。
//!       - 内存写操作 (如 `Store`): 只清空 `available_loads` 哈希表。
//! 4. 递归地访问当前块在支配树中的所有子节点。

use crate::prelude::*;
use crate::ssa::{
    ctx::{CoreContext, FuncContext},
    ir::*,
};
use std::collections::HashMap;

/// GCSE 优化的主入口函数
pub fn run_gcse(func_ctx: &mut FuncContext, _core_ctx: &mut CoreContext) {
    //print!("[GCSE] Running Global Common Subexpression Elimination...\n");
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

        let mut available_pure_exprs = HashMap::new();
        let mut available_loads = HashMap::new();

        self.visit_block(entry_block, &mut available_pure_exprs, &mut available_loads);
    }

    /// 递归访问支配树中的块
    fn visit_block(
        &mut self,
        block: Block,
        available_pure_exprs: &mut HashMap<InstructionData, Value>,
        available_loads: &mut HashMap<InstructionData, Value>,
    ) {
        let mut local_pure_exprs = available_pure_exprs.clone();
        let mut local_loads = available_loads.clone();
        let mut insts_to_remove = Vec::new();

        // 修复：通过 .collect() 提前结束对 layout 的不可变借用
        for inst in self
            .func_ctx
            .func
            .layout
            .block_insts(block)
            .collect::<Vec<_>>()
        {
            let original_inst_data = self.func_ctx.func.dfg.insts[inst];
            let resolved_inst_data = self.resolve_inst_aliases(&original_inst_data);

            if self.is_pure_candidate(&resolved_inst_data) {
                if let Some(&original_value) = local_pure_exprs.get(&resolved_inst_data) {
                    self.replace_inst_with_alias(inst, original_value);
                    insts_to_remove.push(inst);
                } else {
                    let results = self.func_ctx.func.dfg.inst_results(inst);
                    if !results.is_empty() {
                        local_pure_exprs.insert(resolved_inst_data, results[0]);
                    }
                }
            } else if self.is_load_candidate(&resolved_inst_data) {
                if let Some(&original_value) = local_loads.get(&resolved_inst_data) {
                    self.replace_inst_with_alias(inst, original_value);
                    insts_to_remove.push(inst);
                } else {
                    let results = self.func_ctx.func.dfg.inst_results(inst);
                    if !results.is_empty() {
                        local_loads.insert(resolved_inst_data, results[0]);
                    }
                }
            } else if self.has_strong_side_effects(&original_inst_data) {
                // 强副作用（如函数调用）会使所有缓存失效
                local_pure_exprs.clear();
                local_loads.clear();
            } else if self.has_memory_write_side_effects(&original_inst_data) {
                // 内存写操作只会使 load 缓存失效
                local_loads.clear();
            }
        }

        for inst in insts_to_remove {
            self.func_ctx.func.layout.remove_inst(inst);
        }

        // 修复：通过 .collect() 提前结束对 domtree_preorder 的不可变借用
        for child_block in self
            .func_ctx
            .domtree_preorder
            .children(block)
            .collect::<Vec<_>>()
        {
            self.visit_block(child_block, &mut local_pure_exprs, &mut local_loads);
        }
    }

    /// 将指令结果替换为别名
    fn replace_inst_with_alias(&mut self, inst: Inst, original_value: Value) {
        let redundant_results = self.func_ctx.func.dfg.inst_results(inst).to_vec();
        if !redundant_results.is_empty() {
            self.func_ctx
                .func
                .dfg
                .change_to_alias(redundant_results[0], original_value);
        }
    }

    /// 判断指令是否为纯计算候选者
    fn is_pure_candidate(&self, inst_data: &InstructionData) -> bool {
        matches!(
            inst_data,
            InstructionData::Binary { .. }
                | InstructionData::Unary { .. }
                | InstructionData::Cast { .. }
                // ArraySlice 是纯粹的指针计算，没有副作用，是合法的
                | InstructionData::ArraySlice { .. }
                
        )
    }

    /// 判断指令是否为Load候选者
    fn is_load_candidate(&self, inst_data: &InstructionData) -> bool {
        matches!(inst_data, InstructionData::Load { .. })
    }

    /// 判断指令是否有强副作用（清空所有缓存）
    fn has_strong_side_effects(&self, inst_data: &InstructionData) -> bool {
        matches!(
            inst_data,
            InstructionData::Call { .. } | InstructionData::ReturnCall { .. }
        )
    }

    /// 判断指令是否为内存写操作（只清空Load缓存）
    fn has_memory_write_side_effects(&self, inst_data: &InstructionData) -> bool {
        matches!(
            inst_data,
            InstructionData::ArrayAlloc { .. } // 分配新内存，视为写操作
                | InstructionData::ArrayPut { .. }
                | InstructionData::GlobalScalarSet { .. }
                | InstructionData::Store { .. }
        )
    }

    /// 解析指令中的别名，返回一个操作数已全部解析的指令副本
    /// 但是这似乎会修改DataFlowGraph的状态，所以需要谨慎??
    fn resolve_inst_aliases(&mut self, inst_data: &InstructionData) -> InstructionData {
        let dfg = &mut self.func_ctx.func.dfg;
        match *inst_data {
            InstructionData::Binary { op, lhs, rhs } => InstructionData::Binary {
                op,
                lhs: dfg.resolve_aliases(lhs),
                rhs: dfg.resolve_aliases(rhs),
            },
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
            InstructionData::Load {
                addr,
                offset,
                ty,
                token,
            } => InstructionData::Load {
                addr: dfg.resolve_aliases(addr),
                offset,
                ty,
                token: dfg.resolve_aliases(token),
            },
            // 对于没有值操作数的指令，直接返回副本
            InstructionData::StackAddr { .. } | InstructionData::GlobalAddr { .. } => *inst_data,
            _ => *inst_data,
        }
    }
}
