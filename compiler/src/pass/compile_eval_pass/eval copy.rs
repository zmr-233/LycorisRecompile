use crate::{
    compiler_log,
    pipeline::CompilerStage,
    prelude::*,
    ssa::ir::{
        self as ssa, AggKind, ArrayLen, Instruction, Op, RoundMode, TypeData, Value, Values,
    },
};
use std::collections::HashMap;

//==============================================================================
// Public Data Structures for Evaluation Results
//==============================================================================

/// 代表一次编译期求值过程中捕获到的输出或事件。
#[derive(Debug, Clone, PartialEq)]
pub enum ExecutionEvent {
    PutInt(i32),
    PutCh(char),
    PutFloat(f32),
    PutArray(i32, Vec<Value>),
    StartTime,
    StopTime,
}

/// 封装一次完整的编译期求值结果。
#[derive(Debug, Clone, Default)]
pub struct EvaluationResult {
    /// 按执行顺序记录的所有输出事件。
    pub trace: Vec<ExecutionEvent>,
    /// main 函数的最终返回值。
    pub return_value: Option<Value>,
}

/// 解释器在执行过程中可能遇到的错误。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EvalError {
    DivisionByZero,
    UninitializedValue,
    InvalidValueType(String),
    InvalidOperation(String),
    MaxIterationsExceeded,
    FunctionNotFound(String),
    BlockNotFound(BlockRef),
    InstructionNotFound(InstRef),
    InvalidPointer,
    OutOfBounds,
}

// FIX: 实现 From trait 以允许 `?` 自动转换错误类型。
impl From<CompilerError> for EvalError {
    fn from(err: CompilerError) -> Self {
        // 将更通用的 CompilerError 转换为 EvalError，以便在求值器内部统一处理。
        EvalError::InvalidOperation(err.to_string())
    }
}

//==============================================================================
// Interpreter Core
//==============================================================================

const MAX_ITERATIONS: u64 = 1_000_000_000;

/// SSA IR 解释器。
pub struct Evaluator<'a> {
    ssa_ctx: &'a ssa::SSAContext,
    memory: HashMap<Value, Value>,
    call_stack: Vec<CallFrame>,
    total_iterations: u64,
    trace: Vec<ExecutionEvent>,
}

/// 代表一个函数调用的栈帧。
#[derive(Debug)]
struct CallFrame {
    func_ref: FnRef,
    current_block: BlockRef,
    inst_idx: usize,
    locals: HashMap<ssa::Value, Value>,
}

impl<'a> Evaluator<'a> {
    pub fn new(ssa_ctx: &'a ssa::SSAContext) -> Self {
        let stage = CompilerStage::SSAOpt;
        compiler_log!(
            trace,
            stage,
            "Evaluator created. Initializing global memory."
        );
        let mut memory = HashMap::new();
        for (symbol_ref, symbol) in &ssa_ctx.globals {
            if let Some(data) = &symbol.data {
                memory.insert(Value::Symbol(symbol_ref), data.clone());
                compiler_log!(
                    trace,
                    stage,
                    "  - Global @{} ({:?}) initialized with value: {:?}",
                    symbol.name,
                    symbol_ref,
                    data
                );
            }
        }
        Self {
            ssa_ctx,
            memory,
            call_stack: Vec::new(),
            total_iterations: 0,
            trace: Vec::new(),
        }
    }

