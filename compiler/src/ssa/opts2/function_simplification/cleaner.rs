use super::analyzer::GlobalAnalysisResult;
use crate::prelude::*;
use crate::ssa::ctx::{CoreContext, FuncContexts};
use crate::ssa::cursor::{Cursor, FuncCursor};
use crate::ssa::dfg::DataFlowGraph;
use crate::ssa::ir::{FuncRef, InstructionData, ValueData};
use crate::ssa_log;
use std::collections::{HashMap, HashSet, VecDeque};

/// `Cleaner` 负责根据分析结果对 SSA IR 进行实际的修改。
pub struct Cleaner<'a> {
    func_ctxs: &'a mut FuncContexts,
    core_ctx: &'a mut CoreContext,
    analysis: &'a GlobalAnalysisResult,
}

impl<'a> Cleaner<'a> {
    pub fn new(
        func_ctxs: &'a mut FuncContexts,
        core_ctx: &'a mut CoreContext,
        analysis: &'a GlobalAnalysisResult,
    ) -> Self {
        Self {
            func_ctxs,
            core_ctx,
            analysis,
        }
    }

    pub fn run(&mut self) -> CEResult<bool> {
        ssa_log!(trace, "Cleaner: Starting cleaner run.");
        let mut changed = false;

        let dead_calls_changed = self.eliminate_dead_calls()?;
        ssa_log!(
            trace,
            "Cleaner: Dead Call Elimination changed IR: {}",
            dead_calls_changed
        );
        changed |= dead_calls_changed;

        let unused_params_changed = self.eliminate_unused_parameters()?;
        ssa_log!(
            trace,
            "Cleaner: Unused IO Elimination changed IR: {}",
            unused_params_changed
        );
        changed |= unused_params_changed;

        let dead_funcs_changed = self.eliminate_dead_functions()?;
        ssa_log!(
            trace,
            "Cleaner: Dead Function Elimination changed IR: {}",
            dead_funcs_changed
        );
        changed |= dead_funcs_changed;

        ssa_log!(
            trace,
            "Cleaner: Finished cleaner run. Total change: {}",
            changed
        );
        Ok(changed)
    }

