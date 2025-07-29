use crate::{
    compiler_log,
    prelude::*,
    ssa::ir::{self as ssa, *},
    utils::log::Timer,
};
use std::collections::{HashMap, HashSet, VecDeque};

// --- 1. Core Data Structures for Path-Sensitive Analysis ---

/// Abstract memory location, unifying globals and stack allocations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AbstractLocation {
    Global(SymbolRef),
    Alloc(InstRef),
}

/// Represents the abstract content of a memory location on a specific path.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum AbstractContent {
    /// The location holds a value derived from a runtime input.
    Tainted,
    /// The location holds a known, clean compile-time constant.
    Constant(Value),
    /// The location's content is not a known constant but is not tainted.
    /// This occurs from complex calculations or merging different constants.
    Unknown,
}

impl AbstractContent {
    /// Defines the "meet" operation for merging content from different paths.
    /// Tainted is the most conservative state.
    fn meet(&self, other: &Self) -> Self {
        match (self, other) {
            (AbstractContent::Tainted, _) | (_, AbstractContent::Tainted) => {
                AbstractContent::Tainted
            }
            (AbstractContent::Constant(v1), AbstractContent::Constant(v2)) if v1 == v2 => {
                AbstractContent::Constant(v1.clone())
            }
            _ => AbstractContent::Unknown,
        }
    }
}

/// Represents the abstract program state at a specific point in the CFG.
/// This is the lattice element for our dataflow analysis.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathContext {
    /// SSA values (registers) that are tainted on this path.
    pub tainted_values: HashSet<Value>,
    /// The abstract state of memory on this path.
    pub memory_state: HashMap<AbstractLocation, AbstractContent>,
}

impl PathContext {
    /// Creates a new, empty context for the entry of a function.
    fn new() -> Self {
        Self {
            tainted_values: HashSet::new(),
            memory_state: HashMap::new(),
        }
    }

    /// Merges another context into this one, used at control flow join points.
    fn meet(&mut self, other: &Self) {
        // Tainted values are the union of both paths.
        self.tainted_values
            .extend(other.tainted_values.iter().cloned());

        // Memory state requires a per-location meet operation.
        let mut new_mem_state = self.memory_state.clone();
        for (loc, other_content) in &other.memory_state {
            let entry = new_mem_state
                .entry(*loc)
                .or_insert_with(|| other_content.clone());
            *entry = entry.meet(other_content);
        }
        self.memory_state = new_mem_state;
    }
}

/// The final origin of a taint, used for building function summaries.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum TaintOrigin {
    FnParam(usize),
    Global(SymbolRef),
    InputSource,
}

/// A path-insensitive summary of a function's taint behavior.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct FunctionSummary {
    pub returns_tainted_unconditionally: bool,
    pub tainted_params_affect_return: HashSet<usize>,
    pub tainted_globals_affect_return: HashSet<SymbolRef>,
    pub param_to_global_taint: HashMap<usize, HashSet<SymbolRef>>,
    pub global_to_global_taint: HashMap<SymbolRef, HashSet<SymbolRef>>,
    pub may_write_taint_via_ptr_args: bool,

    // FIX: Replace has_unremovable_side_effects with a more granular model.
    /// Globals read by this function or its callees.
    pub read_globals: HashSet<SymbolRef>,
    /// Globals written to by this function or its callees.
    pub written_globals: HashSet<SymbolRef>,
    /// True if the function performs input operations (get*, *time).
    pub has_io_read: bool,
    /// True if the function performs output operations (put*).
    pub has_io_write: bool,
}

/// The final, consolidated result of the entire analysis.
#[derive(Debug, Default)]
pub struct GlobalAnalysisResult {
    /// **Core Output**: Maps each block to its precise, path-sensitive exit context.
    /// This is the primary information source for the evaluator.
    pub block_exit_contexts: HashMap<BlockRef, PathContext>,
    pub taint_sources: HashSet<InstRef>,
    pub sinks: Vec<(InstRef, FnRef)>,
    pub main_returns: Vec<(BlockRef, FnRef)>,
    pub address_taken_allocs: HashSet<InstRef>,
    pub call_graph: CallGraph,
    pub function_summaries: HashMap<FnRef, FunctionSummary>,
}