    pub fn run(&mut self, main_fn_ref: FnRef) -> Result<EvaluationResult, EvalError> {
        let stage = CompilerStage::SSAOpt;
        compiler_log!(
            trace,
            stage,
            "Starting evaluation from main function {:?}",
            main_fn_ref
        );
        self.push_call_frame(main_fn_ref, &[])?;

        while let Some(mut frame) = self.call_stack.pop() {
            self.total_iterations += 1;
            if self.total_iterations > MAX_ITERATIONS {
                compiler_log!(
                    error,
                    stage,
                    "Maximum evaluation iterations ({}) exceeded. Aborting.",
                    MAX_ITERATIONS
                );
                return Err(EvalError::MaxIterationsExceeded);
            }

            compiler_log!(trace, stage, "--- Iteration {} ---", self.total_iterations);
            compiler_log!(
                trace,
                stage,
                "Popped frame for func {:?}, block {:?}, inst_idx {}",
                frame.func_ref,
                frame.current_block,
                frame.inst_idx
            );

            let block = self
                .ssa_ctx
                .blocks
                .get(frame.current_block)
                .and_then(|b| b.as_basic())
                .ok_or(EvalError::BlockNotFound(frame.current_block))?;

            if frame.inst_idx < block.inst.len() {
                let inst_ref = block.inst[frame.inst_idx];
                let inst = self.ssa_ctx.functions[frame.func_ref].instructions[inst_ref].clone();

                compiler_log!(trace, stage, "Evaluating inst {:?}: {:?}", inst_ref, inst);

                if let Some(result) = self.eval_inst(inst_ref, &inst, &mut frame)? {
                    compiler_log!(trace, stage, "  -> Result for {:?}: {:?}", inst_ref, result);
                    frame.locals.insert(Value::InstValue(inst_ref), result);
                } else {
                    compiler_log!(trace, stage, "  -> No result produced.");
                }
                frame.inst_idx += 1;
                self.call_stack.push(frame);
                continue;
            }

            compiler_log!(
                trace,
                stage,
                "Block instructions finished. Evaluating terminator: {:?}",
                block.term
            );
            if let Some(term) = &block.term {
                if let Some(return_val) = self.eval_control(term, &mut frame)? {
                    if self.call_stack.is_empty() {
                        compiler_log!(trace, stage, "Main function returned. Evaluation complete.");
                        return Ok(EvaluationResult {
                            trace: self.trace.clone(),
                            return_value: return_val,
                        });
                    }
                    let last_inst_ref = self
                        .call_stack
                        .last()
                        .and_then(|f| self.get_last_inst_ref(f));
                    if let Some(inst_ref) = last_inst_ref {
                        if let Some(val) = return_val {
                            compiler_log!(
                                trace,
                                stage,
                                "Passing return value {:?} to caller instruction {:?}",
                                val,
                                inst_ref
                            );
                            let caller_frame = self.call_stack.last_mut().unwrap();
                            caller_frame.locals.insert(Value::InstValue(inst_ref), val);
                        }
                    }
                } else {
                    self.call_stack.push(frame);
                }
            } else {
                return Err(EvalError::InvalidOperation(format!(
                    "Block {:?} has no terminator",
                    frame.current_block
                )));
            }
        }
        compiler_log!(
            trace,
            stage,
            "Evaluation finished because call stack is empty. Returning result."
        );
        Ok(EvaluationResult {
            trace: self.trace.clone(),
            return_value: None,
        })
    }

    fn eval_inst(
        &mut self,
        inst_ref: InstRef,
        inst: &Instruction,
        frame: &mut CallFrame,
    ) -> Result<Option<Value>, EvalError> {
        let stage = CompilerStage::SSAOpt;
        match inst {
              Instruction::Op { ty, op, vals } => {
                // --- 关键修复：为指针到指针的 Bitcast 添加特例处理 ---
                // 这种 Bitcast 的值就是它自身，以保留其新的类型信息，
                // 这对于后续的 GEP 等操作至关重要。
                if *op == Op::Bitcast {
                    let from_val = &vals.0[0];
                    let from_ty = self.get_value_type(from_val, frame)?;
                    if self.ssa_ctx.types[from_ty].is_ptr() && self.ssa_ctx.types[*ty].is_ptr() {
                        // 对于指针转换，我们返回指令本身作为其值，以保留类型。
                        // resolve_as_pointer_offset 会正确地“看穿”这个 bitcast。
                        return Ok(Some(Value::InstValue(inst_ref)));
                    }
                }
                // --- 修复结束 ---

                compiler_log!(trace, stage, "  [Op] op: {:?}, vals: {:?}", op, vals);
                self.eval_op(*op, vals, *ty, frame).map(Some)
            }
            Instruction::CallDirect { func, args, .. } => {
                compiler_log!(
                    trace,
                    stage,
                    "  [CallDirect] func: {:?}, args: {:?}",
                    func,
                    args
                );
                self.handle_call(*func, args, frame)
            }
            Instruction::Alloc { ty, .. } => {
                compiler_log!(trace, stage, "  [Alloc] type: {:?}", ty);
                let ptr_val = Value::InstValue(inst_ref);
                let pointee_ty = self.ssa_ctx.get_pointee_type(*ty)?;
                let init_val = self.create_uninitialized_value_for_type(pointee_ty)?;
                self.memory.insert(ptr_val.clone(), init_val);
                compiler_log!(
                    trace,
                    stage,
                    "    -> Allocated pointer {:?} in memory",
                    ptr_val
                );
                Ok(Some(ptr_val))
            }
            Instruction::Load { ptr, .. } => {
                compiler_log!(trace, stage, "  [Load] from ptr: {:?}", ptr);
                let ptr_val = self.resolve_val(ptr, frame)?;
                compiler_log!(trace, stage, "    -> Resolved ptr to: {:?}", ptr_val);
                let target_val = self.resolve_and_load(&ptr_val, frame)?;
                compiler_log!(trace, stage, "    -> Loaded value: {:?}", target_val);
                Ok(Some(target_val.clone()))
            }
            Instruction::Store { ptr, val, .. } => {
                compiler_log!(trace, stage, "  [Store] value {:?} to ptr {:?}", val, ptr);
                let ptr_val = self.resolve_val(ptr, frame)?;
                let data_to_store = self.resolve_val(val, frame)?;
                compiler_log!(
                    trace,
                    stage,
                    "    -> Resolved ptr to: {:?}, value to: {:?}",
                    ptr_val,
                    data_to_store
                );
                let ptr_val_for_log = ptr_val.clone();
                let target_loc = self.resolve_and_access_mut(ptr_val, frame)?;
                *target_loc = data_to_store.clone();
                compiler_log!(
                    trace,
                    stage,
                    "    -> Memory at {:?} is now {:?}",
                    ptr_val_for_log,
                    data_to_store
                );
                Ok(None)
            }
            Instruction::GetElemPtr { base, path, .. } => {
                compiler_log!(
                    trace,
                    stage,
                    "  [GetElemPtr] base: {:?}, path: {:?}",
                    base,
                    path
                );
                let mut current_ptr = self.resolve_val(base, frame)?;
                for step in path {
                    if let ssa::GepStep::Index { idx, .. } = step {
                        let index_val = self.resolve_val(idx, frame)?;
                        current_ptr = Value::Aggregate(vec![current_ptr, index_val]);
                    } else {
                        return Err(EvalError::InvalidOperation(
                            "Interpreter only supports GEP with Index step".to_string(),
                        ));
                    }
                }
                compiler_log!(
                    trace,
                    stage,
                    "    -> Created aggregate pointer representation: {:?}",
                    current_ptr
                );
                Ok(Some(current_ptr))
            }
            Instruction::LoadSymbol { symbol, .. } => {
                compiler_log!(trace, stage, "  [LoadSymbol] symbol: {:?}", symbol);
                Ok(Some(Value::Symbol(*symbol)))
            }
            _ => {
                compiler_log!(
                    warn,
                    stage,
                    "Unsupported instruction encountered: {:?}",
                    inst
                );
                Err(EvalError::InvalidOperation(format!(
                    "Unsupported instruction: {:?}",
                    inst
                )))
            }
        }
    }

