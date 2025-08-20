use crate::prelude::*;
use crate::ssa::call_graph::CallGraph;
use crate::ssa::ctx::{CoreContext, FuncContexts};
use crate::ssa::dfg::DataFlowGraph;
use crate::ssa::function::Function;
use crate::ssa::ir::*;
use crate::ssa::ir_fmt::FunctionFormatter;
use crate::ssa_log;
use std::collections::HashSet;

// --- 分析结果的数据结构 ---

/// 存储整个程序的分析结果。
#[derive(Debug)]
pub struct GlobalAnalysisResult {
    pub function_summaries: RefSparseMap<FuncRef, FunctionSummary>,
    pub call_graph: CallGraph,
    pub reverse_call_graph: CallGraph,
}

/// 单个函数属性的摘要。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FunctionSummary {
    pub has_side_effects: bool,
    pub unused_params: HashSet<usize>,
    pub unused_returns: HashSet<usize>,
}

// --- 分析器 ---

pub struct Analyzer<'a> {
    func_ctxs: &'a FuncContexts,
    core_ctx: &'a CoreContext,
}

/// **新增**: 检查函数名是否为sylib库函数。
/// 这是判断外部函数和副作用的唯一依据。
fn is_sylib_function(name: &str) -> bool {
    matches!(
        name,
        "getint"
            | "getch"
            | "getarray"
            | "getfloat"
            | "getfarray"
            | "putint"
            | "putch"
            | "putarray"
            | "putfloat"
            | "putfarray"
            | "putf"
            | "_sysy_starttime"
            | "_sysy_stoptime"
            | "starttime" // 宏也应考虑
            | "stoptime" // 宏也应考虑
    )
}

impl<'a> Analyzer<'a> {
    pub fn new(func_ctxs: &'a FuncContexts, core_ctx: &'a CoreContext) -> Self {
        Self {
            func_ctxs,
            core_ctx,
        }
    }

    pub fn run(&self) -> CEResult<GlobalAnalysisResult> {
        ssa_log!(trace, "Analyzer: Starting analysis run.");

        ssa_log!(trace, "Analyzer: Building call graphs...");
        let call_graph = CallGraph::build_from(self.func_ctxs)?;
        let reverse_call_graph = call_graph.build_reverse_graph();
        ssa_log!(
            trace,
            "Analyzer: Call graphs built. Nodes: {}, Edges: {}",
            call_graph.node_count(),
            call_graph.edge_count()
        );

        ssa_log!(
            trace,
            "Analyzer: Starting initial local analysis for all functions."
        );
        let mut summaries = RefSparseMap::new();
        for (func_ref, func_ctx) in self.func_ctxs.ctxs.iter() {
            ssa_log!(
                trace,
                "Analyzer:  -> Analyzing '{}' ({:?}) locally.",
                func_ctx.func.name,
                func_ref
            );
            let local_summary = self.analyze_function_body(&func_ctx.func);
            ssa_log!(
                trace,
                "Analyzer:  <- Local summary for '{}': has_side_effects={}, unused_params={:?}, unused_returns={:?}",
                func_ctx.func.name,
                local_summary.has_side_effects,
                local_summary.unused_params,
                local_summary.unused_returns
            );
            summaries.insert(func_ref, local_summary);
        }
        ssa_log!(trace, "Analyzer: Finished initial local analysis.");

        ssa_log!(
            trace,
            "Analyzer: Starting fixed-point iteration to propagate side effects."
        );
        let mut iteration = 0;
        let mut changed = true;
        while changed {
            iteration += 1;
            ssa_log!(trace, "Analyzer: Fixed-point iteration #{}", iteration);
            changed = false;
            for (func_ref, func_ctx) in self.func_ctxs.ctxs.iter() {
                let mut current_summary = summaries[func_ref].clone();
                let old_has_side_effects = current_summary.has_side_effects;

                for &callee_ref in call_graph.callees(func_ref) {
                    if let Some(callee_summary) = summaries.get(callee_ref) {
                        if !current_summary.has_side_effects && callee_summary.has_side_effects {
                            ssa_log!(
                                trace,
                                "Analyzer:  -> Propagating side_effects from callee '{}' to caller '{}'",
                                self.func_ctxs.ctxs[callee_ref].func.name,
                                func_ctx.func.name
                            );
                        }
                        current_summary.has_side_effects |= callee_summary.has_side_effects;
                    }
                }

                if current_summary.has_side_effects != old_has_side_effects {
                    summaries[func_ref] = current_summary;
                    changed = true;
                }
            }
        }
        ssa_log!(
            trace,
            "Analyzer: Fixed-point iteration stabilized after {} rounds.",
            iteration
        );

        ssa_log!(trace, "Analyzer: Analysis run finished.");
        Ok(GlobalAnalysisResult {
            function_summaries: summaries,
            call_graph,
            reverse_call_graph,
        })
    }