#[derive(Debug, Default)]
pub struct CallGraph {
    pub callees: HashMap<FnRef, HashSet<FnRef>>,
    pub callers: HashMap<FnRef, HashSet<FnRef>>,
}

// --- 2. The Analyzer ---

pub struct Analyzer<'a> {
    ssa_ctx: &'a SSAContext,
    result: GlobalAnalysisResult,
    current_predecessors: HashMap<BlockRef, Vec<BlockRef>>,
}

impl<'a> Analyzer<'a> {
    pub fn new(ssa_ctx: &'a SSAContext) -> Self {
        Self {
            ssa_ctx,
            result: GlobalAnalysisResult::default(),
            current_predecessors: HashMap::new(),
        }
    }

    pub fn run(mut self) -> GlobalAnalysisResult {
        let _timer = Timer::new(CompilerStage::SSAOpt, "Taint Analysis");
        self.pre_scan();
        // NEW: Pre-populate summaries for known external functions with side effects
        self.populate_external_function_summaries();
        self.fixed_point_analysis();
        self.result
    }

    /// New function to create baseline summaries for I/O and other external functions.
    fn populate_external_function_summaries(&mut self) {
        for (fn_ref, func) in &self.ssa_ctx.functions {
            if func.block_list.is_empty() {
                let name = &func.name;
                let mut summary = FunctionSummary::default();
                let mut changed = false;

                if name.starts_with("get") || name.contains("time") {
                    summary.has_io_read = true;
                    // getarray writes to its pointer argument, which is a global in our case.
                    if name == "getarray" {
                        summary.may_write_taint_via_ptr_args = true;
                    }
                    changed = true;
                }
                if name.starts_with("put") {
                    summary.has_io_write = true;
                    changed = true;
                }

                if changed {
                    compiler_log!(
                        trace,
                        CompilerStage::SSAOpt,
                        "Populating initial side-effect summary for external function '{}'",
                        name
                    );
                    self.result.function_summaries.insert(fn_ref, summary);
                }
            }
        }
    }