    fn eval_op(
        &self,
        op: Op,
        vals: &Values,
        dest_ty: TypeRef,
        frame: &CallFrame,
    ) -> Result<Value, EvalError> {
        let stage = CompilerStage::SSAOpt;
        let v: Vec<Value> = vals
            .0
            .iter()
            .map(|v| self.resolve_val(v, frame))
            .collect::<Result<_, _>>()?;
        compiler_log!(
            trace,
            stage,
            "    [eval_op] op: {:?}, resolved vals: {:?}",
            op,
            v
        );

        macro_rules! int_op { ($op:tt) => { Ok(Value::Int32(v[0].as_int()? $op v[1].as_int()?)) }; }
        macro_rules! float_op { ($op:tt) => { Ok(Value::Float32(v[0].as_float()? $op v[1].as_float()?)) }; }

        let result = match op {
            Op::AddI | Op::AddU => int_op!(+),
            Op::SubI | Op::SubU => int_op!(-),
            Op::MulI | Op::MulU => int_op!(*),
            Op::DivI => {
                let r = v[1].as_int()?;
                if r == 0 {
                    return Err(EvalError::DivisionByZero);
                }
                Ok(Value::Int32(v[0].as_int()? / r))
            }
            Op::DivU => {
                let r = v[1].as_int()? as u32;
                if r == 0 {
                    return Err(EvalError::DivisionByZero);
                }
                Ok(Value::Int32((v[0].as_int()? as u32 / r) as i32))
            }
            Op::RemI => {
                let r = v[1].as_int()?;
                if r == 0 {
                    return Err(EvalError::DivisionByZero);
                }
                Ok(Value::Int32(v[0].as_int()? % r))
            }
            Op::RemU => {
                let r = v[1].as_int()? as u32;
                if r == 0 {
                    return Err(EvalError::DivisionByZero);
                }
                Ok(Value::Int32((v[0].as_int()? as u32 % r) as i32))
            }
            Op::AddF => float_op!(+),
            Op::SubF => float_op!(-),
            Op::MulF => float_op!(*),
            Op::DivF => {
                let r = v[1].as_float()?;
                if r == 0.0 {
                    return Err(EvalError::DivisionByZero);
                }
                Ok(Value::Float32(v[0].as_float()? / r))
            }
            Op::RemF => float_op!(%),
            Op::And => int_op!(&),
            Op::Or => int_op!(|),
            Op::Xor => int_op!(^),
            Op::Not => Ok(Value::Int32(!v[0].as_int()?)),
            Op::Shl => int_op!(<<),
            Op::ShrI => int_op!(>>),
            Op::ShrU => Ok(Value::Int32(
                ((v[0].as_int()? as u32) >> (v[1].as_int()? as u32)) as i32,
            )),
            Op::EqI
            | Op::NeI
            | Op::LtI
            | Op::LeI
            | Op::GtI
            | Op::GeI
            | Op::EqU
            | Op::NeU
            | Op::LtU
            | Op::LeU
            | Op::GtU
            | Op::GeU => self.eval_int_or_ptr_cmp(op, &v[0], &v[1], frame),
            Op::EqF | Op::NeF | Op::LtF | Op::LeF | Op::GtF | Op::GeF => {
                self.eval_float_cmp(op, &v[0], &v[1])
            }
            Op::LogAnd => Ok(Value::Bool(v[0].as_bool()? && v[1].as_bool()?)),
            Op::LogOr => Ok(Value::Bool(v[0].as_bool()? || v[1].as_bool()?)),
            Op::LogNot => Ok(Value::Bool(!v[0].as_bool()?)),
            Op::Neg => {
                if self.ssa_ctx.types[dest_ty].is_float() {
                    Ok(Value::Float32(-v[0].as_float()?))
                } else {
                    Ok(Value::Int32(-v[0].as_int()?))
                }
            }
            Op::Abs => {
                if self.ssa_ctx.types[dest_ty].is_float() {
                    Ok(Value::Float32(v[0].as_float()?.abs()))
                } else {
                    Ok(Value::Int32(v[0].as_int()?.abs()))
                }
            }
            Op::Sqrt => Ok(Value::Float32(v[0].as_float()?.sqrt())),
            Op::I2D => Ok(Value::Float32(v[0].as_int()? as f32)),
            Op::D2I(mode) => {
                let f = v[0].as_float()?;
                let r = match mode {
                    RoundMode::RoundTowardZero => f.trunc(),
                    RoundMode::RoundDown => f.floor(),
                    RoundMode::RoundUp => f.ceil(),
                    RoundMode::RoundNearestEven => f.round(),
                    _ => f.trunc(),
                };
                Ok(Value::Int32(r as i32))
            }
            Op::Bitcast => {
                let from_ty = self.get_value_type(&v[0], frame)?;
                match (&self.ssa_ctx.types[from_ty], &self.ssa_ctx.types[dest_ty]) {
                    (TypeData::Float32, TypeData::Int32) => {
                        Ok(Value::Int32(v[0].as_float()?.to_bits() as i32))
                    }
                    (TypeData::Int32, TypeData::Float32) => {
                        Ok(Value::Float32(f32::from_bits(v[0].as_int()? as u32)))
                    }
                    (a, b)
                        if self.ssa_ctx.get_type_size_from_data(a)
                            == self.ssa_ctx.get_type_size_from_data(b) =>
                    {
                        Ok(v[0].clone())
                    }
                    (a, b) => Err(EvalError::InvalidOperation(format!(
                        "Unsupported bitcast from {:?} to {:?}",
                        a, b
                    ))),
                }
            }
            Op::Sext | Op::Zext | Op::Trunc => Ok(v[0].clone()),
            _ => Err(EvalError::InvalidOperation(format!(
                "Unsupported Op: {:?}",
                op
            ))),
        };
        compiler_log!(trace, stage, "    [eval_op] -> result: {:?}", result);
        result
    }

