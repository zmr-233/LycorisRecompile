use super::analyzer::GlobalAnalysisResult;
use crate::{
    compiler_log,
    prelude::*,
    ssa::ir::{self as ssa, *},
};
use std::collections::{HashMap, HashSet};

/// `Cleaner` is responsible for making the actual modifications to the SSA IR based on analysis results.
pub struct Cleaner<'a> {
    ssa_ctx: &'a mut SSAContext,
    analysis: &'a GlobalAnalysisResult,
}

impl<'a> Cleaner<'a> {
    pub fn new(ssa_ctx: &'a mut SSAContext, analysis: &'a GlobalAnalysisResult) -> Self {
        Self { ssa_ctx, analysis }
    }

    pub fn run(&mut self) -> bool {
        let stage = CompilerStage::SSAOpt;
        compiler_log!(trace, stage, "Cleaner: Starting cleaner run.");
        let mut changed = false;
        changed |= self.eliminate_dead_calls();
        changed |= self.eliminate_unused_parameters();
        changed |= self.eliminate_dead_functions();
        compiler_log!(
            trace,
            stage,
            "Cleaner: Finished cleaner run. IR changed: {}",
            changed
        );
        changed
    }

    fn eliminate_dead_functions(&mut self) -> bool {
        let stage = CompilerStage::SSAOpt;
        compiler_log!(
            trace,
            stage,
            "Cleaner: --- Running Dead Function Elimination ---"
        );
        let mut live_functions = HashSet::new();
        let mut worklist = Vec::new();

        // Step 1a: Find root set (always "live" functions).
        for symbol in self.ssa_ctx.globals.values() {
            if let (Some(fn_ref), Linkage::External) = (symbol.thunk, &symbol.linkage) {
                if live_functions.insert(fn_ref) {
                    worklist.push(fn_ref);
                }
            }
        }
        if let Some(main_fn_ref) = self.ssa_ctx.functions.iter().find_map(|(fn_ref, func)| {
            if func.name == "main" {
                Some(fn_ref)
            } else {
                None
            }
        }) {
            if live_functions.insert(main_fn_ref) {
                worklist.push(main_fn_ref);
            }
        }
        compiler_log!(
            trace,
            stage,
            "DFE: Live roots from main/external: {:?}",
            worklist
                .iter()
                .map(|r| &self.ssa_ctx.functions[*r].name)
                .collect::<Vec<_>>()
        );

        // Step 1b: Add address-taken functions to the root set.
        for func in self.ssa_ctx.functions.values() {
            for inst_ref in func.instructions.keys() {
                if let Instruction::LoadSymbol { symbol, .. } = &func.instructions[inst_ref] {
                    if let Some(thunk_fn_ref) = self.ssa_ctx.globals[*symbol].thunk {
                        if live_functions.insert(thunk_fn_ref) {
                            worklist.push(thunk_fn_ref);
                        }
                    }
                }
            }
        }
        compiler_log!(
            trace,
            stage,
            "DFE: Live roots after adding address-taken: {:?}",
            worklist
                .iter()
                .map(|r| &self.ssa_ctx.functions[*r].name)
                .collect::<Vec<_>>()
        );

        // Step 2: Perform reachability analysis on the call graph from the root set.
        let mut processed_for_logging = HashSet::new();
        while let Some(caller_ref) = worklist.pop() {
            if processed_for_logging.insert(caller_ref) {
                compiler_log!(
                    trace,
                    stage,
                    "DFE: Processing '{}' from worklist.",
                    self.ssa_ctx.functions[caller_ref].name
                );
            }
            if let Some(callees) = self.analysis.call_graph.get(&caller_ref) {
                for &callee_ref in callees {
                    if live_functions.insert(callee_ref) {
                        compiler_log!(
                            trace,
                            stage,
                            "DFE:   '{}' calls '{}'. Adding to live set.",
                            self.ssa_ctx.functions[caller_ref].name,
                            self.ssa_ctx.functions[callee_ref].name
                        );
                        worklist.push(callee_ref);
                    }
                }
            }
        }

        // Step 3: Identify and collect all dead functions.
        let all_functions: HashSet<FnRef> = self.ssa_ctx.functions.keys().collect();
        let dead_functions: Vec<FnRef> =
            all_functions.difference(&live_functions).copied().collect();

        if dead_functions.is_empty() {
            compiler_log!(trace, stage, "DFE: No dead functions found.");
            compiler_log!(
                trace,
                stage,
                "DFE: --- Finished Dead Function Elimination ---"
            );
            return false;
        }

        compiler_log!(
            trace,
            stage,
            "DFE: Found dead functions: {:?}",
            dead_functions
                .iter()
                .map(|r| &self.ssa_ctx.functions[*r].name)
                .collect::<Vec<_>>()
        );

        // Step 4: Remove dead functions and their resources.
        for fn_ref in dead_functions {
            compiler_log!(
                trace,
                stage,
                "DFE: Removing dead function '{}' ({:?})",
                self.ssa_ctx.functions[fn_ref].name,
                fn_ref
            );
            let func_to_remove = self.ssa_ctx.functions.get(fn_ref).unwrap();
            let blocks_to_remove = func_to_remove.block_list.clone();
            self.ssa_ctx.functions.remove(fn_ref);
            for block_ref in blocks_to_remove {
                self.ssa_ctx.blocks.remove(block_ref);
                self.ssa_ctx.block_owner.remove(&block_ref);
            }
            let mut symbol_to_remove = None;
            for (symbol_ref, symbol) in &self.ssa_ctx.globals {
                if symbol.thunk == Some(fn_ref) {
                    symbol_to_remove = Some(symbol_ref);
                    break;
                }
            }
            if let Some(symbol_ref) = symbol_to_remove {
                self.ssa_ctx.globals.remove(symbol_ref);
            }
        }
        compiler_log!(
            trace,
            stage,
            "DFE: --- Finished Dead Function Elimination ---"
        );
        true
    }

