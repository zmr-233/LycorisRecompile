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
// **修改**: 引入 FuncContexts
use crate::ssa::ctx::{CoreContext, FuncContext, FuncContexts};
use crate::ssa::dfg::DataFlowGraph;
use crate::ssa::ir::*;
use crate::ssa::ir_fmt::FunctionFormatter;
use crate::ssa_log;
use std::collections::{HashSet, VecDeque};

// **新增**: 过程间优化的新入口点
/// 在所有函数上运行DCE，直到整个程序达到不动点。
pub fn run_interprocedural_dce(
    func_ctxs: &mut FuncContexts,
    core_ctx: &mut CoreContext,
) -> CEResult<bool> {
    let mut total_changed = false;
    loop {
        let mut changed_this_iteration = false;
        // 遍历所有函数，对每个函数调用原有的过程内DCE
        for func_ctx in func_ctxs.ctxs.values_mut() {
            if run_dce(func_ctx, core_ctx)? {
                changed_this_iteration = true;
            }
        }

        if changed_this_iteration {
            total_changed = true;
        } else {
            // 如果一次完整的遍历没有做出任何改变，则说明达到了不动点
            break;
        }
    }
    Ok(total_changed)
}

/// 执行死代码消除 (DCE) 的主循环 (原有的过程内函数，保持不变)
pub fn run_dce(func_ctx: &mut FuncContext, core_ctx: &mut CoreContext) -> CEResult<bool> {
    let mut total_changed = false;
    let mut iteration = 0;
    loop {
        iteration += 1;
        ssa_log!(
            debug,
            "DCE Pass: Starting iteration {} for function @{}",
            iteration,
            func_ctx.func.name
        );
        let mut changed_this_iteration = false;

        if run_useless_instruction_elimination(func_ctx, core_ctx)? {
            changed_this_iteration = true;
        }

        if run_dead_block_argument_elimination_v2(func_ctx, core_ctx)? {
            changed_this_iteration = true;
        }

        if changed_this_iteration {
            total_changed = true;
            ssa_log!(debug, "DCE Pass: Iteration {} made changes.", iteration);
        } else {
            ssa_log!(
                debug,
                "DCE Pass: Iteration {} reached a fixed point. Exiting.",
                iteration
            );
            break;
        }
    }
    Ok(total_changed)
}

/// 消除无用的指令
fn run_useless_instruction_elimination(
    func_ctx: &mut FuncContext,
    core_ctx: &mut CoreContext,
) -> CEResult<bool> {
    let formatter = FunctionFormatter::new(&func_ctx.func, core_ctx);
    let mut live_insts = HashSet::<Inst>::new();
    let mut worklist = VecDeque::<Inst>::new();

    // --- Mark Phase (只读) ---
    ssa_log!(trace, "DCE Inst Elim: Starting Mark Phase...");
    for block in func_ctx.func.layout.blocks() {
        for inst in func_ctx.func.layout.block_insts(block) {
            if let Some(inst_data) = func_ctx.func.dfg.insts.get(inst) {
                if has_side_effects(inst_data) {
                    if live_insts.insert(inst) {
                        worklist.push_back(inst);
                     /*    ssa_log!(
                            trace,
                            "  - Found live root (side-effect): {} in {}",
                            formatter.format_instruction(inst),
                            block
                        ); */
                    }
                }
            }
        }
    }
    ssa_log!(trace, "DCE Inst Elim: Found {} live roots.", worklist.len());

    ssa_log!(trace, "DCE Inst Elim: Propagating liveness...");
    while let Some(live_inst) = worklist.pop_front() {
    /*     ssa_log!(
            trace,
            "  - Processing live inst: {}",
            formatter.format_instruction(live_inst)
        ); */
        if let Some(inst_data) = func_ctx.func.dfg.insts.get(live_inst) {
            for_each_operand(inst_data, &func_ctx.func.dfg, |operand| {
                ssa_log!(trace, "    - Operand: {}", operand);
                let resolved_operand = func_ctx.func.dfg.resolve_aliases(operand);
                if resolved_operand != operand {
                    ssa_log!(trace, "      - Resolved alias to: {}", resolved_operand);
                }

                if let ValueData::Inst { inst: def_inst, .. } =
                    *func_ctx.func.dfg.valuedata(resolved_operand)
                {
                    if live_insts.insert(def_inst) {
                        worklist.push_back(def_inst);
                        ssa_log!(
                            trace,
                            "      - Marking defining inst {} as LIVE and adding to worklist.",
                            def_inst
                        );
                    } else {
                        ssa_log!(
                            trace,
                            "      - Defining inst {} was already live.",
                            def_inst
                        );
                    }
                } else {
                    ssa_log!(
                        trace,
                        "      - Operand is not an instruction result (e.g., const, block param)."
                    );
                }
            });
        }
    }

    // --- Sweep Phase ---
    // **修复**: 分离只读的收集阶段和可写的移除阶段

    // 1. 收集与格式化 (只读)
    ssa_log!(trace, "DCE Inst Elim: Starting Sweep Phase (Collection)...");
    let mut insts_to_remove = Vec::new();
    let mut total_insts = 0;
    for block in func_ctx.func.layout.blocks() {
        for inst in func_ctx.func.layout.block_insts(block) {
            total_insts += 1;
            if !live_insts.contains(&inst) {
                insts_to_remove.push(inst);
             /*    ssa_log!(
                    trace,
                    "  - Marking for removal (dead): {}",
                    formatter.format_instruction(inst)
                ); */
            } else {
              /*   ssa_log!(
                    trace,
                    "  - Keeping (live): {}",
                    formatter.format_instruction(inst)
                ); */
            }
        }
    }
    ssa_log!(
        debug,
        "DCE Inst Elim: Total insts: {}, Live insts: {}, Dead insts to remove: {}",
        total_insts,
        live_insts.len(),
        insts_to_remove.len()
    );

    if insts_to_remove.is_empty() {
        return Ok(false);
    }

    // 2. 移除 (可写)
    // 此时 `formatter` 不再被使用，其不可变借用结束，我们可以安全地获取可变借用。
    let func = &mut func_ctx.func;
    for inst in insts_to_remove {
        if func.layout.inst_block(inst).is_some() {
            // 注意：这里的日志不能再使用 formatter，但我们已经在上面记录了足够的信息。
            // 如果需要，可以预先格式化字符串并与 inst 一起存储。
            ssa_log!(trace, "  - Removing dead instruction: {}", inst);
            // **潜在Bug修复**: 在从布局中移除前，先从DFG中分离其结果。
            func.dfg.detach_inst_results(inst);
            func.layout.remove_inst(inst);
        }
    }
    return Ok(true);
}