    fn eval_control(
        &mut self,
        term: &ssa::Control,
        frame: &mut CallFrame,
    ) -> Result<Option<Option<Value>>, EvalError> {
        let stage = CompilerStage::SSAOpt;
        compiler_log!(trace, stage, "  [eval_control] term: {:?}", term);
        match term {
            ssa::Control::Jump { target, args } => {
                compiler_log!(
                    trace,
                    stage,
                    "    -> Jumping to block {:?} with args {:?}",
                    target,
                    args
                );
                let resolved_args = self.resolve_values(args, frame)?;
                self.enter_new_block(*target, &resolved_args, frame);
                Ok(None)
            }
            ssa::Control::Branch {
                cond,
                then_block,
                then_args,
                else_block,
                else_args,
            } => {
                let cond_val = self.resolve_val(cond, frame)?;
                compiler_log!(
                    trace,
                    stage,
                    "    -> Branch condition {:?} resolved to {:?}",
                    cond,
                    cond_val
                );
                if cond_val.as_bool()? {
                    compiler_log!(
                        trace,
                        stage,
                        "    -> Taking THEN branch to {:?} with args {:?}",
                        then_block,
                        then_args
                    );
                    let resolved_args = self.resolve_values(then_args, frame)?;
                    self.enter_new_block(*then_block, &resolved_args, frame);
                } else {
                    compiler_log!(
                        trace,
                        stage,
                        "    -> Taking ELSE branch to {:?} with args {:?}",
                        else_block,
                        else_args
                    );
                    let resolved_args = self.resolve_values(else_args, frame)?;
                    self.enter_new_block(*else_block, &resolved_args, frame);
                }
                Ok(None)
            }
            ssa::Control::Return { val } => {
                let return_val = val
                    .as_ref()
                    .map(|v| self.resolve_val(v, frame))
                    .transpose()?;
                compiler_log!(
                    trace,
                    stage,
                    "    -> Returning from function with value: {:?}",
                    return_val
                );
                Ok(Some(return_val))
            }
            _ => {
                compiler_log!(warn, stage, "    -> Unsupported terminator: {:?}", term);
                Err(EvalError::InvalidOperation(format!(
                    "Unsupported Control flow: {:?}",
                    term
                )))
            }
        }
    }