    fn eliminate_dead_calls(&mut self) -> bool {
        let stage = CompilerStage::SSAOpt;
        compiler_log!(
            trace,
            stage,
            "Cleaner: --- Running Dead Call Elimination ---"
        );
        let mut changed = false;
        let mut dead_calls = Vec::new();

        // Step 1: Build a use count map to efficiently check if an instruction's result is used.
        compiler_log!(
            trace,
            stage,
            "DCE: Building use counts for all instruction values..."
        );
        let mut use_counts: HashMap<InstRef, usize> = HashMap::new();
        for func in self.ssa_ctx.functions.values() {
            for &block_ref in &func.block_list {
                let block = self.ssa_ctx.blocks[block_ref].as_basic().unwrap();
                for &inst_ref in &block.inst {
                    let inst = &func.instructions[inst_ref];
                    for used_val in get_inst_uses(inst) {
                        if let Value::InstValue(used_inst_ref) = used_val {
                            let count = use_counts.entry(*used_inst_ref).or_default();
                            *count += 1;
                            compiler_log!(
                                trace,
                                stage,
                                "DCE:   Inst {:?} in '{}' uses {:?}. New use count: {}",
                                inst_ref,
                                func.name,
                                used_inst_ref,
                                *count
                            );
                        }
                    }
                }
                if let Some(term) = &block.term {
                    for used_val in get_control_uses(term) {
                        if let Value::InstValue(used_inst_ref) = used_val {
                            let count = use_counts.entry(*used_inst_ref).or_default();
                            *count += 1;
                            compiler_log!(
                                trace,
                                stage,
                                "DCE:   Term in block {:?} of '{}' uses {:?}. New use count: {}",
                                block_ref,
                                func.name,
                                used_inst_ref,
                                *count
                            );
                        }
                    }
                }
            }
        }
        compiler_log!(trace, stage, "DCE: Finished building use counts.");

        // Step 2: Identify all dead calls.
        compiler_log!(trace, stage, "DCE: Identifying dead calls...");
        for (fn_ref, func) in &self.ssa_ctx.functions {
            for &block_ref in &func.block_list {
                let block = self.ssa_ctx.blocks[block_ref].as_basic().unwrap();
                for &inst_ref in &block.inst {
                    if let Instruction::CallDirect {
                        func: callee_ref, ..
                    } = func.instructions[inst_ref]
                    {
                        let use_count = use_counts.get(&inst_ref).copied().unwrap_or(0);
                        let is_result_unused = use_count == 0;

                        let callee_summary = self.analysis.function_summaries.get(&callee_ref);
                        let is_callee_pure =
                            callee_summary.map_or(false, |summary| !summary.has_side_effects);

                        compiler_log!(
                            trace,
                            stage,
                            "DCE: Checking call {:?} in '{}': call @{}",
                            inst_ref,
                            func.name,
                            self.ssa_ctx.functions[callee_ref].name
                        );
                        compiler_log!(trace, stage, "DCE:   - Use count: {}", use_count);
                        compiler_log!(
                            trace,
                            stage,
                            "DCE:   - Callee pure: {} (side_effects: {})",
                            is_callee_pure,
                            callee_summary
                                .map_or("N/A".to_string(), |s| s.has_side_effects.to_string())
                        );

                        if is_result_unused && is_callee_pure {
                            compiler_log!(
                                trace,
                                stage,
                                "DCE:   DECISION: Marking call {:?} as DEAD.",
                                inst_ref
                            );
                            dead_calls.push((fn_ref, block_ref, inst_ref));
                            changed = true;
                        } else {
                            compiler_log!(
                                trace,
                                stage,
                                "DCE:   DECISION: Keeping call {:?} as LIVE.",
                                inst_ref
                            );
                        }
                    }
                }
            }
        }

        if !changed {
            compiler_log!(trace, stage, "DCE: No dead calls found.");
            compiler_log!(trace, stage, "DCE: --- Finished Dead Call Elimination ---");
            return false;
        }

        // Step 3: Remove the dead call instructions.
        compiler_log!(
            trace,
            stage,
            "DCE: Removing {} dead calls...",
            dead_calls.len()
        );
        let mut calls_by_func: HashMap<FnRef, HashMap<BlockRef, HashSet<InstRef>>> = HashMap::new();
        for (fn_ref, block_ref, inst_ref) in dead_calls {
            calls_by_func
                .entry(fn_ref)
                .or_default()
                .entry(block_ref)
                .or_default()
                .insert(inst_ref);
        }

        for (fn_ref, blocks) in calls_by_func {
            let func = self.ssa_ctx.functions.get_mut(fn_ref).unwrap();
            for (block_ref, insts_to_remove) in blocks {
                let block = self
                    .ssa_ctx
                    .blocks
                    .get_mut(block_ref)
                    .unwrap()
                    .as_basic_mut()
                    .unwrap();
                block.inst.retain(|inst| !insts_to_remove.contains(inst));
                for inst_ref in insts_to_remove {
                    func.instructions.remove(inst_ref);
                }
            }
        }
        compiler_log!(trace, stage, "DCE: --- Finished Dead Call Elimination ---");
        changed
    }

