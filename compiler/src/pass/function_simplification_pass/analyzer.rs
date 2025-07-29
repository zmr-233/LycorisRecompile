use crate::{
    compiler_log,
    prelude::*,
    ssa::ir::{self as ssa, *},
};
use std::collections::{HashMap, HashSet};

// --- Data structures for analysis results ---

/// Stores the analysis results for the entire program.
#[derive(Debug, Default)]
pub struct GlobalAnalysisResult {
    /// Map: Function -> Its property summary.
    pub function_summaries: HashMap<FnRef, FunctionSummary>,
    /// The program's call graph. Map: Caller -> Set of callees.
    pub call_graph: HashMap<FnRef, HashSet<FnRef>>,
    /// The reverse call graph. Map: Callee -> Set of callers.
    pub reverse_call_graph: HashMap<FnRef, HashSet<FnRef>>,
}

/// A summary of a single function's properties, computed by the analyzer.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FunctionSummary {
    pub has_side_effects: bool,
    pub has_io_read: bool,
    pub has_io_write: bool,
    pub read_globals: HashSet<SymbolRef>,
    pub written_globals: HashSet<SymbolRef>,
    pub may_write_taint_via_ptr_args: bool,
    pub unused_params: HashSet<usize>,
}

// --- The Analyzer ---

/// Analyzes the entire SSA context to gather information for function simplification.
pub struct Analyzer<'a> {
    ssa_ctx: &'a SSAContext,
    known_io_read_externs: HashSet<String>,
    known_io_write_externs: HashSet<String>,
}