    fn eliminate_dead_calls(&mut self) -> CEResult<bool> {
        ssa_log!(trace, "Cleaner: --- Running Dead Call Elimination ---");
        let mut use_counts = HashMap::<Inst, usize>::new();

        // **修复**: 使用一个完备的、本地的辅助函数 `for_each_operand` 来替代有缺陷的 `arguments()` 方法。
        // 这确保了我们能正确计算所有指令（包括终止指令）的参数使用情况。
        for func_ctx in self.func_ctxs.ctxs.values() {
            for block in func_ctx.func.layout.blocks() {
                for inst in func_ctx.func.layout.block_insts(block) {
                    if let Some(inst_data) = func_ctx.func.dfg.insts.get(inst) {
                        for_each_operand(inst_data, &func_ctx.func.dfg, |arg_val| {
                            // 别名解析在这里也很重要，以防使用的值是一个别名
                            let resolved_arg = func_ctx.func.dfg.resolve_aliases(arg_val);
                            if let ValueData::Inst { inst: def_inst, .. } =
                                func_ctx.func.dfg.valuedata(resolved_arg)
                            {
                                *use_counts.entry(*def_inst).or_default() += 1;
                            }
                        });
                    }
                }
            }
        }

        let mut dead_calls = Vec::<(FuncRef, Inst)>::new();
        for (func_ref, func_ctx) in self.func_ctxs.ctxs.iter() {
            for block in func_ctx.func.layout.clone().blocks() {
                for inst in func_ctx.func.layout.block_insts(block) {
                    // **正确修复**: 明确只匹配常规的 `Call` 指令。
                    // `ReturnCall` 是一个终止指令，它在语义上等同于 `return`，
                    // 绝不能因为其返回值在当前函数中“未使用”而被消除。
                    // 之前的 `inst.callee()` 方法会错误地同时匹配 Call 和 ReturnCall。
                    // 实际上这无关紧要，因为 `ReturnCall` 会被尾递归展开
                    if let InstructionData::Call {
                        func: callee_ref, ..
                    } = func_ctx.func.dfg.insts[inst]
                    {
                        if let Some(summary) = self.analysis.function_summaries.get(callee_ref) {
                            let use_count = use_counts.get(&inst).copied().unwrap_or(0);
                            ssa_log!(
                                trace,
                                "Cleaner:   Checking call {:?} in '{}' to '{}'",
                                inst,
                                func_ctx.func.name,
                                self.core_ctx.ref_name(callee_ref)
                            );
                            ssa_log!(
                                trace,
                                "Cleaner:     - Callee has side effects: {}",
                                summary.has_side_effects
                            );
                            ssa_log!(trace, "Cleaner:     - Result use count: {}", use_count);
                            if !summary.has_side_effects && use_count == 0 {
                                ssa_log!(trace, "Cleaner:     -> DECISION: Mark as DEAD.");
                                dead_calls.push((func_ref, inst));
                            } else {
                                ssa_log!(trace, "Cleaner:     -> DECISION: Keep as LIVE.");
                            }
                        }
                    }
                }
            }
        }

        if dead_calls.is_empty() {
            ssa_log!(trace, "Cleaner: No dead calls found.");
            return Ok(false);
        }
        ssa_log!(
            trace,
            "Cleaner: Found {} dead calls to remove: {:?}",
            dead_calls.len(),
            dead_calls
        );

        for (func_ref, inst) in dead_calls {
            let func_ctx = self.func_ctxs.ctxs.get_mut(func_ref).unwrap();
            ssa_log!(
                trace,
                "Cleaner:   Removing inst {:?} from function '{}'",
                inst,
                func_ctx.func.name
            );
            let mut cursor = FuncCursor::new(&mut func_ctx.func, self.core_ctx);
            cursor.goto_inst(inst);
            cursor.remove_inst();
        }

        Ok(true)
    }

