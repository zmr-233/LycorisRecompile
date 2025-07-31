use super::eval::{EvaluationResult, ExecutionEvent};
use crate::{
    prelude::*,
    ssa::ir::{self as ssa, BasicBlock, Block, Control, Instruction, Value, Values},
};
use std::collections::HashMap;

/// `Rewriter` 负责根据解释器的执行结果重写 `main` 函数。
pub struct Rewriter<'a> {
    ssa_ctx: &'a mut ssa::SSAContext,
    /// 缓存内建函数的 FnRef，避免重复查找。
    builtin_fn_refs: HashMap<String, FnRef>,
}

impl<'a> Rewriter<'a> {
    /// 创建一个新的 `Rewriter` 实例。
    pub fn new(ssa_ctx: &'a mut ssa::SSAContext) -> Self {
        Self {
            ssa_ctx,
            builtin_fn_refs: HashMap::new(),
        }
    }

    /// 执行重写过程。
    pub fn run(&mut self, main_fn_ref: FnRef, result: &EvaluationResult) -> CEResult<()> {
        // 预先查找并缓存所有需要的内建函数的 FnRef
        self.find_and_cache_builtin_functions()?;

        // --- 阶段 1: 生成指令数据 (只读 self) ---
        // 我们先收集所有需要创建的指令，而不是在循环中直接修改 main_func。
        // 这就避免了同时对 self 进行可变和不可变借用。
        let mut instructions_to_create: Vec<Instruction> = Vec::new();

        for event in &result.trace {
            match event {
                ExecutionEvent::PutInt(val) => {
                    self.add_call_data(
                        "putint",
                        vec![Value::Int32(*val)],
                        &mut instructions_to_create,
                    );
                }
                ExecutionEvent::PutCh(val) => {
                    self.add_call_data(
                        "putch",
                        vec![Value::Int32(*val as i32)],
                        &mut instructions_to_create,
                    );
                }
                ExecutionEvent::PutFloat(val) => {
                    self.add_call_data(
                        "putfloat",
                        vec![Value::Float32(*val)],
                        &mut instructions_to_create,
                    );
                }
                ExecutionEvent::StartTime => {
                    self.add_call_data(
                        "_sysy_starttime",
                        vec![Value::Int32(0)],
                        &mut instructions_to_create,
                    );
                }
                ExecutionEvent::StopTime => {
                    self.add_call_data(
                        "_sysy_stoptime",
                        vec![Value::Int32(0)],
                        &mut instructions_to_create,
                    );
                }
                ExecutionEvent::PutArray(n, arr) => {
                    self.add_putarray_calls(*n, arr, &mut instructions_to_create);
                }
            }
        }

        // --- 阶段 2: 修改 SSA 上下文 (可变借用 self) ---
        // 现在所有指令数据都已准备好，我们可以安全地获取对 main 函数的可变引用并进行修改。
        let main_func = self.ssa_ctx.functions.get_mut(main_fn_ref).unwrap();

        // 清理旧的函数体
        let old_blocks = main_func.block_list.drain(..).collect::<Vec<_>>();
        for block_ref in old_blocks {
            self.ssa_ctx.blocks.remove(block_ref);
        }
        main_func.instructions.clear();

        // 将收集到的指令数据插入到函数中
        let new_inst_refs: Vec<InstRef> = instructions_to_create
            .into_iter()
            .map(|inst_data| main_func.instructions.insert(inst_data))
            .collect();

        // 创建新的入口块并添加指令和终止符
        let new_entry_block_ref = self.ssa_ctx.blocks.insert(Block::BasicBlock(BasicBlock {
            id: BlockRef::default(),
            params: Vec::new(),
            inst: new_inst_refs,
            term: Some(Control::Return {
                val: result.return_value.clone(),
            }),
        }));

        if let Some(Block::BasicBlock(bb)) = self.ssa_ctx.blocks.get_mut(new_entry_block_ref) {
            bb.id = new_entry_block_ref;
        }

        // 更新 main 函数的入口
        main_func.entry = new_entry_block_ref;
        main_func.block_list.push(new_entry_block_ref);
        self.ssa_ctx
            .block_owner
            .insert(new_entry_block_ref, main_fn_ref);

        Ok(())
    }

    /// 辅助函数：查找所有需要的内建函数并缓存它们的 `FnRef`。
    fn find_and_cache_builtin_functions(&mut self) -> CEResult<()> {
        let required_functions = [
            "putint",
            "putch",
            "putfloat",
            "_sysy_starttime",
            "_sysy_stoptime",
        ];
        for (fn_ref, func) in &self.ssa_ctx.functions {
            if required_functions.contains(&func.name.as_str()) {
                self.builtin_fn_refs.insert(func.name.clone(), fn_ref);
            }
        }
        Ok(())
    }

    /// 辅助函数：将一个 `putarray` 事件展开为多个调用指令的数据。
    fn add_putarray_calls(&self, n: i32, arr: &[Value], instructions: &mut Vec<Instruction>) {
        self.add_call_data("putint", vec![Value::Int32(n)], instructions);
        self.add_call_data("putch", vec![Value::Int32(':' as i32)], instructions);

        for (i, item) in arr.iter().enumerate() {
            if i >= (n as usize) {
                break;
            }
            self.add_call_data("putch", vec![Value::Int32(' ' as i32)], instructions);
            match item {
                Value::Int32(i_val) => {
                    self.add_call_data("putint", vec![Value::Int32(*i_val)], instructions)
                }
                Value::Float32(f_val) => {
                    self.add_call_data("putfloat", vec![Value::Float32(*f_val)], instructions)
                }
                _ => {}
            }
        }
        self.add_call_data("putch", vec![Value::Int32('\n' as i32)], instructions);
    }

    /// 辅助函数：创建一个 CallDirect 指令的数据并将其添加到列表中。
    /// 这个函数只对 self 进行不可变借用。
    fn add_call_data(
        &self,
        func_name: &str,
        args: Vec<Value>,
        instructions_to_create: &mut Vec<Instruction>,
    ) {
        if let Some(&callee_ref) = self.builtin_fn_refs.get(func_name) {
            let callee_ty = self.ssa_ctx.functions[callee_ref].ty;
            let ret_ty = self.ssa_ctx.types[callee_ty].as_function().unwrap().1;

            let call_inst = Instruction::CallDirect {
                ty: *ret_ty,
                func: callee_ref,
                args: Values(args),
            };
            instructions_to_create.push(call_inst);
        }
    }
}