    fn handle_call(
        &mut self,
        func_ref: FnRef,
        args: &Values,
        frame: &mut CallFrame,
    ) -> Result<Option<Value>, EvalError> {
        let stage = CompilerStage::SSAOpt;
        let func_name = &self.ssa_ctx.functions[func_ref].name;
        let resolved_args = self.resolve_values(args, frame)?;
        compiler_log!(
            trace,
            stage,
            "    [handle_call] func: '{}' ({:?}), resolved args: {:?}",
            func_name,
            func_ref,
            resolved_args
        );
        match func_name.as_str() {
            "putint" => self
                .trace
                .push(ExecutionEvent::PutInt(resolved_args[0].as_int()?)),
            "putch" => self.trace.push(ExecutionEvent::PutCh(
                resolved_args[0].as_int()? as u8 as char
            )),
            "putfloat" => self
                .trace
                .push(ExecutionEvent::PutFloat(resolved_args[0].as_float()?)),
            "putarray" => {
                let n = resolved_args[0].as_int()?;
                let ptr_val = &resolved_args[1];
                let loaded_val = self.resolve_and_load(ptr_val, frame)?;
                if let Value::Aggregate(arr) = loaded_val {
                    self.trace.push(ExecutionEvent::PutArray(n, arr.clone()));
                }
            }
            "_sysy_starttime" => self.trace.push(ExecutionEvent::StartTime),
            "_sysy_stoptime" => self.trace.push(ExecutionEvent::StopTime),
            _ => return self.push_call_frame(func_ref, &resolved_args).map(|_| None),
        }
        Ok(None)
    }

    // --- Helper Methods ---

    fn resolve_val(&self, val: &Value, frame: &CallFrame) -> Result<Value, EvalError> {
        match val {
            Value::InstValue(_) | Value::BlockParam(_, _) | Value::FnParam(_, _) => {
                frame.locals.get(val).cloned().ok_or_else(|| {
                    compiler_log!(
                        error,
                        CompilerStage::SSAOpt,
                        "Uninitialized value read: {:?}",
                        val
                    );
                    EvalError::UninitializedValue
                })
            }
            _ => Ok(val.clone()),
        }
    }

    fn resolve_values(&self, vals: &Values, frame: &CallFrame) -> Result<Vec<Value>, EvalError> {
        vals.0.iter().map(|v| self.resolve_val(v, frame)).collect()
    }

    fn push_call_frame(&mut self, func_ref: FnRef, args: &[Value]) -> Result<(), EvalError> {
        let stage = CompilerStage::SSAOpt;
        let func = self
            .ssa_ctx
            .functions
            .get(func_ref)
            .ok_or_else(|| EvalError::FunctionNotFound(format!("{:?}", func_ref)))?;
        compiler_log!(
            trace,
            stage,
            "  Pushing frame for func {:?} ('{}'), entry block {:?}, with {} args.",
            func_ref,
            func.name,
            func.entry,
            args.len()
        );
        let mut locals = HashMap::new();
        for (i, arg) in args.iter().enumerate() {
            let param_val = Value::FnParam(func_ref, i);
            compiler_log!(
                trace,
                stage,
                "    - Mapping param {:?} to value {:?}",
                param_val,
                arg
            );
            locals.insert(param_val, arg.clone());
        }
        self.call_stack.push(CallFrame {
            func_ref,
            current_block: func.entry,
            inst_idx: 0,
            locals,
        });
        Ok(())
    }