    fn eliminate_unused_parameters(&mut self) -> CEResult<bool> {
        ssa_log!(trace, "Cleaner: --- Running Unused IO Elimination ---");

        let mut modifications = Vec::<(FuncRef, Vec<usize>, Vec<usize>)>::new();
        for (func_ref, summary) in self.analysis.function_summaries.iter() {
            if summary.unused_params.is_empty() && summary.unused_returns.is_empty() {
                continue;
            }
            let func = &self.func_ctxs.ctxs[func_ref].func;
            if func.name == "main" {
                ssa_log!(
                    trace,
                    "Cleaner:   Skipping function '{}' because its signature is fixed (main).",
                    func.name
                );
                continue;
            }
            let mut params_to_remove: Vec<usize> = summary.unused_params.iter().copied().collect();
            params_to_remove.sort_unstable_by(|a, b| b.cmp(a));
            let mut returns_to_remove: Vec<usize> =
                summary.unused_returns.iter().copied().collect();
            returns_to_remove.sort_unstable_by(|a, b| b.cmp(a));
            ssa_log!(
                trace,
                "Cleaner:   Queueing modification for '{}': remove params {:?}, remove returns {:?}",
                func.name,
                params_to_remove,
                returns_to_remove
            );
            modifications.push((func_ref, params_to_remove, returns_to_remove));
        }

        if modifications.is_empty() {
            ssa_log!(trace, "Cleaner: No functions with removable IO found.");
            return Ok(false);
        }

        ssa_log!(
            trace,
            "Cleaner: --- Phase 2a: Modifying function definitions ---"
        );
        for (func_ref, params_to_remove, returns_to_remove) in &modifications {
            let func_ctx = self.func_ctxs.ctxs.get_mut(*func_ref).unwrap();
            ssa_log!(
                trace,
                "Cleaner:   Modifying definition of '{}'",
                func_ctx.func.name
            );

            // **修复**: 只修改常规的 `Return` 指令。`ReturnCall` 的一致性在修改调用点时处理。
            if !returns_to_remove.is_empty() {
                let all_insts_in_callee: Vec<_> = func_ctx
                    .func
                    .layout
                    .clone()
                    .blocks()
                    .flat_map(|b| func_ctx.func.layout.block_insts(b))
                    .collect();
                for inst in all_insts_in_callee {
                    if let InstructionData::Return { returns } = func_ctx.func.dfg.insts[inst] {
                        ssa_log!(
                            trace,
                            "Cleaner:     Updating return instruction {:?}.",
                            inst
                        );
                        let returns_vec = func_ctx.func.dfg.valuevec_mut(returns);
                        for &index in returns_to_remove {
                            returns_vec.remove(index);
                        }
                    }
                }
            }

            for &index in returns_to_remove {
                ssa_log!(
                    trace,
                    "Cleaner:     Removing return value at index {} from signature.",
                    index
                );
                func_ctx.func.signature.returns.remove(index);
                func_ctx.func.signature.return_names.remove(index);
            }
            for &index in params_to_remove {
                ssa_log!(
                    trace,
                    "Cleaner:     Removing parameter at index {} from signature.",
                    index
                );
                func_ctx.func.signature.params.remove(index);
                func_ctx.func.signature.param_names.remove(index);
                let param_val = func_ctx.func.dfg.block_params(func_ctx.func.entry)[index];
                func_ctx.func.dfg.remove_block_param(param_val);
            }
        }

        ssa_log!(trace, "Cleaner: --- Phase 2b: Modifying all call sites ---");
        for (func_ref, params_to_remove, returns_to_remove) in &modifications {
            let new_return_types = if !returns_to_remove.is_empty() {
                Some(
                    self.func_ctxs.ctxs[*func_ref]
                        .func
                        .signature
                        .returns
                        .clone(),
                )
            } else {
                None
            };

            if !self
                .analysis
                .reverse_call_graph
                .edges
                .contains_key(*func_ref)
            {
                continue;
            }
            let callers = self.analysis.reverse_call_graph.callees(*func_ref).to_vec();

            for caller_ref in callers {
                let caller_ctx = self.func_ctxs.ctxs.get_mut(caller_ref).unwrap();
                ssa_log!(
                    trace,
                    "Cleaner:   Updating call sites in caller '{}' for callee '{}'",
                    caller_ctx.func.name,
                    self.core_ctx.ref_name(*func_ref)
                );

                let mut calls_to_modify = Vec::<(Inst, ValueVec)>::new();
                let all_insts: Vec<_> = caller_ctx
                    .func
                    .layout
                    .clone()
                    .blocks()
                    .flat_map(|b| caller_ctx.func.layout.block_insts(b))
                    .collect();
                for inst in all_insts {
                    let inst_data = &caller_ctx.func.dfg.insts[inst];
                    if inst_data.callee() == Some(*func_ref) {
                        match inst_data {
                            InstructionData::Call { args, .. }
                            | InstructionData::ReturnCall { args, .. } => {
                                calls_to_modify.push((inst, *args));
                            }
                            _ => {}
                        }
                    }
                }

                for (inst, args_ref) in calls_to_modify {
                    if !params_to_remove.is_empty() {
                        let args_vec = caller_ctx.func.dfg.valuevec_mut(args_ref);
                        ssa_log!(
                            trace,
                            "Cleaner:     Modifying args for call {:?}. Before: {:?}",
                            inst,
                            args_vec
                        );
                        for &index in params_to_remove {
                            args_vec.remove(index);
                        }
                        ssa_log!(trace, "Cleaner:     After: {:?}", args_vec);
                    }

                    if let Some(ref types) = new_return_types {
                        let inst_data = &caller_ctx.func.dfg.insts[inst];
                        match inst_data {
                            InstructionData::Call { .. } => {
                                ssa_log!(
                                    trace,
                                    "Cleaner:     Updating return values for call {:?}.",
                                    inst
                                );
                                caller_ctx.func.dfg.make_inst_results(inst, types.clone());
                            }
                            InstructionData::ReturnCall { .. } => {
                                // **修复**: 如果 ReturnCall 的被调用者返回签名改变，调用者自身的签名也必须改变以保持一致。
                                ssa_log!(
                                    trace,
                                    "Cleaner:     -> ReturnCall at {:?} modifies caller '{}' signature.",
                                    inst,
                                    caller_ctx.func.name
                                );
                                caller_ctx.func.signature.returns = types.clone();
                                // `returns_to_remove` 是被调用者的信息，我们用它来更新调用者的返回名列表。
                                for &index in returns_to_remove {
                                    caller_ctx.func.signature.return_names.remove(index);
                                }
                            }
                            _ => unreachable!(),
                        }
                    }
                }
            }
        }

        Ok(true)
    }

