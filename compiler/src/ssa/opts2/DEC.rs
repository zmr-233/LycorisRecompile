//! 死代码消除 (DCE)
//!
//! 该优化会移除所有对程序最终结果没有贡献的指令和块参数。
//! 它采用迭代的 "Mark and Sweep" 算法：
//! 1. 循环执行以下步骤，直到没有代码被改变：
//!    a. Mark-Sweep 指令: 从有副作用的指令开始，反向追溯并标记所有有用的指令，然后移除未标记的。
//!    b. Mark-Sweep 块参数: 识别从未在函数中任何地方被使用的参数，并从块定义及其所有前驱的跳转指令中移除它们。
//!
//! 注意: 这个Pass应该在不可达代码消除 (remove_unreach) 之后运行，
//! 因为它假设所有代码块都是可达的。

use crate::prelude::*;
use crate::ssa::ctx::{CoreContext, FuncContext};
use crate::ssa::dfg::DataFlowGraph;
use crate::ssa::ir::*;
use std::collections::{HashSet, VecDeque};

/// 执行死代码消除 (DCE) 的主循环
pub fn run_dce(func_ctx: &mut FuncContext, core_ctx: &mut CoreContext) -> CEResult<bool> {
    let mut total_changed = false;
    loop {
        let mut changed_this_iteration = false;

        if run_useless_instruction_elimination(func_ctx, core_ctx)? {
            changed_this_iteration = true;
        }

        // **彻底重写**: 运行新的、更健壮的块参数消除逻辑
        if run_dead_block_argument_elimination_v2(func_ctx, core_ctx)? {
            changed_this_iteration = true;
        }

        if changed_this_iteration {
            total_changed = true;
        } else {
            break;
        }
    }
    Ok(total_changed)
}

/// 消除无用的指令
fn run_useless_instruction_elimination(
    func_ctx: &mut FuncContext,
    _core_ctx: &mut CoreContext,
) -> CEResult<bool> {
    let func = &mut func_ctx.func;
    let mut live_insts = HashSet::<Inst>::new();
    let mut worklist = VecDeque::<Inst>::new();

    // --- Mark Phase ---
    for block in func.layout.blocks() {
        for inst in func.layout.block_insts(block) {
            if let Some(inst_data) = func.dfg.insts.get(inst) {
                if has_side_effects(inst_data) {
                    if live_insts.insert(inst) {
                        worklist.push_back(inst);
                    }
                }
            }
        }
    }

    while let Some(live_inst) = worklist.pop_front() {
        if let Some(inst_data) = func.dfg.insts.get(live_inst) {
            for_each_operand(inst_data, &func.dfg, |operand| {
                // **核心修复**: 在检查值的类型之前，首先解析其别名。
                // 这确保了 liveness 能够跨越别名链进行传播。
                let resolved_operand = func.dfg.resolve_aliases(operand);
                if let ValueData::Inst { inst: def_inst, .. } =
                    *func.dfg.valuedata(resolved_operand)
                {
                    if live_insts.insert(def_inst) {
                        worklist.push_back(def_inst);
                    }
                }
            });
        }
    }

    // --- Sweep Phase ---
    let mut insts_to_remove = Vec::new();
    for block in func.layout.blocks() {
        for inst in func.layout.block_insts(block) {
            if !live_insts.contains(&inst) {
                insts_to_remove.push(inst);
            }
        }
    }

    if !insts_to_remove.is_empty() {
        for inst in insts_to_remove {
            if func.layout.inst_block(inst).is_some() {
                func.layout.remove_inst(inst);
            }
        }
        return Ok(true);
    }

    Ok(false)
}