    fn pre_scan(&mut self) {
        compiler_log!(
            trace,
            CompilerStage::SSAOpt,
            "Starting pre-scan for sources, sinks, and call graph."
        );
        for (caller_ref, func) in &self.ssa_ctx.functions {
            if func.name == "main" {
                // FIX: Iterate over block_list and get block from ssa_ctx
                for &block_ref in &func.block_list {
                    if let Some(block) = self.ssa_ctx.blocks[block_ref].as_basic() {
                        if let Some(Control::Return { .. }) = block.term.as_ref() {
                            self.result.main_returns.push((block_ref, caller_ref));
                        }
                    }
                }
            }
            for inst in func.instructions.values() {
                for operand in inst.get_operands() {
                    if let Some(AbstractLocation::Alloc(alloc_ref)) =
                        self.get_base_location(operand)
                    {
                        if self.result.address_taken_allocs.insert(alloc_ref) {
                            compiler_log!(
                                trace,
                                CompilerStage::SSAOpt,
                                "Found address-taken allocation: {:?}",
                                alloc_ref
                            );
                        }
                    }
                }
            }
            // FIX: Iterate over block_list and get block from ssa_ctx
            for &block_ref in &func.block_list {
                if let Some(block) = self.ssa_ctx.blocks[block_ref].as_basic() {
                    for &inst_ref in &block.inst {
                        let inst = &func.instructions[inst_ref];
                        match inst {
                            Instruction::CallDirect {
                                func: callee_ref, ..
                            } => {
                                self.result
                                    .call_graph
                                    .callees
                                    .entry(caller_ref)
                                    .or_default()
                                    .insert(*callee_ref);
                                self.result
                                    .call_graph
                                    .callers
                                    .entry(*callee_ref)
                                    .or_default()
                                    .insert(caller_ref);

                                // FIX: Also check for sinks/sources in CallDirect
                                let callee_name = &self.ssa_ctx.functions[*callee_ref].name;
                                if callee_name.starts_with("put") {
                                    self.result.sinks.push((inst_ref, caller_ref));
                                    compiler_log!(
                                        trace,
                                        CompilerStage::SSAOpt,
                                        "Found sink (CallDirect): {:?} in function {}",
                                        inst_ref,
                                        func.name
                                    );
                                } else if callee_name.starts_with("get")
                                    || callee_name.ends_with("time")
                                {
                                    self.result.taint_sources.insert(inst_ref);
                                    compiler_log!(
                                        trace,
                                        CompilerStage::SSAOpt,
                                        "Found taint source (CallDirect): {:?} in function {}",
                                        inst_ref,
                                        func.name
                                    );
                                }
                            }
                            Instruction::CallExtern { ext_func, .. } => {
                                // The logic for CallExtern is mostly correct.
                                let name = &ext_func.name;
                                if name.starts_with("put") {
                                    self.result.sinks.push((inst_ref, caller_ref));
                                    compiler_log!(
                                        trace,
                                        CompilerStage::SSAOpt,
                                        "Found sink (CallExtern): {:?} in function {}",
                                        inst_ref,
                                        func.name
                                    );
                                } else if name.starts_with("get") || name.ends_with("time") {
                                    self.result.taint_sources.insert(inst_ref);
                                    compiler_log!(
                                        trace,
                                        CompilerStage::SSAOpt,
                                        "Found taint source (CallExtern): {:?} in function {}",
                                        inst_ref,
                                        func.name
                                    );
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
    }

    fn fixed_point_analysis(&mut self) {
        compiler_log!(
            trace,
            CompilerStage::SSAOpt,
            "Starting fixed-point analysis for function summaries."
        );
        let mut worklist: VecDeque<FnRef> = self.ssa_ctx.functions.keys().collect();
        while let Some(fn_ref) = worklist.pop_front() {
            // FIX: External functions (like sylib functions) have no body to analyze.
            // Their summaries are pre-populated and should be treated as ground truth.
            // Skipping them here prevents their correct summaries from being overwritten with an empty one.
            if self.ssa_ctx.functions[fn_ref].block_list.is_empty() {
                continue;
            }
            compiler_log!(
                trace,
                CompilerStage::SSAOpt,
                "Analyzing function: {}",
                self.ssa_ctx.functions[fn_ref].name
            );
            let new_contexts = self.analyze_function(fn_ref);
            let new_summary = self.compute_summary(fn_ref, &new_contexts);

            self.result.block_exit_contexts.extend(new_contexts);

            let old_summary = self.result.function_summaries.entry(fn_ref).or_default();
            if *old_summary != new_summary {
                compiler_log!(
                    trace,
                    CompilerStage::SSAOpt,
                    "Summary for {} changed. Old: {:?}, New: {:?}",
                    self.ssa_ctx.functions[fn_ref].name,
                    old_summary,
                    new_summary
                );
                *old_summary = new_summary;
                if let Some(callers) = self.result.call_graph.callers.get(&fn_ref) {
                    for &caller in callers {
                        if !worklist.contains(&caller) {
                            compiler_log!(
                                trace,
                                CompilerStage::SSAOpt,
                                "Adding caller {} to worklist due to summary change in {}",
                                self.ssa_ctx.functions[caller].name,
                                self.ssa_ctx.functions[fn_ref].name
                            );
                            worklist.push_back(caller);
                        }
                    }
                }
            }
        }
    }

    fn analyze_function(&mut self, fn_ref: FnRef) -> HashMap<BlockRef, PathContext> {
        let func = &self.ssa_ctx.functions[fn_ref];
        // FIX: Check block_list instead of blocks
        if func.block_list.is_empty() {
            return HashMap::new();
        }

        self.build_predecessors_for_func(func);
        let mut block_contexts: HashMap<BlockRef, PathContext> = HashMap::new();
        // FIX: Use block_list for the worklist
        let mut worklist: VecDeque<BlockRef> = func.block_list.clone().into();

        while let Some(block_ref) = worklist.pop_front() {
            let mut context_in = PathContext::new();
            if let Some(preds) = self.current_predecessors.get(&block_ref) {
                if !preds.is_empty() {
                    context_in = block_contexts
                        .get(&preds[0])
                        .cloned()
                        .unwrap_or_else(PathContext::new);
                    for &p_ref in &preds[1..] {
                        if let Some(p_context) = block_contexts.get(&p_ref) {
                            context_in.meet(p_context);
                        }
                    }
                }
            }
            compiler_log!(
                trace,
                CompilerStage::SSAOpt,
                "Analyzing block {:?} with input context: {:?}",
                block_ref,
                context_in
            );

            let new_context_out = self.transfer_function(block_ref, &context_in, func);
            let old_context_out = block_contexts
                .entry(block_ref)
                .or_insert_with(PathContext::new);

            if *old_context_out != new_context_out {
                compiler_log!(
                    trace,
                    CompilerStage::SSAOpt,
                    "Context for block {:?} changed. New output: {:?}",
                    block_ref,
                    new_context_out
                );
                *old_context_out = new_context_out;
                // FIX: Get block from ssa_ctx
                if let Some(term) = self.ssa_ctx.blocks[block_ref]
                    .as_basic()
                    .and_then(|b| b.term.as_ref())
                {
                    for succ in term.get_successors() {
                        if !worklist.contains(&succ) {
                            worklist.push_back(succ);
                        }
                    }
                }
            }
        }
        block_contexts
    }

    fn transfer_function(
        &self,
        block_ref: BlockRef,
        context_in: &PathContext,
        func: &Function,
    ) -> PathContext {
        let mut context_out = context_in.clone();
        // FIX: Get block from ssa_ctx
        let block = self.ssa_ctx.blocks[block_ref].as_basic().unwrap();

        // Handle Phi nodes
        for (i, _) in block.params.iter().enumerate() {
            let param_val = Value::BlockParam(block_ref, i);
            if let Some(preds) = self.current_predecessors.get(&block_ref) {
                for &p_ref in preds {
                    // FIX: Get block from ssa_ctx
                    if let Some(pred_term) = self.ssa_ctx.blocks[p_ref]
                        .as_basic()
                        .and_then(|b| b.term.as_ref())
                    {
                        if let Some(arg) = pred_term
                            .get_args_for_successor(block_ref)
                            .and_then(|args| args.get(i))
                        {
                            if let Some(pred_ctx) = self.result.block_exit_contexts.get(&p_ref) {
                                if pred_ctx.tainted_values.contains(arg) {
                                    context_out.tainted_values.insert(param_val.clone());
                                    break;
                                }
                            }
                        }
                    }
                }
            }
        }

        for &inst_ref in &block.inst {
            let inst = &func.instructions[inst_ref];
            let result_val = Value::InstValue(inst_ref);
            let mut is_result_tainted = false;

            match inst {
                Instruction::Op { vals, .. } => {
                    if vals
                        .0
                        .iter()
                        .any(|v| context_out.tainted_values.contains(v))
                    {
                        is_result_tainted = true;
                    }
                }
                Instruction::GetElemPtr { base, path, .. } => {
                    if context_out.tainted_values.contains(base)
                        || path.iter().any(|step| match step {
                            GepStep::Index { idx, .. } => context_out.tainted_values.contains(idx),
                            _ => false,
                        })
                    {
                        is_result_tainted = true;
                    }
                }
                Instruction::Load { ptr, .. } => {
                    if context_out.tainted_values.contains(ptr) {
                        is_result_tainted = true;
                    } else if let Some(loc) = self.get_base_location(ptr) {
                        if let Some(AbstractContent::Tainted) = context_out.memory_state.get(&loc) {
                            is_result_tainted = true;
                        }
                    }
                }
                Instruction::Store { ptr, val, .. } => {
                    if let Some(loc) = self.get_base_location(ptr) {
                        let content = if context_out.tainted_values.contains(val) {
                            AbstractContent::Tainted
                        } else if val.is_const() {
                            AbstractContent::Constant(val.clone())
                        } else {
                            AbstractContent::Unknown
                        };
                        compiler_log!(
                            trace,
                            CompilerStage::SSAOpt,
                            "Storing {:?} into {:?}. New content: {:?}",
                            val,
                            loc,
                            content
                        );
                        context_out.memory_state.insert(loc, content);
                    } else {
                        compiler_log!(
                            warn,
                            CompilerStage::SSAOpt,
                            "Could not find base location for store pointer {:?}",
                            ptr
                        );
                    }
                }
                Instruction::CallDirect {
                    func: callee_ref,
                    args,
                    ..
                } => {
                    if let Some(summary) = self.result.function_summaries.get(callee_ref) {
                        is_result_tainted = summary.returns_tainted_unconditionally
                            || args.0.iter().enumerate().any(|(i, arg)| {
                                context_out.tainted_values.contains(arg)
                                    && summary.tainted_params_affect_return.contains(&i)
                            })
                            || summary.tainted_globals_affect_return.iter().any(|g| {
                                context_out.memory_state.get(&AbstractLocation::Global(*g))
                                    == Some(&AbstractContent::Tainted)
                            });

                        for (i, arg) in args.0.iter().enumerate() {
                            if context_out.tainted_values.contains(arg) {
                                if let Some(globals) = summary.param_to_global_taint.get(&i) {
                                    for g in globals {
                                        context_out.memory_state.insert(
                                            AbstractLocation::Global(*g),
                                            AbstractContent::Tainted,
                                        );
                                    }
                                }
                            }
                        }
                    } else {
                        compiler_log!(
                            warn,
                            CompilerStage::SSAOpt,
                            "No summary for callee {:?}, assuming worst case.",
                            callee_ref
                        );
                        is_result_tainted = true;
                    }
                }
                _ => {}
            }

            if self.result.taint_sources.contains(&inst_ref) {
                compiler_log!(
                    trace,
                    CompilerStage::SSAOpt,
                    "Value {:?} is tainted because it's a direct source.",
                    result_val
                );
                context_out.tainted_values.insert(result_val);
            } else if is_result_tainted {
                compiler_log!(
                    trace,
                    CompilerStage::SSAOpt,
                    "Value {:?} is tainted due to tainted operands in instruction {:?}",
                    result_val,
                    inst
                );
                context_out.tainted_values.insert(result_val);
            }
        }
        context_out
    }

    fn compute_summary(
        &self,
        fn_ref: FnRef,
        contexts: &HashMap<BlockRef, PathContext>,
    ) -> FunctionSummary {
        let mut summary = FunctionSummary::default();
        let func = &self.ssa_ctx.functions[fn_ref];

        // --- New Granular Side-Effect Analysis ---
        for &block_ref in &func.block_list {
            if let Some(basic_block) = self.ssa_ctx.blocks[block_ref].as_basic() {
                for &inst_ref in &basic_block.inst {
                    let inst = &func.instructions[inst_ref];
                    match inst {
                        Instruction::LoadSymbol { symbol, .. } => {
                            summary.read_globals.insert(*symbol);
                        }
                        Instruction::Store { ptr, .. } => {
                            if let Some(AbstractLocation::Global(g)) = self.get_base_location(ptr) {
                                summary.written_globals.insert(g);
                            }
                        }
                        Instruction::CallDirect {
                            func: callee_ref,
                            args,
                            ..
                        } => {
                            if let Some(callee_summary) =
                                self.result.function_summaries.get(callee_ref)
                            {
                                summary.read_globals.extend(&callee_summary.read_globals);
                                summary
                                    .written_globals
                                    .extend(&callee_summary.written_globals);
                                summary.has_io_read |= callee_summary.has_io_read;
                                summary.has_io_write |= callee_summary.has_io_write;

                                // Special handling for getarray: it writes to the global passed as an argument.
                                if self.ssa_ctx.functions[*callee_ref].name == "getarray" {
                                    if let Some(arg0) = args.0.get(0) {
                                        if let Some(AbstractLocation::Global(g)) =
                                            self.get_base_location(arg0)
                                        {
                                            summary.written_globals.insert(g);
                                        }
                                    }
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
        }

        // --- Existing Taint Analysis (largely unchanged) ---
        for &block_ref in &func.block_list {
            if let Some(basic_block) = self.ssa_ctx.blocks[block_ref].as_basic() {
                let exit_context = match contexts.get(&block_ref) {
                    Some(c) => c,
                    None => continue,
                };

                if let Some(Control::Return { val: Some(ret_val) }) = &basic_block.term {
                    if exit_context.tainted_values.contains(ret_val) {
                        let origins = self.trace_taint_origin(ret_val, func, contexts);
                        for origin in origins {
                            match origin {
                                TaintOrigin::FnParam(i) => {
                                    summary.tainted_params_affect_return.insert(i);
                                }
                                TaintOrigin::Global(s) => {
                                    summary.tainted_globals_affect_return.insert(s);
                                }
                                TaintOrigin::InputSource => {
                                    summary.returns_tainted_unconditionally = true;
                                }
                            }
                        }
                    }
                }

                for &inst_ref in &basic_block.inst {
                    if let Instruction::Store { ptr, val, .. } = &func.instructions[inst_ref] {
                        if let Some(target_loc) = self.get_base_location(ptr) {
                            if exit_context.tainted_values.contains(val) {
                                let origins = self.trace_taint_origin(val, func, contexts);
                                for origin in origins {
                                    match (origin, target_loc) {
                                        (TaintOrigin::FnParam(i), AbstractLocation::Global(g)) => {
                                            summary
                                                .param_to_global_taint
                                                .entry(i)
                                                .or_default()
                                                .insert(g);
                                        }
                                        (TaintOrigin::Global(s), AbstractLocation::Global(g)) => {
                                            summary
                                                .global_to_global_taint
                                                .entry(s)
                                                .or_default()
                                                .insert(g);
                                        }
                                        (
                                            TaintOrigin::FnParam(_),
                                            AbstractLocation::Alloc(alloc_ref),
                                        ) if self
                                            .result
                                            .address_taken_allocs
                                            .contains(&alloc_ref) =>
                                        {
                                            summary.may_write_taint_via_ptr_args = true;
                                        }
                                        _ => {}
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        compiler_log!(
            trace,
            CompilerStage::SSAOpt,
            "Computed summary for {}: {:?}",
            func.name,
            summary
        );
        summary
    }

    fn trace_taint_origin(
        &self,
        value: &Value,
        func: &Function,
        contexts: &HashMap<BlockRef, PathContext>,
    ) -> HashSet<TaintOrigin> {
        let mut origins = HashSet::new();
        let mut worklist = VecDeque::new();
        let mut visited = HashSet::new();
        worklist.push_back(value.clone());
        visited.insert(value.clone());

        while let Some(current_val) = worklist.pop_front() {
            match &current_val {
                Value::FnParam(f, i) if *f == func.id => {
                    origins.insert(TaintOrigin::FnParam(*i));
                }
                Value::InstValue(inst_ref) => {
                    if self.result.taint_sources.contains(inst_ref) {
                        origins.insert(TaintOrigin::InputSource);
                        continue;
                    }
                    // FIX: Use new helper method
                    if let Some(inst_block_ref) = self.find_inst_block(func, *inst_ref) {
                        if let Some(inst) = func.instructions.get(*inst_ref) {
                            for operand in inst.get_operands() {
                                if visited.insert(operand.clone()) {
                                    worklist.push_back(operand.clone());
                                }
                            }
                            if let Instruction::Load { ptr, .. } = inst {
                                if let Some(loc) = self.get_base_location(ptr) {
                                    if let AbstractLocation::Global(s) = loc {
                                        if let Some(ctx) = contexts.get(&inst_block_ref) {
                                            if ctx.memory_state.get(&loc)
                                                == Some(&AbstractContent::Tainted)
                                            {
                                                origins.insert(TaintOrigin::Global(s));
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                Value::BlockParam(block_ref, index) => {
                    if let Some(preds) = self.current_predecessors.get(block_ref) {
                        for &p_ref in preds {
                            // FIX: Get block from ssa_ctx
                            if let Some(term) = self.ssa_ctx.blocks[p_ref]
                                .as_basic()
                                .and_then(|b| b.term.as_ref())
                            {
                                if let Some(arg) = term
                                    .get_args_for_successor(*block_ref)
                                    .and_then(|args| args.get(*index))
                                {
                                    if visited.insert(arg.clone()) {
                                        worklist.push_back(arg.clone());
                                    }
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        origins
    }

    fn build_predecessors_for_func(&mut self, func: &Function) {
        self.current_predecessors.clear();
        // FIX: Iterate over block_list and get block from ssa_ctx
        for &block_ref in &func.block_list {
            if let Some(bb) = self.ssa_ctx.blocks[block_ref].as_basic() {
                if let Some(term) = &bb.term {
                    for succ in term.get_successors() {
                        self.current_predecessors
                            .entry(succ)
                            .or_default()
                            .push(block_ref);
                    }
                }
            }
        }
    }

    fn get_base_location(&self, val: &Value) -> Option<AbstractLocation> {
        let mut current_val = val;
        for _ in 0..100 {
            // Loop guard
            match current_val {
                Value::InstValue(inst_ref) => {
                    if let Some(func) = self.ssa_ctx.find_inst_func(*inst_ref) {
                        match &func.instructions[*inst_ref] {
                            Instruction::LoadSymbol { symbol, .. } => {
                                return Some(AbstractLocation::Global(*symbol));
                            }
                            Instruction::Alloc { .. } => {
                                return Some(AbstractLocation::Alloc(*inst_ref));
                            }
                            Instruction::GetElemPtr { base, .. } => current_val = base,
                            _ => {
                                compiler_log!(
                                    trace,
                                    CompilerStage::SSAOpt,
                                    "get_base_location failed: value {:?} is from an unhandled instruction type.",
                                    current_val
                                );
                                return None;
                            }
                        }
                    } else {
                        return None;
                    }
                }
                _ => {
                    compiler_log!(
                        trace,
                        CompilerStage::SSAOpt,
                        "get_base_location failed: value {:?} is not an instruction value.",
                        current_val
                    );
                    return None;
                }
            }
        }
        compiler_log!(
            warn,
            CompilerStage::SSAOpt,
            "get_base_location exceeded loop guard while resolving {:?}",
            val
        );
        None
    }

    // FIX: New helper method to find an instruction's block
    fn find_inst_block(&self, func: &Function, inst_ref: InstRef) -> Option<BlockRef> {
        for &block_ref in &func.block_list {
            if let Some(block) = self.ssa_ctx.blocks[block_ref].as_basic() {
                if block.inst.contains(&inst_ref) {
                    return Some(block_ref);
                }
            }
        }
        None
    }
}

// --- Helper Trait Implementations ---

trait GetOperands {
    fn get_operands(&self) -> Vec<&Value>;
}
impl GetOperands for Instruction {
    fn get_operands(&self) -> Vec<&Value> {
        match self {
            Instruction::Op { vals, .. } => vals.0.iter().collect(),
            Instruction::CallDirect { args, .. } => args.0.iter().collect(),
            Instruction::CallClosure { func, args, .. } => {
                let mut ops = vec![func];
                ops.extend(args.0.iter());
                ops
            }
            Instruction::CallExtern { args, .. } => args.0.iter().collect(),
            Instruction::GetElemPtr { base, path, .. } => {
                let mut ops = vec![base];
                for step in path {
                    if let GepStep::Index { idx, .. } = step {
                        ops.push(idx);
                    }
                }
                ops
            }
            Instruction::Load { ptr, .. } => vec![ptr],
            Instruction::Store { ptr, val, .. } => vec![ptr, val],
            _ => vec![],
        }
    }
}

trait ControlExt {
    fn get_successors(&self) -> Vec<BlockRef>;
    fn get_args_for_successor(&self, succ: BlockRef) -> Option<&Vec<Value>>;
}
impl ControlExt for Control {
    fn get_successors(&self) -> Vec<BlockRef> {
        match self {
            Control::Jump { target, .. } => vec![*target],
            Control::Branch {
                then_block,
                else_block,
                ..
            } => vec![*then_block, *else_block],
            Control::Select {
                targets, fallback, ..
            } => {
                let mut succs = targets.clone();
                succs.push(*fallback);
                succs
            }
            Control::Return { .. } | Control::Unreachable => vec![],
        }
    }
    fn get_args_for_successor(&self, succ: BlockRef) -> Option<&Vec<Value>> {
        match self {
            Control::Jump { target, args } if *target == succ => Some(&args.0),
            Control::Branch {
                then_block,
                then_args,
                else_block,
                else_args,
                ..
            } => {
                if *then_block == succ {
                    Some(&then_args.0)
                } else if *else_block == succ {
                    Some(&else_args.0)
                } else {
                    None
                }
            }
            _ => None,
        }
    }
}

impl SSAContext {
    pub fn find_inst_func(&self, inst_ref: InstRef) -> Option<&Function> {
        self.functions
            .values()
            .find(|f| f.instructions.contains_key(inst_ref))
    }
}

impl Value {
    pub fn is_const(&self) -> bool {
        matches!(
            self,
            Value::Unit | Value::Bool(_) | Value::Int32(_) | Value::UInt32(_) | Value::Float32(_)
        )
    }
}