    fn eliminate_unused_parameters(&mut self) -> bool {
        let stage = CompilerStage::SSAOpt;
        compiler_log!(
            trace,
            stage,
            "Cleaner: --- Running Unused Parameter Elimination ---"
        );
        let mut changed = false;
        let mut mods_by_func: HashMap<FnRef, Vec<usize>> = HashMap::new();

        // Step 1: Collect all parameters that can be removed.
        for (fn_ref, summary) in &self.analysis.function_summaries {
            if summary.unused_params.is_empty() {
                continue;
            }
            let func = &self.ssa_ctx.functions[*fn_ref];
            let is_signature_fixed =
                func.name == "main"
                    || self.ssa_ctx.globals.values().any(|s| {
                        s.thunk == Some(*fn_ref) && matches!(s.linkage, Linkage::External)
                    });
            if is_signature_fixed {
                compiler_log!(
                    trace,
                    stage,
                    "UPE: Skipping function '{}' because its signature is fixed (main or external).",
                    func.name
                );
                continue;
            }
            compiler_log!(
                trace,
                stage,
                "UPE: Function '{}' has unused parameters at indices: {:?}",
                func.name,
                summary.unused_params
            );
            let mut params_to_remove: Vec<usize> = summary.unused_params.iter().copied().collect();
            params_to_remove.sort_unstable_by(|a, b| b.cmp(a));
            mods_by_func.insert(*fn_ref, params_to_remove);
        }

        if mods_by_func.is_empty() {
            compiler_log!(
                trace,
                stage,
                "UPE: No functions with removable parameters found."
            );
            compiler_log!(
                trace,
                stage,
                "UPE: --- Finished Unused Parameter Elimination ---"
            );
            return false;
        }

        // Step 2: Apply the modifications.
        for (fn_ref, params_to_remove) in mods_by_func {
            compiler_log!(
                trace,
                stage,
                "UPE: Modifying function '{}' to remove params at original indices {:?}",
                self.ssa_ctx.functions[fn_ref].name,
                params_to_remove
            );
            // 2a. Modify all call sites.
            if let Some(callers) = self.analysis.reverse_call_graph.get(&fn_ref) {
                for &caller_ref in callers {
                    compiler_log!(
                        trace,
                        stage,
                        "UPE:   Updating call site in caller '{}'",
                        self.ssa_ctx.functions[caller_ref].name
                    );
                    let caller_func = self.ssa_ctx.functions.get_mut(caller_ref).unwrap();
                    let blocks_to_scan = caller_func.block_list.clone();
                    for block_ref in blocks_to_scan {
                        let block = self
                            .ssa_ctx
                            .blocks
                            .get_mut(block_ref)
                            .unwrap()
                            .as_basic_mut()
                            .unwrap();
                        for inst_ref in &block.inst {
                            let inst = caller_func.instructions.get_mut(*inst_ref).unwrap();
                            if let Instruction::CallDirect { func, args, .. } = inst {
                                if *func == fn_ref {
                                    for &param_idx in &params_to_remove {
                                        args.0.remove(param_idx);
                                    }
                                }
                            }
                        }
                    }
                }
            }

            // 2b. Modify the function signature and body.
            let func = self.ssa_ctx.functions.get_mut(fn_ref).unwrap();
            let old_ty_ref = func.ty;
            let old_ty_data = self.ssa_ctx.types[old_ty_ref].clone();
            if let TypeData::Function {
                mut params,
                ret,
                kind,
            } = old_ty_data
            {
                for &param_idx in &params_to_remove {
                    params.remove(param_idx);
                }
                let new_ty_data = TypeData::Function { params, ret, kind };
                let new_ty_ref = self
                    .ssa_ctx
                    .types
                    .iter()
                    .find(|(_, data)| **data == new_ty_data)
                    .map(|(type_ref, _)| type_ref)
                    .unwrap_or_else(|| self.ssa_ctx.types.insert(new_ty_data));
                func.ty = new_ty_ref;
            }

            let blocks_to_scan = func.block_list.clone();
            for block_ref in blocks_to_scan {
                let block = self
                    .ssa_ctx
                    .blocks
                    .get_mut(block_ref)
                    .unwrap()
                    .as_basic_mut()
                    .unwrap();
                for &inst_ref in &block.inst {
                    let inst = func.instructions.get_mut(inst_ref).unwrap();
                    remap_fn_params_in_inst(inst, fn_ref, &params_to_remove);
                }
                if let Some(term) = &mut block.term {
                    remap_fn_params_in_control(term, fn_ref, &params_to_remove);
                }
            }
            changed = true;
        }
        compiler_log!(
            trace,
            stage,
            "UPE: --- Finished Unused Parameter Elimination ---"
        );
        changed
    }
}

