use super::analysis::{AbstractLocation, GlobalAnalysisResult};
use crate::{
    compiler_log,
    prelude::*,
    ssa::ir::{self as ssa, *},
    utils::log::Timer,
};
use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::{Hash, Hasher};

/// A concrete, literal value computed during evaluation.
#[derive(Debug, Clone)]
pub enum LiteralValue {
    Int(i32),
    Float(f32),
    Bool(bool),
    Pointer(AbstractLocation, i32),
    Unit,
}

impl PartialEq for LiteralValue {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Int(l), Self::Int(r)) => l == r,
            (Self::Float(l), Self::Float(r)) => l.to_bits() == r.to_bits(),
            (Self::Bool(l), Self::Bool(r)) => l == r,
            (Self::Pointer(ll, lo), Self::Pointer(rl, ro)) => ll == rl && lo == ro,
            (Self::Unit, Self::Unit) => true,
            _ => false,
        }
    }
}
impl Eq for LiteralValue {}
impl Hash for LiteralValue {
    fn hash<H: Hasher>(&self, state: &mut H) {
        core::mem::discriminant(self).hash(state);
        match self {
            LiteralValue::Int(i) => i.hash(state),
            LiteralValue::Float(f) => f.to_bits().hash(state),
            LiteralValue::Bool(b) => b.hash(state),
            LiteralValue::Pointer(loc, offset) => {
                loc.hash(state);
                offset.hash(state);
            }
            LiteralValue::Unit => {}
        }
    }
}

type MemoryRegion = HashMap<i32, LiteralValue>;

#[derive(Debug, Clone, PartialEq)]
pub enum EvalResult {
    Success(Vec<LiteralValue>),
    Tainted,
    Unevaluable(String),
}

#[derive(Debug, Clone)]
struct PathState {
    known_values: HashMap<Value, LiteralValue>,
    memory: HashMap<AbstractLocation, MemoryRegion>,
    loop_unroll_count: HashMap<BlockRef, u32>,
    call_depth: u32,
}

impl PathState {
    fn new() -> Self {
        Self {
            known_values: HashMap::new(),
            memory: HashMap::new(),
            loop_unroll_count: HashMap::new(),
            call_depth: 0,
        }
    }
}

type CallEvalResult = Vec<(LiteralValue, HashMap<AbstractLocation, MemoryRegion>)>;

pub struct Evaluator<'a> {
    ssa_ctx: &'a SSAContext,
    analysis: &'a GlobalAnalysisResult,
    loop_budget: u32,
    call_budget: u32,
    // NEW: Cache for clean sink analysis
    clean_sinks: HashSet<InstRef>,
}

impl<'a> Evaluator<'a> {
    pub fn new(ssa_ctx: &'a SSAContext, analysis: &'a GlobalAnalysisResult) -> Self {
        Self {
            ssa_ctx,
            analysis,
            loop_budget: 1024,
            call_budget: 128,
            clean_sinks: HashSet::new(),
        }
    }