    fn enter_new_block(&self, block_ref: BlockRef, args: &[Value], frame: &mut CallFrame) {
        let stage = CompilerStage::SSAOpt;
        compiler_log!(
            trace,
            stage,
            "  Entering new block {:?} with {} args.",
            block_ref,
            args.len()
        );
        frame.current_block = block_ref;
        frame.inst_idx = 0;
        for (i, arg) in args.iter().enumerate() {
            let param_val = Value::BlockParam(block_ref, i);
            compiler_log!(
                trace,
                stage,
                "    - Mapping param {:?} to value {:?}",
                param_val,
                arg
            );
            frame.locals.insert(param_val, arg.clone());
        }
    }

    fn get_last_inst_ref(&self, frame: &CallFrame) -> Option<InstRef> {
        let block = self.ssa_ctx.blocks.get(frame.current_block)?.as_basic()?;
        if frame.inst_idx > 0 {
            Some(block.inst[frame.inst_idx - 1])
        } else {
            None
        }
    }

    fn get_value_type(&self, val: &Value, frame: &CallFrame) -> Result<TypeRef, EvalError> {
        match val {
            Value::Int32(_) => Ok(self.ssa_ctx.int32_ty),
            Value::Float32(_) => Ok(self.ssa_ctx.f32_ty),
            Value::Bool(_) => Ok(self.ssa_ctx.bool_ty),
            Value::Unit => Ok(self.ssa_ctx.unit_ty),
            Value::InstValue(inst_ref) => self.ssa_ctx.functions[frame.func_ref].instructions
                [*inst_ref]
                .result_type()
                .ok_or_else(|| {
                    EvalError::InvalidOperation("Instruction produces no value".to_string())
                }),
            Value::FnParam(fn_ref, idx) => Ok(self.ssa_ctx.types
                [self.ssa_ctx.functions[*fn_ref].ty]
                .as_function()
                .unwrap()
                .0[*idx]),
            Value::BlockParam(block_ref, idx) => {
                Ok(self.ssa_ctx.blocks[*block_ref].as_basic().unwrap().params[*idx])
            }
            Value::Symbol(symbol_ref) => Ok(self.ssa_ctx.globals[*symbol_ref].ty),
            Value::Aggregate(_) => {
                self.get_value_type(&self.resolve_as_pointer_offset(val, frame)?.0, frame)
            }
            _ => Err(EvalError::InvalidOperation(format!(
                "Could not determine type for value: {:?}",
                val
            ))),
        }
    }