// --- Helper Functions ---

fn remap_value(val: &mut Value, target_fn: FnRef, removed_indices: &[usize]) {
    if let Value::FnParam(fn_ref, idx) = val {
        if *fn_ref == target_fn {
            let shift = removed_indices
                .iter()
                .filter(|&&removed_idx| removed_idx < *idx)
                .count();
            *idx -= shift;
        }
    }
}

fn remap_fn_params_in_values(vals: &mut Values, target_fn: FnRef, removed_indices: &[usize]) {
    for v in &mut vals.0 {
        remap_value(v, target_fn, removed_indices);
    }
}

fn remap_fn_params_in_inst(inst: &mut Instruction, target_fn: FnRef, removed_indices: &[usize]) {
    match inst {
        Instruction::Op { vals, .. } => remap_fn_params_in_values(vals, target_fn, removed_indices),
        Instruction::CallDirect { args, .. } => {
            remap_fn_params_in_values(args, target_fn, removed_indices)
        }
        Instruction::CallClosure { func, args, .. } => {
            remap_value(func, target_fn, removed_indices);
            remap_fn_params_in_values(args, target_fn, removed_indices);
        }
        Instruction::CallExtern { args, .. } => {
            remap_fn_params_in_values(args, target_fn, removed_indices)
        }
        Instruction::GetElemPtr { base, path, .. } => {
            remap_value(base, target_fn, removed_indices);
            for step in path {
                if let GepStep::Index { idx, .. } | GepStep::Offset { offset: idx } = step {
                    remap_value(idx, target_fn, removed_indices);
                }
            }
        }
        Instruction::Load { ptr, .. } => remap_value(ptr, target_fn, removed_indices),
        Instruction::Store { ptr, val, .. } => {
            remap_value(ptr, target_fn, removed_indices);
            remap_value(val, target_fn, removed_indices);
        }
        _ => {}
    }
}