/// **V2版本**: 消除无用的块参数 (别名感知且更健壮)
fn run_dead_block_argument_elimination_v2(
    func_ctx: &mut FuncContext,
    _core_ctx: &mut CoreContext,
) -> CEResult<bool> {
    // --- 阶段 1: 分析 (别名感知) ---
    let mut used_values = HashSet::<Value>::new();
    let all_insts: Vec<_> = func_ctx
        .func
        .layout
        .blocks()
        .flat_map(|b| func_ctx.func.layout.block_insts(b))
        .collect();

    for inst in all_insts {
        if let Some(inst_data) = func_ctx.func.dfg.insts.get(inst) {
            for_each_operand(inst_data, &func_ctx.func.dfg, |operand| {
                // **核心修复**: 在将值放入 used 集合之前，解析其别名
                used_values.insert(func_ctx.func.dfg.resolve_aliases(operand));
            });
        }
    }

    // --- 阶段 2: 收集需要修改的信息 ---
    let mut modifications = Vec::<(Block, Vec<usize>)>::new();
    for block in func_ctx.func.layout.blocks() {
        // 作为一个过程内优化，DEC 绝不能修改函数的外部接口。
        // 函数的入口块参数等同于函数的签名，修改它们是过程间优化 (如 function_simplification) 的职责。
        // 因此，我们明确禁止 DEC 修改入口块的参数。
        if block == func_ctx.func.entry {
            continue;
        }

        let params = func_ctx.func.dfg.block_params(block);
        if params.is_empty() {
            continue;
        }

        let mut unused_indices = Vec::new();
        for (i, &param_val) in params.iter().enumerate() {
            // **核心修复**: 检查参数时，同样解析其别名
            let resolved_param = func_ctx.func.dfg.resolve_aliases(param_val);
            if !used_values.contains(&resolved_param) {
                unused_indices.push(i);
            }
        }

        if !unused_indices.is_empty() {
            // 为了安全地移除，我们需要反向排序索引
            unused_indices.sort_unstable_by(|a, b| b.cmp(a));
            modifications.push((block, unused_indices));
        }
    }

    if modifications.is_empty() {
        return Ok(false);
    }

    // --- 阶段 3: 应用修改 ---
    for (block, unused_indices) in modifications {
        // 3a. 修改所有前驱跳转指令的参数列表
        let preds: Vec<_> = func_ctx.cfg.pred_iter(block).cloned().collect();
        for pred in preds {
            // **修复**: 为了解决借用冲突，我们将对 `dfg` 的可变借用拆分。
            // 我们不能通过 `func_ctx.func.dfg.insts.get_mut()` 持有一个长生命周期的借用，
            // 然后再尝试通过 `func_ctx.func.dfg.valuevec_mut()` 进行另一次可变借用。
            // 通过分别借用 `dfg` 的不同字段，可以向编译器证明这些操作是安全的。
            let insts = &mut func_ctx.func.dfg.insts;
            let jump_tables = &mut func_ctx.func.dfg.jump_tables;
            let value_vecs = &mut func_ctx.func.dfg.value_vecs;

            if let Some(term_inst) = insts.get_mut(pred.inst) {
                let destinations = term_inst.branch_destination_mut(jump_tables);
                for dest in destinations {
                    if dest.block() == block {
                        // 直接操作拆分借用后的 `value_vecs`
                        let args_vec = &mut value_vecs[dest.args];
                        for &index_to_remove in &unused_indices {
                            args_vec.remove(index_to_remove);
                        }
                    }
                }
            }
        }

        // 3b. 修改块本身的参数列表
        for &index_to_remove in &unused_indices {
            let param_to_remove = func_ctx.func.dfg.block_params(block)[index_to_remove];
            func_ctx.func.dfg.remove_block_param(param_to_remove);
        }
    }

    Ok(true)
}

/// 检查指令是否具有副作用。
fn has_side_effects(inst_data: &InstructionData) -> bool {
    use InstructionData::*;
    match inst_data {
        Store { .. } | ArrayPut { .. } | GlobalScalarSet { .. } => true,
        Call { .. } | ReturnCall { .. } => true,
        Jump { .. } | BranchTable { .. } | Brif { .. } | Return { .. } | Unreachable => true,
        _ => false,
    }
}

/// 辅助函数，用于遍历一个指令的所有Value操作数
fn for_each_operand(
    inst_data: &InstructionData,
    dfg: &DataFlowGraph,
    mut action: impl FnMut(Value),
) {
    use InstructionData::*;
    match inst_data {
        Binary { lhs, rhs, .. } => {
            action(*lhs);
            action(*rhs);
        }
        Unary { val, .. } => action(*val),
        Cast { val, .. } => action(*val),
        Call { args, .. } | ReturnCall { args, .. } => {
            for &arg in dfg.valuevec(*args) {
                action(arg);
            }
        }
        ArrayGet {
            ptr,
            indices,
            token,
            ..
        } => {
            action(*ptr);
            for &idx in dfg.valuevec(*indices) {
                action(idx);
            }
            action(*token);
        }
        ArrayPut {
            ptr,
            indices,
            value,
            token,
            ..
        } => {
            action(*ptr);
            for &idx in dfg.valuevec(*indices) {
                action(idx);
            }
            action(*value);
            action(*token);
        }
        ArraySlice { ptr, sdims, .. } => {
            action(*ptr);
            for &dim in dfg.valuevec(*sdims) {
                action(dim);
            }
        }
        Load { addr, token, .. } => {
            action(*addr);
            action(*token);
        }
        Store {
            addr, value, token, ..
        } => {
            action(*addr);
            action(*value);
            action(*token);
        }
        GlobalScalarGet { global, token, .. } => {
            action(*global);
            action(*token);
        }
        GlobalScalarSet {
            global,
            value,
            token,
            ..
        } => {
            action(*global);
            action(*value);
            action(*token);
        }
        // **修复**: 完整地处理 BranchTable 的所有操作数
        BranchTable { cond, table } => {
            action(*cond);
            // **修复**: 使用 JumpTableData 提供的 all_branches() API 来访问跳转目标
            for target in dfg.jump_tables.get(*table).unwrap().all_branches() {
                // 遍历每个目标块的参数
                for &arg in dfg.valuevec(target.args) {
                    action(arg);
                }
            }
        }
        Brif { cond, targets, .. } => {
            action(*cond);
            for target in targets {
                for &arg in dfg.valuevec(target.args) {
                    action(arg);
                }
            }
        }
        Jump { target } => {
            for &arg in dfg.valuevec(target.args) {
                action(arg);
            }
        }
        Return { returns } => {
            for &ret in dfg.valuevec(*returns) {
                action(ret);
            }
        }
        ArrayAlloc { .. } | StackAddr { .. } | GlobalAddr { .. } | Unreachable => {}
    }
}