    fn find_clean_sinks(&mut self) {
        // First, find all globals that are ever written to by an I/O read function.
        let tainted_globals: HashSet<SymbolRef> = self
            .analysis
            .function_summaries
            .values()
            .filter(|s| s.has_io_read)
            .flat_map(|s| s.written_globals.iter().copied())
            .collect();

        'sink_loop: for (sink_inst, sink_fn_ref) in &self.analysis.sinks {
            let sink_func = &self.ssa_ctx.functions[*sink_fn_ref];
            let Some(sink_arg) = self.get_sink_argument(*sink_inst, sink_func) else {
                continue;
            };

            let mut worklist = VecDeque::new();
            let mut visited = HashSet::new();
            worklist.push_back(sink_arg.clone());
            visited.insert(sink_arg.clone());

            while let Some(val) = worklist.pop_front() {
                if let Value::InstValue(inst_ref) = val {
                    let Some(func) = self.ssa_ctx.find_inst_func(inst_ref) else {
                        continue;
                    };
                    let inst = &func.instructions[inst_ref];

                    // Check 1: Is the instruction itself an I/O read?
                    if let Instruction::CallDirect { func: callee, .. } = inst {
                        if self
                            .analysis
                            .function_summaries
                            .get(callee)
                            .map_or(false, |s| s.has_io_read)
                        {
                            compiler_log!(
                                trace,
                                CompilerStage::SSAOpt,
                                "Sink {:?} is tainted by direct call to I/O read function.",
                                sink_inst
                            );
                            continue 'sink_loop; // Tainted, move to next sink
                        }
                    }

                    // Check 2: Does the instruction read from a tainted global?
                    if let Instruction::LoadSymbol { symbol, .. } = inst {
                        if tainted_globals.contains(symbol) {
                            compiler_log!(
                                trace,
                                CompilerStage::SSAOpt,
                                "Sink {:?} is tainted by reading tainted global {:?}.",
                                sink_inst,
                                symbol
                            );
                            continue 'sink_loop; // Tainted
                        }
                    }

                    // Add operands to worklist
                    for operand in get_inst_uses(inst) {
                        if visited.insert(operand.clone()) {
                            worklist.push_back(operand);
                        }
                    }
                }
            }

            // If we get here, the sink is clean.
            compiler_log!(
                debug,
                CompilerStage::SSAOpt,
                "Sink {:?} is determined to be clean and can be evaluated.",
                sink_inst
            );
            self.clean_sinks.insert(*sink_inst);
        }
    }
    pub fn evaluate_program(&mut self) -> HashMap<InstRef, EvalResult> {
        let _timer = Timer::new(CompilerStage::SSAOpt, "Constant Evaluation");

        self.find_clean_sinks();

        let main_fn_ref = match self.ssa_ctx.functions.values().find(|f| f.name == "main") {
            Some(f) => f.id,
            None => {
                compiler_log!(
                    warn,
                    CompilerStage::SSAOpt,
                    "No main function found, skipping evaluation."
                );
                return HashMap::new();
            }
        };
        let main_func = &self.ssa_ctx.functions[main_fn_ref];

        let mut initial_state = PathState::new();
        for (global_ref, global_data) in &self.ssa_ctx.globals {
            if let Some(const_val) = &global_data.data {
                if let Some(lit) = self.literal_from_const_value(const_val) {
                    let loc = AbstractLocation::Global(global_ref);
                    let mut region = MemoryRegion::new();
                    region.insert(0, lit); // Globals are stored at offset 0 of their region.
                    initial_state.memory.insert(loc, region);
                }
            }
        }

        // FIX: inst_results is now the single source of truth for all evaluated instructions across all functions.
        let mut inst_results: HashMap<InstRef, Vec<LiteralValue>> = HashMap::new();
        let mut worklist: VecDeque<(BlockRef, PathState)> = VecDeque::new();
        compiler_log!(
            trace,
            CompilerStage::SSAOpt,
            "Starting evaluation from main entry: {:?}. Initial state: {:?}",
            main_func.entry,
            initial_state
        );
        worklist.push_back((main_func.entry, initial_state));

        while let Some((block_ref, mut state)) = worklist.pop_front() {
            compiler_log!(
                trace,
                CompilerStage::SSAOpt,
                "--- Processing block {:?} ---",
                block_ref
            );
            compiler_log!(
                trace,
                CompilerStage::SSAOpt,
                "  State at block entry: known_values_len={}, memory_locations={}",
                state.known_values.len(),
                state.memory.len()
            );

            if *state.loop_unroll_count.entry(block_ref).or_insert(0) >= self.loop_budget {
                compiler_log!(
                    warn,
                    CompilerStage::SSAOpt,
                    "Loop budget exceeded for block {:?}, aborting this path.",
                    block_ref
                );
                continue;
            }
            *state.loop_unroll_count.get_mut(&block_ref).unwrap() += 1;

            let func = self.ssa_ctx.find_block_func(block_ref).unwrap();
            let block = self.ssa_ctx.blocks[block_ref].as_basic().unwrap();
            let mut path_is_ok = true;

            for (inst_idx, &inst_ref) in block.inst.iter().enumerate() {
                let inst = &func.instructions[inst_ref];
                compiler_log!(
                    trace,
                    CompilerStage::SSAOpt,
                    "  -> Evaluating inst {:?}: {:?}",
                    inst_ref,
                    inst
                );

                // FIX: Only try to evaluate sinks that were determined to be "clean".
                if self.clean_sinks.contains(&inst_ref) {
                    if let Some(arg) = self.get_sink_argument(inst_ref, func) {
                        if self.get_value(arg, &state).is_none() {
                            compiler_log!(
                                trace,
                                CompilerStage::SSAOpt,
                                "      -> Sink {:?} is clean, but its value is not yet known. Will evaluate.",
                                inst_ref
                            );
                        }
                    }
                }

                if self.analysis.sinks.iter().any(|(s, _)| *s == inst_ref) {
                    compiler_log!(
                        trace,
                        CompilerStage::SSAOpt,
                        "    -> Is a sink instruction."
                    );
                    if let Some(arg) = self.get_sink_argument(inst_ref, func) {
                        compiler_log!(
                            trace,
                            CompilerStage::SSAOpt,
                            "      -> Sink argument is {:?}",
                            arg
                        );
                        if let Some(lit) = self.get_value(arg, &state) {
                            compiler_log!(
                                trace,
                                CompilerStage::SSAOpt,
                                "      -> Resolved sink value: {:?}",
                                lit
                            );
                            // sink_results.entry(inst_ref).or_default().push(lit); // This is now redundant
                        } else {
                            compiler_log!(
                                warn,
                                CompilerStage::SSAOpt,
                                "      -> FAILED to resolve sink value for {:?}.",
                                arg
                            );
                        }
                    }
                }

                // This logic is now generic and applies to all calls, not just sinks.
                if let Instruction::CallDirect {
                    func: callee_ref,
                    args,
                    ..
                } = inst
                {
                    // FIX: Pass the global inst_results map into the recursive call.
                    match self.evaluate_function_call(
                        *callee_ref,
                        &args.0,
                        &state,
                        &mut inst_results,
                    ) {
                        Ok(outcomes) => {
                            if outcomes.is_empty() {
                                compiler_log!(
                                    trace,
                                    CompilerStage::SSAOpt,
                                    "    -> Call to {} was skipped (e.g., external I/O function). Continuing path.",
                                    self.ssa_ctx.functions[*callee_ref].name
                                );
                            } else {
                                let (result_lit, new_mem) = outcomes[0].clone();
                                compiler_log!(
                                    trace,
                                    CompilerStage::SSAOpt,
                                    "    -> Call returned. Primary result: {:?}. Memory locations: {}",
                                    result_lit,
                                    new_mem.len()
                                );
                                state.memory = new_mem;
                                // The result of the call itself is added to the results map.
                                inst_results
                                    .entry(inst_ref)
                                    .or_default()
                                    .push(result_lit.clone());
                                state
                                    .known_values
                                    .insert(Value::InstValue(inst_ref), result_lit);

                                for (fork_result_lit, fork_mem) in outcomes.into_iter().skip(1) {
                                    compiler_log!(
                                        trace,
                                        CompilerStage::SSAOpt,
                                        "    -> Forking path for extra call result: {:?}",
                                        fork_result_lit
                                    );
                                    let mut new_work_item_state = state.clone();
                                    new_work_item_state.memory = fork_mem;
                                    // Also record forked path results
                                    inst_results
                                        .entry(inst_ref)
                                        .or_default()
                                        .push(fork_result_lit.clone());
                                    new_work_item_state
                                        .known_values
                                        .insert(Value::InstValue(inst_ref), fork_result_lit);
                                    self.resume_path_from_inst(
                                        block_ref,
                                        inst_idx + 1,
                                        new_work_item_state,
                                        &mut worklist,
                                        &mut inst_results,
                                    );
                                }
                            }
                        }
                        Err(_) => {
                            // 失败：中止当前路径。
                            compiler_log!(
                                warn,
                                CompilerStage::SSAOpt,
                                "    -> Call to {} failed. Aborting path.",
                                self.ssa_ctx.functions[*callee_ref].name
                            );
                            path_is_ok = false;
                            break;
                        }
                    }
                } else {
                    match self.evaluate_simple_instruction(inst_ref, func, &mut state) {
                        Ok(Some((result_val, lit))) => {
                            compiler_log!(
                                trace,
                                CompilerStage::SSAOpt,
                                "    -> Result: {:?} = {:?}",
                                result_val,
                                lit
                            );
                            // FIX: All successfully evaluated simple instructions also populate the global map.
                            if let Value::InstValue(i_ref) = result_val {
                                inst_results.entry(i_ref).or_default().push(lit.clone());
                            }
                            state.known_values.insert(result_val, lit);
                        }
                        Ok(None) => {
                            compiler_log!(
                                trace,
                                CompilerStage::SSAOpt,
                                "    -> Result: No value produced (e.g., Store)."
                            );
                        }
                        Err(_) => {
                            compiler_log!(
                                warn,
                                CompilerStage::SSAOpt,
                                "    -> FAILED to evaluate simple instruction. Aborting path."
                            );
                            path_is_ok = false;
                            break;
                        }
                    }
                }
            }

            if path_is_ok {
                // FIX: Use a borrow to avoid clone and satisfy process_terminator's signature.
                if let Some(term) = &block.term {
                    self.process_terminator(term, state, &mut worklist, block_ref);
                } else {
                    compiler_log!(
                        warn,
                        CompilerStage::SSAOpt,
                        "Block {:?} has no terminator.",
                        block_ref
                    );
                }
            }
        }

        compiler_log!(
            trace,
            CompilerStage::SSAOpt,
            "--- Evaluation worklist empty. Finalizing results. ---"
        );
        let mut final_eval_results = HashMap::new();
        for (inst_ref, values) in inst_results {
            if values.is_empty() {
                continue;
            }
            // 检查是否所有路径都计算出相同的值
            let first_val = &values[0];
            if values.iter().all(|v| v == first_val) {
                compiler_log!(
                    trace,
                    CompilerStage::SSAOpt,
                    "Final result for instruction {:?}: Success({:?})",
                    inst_ref,
                    values
                );
                final_eval_results.insert(inst_ref, EvalResult::Success(values.clone()));
            } else {
                compiler_log!(
                    trace,
                    CompilerStage::SSAOpt,
                    "Instruction {:?} has multiple different constant values {:?}, cannot simplify.",
                    inst_ref,
                    values
                );
            }
        }
        final_eval_results
    }

    fn resume_path_from_inst(
        &mut self,
        block_ref: BlockRef,
        start_inst_idx: usize,
        mut state: PathState,
        worklist: &mut VecDeque<(BlockRef, PathState)>,
        // FIX: Pass down the results map
        inst_results: &mut HashMap<InstRef, Vec<LiteralValue>>,
    ) {
        compiler_log!(
            trace,
            CompilerStage::SSAOpt,
            "Resuming path from block {:?} at instruction index {}",
            block_ref,
            start_inst_idx
        );
        let func = self.ssa_ctx.find_block_func(block_ref).unwrap();
        // FIX: Get block from global context.
        let block = self.ssa_ctx.blocks[block_ref].as_basic().unwrap();

        for &inst_ref in &block.inst[start_inst_idx..] {
            // This needs to handle calls properly now too.
            let inst = &func.instructions[inst_ref];
            if let Instruction::CallDirect {
                func: callee_ref,
                args,
                ..
            } = inst
            {
                match self.evaluate_function_call(*callee_ref, &args.0, &state, inst_results) {
                    // Simplified handling for brevity, real implementation needs forking logic like above.
                    Ok(outcomes) if !outcomes.is_empty() => {
                        let (val, mem) = outcomes[0].clone();
                        state.memory = mem;
                        inst_results.entry(inst_ref).or_default().push(val.clone());
                        state.known_values.insert(Value::InstValue(inst_ref), val);
                    }
                    _ => {
                        /* path fails or is skipped */
                        return;
                    }
                }
            } else {
                match self.evaluate_simple_instruction(inst_ref, func, &mut state) {
                    Ok(Some((val, lit))) => {
                        if let Value::InstValue(i_ref) = val {
                            inst_results.entry(i_ref).or_default().push(lit.clone());
                        }
                        state.known_values.insert(val, lit);
                    }
                    Ok(None) => {}
                    Err(_) => {
                        compiler_log!(
                            warn,
                            CompilerStage::SSAOpt,
                            "Path resumption failed at instruction {:?}",
                            inst_ref
                        );
                        return;
                    }
                }
            }
        }

        if let Some(term) = &block.term {
            self.process_terminator(term, state, worklist, block_ref);
        }
    }

    fn evaluate_simple_instruction(
        &self,
        inst_ref: InstRef,
        func: &Function,
        state: &mut PathState,
    ) -> Result<Option<(Value, LiteralValue)>, ()> {
        let inst = &func.instructions[inst_ref];
        let result_val = Value::InstValue(inst_ref);

        // 辅助闭包，用于记录跳过指令的原因
        let skip_log = |reason: &str| {
            compiler_log!(
                trace,
                CompilerStage::SSAOpt,
                "      -> Skipping instruction {:?} due to: {}",
                inst_ref,
                reason
            );
            Ok(None)
        };

        match inst {
            Instruction::Op { op, vals, ty, .. } => {
                let maybe_arg_lits: Option<Vec<_>> =
                    vals.0.iter().map(|v| self.get_value(v, state)).collect();

                if let Some(arg_lits) = maybe_arg_lits {
                    match self.execute_op(*op, &arg_lits, *ty) {
                        Ok(lit) => Ok(Some((result_val, lit))),
                        Err(_) => skip_log("operation failed (e.g., division by zero)"),
                    }
                } else {
                    skip_log("unknown operands")
                }
            }
            Instruction::Alloc { .. } => Ok(Some((
                result_val,
                LiteralValue::Pointer(AbstractLocation::Alloc(inst_ref), 0),
            ))),
            Instruction::LoadSymbol { symbol, .. } => Ok(Some((
                result_val,
                LiteralValue::Pointer(AbstractLocation::Global(*symbol), 0),
            ))),
            Instruction::GetElemPtr { base, path, .. } => {
                if let Some(base_lit) = self.get_value(base, state) {
                    if let LiteralValue::Pointer(loc, mut offset) = base_lit {
                        for step in path {
                            match step {
                                GepStep::Field {
                                    offset: field_offset,
                                } => offset += *field_offset as i32,
                                GepStep::Index { scale, idx } => {
                                    if let Some(LiteralValue::Int(i)) = self.get_value(idx, state) {
                                        offset += i * (*scale as i32);
                                    } else {
                                        return skip_log("unknown GEP index");
                                    }
                                }
                                GepStep::Offset { offset: offset_val } => {
                                    if let Some(LiteralValue::Int(o)) =
                                        self.get_value(offset_val, state)
                                    {
                                        offset += o;
                                    } else {
                                        return skip_log("unknown GEP offset value");
                                    }
                                }
                            }
                        }
                        Ok(Some((result_val, LiteralValue::Pointer(loc, offset))))
                    } else {
                        compiler_log!(
                            warn,
                            CompilerStage::SSAOpt,
                            "      -> GEP failed: base {:?} is not a pointer, but {:?}",
                            base,
                            base_lit
                        );
                        Err(()) // 这是一个类型错误，应该失败
                    }
                } else {
                    skip_log("unknown GEP base")
                }
            }
            Instruction::Store { ptr, val, .. } => {
                if let (Some(ptr_lit), Some(val_lit)) =
                    (self.get_value(ptr, state), self.get_value(val, state))
                {
                    if let LiteralValue::Pointer(loc, offset) = ptr_lit {
                        state.memory.entry(loc).or_default().insert(offset, val_lit);
                        Ok(None)
                    } else {
                        compiler_log!(
                            warn,
                            CompilerStage::SSAOpt,
                            "      -> Store failed: ptr {:?} is not a pointer, but {:?}",
                            ptr,
                            ptr_lit
                        );
                        Err(()) // 类型错误
                    }
                } else {
                    skip_log("unknown pointer or value for Store")
                }
            }
            Instruction::Load { ptr, .. } => {
                if let Some(ptr_lit) = self.get_value(ptr, state) {
                    if let LiteralValue::Pointer(loc, offset) = ptr_lit {
                        match state
                            .memory
                            .get(&loc)
                            .and_then(|region| region.get(&offset))
                        {
                            Some(val_lit) => Ok(Some((result_val, val_lit.clone()))),
                            None => skip_log("value not found at memory location"),
                        }
                    } else {
                        compiler_log!(
                            warn,
                            CompilerStage::SSAOpt,
                            "      -> Load failed: ptr {:?} is not a pointer, but {:?}",
                            ptr,
                            ptr_lit
                        );
                        Err(()) // 类型错误
                    }
                } else {
                    skip_log("unknown pointer for Load")
                }
            }
            Instruction::CallDirect { .. } => {
                panic!("CallDirect should be handled by the main loop")
            }
            Instruction::CallClosure { .. } => skip_log("unhandled closure call"),
            _ => skip_log("unhandled instruction type"),
        }
    }

    fn evaluate_function_call(
        &mut self,
        callee_ref: FnRef,
        args: &[Value],
        caller_state: &PathState,
        // FIX: Take the global results map as a mutable reference.
        inst_results: &mut HashMap<InstRef, Vec<LiteralValue>>,
    ) -> Result<CallEvalResult, ()> {
        let callee_func = &self.ssa_ctx.functions[callee_ref];
        compiler_log!(
            trace,
            CompilerStage::SSAOpt,
            "    --> Entering call to '{}' ({:?})",
            callee_func.name,
            callee_ref
        );

        if callee_func.block_list.is_empty() {
            let callee_name = &callee_func.name;
            compiler_log!(
                trace,
                CompilerStage::SSAOpt,
                "        -> Modeling call to external function '{}'.",
                callee_name
            );

            // 如果是输入或时间函数，我们无法知道结果。返回 Ok(vec![]) 来表示“跳过”。
            if callee_name.starts_with("get")
                || callee_name.eq("starttime")
                || callee_name.eq("stoptime")
            {
                compiler_log!(
                    trace,
                    CompilerStage::SSAOpt,
                    "        -> Cannot evaluate through '{}', skipping.",
                    callee_name
                );
                return Ok(vec![]); // 返回空 vec 表示“跳过”
            }

            // 对于输出函数，我们可以将其建模为返回 Unit。
            if callee_name.starts_with("put") {
                compiler_log!(
                    trace,
                    CompilerStage::SSAOpt,
                    "        -> Modeling call to output function '{}' as a no-op returning Unit.",
                    callee_name
                );
                return Ok(vec![(LiteralValue::Unit, caller_state.memory.clone())]);
            }

            // 对于其他未知的外部函数，也选择跳过。
            compiler_log!(
                warn,
                CompilerStage::SSAOpt,
                "        -> Cannot evaluate through unknown external function '{}', skipping.",
                callee_name
            );
            return Ok(vec![]);
        }

        if caller_state.call_depth >= self.call_budget {
            compiler_log!(
                warn,
                CompilerStage::SSAOpt,
                "    --> Call budget exceeded for function {}, aborting.",
                callee_func.name
            );
            return Err(());
        }

        if let Some(summary) = self.analysis.function_summaries.get(&callee_ref) {
            if summary.may_write_taint_via_ptr_args || summary.returns_tainted_unconditionally {
                compiler_log!(
                    info,
                    CompilerStage::SSAOpt,
                    "Aborting simulation for '{}' due to unsafe summary.",
                    self.ssa_ctx.functions[callee_ref].name
                );
                return Err(());
            }
        }

        let mut initial_callee_state = PathState::new();
        initial_callee_state.call_depth = caller_state.call_depth + 1;
        initial_callee_state.memory = caller_state.memory.clone();

        let (callee_params, _) =
            if let Some(params_and_ret) = self.ssa_ctx.types[callee_func.ty].as_function() {
                params_and_ret
            } else {
                return Err(());
            };

        for i in 0..callee_params.len() {
            let arg_val = &args[i];
            let arg_lit = self.get_value(arg_val, caller_state).ok_or_else(|| {
                compiler_log!(
                    warn,
                    CompilerStage::SSAOpt,
                    "    --> Call to {} failed: could not get literal for argument {} ({:?})",
                    callee_func.name,
                    i,
                    arg_val
                );
            })?;
            compiler_log!(
                trace,
                CompilerStage::SSAOpt,
                "      --> Binding param {} to {:?}",
                i,
                arg_lit
            );
            initial_callee_state
                .known_values
                .insert(Value::FnParam(callee_ref, i), arg_lit);
        }

        let mut worklist = VecDeque::new();
        compiler_log!(
            trace,
            CompilerStage::SSAOpt,
            "      --> Starting simulation of '{}' from entry {:?}",
            callee_func.name,
            callee_func.entry
        );
        worklist.push_back((callee_func.entry, initial_callee_state));
        let mut possible_outcomes: CallEvalResult = Vec::new();
        // REMOVE: No longer need a local results map.
        // let mut inst_results: HashMap<InstRef, Vec<LiteralValue>> = HashMap::new();

        while let Some((block_ref, mut state)) = worklist.pop_front() {
            if *state.loop_unroll_count.entry(block_ref).or_insert(0) >= self.loop_budget {
                return Err(()); // 如果循环预算超支，则认为此调用不可求值
            }

            compiler_log!(
                trace,
                CompilerStage::SSAOpt,
                "    ----> Simulating block {:?} in callee '{}'",
                block_ref,
                callee_func.name
            );
            let block = self.ssa_ctx.blocks[block_ref].as_basic().unwrap();
            let mut path_is_ok = true;

            for (inst_idx, &inst_ref) in block.inst.iter().enumerate() {
                let inst = &callee_func.instructions[inst_ref];
                compiler_log!(
                    trace,
                    CompilerStage::SSAOpt,
                    "      -> Evaluating inst {:?}: {:?}",
                    inst_ref,
                    inst
                );

                if let Instruction::CallDirect {
                    func: nested_callee_ref,
                    args: nested_args,
                    ..
                } = inst
                {
                    // FIX: Pass the global map down recursively.
                    match self.evaluate_function_call(
                        *nested_callee_ref,
                        &nested_args.0,
                        &state,
                        inst_results,
                    ) {
                        Ok(outcomes) => {
                            if outcomes.is_empty() {
                                // 跳过：指令不产生值，但路径继续
                                compiler_log!(
                                    trace,
                                    CompilerStage::SSAOpt,
                                    "      -> Nested call to {} was skipped. Continuing path.",
                                    self.ssa_ctx.functions[*nested_callee_ref].name
                                );
                            } else {
                                // 成功：处理一个或多个返回结果
                                let (result_lit, new_mem) = outcomes[0].clone();
                                state.memory = new_mem;
                                // FIX: Populate the global map.
                                inst_results
                                    .entry(inst_ref)
                                    .or_default()
                                    .push(result_lit.clone());
                                state
                                    .known_values
                                    .insert(Value::InstValue(inst_ref), result_lit);

                                for (fork_result_lit, fork_mem) in outcomes.into_iter().skip(1) {
                                    let mut new_work_item_state = state.clone();
                                    new_work_item_state.memory = fork_mem;
                                    // FIX: Populate the global map for forked paths.
                                    inst_results
                                        .entry(inst_ref)
                                        .or_default()
                                        .push(fork_result_lit.clone());
                                    new_work_item_state
                                        .known_values
                                        .insert(Value::InstValue(inst_ref), fork_result_lit);

                                    let mut callee_worklist = VecDeque::new();
                                    self.resume_path_from_inst(
                                        block_ref,
                                        inst_idx + 1,
                                        new_work_item_state,
                                        &mut callee_worklist,
                                        inst_results, // FIX: Pass down
                                    );
                                    worklist.extend(callee_worklist);
                                }
                            }
                        }
                        Err(_) => {
                            // 失败：中止当前被调用者的路径
                            path_is_ok = false;
                            break;
                        }
                    }
                } else {
                    match self.evaluate_simple_instruction(inst_ref, callee_func, &mut state) {
                        Ok(Some((result_val, lit))) => {
                            // FIX: Populate the global map.
                            if let Value::InstValue(i_ref) = result_val {
                                inst_results.entry(i_ref).or_default().push(lit.clone());
                            }
                            state.known_values.insert(result_val, lit);
                        }
                        Ok(None) => {}
                        Err(_) => {
                            path_is_ok = false;
                            break;
                        }
                    }
                }
            }

            if !path_is_ok {
                continue;
            }

            if let Some(term) = &block.term {
                if let Control::Return { val } = term {
                    let return_lit = match val {
                        Some(v) => self.get_value(v, &state).ok_or(())?,
                        None => LiteralValue::Unit,
                    };
                    compiler_log!(
                        trace,
                        CompilerStage::SSAOpt,
                        "      --> Callee '{}' returned with value {:?}",
                        callee_func.name,
                        return_lit
                    );
                    possible_outcomes.push((return_lit, state.memory));
                    continue;
                }
                self.process_terminator(term, state, &mut worklist, block_ref);
            }
        }

        if possible_outcomes.is_empty() {
            compiler_log!(
                warn,
                CompilerStage::SSAOpt,
                "    --> Function call to {} evaluated to no possible outcomes.",
                callee_func.name
            );
            Err(())
        } else {
            compiler_log!(
                trace,
                CompilerStage::SSAOpt,
                "    <-- Exiting call to '{}'. Found {} possible outcome(s).",
                callee_func.name,
                possible_outcomes.len()
            );
            Ok(possible_outcomes)
        }
    }

    fn process_terminator(
        &self,
        term: &Control,
        state: PathState,
        worklist: &mut VecDeque<(BlockRef, PathState)>,
        current_block_ref: BlockRef,
    ) {
        compiler_log!(
            trace,
            CompilerStage::SSAOpt,
            "  -> Processing terminator: {:?}",
            term
        );
        match term {
            Control::Jump { target, args } => {
                let mut next_state = state;
                if self.populate_phi_values(*target, &args.0, &mut next_state) {
                    worklist.push_back((*target, next_state));
                } else {
                    compiler_log!(
                        warn,
                        CompilerStage::SSAOpt,
                        "    -> Jump to {:?} failed: could not populate phi values.",
                        target
                    );
                }
            }
            Control::Branch {
                cond,
                then_block,
                then_args,
                else_block,
                else_args,
            } => {
                if let Some(cond_lit) = self.get_value(cond, &state) {
                    let (target, args) = if cond_lit.is_truthy() {
                        (then_block, &then_args.0)
                    } else {
                        (else_block, &else_args.0)
                    };
                    compiler_log!(
                        trace,
                        CompilerStage::SSAOpt,
                        "    -> Branch condition {:?} is {:?}, taking path to {:?}",
                        cond,
                        cond_lit,
                        target
                    );
                    let mut next_state = state;
                    if self.populate_phi_values(*target, args, &mut next_state) {
                        worklist.push_back((*target, next_state));
                    }
                } else {
                    compiler_log!(
                        warn,
                        CompilerStage::SSAOpt,
                        "    -> Branch condition {:?} is not a known literal. Exploring both paths.",
                        cond
                    );
                    let mut then_state = state.clone();
                    if self.populate_phi_values(*then_block, &then_args.0, &mut then_state) {
                        worklist.push_back((*then_block, then_state));
                    }
                    let mut else_state = state;
                    if self.populate_phi_values(*else_block, &else_args.0, &mut else_state) {
                        worklist.push_back((*else_block, else_state));
                    }
                }
            }
            _ => {}
        }
    }

    fn populate_phi_values(
        &self,
        target_block: BlockRef,
        args: &[Value],
        state: &mut PathState,
    ) -> bool {
        let target_params = &self.ssa_ctx.blocks[target_block].as_basic().unwrap().params;
        for (i, _) in target_params.iter().enumerate() {
            if let Some(lit) = self.get_value(&args[i], state) {
                let param_val = Value::BlockParam(target_block, i);
                compiler_log!(
                    trace,
                    CompilerStage::SSAOpt,
                    "      -> Populating phi: {:?} = {:?}",
                    param_val,
                    lit
                );
                state.known_values.insert(param_val, lit);
            } else {
                compiler_log!(
                    warn,
                    CompilerStage::SSAOpt,
                    "      -> FAILED to populate phi for {:?}: could not get literal for arg {} ({:?})",
                    target_block,
                    i,
                    args[i]
                );
                return false;
            }
        }
        true
    }

    fn execute_op(
        &self,
        op: Op,
        args: &[LiteralValue],
        dest_ty: TypeRef, // 新增参数
    ) -> Result<LiteralValue, ()> {
        match op {
            Op::AddI => int_op(args, |a, b| Ok(a.wrapping_add(b))),
            Op::SubI => int_op(args, |a, b| Ok(a.wrapping_sub(b))),
            Op::MulI => int_op(args, |a, b| Ok(a.wrapping_mul(b))),
            Op::DivI => int_op(args, |a, b| a.checked_div(b).ok_or(())),
            Op::RemI => int_op(args, |a, b| a.checked_rem(b).ok_or(())),
            Op::EqI => bool_op_int(args, |a, b| a == b),
            Op::NeI => bool_op_int(args, |a, b| a != b),
            Op::LtI => bool_op_int(args, |a, b| a < b),
            Op::LeI => bool_op_int(args, |a, b| a <= b),
            Op::GtI => bool_op_int(args, |a, b| a > b),
            Op::GeI => bool_op_int(args, |a, b| a >= b),
            // 将 Bitcast 逻辑移到这里
            Op::Bitcast => {
                if let Some(val) = args.get(0) {
                    let dest_ty_data = &self.ssa_ctx.types[dest_ty];
                    let new_lit = match (val, dest_ty_data) {
                        (LiteralValue::Pointer(..), TypeData::Ptr { .. }) => val.clone(),
                        (LiteralValue::Int(i), TypeData::Float32) => {
                            LiteralValue::Float(f32::from_bits(*i as u32))
                        }
                        (LiteralValue::Float(f), TypeData::Int32) => {
                            LiteralValue::Int(f.to_bits() as i32)
                        }
                        _ => val.clone(),
                    };
                    Ok(new_lit)
                } else {
                    Err(())
                }
            }
            _ => Err(()),
        }
    }

    // --- Helper Functions ---
    fn get_value<'b>(&self, val: &'b Value, state: &'b PathState) -> Option<LiteralValue> {
        match val {
            Value::Int32(c) => Some(LiteralValue::Int(*c)),
            Value::Float32(c) => Some(LiteralValue::Float(*c)),
            Value::Bool(c) => Some(LiteralValue::Bool(*c)),
            Value::Unit => Some(LiteralValue::Unit),
            _ => {
                let lit = state.known_values.get(val).cloned();
                if lit.is_none() {
                    compiler_log!(
                        trace,
                        CompilerStage::SSAOpt,
                        "        -> get_value: FAILED to find literal for non-constant value {:?}",
                        val
                    );
                }
                lit
            }
        }
    }

    fn get_sink_argument<'b>(&self, sink_inst: InstRef, func: &'b Function) -> Option<&'b Value> {
        match &func.instructions[sink_inst] {
            Instruction::CallDirect { args, .. } | Instruction::CallExtern { args, .. } => {
                args.0.get(0)
            }
            _ => None,
        }
    }

    fn literal_from_const_value(&self, val: &Value) -> Option<LiteralValue> {
        match val {
            Value::Int32(c) => Some(LiteralValue::Int(*c)),
            Value::Float32(c) => Some(LiteralValue::Float(*c)),
            Value::Bool(c) => Some(LiteralValue::Bool(*c)),
            Value::Unit => Some(LiteralValue::Unit),
            _ => None,
        }
    }

    // FIX: New helper method to find an instruction's block
    fn find_inst_block(&self, func: &Function, inst_ref: InstRef) -> Option<BlockRef> {
        for &block_ref in &func.block_list {
            if self.ssa_ctx.blocks[block_ref]
                .as_basic()
                .unwrap()
                .inst
                .contains(&inst_ref)
            {
                return Some(block_ref);
            }
        }
        None
    }
}