    fn resolve_and_load<'b>(
        &'b self,
        ptr_val: &'b Value,
        frame: &CallFrame,
    ) -> Result<&'b Value, EvalError> {
        let stage = CompilerStage::SSAOpt;
        compiler_log!(trace, stage, "    [resolve_and_load] ptr: {:?}", ptr_val);

        let resolved_ptr = self.resolve_val(ptr_val, frame)?;
        let (base_ptr, flat_offset) = self.resolve_as_pointer_offset(&resolved_ptr, frame)?;

        let base_ptr_ty = self.get_value_type(&base_ptr, frame)?;
        let aggregate_ty = self.ssa_ctx.get_pointee_type(base_ptr_ty)?;

        let indices = self.unflatten_index(aggregate_ty, flat_offset as u32)?;

        let mut current_val = self
            .memory
            .get(&base_ptr)
            .ok_or(EvalError::UninitializedValue)?;

        for index in indices {
            if let Value::Aggregate(values) = current_val {
                current_val = values.get(index).ok_or(EvalError::OutOfBounds)?;
            } else {
                return Err(EvalError::InvalidOperation(
                    "GEP on non-aggregate".to_string(),
                ));
            }
        }

        Ok(current_val)
    }

    fn resolve_and_access_mut<'b>(
        &'b mut self,
        ptr_val: Value,
        frame: &CallFrame,
    ) -> Result<&'b mut Value, EvalError> {
        let stage = CompilerStage::SSAOpt;
        compiler_log!(
            trace,
            stage,
            "    [resolve_and_access_mut] ptr: {:?}",
            ptr_val
        );

        let (base_ptr, flat_offset) = self.resolve_as_pointer_offset(&ptr_val, frame)?;

        let base_ptr_ty = self.get_value_type(&base_ptr, frame)?;
        let aggregate_ty = self.ssa_ctx.get_pointee_type(base_ptr_ty)?;

        let indices = self.unflatten_index(aggregate_ty, flat_offset as u32)?;

        let mut current_val = self
            .memory
            .get_mut(&base_ptr)
            .ok_or(EvalError::UninitializedValue)?;

        for index in indices {
            if let Value::Aggregate(values) = current_val {
                current_val = values.get_mut(index).ok_or(EvalError::OutOfBounds)?;
            } else {
                return Err(EvalError::InvalidOperation(
                    "GEP on non-aggregate".to_string(),
                ));
            }
        }

        Ok(current_val)
    }

    fn resolve_as_pointer_offset(
        &self,
        val: &Value,
        frame: &CallFrame,
    ) -> Result<(Value, i32), EvalError> {
        let resolved_val = self.resolve_val(val, frame)?;
        match resolved_val {
            Value::InstValue(inst_ref) => {
                let inst = &self.ssa_ctx.functions[frame.func_ref].instructions[inst_ref];
                if matches!(inst, Instruction::Alloc { .. })
                    || matches!(inst, Instruction::LoadSymbol { .. })
                {
                    Ok((resolved_val.clone(), 0))
                } else if let Instruction::Op {
                    op: Op::Bitcast,
                    vals,
                    ..
                } = inst
                {
                    self.resolve_as_pointer_offset(&vals.0[0], frame)
                } else {
                    Err(EvalError::InvalidValueType(
                        "Expected a base pointer (Alloc, LoadSymbol, or Bitcast from them)"
                            .to_string(),
                    ))
                }
            }
            Value::Symbol(_) => Ok((resolved_val.clone(), 0)),
            Value::Aggregate(agg) if agg.len() == 2 => {
                let base_ptr = &agg[0];
                let index_val = self.resolve_val(&agg[1], frame)?;
                let index = index_val.as_int()?;

                      let (final_base, base_offset) = self.resolve_as_pointer_offset(base_ptr, frame)?;

                let base_ptr_ty = self.get_value_type(base_ptr, frame)?;
                let pointee_ty = self.ssa_ctx.get_pointee_type(base_ptr_ty)?;
                // 关键修复：使用 get_type_size 获取类型的字节大小，而不是元素总数。
                // 这修正了指针偏移量计算的根本逻辑错误。
                let element_size = self.ssa_ctx.get_type_size(pointee_ty);

                // 使用 checked_mul 和 checked_add 来防止整数溢出，而不是直接使用 `+` 和 `*`。
                // 这将 panic 转换为一个可处理的错误。
                let offset_delta = index.checked_mul(element_size as i32).ok_or_else(|| {
                    EvalError::InvalidOperation("Pointer offset calculation overflow".to_string())
                })?;
                let new_offset = base_offset.checked_add(offset_delta).ok_or_else(|| {
                    EvalError::InvalidOperation("Pointer offset calculation overflow".to_string())
                })?;

                Ok((final_base, new_offset))
            }
            _ => Err(EvalError::InvalidValueType(format!(
                "Value {:?} is not a valid pointer for offset calculation",
                resolved_val
            ))),
        }
    }

    fn eval_int_or_ptr_cmp(
        &self,
        op: Op,
        v0: &Value,
        v1: &Value,
        frame: &CallFrame,
    ) -> Result<Value, EvalError> {
        if let (Ok(i0), Ok(i1)) = (v0.as_int(), v1.as_int()) {
            let result = match op {
                Op::EqI | Op::EqU => i0 == i1,
                Op::NeI | Op::NeU => i0 != i1,
                Op::LtI => i0 < i1,
                Op::LeI => i0 <= i1,
                Op::GtI => i0 > i1,
                Op::GeI => i0 >= i1,
                Op::LtU => (i0 as u32) < (i1 as u32),
                Op::LeU => (i0 as u32) <= (i1 as u32),
                Op::GtU => (i0 as u32) > (i1 as u32),
                Op::GeU => (i0 as u32) >= (i1 as u32),
                _ => unreachable!(),
            };
            Ok(Value::Bool(result))
        } else if let (Ok((base0, offset0)), Ok((base1, offset1))) = (
            self.resolve_as_pointer_offset(v0, frame),
            self.resolve_as_pointer_offset(v1, frame),
        ) {
            if base0 != base1 {
                return Err(EvalError::InvalidOperation(
                    "Comparing pointers with different bases".to_string(),
                ));
            }
            let result = match op {
                Op::EqI | Op::EqU => offset0 == offset1,
                Op::NeI | Op::NeU => offset0 != offset1,
                Op::LtI | Op::LtU => offset0 < offset1,
                Op::LeI | Op::LeU => offset0 <= offset1,
                Op::GtI | Op::GtU => offset0 > offset1,
                Op::GeI | Op::GeU => offset0 >= offset1,
                _ => unreachable!(),
            };
            Ok(Value::Bool(result))
        } else {
            Err(EvalError::InvalidValueType(format!(
                "Operands {:?} and {:?} must be both integers or both pointers with the same base",
                v0, v1
            )))
        }
    }

    fn eval_float_cmp(&self, op: Op, v0: &Value, v1: &Value) -> Result<Value, EvalError> {
        let f0 = v0.as_float()?;
        let f1 = v1.as_float()?;
        let result = match op {
            Op::EqF => f0 == f1,
            Op::NeF => f0 != f1,
            Op::LtF => f0 < f1,
            Op::LeF => f0 <= f1,
            Op::GtF => f0 > f1,
            Op::GeF => f0 >= f1,
            _ => unreachable!(),
        };
        Ok(Value::Bool(result))
    }

    fn create_uninitialized_value_for_type(&self, ty: TypeRef) -> Result<Value, EvalError> {
        match &self.ssa_ctx.types[ty] {
            TypeData::Aggregate(agg) => {
                if let AggKind::Array(ArrayLen::Const(len)) = agg.kind {
                    let elem_ty = agg.fields[0];
                    let mut elements = Vec::with_capacity(len as usize);
                    for _ in 0..len {
                        elements.push(self.create_uninitialized_value_for_type(elem_ty)?);
                    }
                    Ok(Value::Aggregate(elements))
                } else {
                    Err(EvalError::InvalidOperation(
                        "Cannot initialize dynamic array".to_string(),
                    ))
                }
            }
            _ => Ok(Value::Unit), // For primitive types, Unit represents uninitialized
        }
    }

    fn get_total_element_count(&self, ty: TypeRef) -> u32 {
        match &self.ssa_ctx.types[ty] {
            TypeData::Aggregate(agg) => {
                if let AggKind::Array(ArrayLen::Const(len)) = agg.kind {
                    if len == 0 {
                        return 0;
                    }
                    let elem_count = self.get_total_element_count(agg.fields[0]);
                    len.checked_mul(elem_count).unwrap_or(u32::MAX)
                } else {
                    1
                }
            }
            _ => 1,
        }
    }

    fn unflatten_index(&self, ty: TypeRef, flat_index: u32) -> Result<Vec<usize>, EvalError> {
        let mut indices = Vec::new();
        let mut current_ty = ty;
        let mut remaining_index = flat_index;

        while let TypeData::Aggregate(agg) = &self.ssa_ctx.types[current_ty] {
            if let AggKind::Array(ArrayLen::Const(len)) = agg.kind {
                let elem_ty = agg.fields[0];
                let elements_per_sub_array = self.get_total_element_count(elem_ty);
                if elements_per_sub_array == 0 {
                    return Err(EvalError::DivisionByZero);
                }

                let current_dim_index = remaining_index / elements_per_sub_array;
                if current_dim_index >= len {
                    return Err(EvalError::OutOfBounds);
                }

                indices.push(current_dim_index as usize);

                remaining_index %= elements_per_sub_array;
                current_ty = elem_ty;
            } else {
                break;
            }
        }

        if remaining_index != 0 {
            return Err(EvalError::InvalidOperation(
                "Index remainder points inside a scalar element".to_string(),
            ));
        }

        Ok(indices)
    }
}