impl<'a> Analyzer<'a> {
    pub fn new(ssa_ctx: &'a SSAContext) -> Self {
        let known_io_read_externs: HashSet<String> =
            ["getint", "getch", "getfloat", "getarray", "getfarray"]
                .iter()
                .map(|s| s.to_string())
                .collect();

        let known_io_write_externs: HashSet<String> = [
            "putint",
            "putch",
            "putarray",
            "putfloat",
            "putfarray",
            "putf",
            "starttime",
            "stoptime",
            "_sysy_starttime",
            "_sysy_stoptime",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();

        Self {
            ssa_ctx,
            known_io_read_externs,
            known_io_write_externs,
        }
    }

    pub fn run(&self) -> GlobalAnalysisResult {
        let stage = CompilerStage::SSAOpt;
        compiler_log!(trace, stage, "Analyzer: Starting analysis run.");
        let mut result = GlobalAnalysisResult::default();
        let mut summaries = HashMap::new();

        // 1. Initial pass: Build call graph and get initial, local-only summaries.
        compiler_log!(
            trace,
            stage,
            "Analyzer: Starting initial local analysis and call graph construction."
        );
        for (fn_ref, func) in &self.ssa_ctx.functions {
            compiler_log!(
                trace,
                stage,
                "Analyzer: Analyzing function '{}' ({:?}) locally.",
                func.name,
                fn_ref
            );
            // Get the summary based on the function's body.
            let (mut local_summary, callees) = self.analyze_function_body(func);

            // FIX: Immediately mark known library functions as having side effects,
            // regardless of their (empty) IR body. This is the root cause of the bug.
            if self.known_io_read_externs.contains(&func.name) {
                local_summary.has_side_effects = true;
                local_summary.has_io_read = true;
                compiler_log!(
                    trace,
                    stage,
                    "Analyzer:  -> Marked '{}' as having side effects (known read fn).",
                    func.name
                );
            }
            if self.known_io_write_externs.contains(&func.name) {
                local_summary.has_side_effects = true;
                local_summary.has_io_write = true;
                compiler_log!(
                    trace,
                    stage,
                    "Analyzer:  -> Marked '{}' as having side effects (known write fn).",
                    func.name
                );
            }

            compiler_log!(
                trace,
                stage,
                "Analyzer:  -> Final local summary for '{}': has_side_effects={}, unused_params={:?}",
                func.name,
                local_summary.has_side_effects,
                local_summary.unused_params
            );
            compiler_log!(
                trace,
                stage,
                "Analyzer:  -> Direct callees for '{}': {:?}",
                func.name,
                callees
                    .iter()
                    .map(|c| &self.ssa_ctx.functions[*c].name)
                    .collect::<Vec<_>>()
            );
            summaries.insert(fn_ref, local_summary);
            result.call_graph.insert(fn_ref, callees);
        }
        compiler_log!(trace, stage, "Analyzer: Finished initial local analysis.");

        // Build reverse call graph.
        for (caller, callees) in &result.call_graph {
            for callee in callees {
                result
                    .reverse_call_graph
                    .entry(*callee)
                    .or_default()
                    .insert(*caller);
            }
        }

        // 2. Fixed-point iteration: Propagate side-effect information up the call graph.
        compiler_log!(
            trace,
            stage,
            "Analyzer: Starting fixed-point iteration to propagate side effects."
        );
        let mut iteration = 0;
        let mut changed = true;
        while changed {
            iteration += 1;
            compiler_log!(
                trace,
                stage,
                "Analyzer: Fixed-point iteration #{}",
                iteration
            );
            changed = false;
            for (fn_ref, func) in &self.ssa_ctx.functions {
                let mut new_summary = summaries.get(&fn_ref).unwrap().clone();
                let old_summary = new_summary.clone();
                let callees = result.call_graph.get(&fn_ref).unwrap();

                // Propagate info from callees.
                for callee_ref in callees {
                    if let Some(callee_summary) = summaries.get(callee_ref) {
                        if !new_summary.has_side_effects && callee_summary.has_side_effects {
                            compiler_log!(
                                trace,
                                stage,
                                "Analyzer:  -> Propagating side_effects from callee '{}' to caller '{}'",
                                self.ssa_ctx.functions[*callee_ref].name,
                                func.name
                            );
                        }
                        new_summary.has_side_effects |= callee_summary.has_side_effects;
                        new_summary.has_io_read |= callee_summary.has_io_read;
                        new_summary.has_io_write |= callee_summary.has_io_write;
                        new_summary.may_write_taint_via_ptr_args |=
                            callee_summary.may_write_taint_via_ptr_args;
                        new_summary
                            .read_globals
                            .extend(&callee_summary.read_globals);
                        new_summary
                            .written_globals
                            .extend(&callee_summary.written_globals);
                    } else {
                        // Worst-case assumption for calls without a summary (e.g., function pointers).
                        new_summary.has_side_effects = true;
                        new_summary.has_io_read = true;
                        new_summary.has_io_write = true;
                        new_summary.may_write_taint_via_ptr_args = true;
                    }
                }

                if new_summary != old_summary {
                    compiler_log!(
                        trace,
                        stage,
                        "Analyzer:  -> Summary for '{}' changed. has_side_effects: {} -> {}",
                        func.name,
                        old_summary.has_side_effects,
                        new_summary.has_side_effects
                    );
                    summaries.insert(fn_ref, new_summary);
                    changed = true;
                }
            }
        }
        compiler_log!(
            trace,
            stage,
            "Analyzer: Fixed-point iteration finished after {} rounds.",
            iteration
        );

        result.function_summaries = summaries;
        compiler_log!(trace, stage, "Analyzer: Analysis run finished.");
        result
    }

    fn analyze_function_body(&self, func: &Function) -> (FunctionSummary, HashSet<FnRef>) {
        let stage = CompilerStage::SSAOpt;
        let mut summary = FunctionSummary::default();
        let mut callees = HashSet::new();
        let mut read_params = HashSet::new();

        let num_params = match &self.ssa_ctx.types[func.ty] {
            TypeData::Function { params, .. } => params.len(),
            _ => 0,
        };
        summary.unused_params = (0..num_params).collect();

        for &block_ref in &func.block_list {
            let block = self.ssa_ctx.blocks[block_ref].as_basic().unwrap();
            compiler_log!(
                trace,
                stage,
                "Analyzer:   Analyzing block {:?} in function '{}'",
                block_ref,
                func.name
            );
            for &inst_ref in &block.inst {
                let inst = &func.instructions[inst_ref];
                compiler_log!(
                    trace,
                    stage,
                    "Analyzer:     Analyzing inst {:?}: {:?}",
                    inst_ref,
                    inst
                );
                self.analyze_instruction(func, inst, &mut summary, &mut callees, &mut read_params);
            }

            if let Some(term) = &block.term {
                self.analyze_terminator(term, &mut read_params);
            }
        }

        for read_idx in read_params {
            summary.unused_params.remove(&read_idx);
        }

        // FIX: For known library functions, never consider their parameters unused,
        // as their bodies are just stubs in our IR. This prevents UPE from
        // incorrectly removing arguments to calls like putint().
        if self.known_io_read_externs.contains(&func.name)
            || self.known_io_write_externs.contains(&func.name)
        {
            if !summary.unused_params.is_empty() {
                compiler_log!(
                    trace,
                    stage,
                    "Analyzer:   Clearing unused_params for known library function '{}'.",
                    func.name
                );
                summary.unused_params.clear();
            }
        }

        (summary, callees)
    }

    fn analyze_instruction(
        &self,
        func: &Function,
        inst: &Instruction,
        summary: &mut FunctionSummary,
        callees: &mut HashSet<FnRef>,
        read_params: &mut HashSet<usize>,
    ) {
        let stage = CompilerStage::SSAOpt;
        for val in get_inst_uses(inst) {
            if let Value::FnParam(_, idx) = val {
                read_params.insert(*idx);
            }
        }

        match inst {
            Instruction::Store { ptr, .. } => {
                summary.has_side_effects = true;
                compiler_log!(
                    trace,
                    stage,
                    "Analyzer:       Found Store, marking '{}' as having side effects.",
                    func.name
                );
                match get_value_origin(ptr, func) {
                    Some(ValueOrigin::Global(symbol)) => {
                        compiler_log!(
                            trace,
                            stage,
                            "Analyzer:         Store writes to global symbol {:?}",
                            symbol
                        );
                        summary.written_globals.insert(symbol);
                    }
                    Some(ValueOrigin::FnParam) => {
                        compiler_log!(
                            trace,
                            stage,
                            "Analyzer:         Store writes via function parameter pointer."
                        );
                        summary.may_write_taint_via_ptr_args = true;
                    }
                    None => {}
                }
            }
            Instruction::CallDirect {
                func: callee_ref, ..
            } => {
                compiler_log!(
                    trace,
                    stage,
                    "Analyzer:       Found CallDirect to '{}' ({:?}). Adding to call graph.",
                    self.ssa_ctx.functions[*callee_ref].name,
                    callee_ref
                );
                callees.insert(*callee_ref);
            }
            Instruction::CallExtern { ext_func, .. } => {
                summary.has_side_effects = true;
                compiler_log!(
                    trace,
                    stage,
                    "Analyzer:       Found CallExtern to '{}', marking '{}' as having side effects.",
                    ext_func.name,
                    func.name
                );
                if self.known_io_read_externs.contains(&ext_func.name) {
                    summary.has_io_read = true;
                    compiler_log!(
                        trace,
                        stage,
                        "Analyzer:         '{}' is a known IO read function.",
                        ext_func.name
                    );
                }
                if self.known_io_write_externs.contains(&ext_func.name) {
                    summary.has_io_write = true;
                    compiler_log!(
                        trace,
                        stage,
                        "Analyzer:         '{}' is a known IO write function.",
                        ext_func.name
                    );
                }
            }
            Instruction::CallClosure { .. } => {
                summary.has_side_effects = true;
                summary.has_io_read = true;
                summary.has_io_write = true;
                summary.may_write_taint_via_ptr_args = true;
                compiler_log!(
                    trace,
                    stage,
                    "Analyzer:       Found CallClosure. Conservatively assuming all side effects for '{}'.",
                    func.name
                );
            }
            _ => {}
        }
    }

    fn analyze_terminator(&self, term: &Control, read_params: &mut HashSet<usize>) {
        for val in get_control_uses(term) {
            if let Value::FnParam(_, idx) = val {
                read_params.insert(*idx);
            }
        }
    }
}

// --- Value Analysis and Tracing Helpers ---

#[derive(Debug, Clone, Copy)]
enum ValueOrigin {
    FnParam,
    Global(SymbolRef),
}

fn get_value_origin(val: &Value, func: &Function) -> Option<ValueOrigin> {
    let mut current_val = val;
    for _ in 0..10 {
        match current_val {
            Value::FnParam(..) => return Some(ValueOrigin::FnParam),
            Value::InstValue(inst_ref) => match &func.instructions[*inst_ref] {
                Instruction::LoadSymbol { symbol, .. } => {
                    return Some(ValueOrigin::Global(*symbol));
                }
                Instruction::GetElemPtr { base, .. } => {
                    current_val = base;
                }
                Instruction::Op {
                    op: Op::Bitcast,
                    vals,
                    ..
                } => {
                    if let Some(source_val) = vals.0.get(0) {
                        current_val = source_val;
                    } else {
                        return None;
                    }
                }
                _ => return None,
            },
            _ => return None,
        }
    }
    None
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