/// **V2版本**: 消除无用的块参数 (别名感知且更健壮)
fn run_dead_block_argument_elimination_v2(
    func_ctx: &mut FuncContext,
    _core_ctx: &mut CoreContext,
) -> CEResult<bool> {
    ssa_log!(trace, "DCE Block Arg Elim: Starting...");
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
                let resolved = func_ctx.func.dfg.resolve_aliases(operand);
                if used_values.insert(resolved) {
                    ssa_log!(
                        trace,
                        "  - Found used value: {} (from operand {})",
                        resolved,
                        operand
                    );
                }
            });
        }
    }
    ssa_log!(
        trace,
        "DCE Block Arg Elim: Found {} unique used values.",
        used_values.len()
    );

    // --- 阶段 2: 收集需要修改的信息 ---
    let mut modifications = Vec::<(Block, Vec<usize>)>::new();
    for block in func_ctx.func.layout.blocks() {
        if block == func_ctx.func.entry {
            ssa_log!(trace, "  - Skipping entry block {}.", block);
            continue;
        }

        let params = func_ctx.func.dfg.block_params(block);
        if params.is_empty() {
            continue;
        }
        ssa_log!(
            trace,
            "  - Analyzing params for block {}: {:?}",
            block,
            params
        );

        let mut unused_indices = Vec::new();
        for (i, &param_val) in params.iter().enumerate() {
            let resolved_param = func_ctx.func.dfg.resolve_aliases(param_val);
            if !used_values.contains(&resolved_param) {
                unused_indices.push(i);
                ssa_log!(
                    trace,
                    "    - Param {} ({}, resolved to {}) is UNUSED.",
                    i,
                    param_val,
                    resolved_param
                );
            } else {
                ssa_log!(
                    trace,
                    "    - Param {} ({}, resolved to {}) is USED.",
                    i,
                    param_val,
                    resolved_param
                );
            }
        }

        if !unused_indices.is_empty() {
            unused_indices.sort_unstable_by(|a, b| b.cmp(a));
            ssa_log!(
                trace,
                "  - Scheduling removal of params at indices {:?} from block {}",
                unused_indices,
                block
            );
            modifications.push((block, unused_indices));
        }
    }

    if modifications.is_empty() {
        ssa_log!(debug, "DCE Block Arg Elim: No dead block arguments found.");
        return Ok(false);
    }

    // --- 阶段 3: 应用修改 ---
    ssa_log!(trace, "DCE Block Arg Elim: Applying modifications...");
    for (block, unused_indices) in modifications {
        let preds: Vec<_> = func_ctx.cfg.pred_iter(block).cloned().collect();
        ssa_log!(
            trace,
            "  - Modifying predecessors for {}: {:?}",
            block,
            preds
        );
        for pred in preds {
            let insts = &mut func_ctx.func.dfg.insts;
            let jump_tables = &mut func_ctx.func.dfg.jump_tables;
            let value_vecs = &mut func_ctx.func.dfg.value_vecs;

            if let Some(term_inst) = insts.get_mut(pred.inst) {
                let destinations = term_inst.branch_destination_mut(jump_tables);
                for dest in destinations {
                    if dest.block() == block {
                        let args_vec = &mut value_vecs[dest.args];
                        ssa_log!(
                            trace,
                            "    - In pred block {}, inst {}: modifying args for jump to {}. Before: {:?}",
                            pred.block,
                            pred.inst,
                            block,
                            args_vec
                        );
                        for &index_to_remove in &unused_indices {
                            args_vec.remove(index_to_remove);
                        }
                        ssa_log!(trace, "      After: {:?}", args_vec);
                    }
                }
            }
        }

        ssa_log!(
            trace,
            "  - Modifying param list for block {}. Before: {:?}",
            block,
            func_ctx.func.dfg.block_params(block)
        );
        for &index_to_remove in &unused_indices {
            let param_to_remove = func_ctx.func.dfg.block_params(block)[index_to_remove];
            func_ctx.func.dfg.remove_block_param(param_to_remove);
        }
        ssa_log!(
            trace,
            "    After: {:?}",
            func_ctx.func.dfg.block_params(block)
        );
    }
    ssa_log!(debug, "DCE Block Arg Elim: Removed dead block arguments.");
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
        BranchTable { .. } => {
          /*   action(*cond);
            for target in dfg.jump_tables.get(*table).unwrap().all_branches() {
                for &arg in dfg.valuevec(target.args) {
                    action(arg);
                }
            } */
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