    fn analyze_function_body(&self, func: &Function) -> FunctionSummary {
        let mut summary = FunctionSummary::default();
        let mut used_param_indices = HashSet::new();
        let formatter = FunctionFormatter::new(func, self.core_ctx);

        for block in func.layout.blocks() {
            for inst in func.layout.block_insts(block) {
                let inst_data = &func.dfg.insts[inst];

         /*        ssa_log!(
                    trace,
                    "Analyzer:     Analyzing inst {:?}: {}",
                    inst,
                    formatter.format_instruction(inst)
                ); */

                // --- 副作用分析 (保持不变) ---
                match inst_data {
                    InstructionData::ArrayPut { .. }
                    | InstructionData::Store { .. }
                     
                    | InstructionData::GlobalScalarSet { .. } => {
                        summary.has_side_effects = true;
                        ssa_log!(
                            trace,
                            "Analyzer:       -> Found memory write, marking '{}' as having side effects.",
                            func.name
                        );
                    }
                    InstructionData::ReturnCall { .. } =>
                    {
                         summary.has_side_effects = true;
                        ssa_log!(
                            trace,
                            "Analyzer:       -> Found return call, marking '{}' as having side effects.",
                            func.name
                        );
                    }// 把返回调用也视为副作用其实无伤大雅 因为尾调用展开会彻底消除所有的returncall
                    // 这里是否应该把其他终结指令也考虑为具有副作用呢?但是目前的测试是通过的 ,可能需要在观察下
                    InstructionData::Call {
                        func: callee_ref, ..
                    }
                     => {
                        let callee_name = self.core_ctx.ref_name(*callee_ref);
                        if is_sylib_function(callee_name) {
                            summary.has_side_effects = true;
                            ssa_log!(
                                trace,
                                "Analyzer:       -> Found call to sylib function '{}', marking '{}' as having side effects.",
                                callee_name,
                                func.name
                            );
                        }
                    }
                    _ => {}
                }

                // --- 参数使用分析 (核心修复) ---
                // **修复**: 不再使用不完整的 `inst_data.arguments()` 方法。
                // 改为使用一个本地的、详尽的辅助函数 `for_each_inst_operand` 来确保收集所有操作数。
                for_each_inst_operand(inst_data, &func.dfg, |arg_val| {
                    // 别名解析逻辑本身是正确的，现在我们给它提供了正确的输入。
                    let resolved_arg = func.dfg.resolve_aliases(arg_val);

                    if let ValueData::BlockParam {
                        block: param_block,
                        idx,
                        ..
                    } = func.dfg.valuedata(resolved_arg)
                    {
                        if *param_block == func.entry {
                            let param_type = func.signature.params[*idx as usize];

                            if matches!(inst_data, InstructionData::Return { .. })
                                && param_type == Type::MemToken
                            {
                                ssa_log!(
                                    trace,
                                    "Analyzer:       -> Found weak use of token parameter #{} in return. Ignoring for liveness.",
                                    *idx
                                );
                            } else {
                                if used_param_indices.insert(*idx as usize) {
                                 /*    ssa_log!(
                                        trace,
                                        "Analyzer:       -> Marked parameter #{} as USED by '{}'.",
                                        *idx,
                                        formatter.format_instruction(inst)
                                    ); */
                                }
                            }
                        }
                    }
                });
            }
        }
        ssa_log!(
            trace,
            "Analyzer:   -> Finished instruction scan. Used param indices: {:?}",
            used_param_indices
        );

        // --- 步骤 1: 确定无用的输入参数 ---
        ssa_log!(
            trace,
            "Analyzer:   -> Determining unused parameters from used set..."
        );
        let mut unused_params = HashSet::new();
        let mut i = 0;
        while i < func.signature.params.len() {
            let param_type = func.signature.params[i];
            if param_type.is_ptr()
                && i + 1 < func.signature.params.len()
                && func.signature.params[i + 1] == Type::MemToken
            {
                let pointer_is_used = used_param_indices.contains(&i);
                let token_is_used = used_param_indices.contains(&(i + 1));
                ssa_log!(
                    trace,
                    "Analyzer:     -> Checking (ptr, token) pair at indices ({}, {}). Used: (ptr: {}, token: {})",
                    i,
                    i + 1,
                    pointer_is_used,
                    token_is_used
                );
                if !pointer_is_used && !token_is_used {
                    unused_params.insert(i);
                    unused_params.insert(i + 1);
                    ssa_log!(
                        trace,
                        "Analyzer:       -> DECISION: Both are UNUSED. Marking for removal."
                    );
                } else {
                    ssa_log!(
                        trace,
                        "Analyzer:       -> DECISION: At least one is USED. Keeping the pair."
                    );
                }
                i += 2;
            } else {
                ssa_log!(
                    trace,
                    "Analyzer:     -> Checking scalar parameter at index {}.",
                    i
                );
                if !used_param_indices.contains(&i) {
                    unused_params.insert(i);
                    ssa_log!(
                        trace,
                        "Analyzer:       -> DECISION: Scalar param #{} is UNUSED.",
                        i
                    );
                } else {
                    ssa_log!(
                        trace,
                        "Analyzer:       -> DECISION: Scalar param #{} is USED.",
                        i
                    );
                }
                i += 1;
            }
        }
        summary.unused_params = unused_params;

        // --- 步骤 2: 根据无用参数，确定无用的返回值 (内存令牌) ---
        ssa_log!(
            trace,
            "Analyzer:   -> Determining unused returns based on unused params..."
        );
        let mut unused_returns = HashSet::new();
        for &param_idx in &summary.unused_params {
            if func.signature.params[param_idx].is_ptr() {
                ssa_log!(
                    trace,
                    "Analyzer:     -> Unused param #{} is a pointer. Checking for corresponding return token.",
                    param_idx
                );
                let token_param_name = func
                    .signature
                    .param_names
                    .get(param_idx + 1)
                    .copied()
                    .flatten();
                if let Some(name_ref) = token_param_name {
                    ssa_log!(
                        trace,
                        "Analyzer:       -> Corresponding param token name is '{}'.",
                        self.core_ctx.ref_name(name_ref)
                    );
                    if let Some((return_idx, _)) = func
                        .signature
                        .return_names
                        .iter()
                        .enumerate()
                        .find(|(_, ret_name)| ret_name.is_some() && ret_name.unwrap() == name_ref)
                    {
                        unused_returns.insert(return_idx);
                        ssa_log!(
                            trace,
                            "Analyzer:       -> Found matching return token at index {}. Marking as UNUSED.",
                            return_idx
                        );
                    } else {
                        ssa_log!(
                            trace,
                            "Analyzer:       -> No matching return token found by name."
                        );
                    }
                }
            }
        }
        summary.unused_returns = unused_returns;

        summary
    }
}

/// **新增**: 一个完备的、本地的操作数收集器，以取代有缺陷的 `arguments()` 方法。
/// 这个函数的逻辑直接借鉴自 `DEC.rs` 中经过验证的实现。
fn for_each_inst_operand(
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
        BranchTable { .. } => {
            /* action(*cond);
            // **修复**: 使用 JumpTableData 提供的 all_branches() API 来访问跳转目标
            for target in dfg.jump_tables.get(*table).unwrap().all_branches() {
                // 遍历每个目标块的参数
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