impl Value {
    fn as_int(&self) -> Result<i32, EvalError> {
        match self {
            Value::Int32(i) => Ok(*i),
            _ => Err(EvalError::InvalidValueType("Expected Int32".to_string())),
        }
    }
    fn as_float(&self) -> Result<f32, EvalError> {
        match self {
            Value::Float32(f) => Ok(*f),
            Value::Int32(i) => Ok(*i as f32),
            _ => Err(EvalError::InvalidValueType("Expected Float32".to_string())),
        }
    }
    fn as_bool(&self) -> Result<bool, EvalError> {
        match self {
            Value::Bool(b) => Ok(*b),
            Value::Int32(i) => Ok(*i != 0),
            _ => Err(EvalError::InvalidValueType("Expected Bool".to_string())),
        }
    }
}

impl ssa::SSAContext {
    pub fn get_type_size_from_data(&self, ty_data: &TypeData) -> u32 {
        match ty_data {
            TypeData::Unit => 0,
            TypeData::Bool => 1,
            TypeData::Int32 | TypeData::UInt32 => 4,
            TypeData::Float32 => 4,
            TypeData::Ptr { .. } => 4,
            TypeData::Aggregate(agg) => match agg.kind {
                ssa::AggKind::Array(ssa::ArrayLen::Const(len)) => {
                    let elem_ty = agg.fields[0];
                    len * self.get_type_size(elem_ty)
                }
                _ => 0,
            },
            _ => 0,
        }
    }
}