fn remap_fn_params_in_control(term: &mut Control, target_fn: FnRef, removed_indices: &[usize]) {
    match term {
        Control::Jump { args, .. } => remap_fn_params_in_values(args, target_fn, removed_indices),
        Control::Branch {
            cond,
            then_args,
            else_args,
            ..
        } => {
            remap_value(cond, target_fn, removed_indices);
            remap_fn_params_in_values(then_args, target_fn, removed_indices);
            remap_fn_params_in_values(else_args, target_fn, removed_indices);
        }
        Control::Return { val, .. } => {
            if let Some(v) = val {
                remap_value(v, target_fn, removed_indices);
            }
        }
        Control::Select { cond, .. } => remap_value(cond, target_fn, removed_indices),
        Control::Unreachable => {}
    }
}

fn get_inst_uses(inst: &Instruction) -> Vec<&Value> {
    let mut uses = Vec::new();
    match inst {
        Instruction::Op { vals, .. } => uses.extend(vals.0.iter()),
        Instruction::CallDirect { args, .. } => uses.extend(args.0.iter()),
        Instruction::CallClosure { func, args, .. } => {
            uses.push(func);
            uses.extend(args.0.iter());
        }
        Instruction::CallExtern { args, .. } => uses.extend(args.0.iter()),
        Instruction::GetElemPtr { base, path, .. } => {
            uses.push(base);
            for step in path {
                if let GepStep::Index { idx, .. } | GepStep::Offset { offset: idx } = step {
                    uses.push(idx);
                }
            }
        }
        Instruction::Load { ptr, .. } => uses.push(ptr),
        Instruction::Store { ptr, val, .. } => {
            uses.push(ptr);
            uses.push(val);
        }
        _ => {}
    }
    uses
}

fn get_control_uses(term: &Control) -> Vec<&Value> {
    let mut uses = Vec::new();
    match term {
        Control::Jump { args, .. } => uses.extend(args.0.iter()),
        Control::Branch {
            cond,
            then_args,
            else_args,
            ..
        } => {
            uses.push(cond);
            uses.extend(then_args.0.iter());
            uses.extend(else_args.0.iter());
        }
        Control::Return { val } => {
            if let Some(v) = val {
                uses.push(v);
            }
        }
        Control::Select { cond, .. } => {
            uses.push(cond);
        }
        Control::Unreachable => {}
    }
    uses
}