    fn eliminate_dead_functions(&mut self) -> CEResult<bool> {
        ssa_log!(trace, "Cleaner: --- Running Dead Function Elimination ---");
        let mut live_functions = HashSet::<FuncRef>::new();
        let mut worklist = VecDeque::<FuncRef>::new();

        if let Some((main_ref, _)) = self
            .core_ctx
            .names
            .0
            .iter()
            .find(|(_, name)| *name == "main")
        {
            if self.func_ctxs.ctxs.contains_key(main_ref) {
                ssa_log!(
                    trace,
                    "Cleaner:   Found 'main' function ({:?}), adding to live set root.",
                    main_ref
                );
                worklist.push_back(main_ref);
                live_functions.insert(main_ref);
            }
        }

        ssa_log!(
            trace,
            "Cleaner:   Starting reachability analysis from roots: {:?}",
            worklist
        );
        while let Some(caller_ref) = worklist.pop_front() {
            ssa_log!(
                trace,
                "Cleaner:     Processing '{}' from worklist.",
                self.core_ctx.ref_name(caller_ref)
            );
            for &callee_ref in self.analysis.call_graph.callees(caller_ref) {
                if live_functions.insert(callee_ref) {
                    ssa_log!(
                        trace,
                        "Cleaner:       -> '{}' calls '{}'. Adding to live set and worklist.",
                        self.core_ctx.ref_name(caller_ref),
                        self.core_ctx.ref_name(callee_ref)
                    );
                    worklist.push_back(callee_ref);
                }
            }
        }
        ssa_log!(
            trace,
            "Cleaner:   Reachability analysis complete. Live functions: {:?}",
            live_functions
                .iter()
                .map(|r| self.core_ctx.ref_name(*r))
                .collect::<Vec<_>>()
        );

        let dead_functions: Vec<FuncRef> = self
            .func_ctxs
            .ctxs
            .keys()
            .filter(|func_ref| !live_functions.contains(func_ref))
            .collect();

        if dead_functions.is_empty() {
            ssa_log!(trace, "Cleaner: No dead functions found.");
            return Ok(false);
        }
        ssa_log!(
            trace,
            "Cleaner:   Found {} dead functions to remove: {:?}",
            dead_functions.len(),
            dead_functions
                .iter()
                .map(|r| self.core_ctx.ref_name(*r))
                .collect::<Vec<_>>()
        );

        for func_ref in dead_functions {
            ssa_log!(
                trace,
                "Cleaner:   Removing dead function '{}' ({:?})",
                self.core_ctx.ref_name(func_ref),
                func_ref
            );
            self.func_ctxs.ctxs.remove(func_ref);
            self.core_ctx.globals.remove(func_ref);
        }

        Ok(true)
    }
}

/// **新增**: 一个完备的、本地的操作数收集器，以取代有缺陷的 `arguments()` 方法。
/// 这个函数的逻辑直接借鉴自 `DEC.rs` 中经过验证的实现。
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
        BranchTable { cond, table } => {
            action(*cond);
            for target in dfg.jump_tables.get(*table).unwrap().all_branches() {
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