// --- LiteralValue and Operator Helpers ---

fn int_op(
    args: &[LiteralValue],
    f: impl Fn(i32, i32) -> Result<i32, ()>,
) -> Result<LiteralValue, ()> {
    if let (Some(LiteralValue::Int(a)), Some(LiteralValue::Int(b))) = (args.get(0), args.get(1)) {
        Ok(LiteralValue::Int(f(*a, *b)?))
    } else {
        Err(())
    }
}

fn bool_op_int(args: &[LiteralValue], f: impl Fn(i32, i32) -> bool) -> Result<LiteralValue, ()> {
    if let (Some(LiteralValue::Int(a)), Some(LiteralValue::Int(b))) = (args.get(0), args.get(1)) {
        Ok(LiteralValue::Bool(f(*a, *b)))
    } else {
        Err(())
    }
}

impl LiteralValue {
    fn is_truthy(&self) -> bool {
        match self {
            LiteralValue::Int(i) => *i != 0,
            LiteralValue::Float(f) => *f != 0.0,
            LiteralValue::Bool(b) => *b,
            LiteralValue::Pointer(_, _) => true,
            LiteralValue::Unit => false,
        }
    }
}

fn get_inst_uses(inst: &Instruction) -> Vec<Value> {
    let mut uses = Vec::new();
    match inst {
        Instruction::Op { vals, .. } => uses.extend(vals.0.iter().cloned()),
        Instruction::CallDirect { args, .. } => uses.extend(args.0.iter().cloned()),
        Instruction::CallClosure { func, args, .. } => {
            uses.push(func.clone());
            uses.extend(args.0.iter().cloned());
        }
        Instruction::GetElemPtr { base, path, .. } => {
            uses.push(base.clone());
            for step in path {
                if let GepStep::Index { idx, .. } = step {
                    uses.push(idx.clone());
                } else if let GepStep::Offset { offset } = step {
                    uses.push(offset.clone());
                }
            }
        }
        Instruction::Load { ptr, .. } => uses.push(ptr.clone()),
        Instruction::Store { ptr, val, .. } => {
            uses.push(ptr.clone());
            uses.push(val.clone());
        }
        _ => {}
    }
    uses
}
