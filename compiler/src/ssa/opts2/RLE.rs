//! RLE - Redundant Load Elimination (冗余加载消除)
//!
//! 此优化过程的目标是识别并消除在相同内存状态下对相同地址的冗余加载。
//!
//! 算法流程 (基于支配树和内存对象):
//! 1. 按照支配树的前序遍历所有基本块。
//! 2. 维护一个 `available_loads` 哈希表，其结构为 `HashMap<MemoryObject, HashMap<Value, Value>>`。
//!    - 外层键是内存对象，内层键是加载地址，内层值是加载结果。
//! 3. 遍历块内指令：
//!    a. 如果指令是 `load`：
//!       - 推断其令牌所属的内存对象。
//!       - 在该对象的缓存中查找地址。如果找到，则消除冗余加载。
//!       - 如果未找到，则添加到该对象的缓存中。
//!    b. 如果指令是 `store`：
//!       - 推断其令牌所属的内存对象。
//!       - 只清空该特定内存对象的加载缓存。
//!    c. 如果指令是 `call` 或其他具有未知副作用的操作：
//!       - 清空所有缓存。
//! 5. 递归地访问支配树中的子节点。

use crate::prelude::*;
use crate::ssa::{
    ctx::{CoreContext, FuncContext},
    ir::*,
};
use std::collections::HashMap;

/// RLE 优化的主入口函数
pub fn run_rle(func_ctx: &mut FuncContext, _core_ctx: &mut CoreContext) {
    let mut rle = RedundantLoadElim::new(func_ctx);
    rle.run();
}

/// RLE 优化过程的结构体
struct RedundantLoadElim<'a> {
    func_ctx: &'a mut FuncContext,
}

impl<'a> RedundantLoadElim<'a> {
    fn new(func_ctx: &'a mut FuncContext) -> Self {
        Self { func_ctx }
    }

    pub fn run(&mut self) {
        let entry_block = if let Some(block) = self.func_ctx.func.layout.entry_block() {
            block
        } else {
            return;
        };

        let mut available_loads = HashMap::new();
        self.visit_block(entry_block, &mut available_loads);
    }

    fn visit_block(
        &mut self,
        block: Block,
        available_loads: &mut HashMap<MemoryObject, HashMap<Value, Value>>,
    ) {
        let mut local_available_loads = available_loads.clone();
        let mut insts_to_remove = Vec::new();

        for inst in self
            .func_ctx
            .func
            .layout
            .block_insts(block)
            .collect::<Vec<_>>()
        {
            let inst_data = self.func_ctx.func.dfg.insts[inst];

            match inst_data {
                InstructionData::Load { addr, token, .. } => {
                    let resolved_addr = self.func_ctx.func.dfg.resolve_aliases(addr);
                    if let Some(mem_obj) = self.get_memory_object_for_value(token) {
                        let obj_loads = local_available_loads.entry(mem_obj).or_default();
                        if let Some(&original_value) = obj_loads.get(&resolved_addr) {
                            let redundant_result = self.func_ctx.func.dfg.first_result(inst);
                            self.func_ctx
                                .func
                                .dfg
                                .change_to_alias(redundant_result, original_value);
                            insts_to_remove.push(inst);
                        } else {
                            let result = self.func_ctx.func.dfg.first_result(inst);
                            obj_loads.insert(resolved_addr, result);
                        }
                    }
                }
                InstructionData::Store { token, .. } => {
                    if let Some(mem_obj) = self.get_memory_object_for_value(token) {
                        // 精确失效：只清空被写入对象的缓存
                        local_available_loads.remove(&mem_obj);
                    } else {
                        // 如果无法确定对象，则保守地清空所有
                        local_available_loads.clear();
                    }
                }
                _ => {
                    if self.has_strong_memory_side_effects(&inst_data) {
                        // 强副作用（如call）会使所有缓存失效
                        local_available_loads.clear();
                    }
                }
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
            self.visit_block(child_block, &mut local_available_loads);
        }
    }

    /// 从一个值（通常是令牌）追溯其所属的内存对象
    fn get_memory_object_for_value(&self, val: Value) -> Option<MemoryObject> {
        let mut current_val = self.func_ctx.func.dfg.resolve_aliases(val);
        loop {
            match self.func_ctx.func.dfg.valuedata(current_val) {
                ValueData::Inst { inst, .. } => {
                    match self.func_ctx.func.dfg.insts[*inst] {
                        InstructionData::ArrayAlloc { .. } => {
                            return Some(MemoryObject::ArrayAlloc { inst: *inst });
                        }
                        InstructionData::StackAddr { slot, .. } => {
                            return Some(MemoryObject::StackSlot { slot });
                        }
                        InstructionData::GlobalAddr { global, .. } => {
                            return Some(MemoryObject::Global { symbol: global });
                        }
                        // 跟随令牌依赖链
                        InstructionData::Store { token, .. }
                        | InstructionData::ArrayPut { token, .. }
                        | InstructionData::GlobalScalarSet { token, .. } => {
                            current_val = token;
                        }
                        // 对于Load等只消费令牌的指令，无法再追溯，返回None
                        _ => return None,
                    }
                }
                ValueData::GlobalSymbol { sym, .. } => {
                    return Some(MemoryObject::Global { symbol: *sym });
                }
                ValueData::BlockParam { block, idx, .. } => {
                    // TODO: 需要更复杂的分析来处理跨块的内存对象传递
                    // 目前简单返回None
                    return None;
                }
                _ => return None,
            }
        }
    }

    /// 判断指令是否有强内存副作用（清空所有缓存）
    fn has_strong_memory_side_effects(&self, inst_data: &InstructionData) -> bool {
        matches!(
            inst_data,
            InstructionData::Call { .. } | InstructionData::ReturnCall { .. }
        )
    }
}
