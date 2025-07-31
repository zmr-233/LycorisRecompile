use std::collections::HashSet;

use super::symbol_table::{Symbol, SymbolKind, SymbolTable};
use crate::{
    parser::ast,
    prelude::*,
    ssa::ir::{self as ssa, Instruction},
};

const LARGE_ARRAY_THRESHOLD: u32 = 100;

/// 追踪当前循环的头部和出口块，用于处理 `break` 和 `continue`。
struct LoopContext {
    header_block: BlockRef,
    exit_block: BlockRef,
}

/// 将单个 AST 函数转换为 SSA 函数。
/// 这是一个有状态的构建器，它遍历 AST 并生成 IR 指令。
pub struct FunctionBuilder<'a> {
    // --- 全局上下文 ---
    /// 从主 SSAGenPass 传入的全局 SSA 上下文。
    pub ssa_ctx: &'a mut ssa::SSAContext,
    /// 从主 SSAGenPass 传入的 AST 上下文。
    pub ast_ctx: &'a ast::AstContext,

    // --- 正在构建的函数数据 ---
    /// 当前正在构建的函数的引用
    pub func_ref: FnRef,
    /// 当前函数的符号表。
    pub symbol_table: SymbolTable,

    // --- 构建器内部状态 ---
    /// 当前正在插入指令的基本块。
    cur_block: Option<BlockRef>,
    /// 循环上下文栈，用于处理嵌套循环。
    loop_stack: Vec<LoopContext>,
}

impl<'a> FunctionBuilder<'a> {
    /// 为一个新函数创建一个构建器。
    pub fn new(
        ssa_ctx: &'a mut ssa::SSAContext,
        ast_ctx: &'a ast::AstContext,
        func_ref: FnRef,
    ) -> Self {
        Self {
            ssa_ctx,
            ast_ctx,
            func_ref,
            symbol_table: SymbolTable::new(),
            cur_block: None,
            loop_stack: Vec::new(),
        }
    }
    fn get_total_element_count(&self, ty_ref: TypeRef) -> u32 {
        let ty_data = &self.ssa_ctx.types[ty_ref];
        match ty_data {
            ssa::TypeData::Aggregate(agg_ty) => {
                let elem_ty_ref = agg_ty.fields[0];
                let len = match agg_ty.kind {
                    ssa::AggKind::Array(ssa::ArrayLen::Const(l)) => l,
                    _ => 1, // 对于动态或未知大小的数组，无法优化
                };
                len * self.get_total_element_count(elem_ty_ref)
            }
            _ => 1, // 标量类型的基本情况
        }
    }
    // 添加辅助方法来访问当前函数
    fn get_current_function(&self) -> &ssa::Function {
        &self.ssa_ctx.functions[self.func_ref]
    }

    fn get_current_function_mut(&mut self) -> &mut ssa::Function {
        &mut self.ssa_ctx.functions[self.func_ref]
    }

    /// 从 AST 函数声明开始构建函数的总入口。
    pub fn build(&mut self, func_decl: &ast::FuncDecl) -> CEResult<()> {
        // 1. 创建并切换到函数的入口块。
        let entry_block_ref = self.create_block();
        self.get_current_function_mut().entry = entry_block_ref;
        self.switch_to_block(entry_block_ref);

        // 2. 进入函数的顶层作用域。
        self.symbol_table.enter_scope();

        // 3. 处理函数参数。
        for (i, param) in func_decl.params.iter().enumerate() {
            let func_ty = self.get_current_function().ty;
            let (params, _) = self.ssa_ctx.types[func_ty].as_function().unwrap();
            let param_ssa_ty = params[i];

            // 为参数分配栈空间
            let alloc_inst_ref = self.append_alloc(param_ssa_ty, &param.name);
            let alloc_ptr = ssa::Value::InstValue(alloc_inst_ref);

            // ：将传入的参数值存储到其栈分配中。
            // 这是 mem2reg 正确工作的前提。
            // ：直接使用 prelude 导入的 FnParamRef，而不是通过私有的 ssa:: 路径
            let param_val = ssa::Value::FnParam(self.func_ref, i);
            self.append_store(alloc_ptr.clone(), param_val);

            // 符号的值是指向其栈槽的指针。
            let symbol_ty = self.ssa_ctx.get_pointer_type(param_ssa_ty);
            let symbol = Symbol {
                name: param.name.clone(),
                kind: SymbolKind::LocalVar,
                value: alloc_ptr,
                ty: symbol_ty,
                ast_ty: param.ty.clone(),
                is_mutable: true,
                alloc_inst: Some(alloc_inst_ref),
                scope_depth: self.symbol_table.get_current_scope_depth(),
                is_address_taken: false,
                use_count: 0,
                decayed_ptr: None, // 新增
            };
            self.symbol_table.define(symbol);
        }

        // 4. 构建函数体。
        if let Some(body_ref) = func_decl.body {
            self.build_stmt(body_ref)?;
        }

        // 5. 确保最后一个基本块被正确终止。
        if let Some(block_ref) = self.cur_block {
            let block = self
                .ssa_ctx // FIX: 从全局上下文查找块
                .blocks
                .get(block_ref)
                .unwrap()
                .as_basic()
                .unwrap();
            if block.term.is_none() {
                let func_ty = self.get_current_function().ty;
                let ret_ty_ref = self.ssa_ctx.types[func_ty].as_function().unwrap().1;
                let term = if self.ssa_ctx.types[*ret_ty_ref].is_unit() {
                    ssa::Control::Return { val: None }
                } else {
                    ssa::Control::Unreachable
                };
                self.ssa_ctx // FIX: 从全局上下文修改块
                    .blocks
                    .get_mut(block_ref)
                    .unwrap()
                    .as_basic_mut()
                    .unwrap()
                    .term = Some(term);
            }
        }

        // --- 最终步骤：同步元数据 ---
        // 在函数构建完全结束后，将符号表中最终的 `is_address_taken` 状态
        // 同步回 Function 的 `alloc_meta` 中。
        // 这是确保后续优化（如 mem2reg）获取正确信息的关键。
        let mut metadata_updates = Vec::new();
        for symbol in self.symbol_table.all_symbols() {
            if let Some(alloc_ref) = symbol.alloc_inst {
                metadata_updates.push((alloc_ref, symbol.is_address_taken));
            }
        }

        // 阶段2：应用收集到的更新。
        // 现在已经没有对 `self.symbol_table` 的借用，可以安全地可变借用 `self`。
        let func = self.get_current_function_mut();
        for (alloc_ref, is_taken) in metadata_updates {
            if let Some(meta) = func.alloc_meta.get_mut(alloc_ref) {
                meta.is_address_taken = is_taken;
            } else {
                // 对于参数，可能需要在这里插入新的元数据
                let new_meta = ssa::AllocMeta {
                    is_address_taken: is_taken,
                };
                func.alloc_meta.insert(alloc_ref, new_meta);
            }
        }

        self.symbol_table.leave_scope();
        Ok(())
    }

    // --- 核心AST遍历方法 ---
    /// 新增辅助函数：递归检查一个左值表达式的基变量是否是可变的。
    fn check_lval_is_mutable(&self, lval_ref: ast::ExprRef) -> CEResult<()> {
        let mut current_ref = lval_ref;
        loop {
            let expr = self.ast_ctx.get_expr(current_ref).unwrap();
            match &expr.kind {
                ast::ExprKind::Ident(name) => {
                    let symbol = self.symbol_table.lookup(name).ok_or_else(|| {
                        CompilerError::ssa_gen_error(format!("在检查可变性时未找到符号 '{}'", name))
                    })?;
                    if !symbol.is_mutable {
                        return Err(CompilerError::ssa_gen_error(format!(
                            "不能对不可变符号 '{}' 赋值",
                            name
                        )));
                    }
                    return Ok(());
                }
                ast::ExprKind::Index { array, .. } => {
                    current_ref = *array;
                }
                ast::ExprKind::Paren(inner) => {
                    current_ref = *inner;
                }
                _ => {
                    return Err(CompilerError::ssa_gen_error(format!(
                        "表达式 {:?} 不是一个有效的左值",
                        expr.kind
                    )));
                }
            }
        }
    }
    fn build_stmt(&mut self, stmt_ref: ast::StmtRef) -> CEResult<()> {
        let stmt = self.ast_ctx.get_stmt(stmt_ref).unwrap().clone();
        match stmt.kind {
            ast::StmtKind::Decl(decl_ref) => self.build_decl(decl_ref)?,
            ast::StmtKind::Expr(expr_ref) => {
                self.build_expr(expr_ref)?;
            }
            ast::StmtKind::Assign { lval, rval } => {
                // ：在赋值前检查左值是否可变
                self.check_lval_is_mutable(lval)?;

                let mut rval_val = self.build_expr(rval)?;
                let lval_ptr = self.build_lval(lval)?;

                let lval_ptr_ty = self.get_value_type(&lval_ptr)?;
                let lval_pointee_ty = self.ssa_ctx.get_pointee_type(lval_ptr_ty)?;
                let rval_ty = self.get_value_type(&rval_val)?;

                if lval_pointee_ty != rval_ty {
                    rval_val = self.append_type_cast(rval_val, rval_ty, lval_pointee_ty)?;
                }

                self.append_store(lval_ptr, rval_val);
            }
            ast::StmtKind::Block(block_stmt) => {
                self.symbol_table.enter_scope();
                for &child_stmt_ref in &block_stmt.stmts {
                    if self.cur_block.is_none() {
                        break;
                    }
                    self.build_stmt(child_stmt_ref)?;
                }
                self.symbol_table.leave_scope();
            }
            ast::StmtKind::If {
                cond,
                then_stmt,
                else_stmt,
            } => {
                self.build_if_stmt(cond, then_stmt, else_stmt)?;
            }
            ast::StmtKind::While { cond, body } => {
                self.build_while_stmt(cond, body)?;
            }
            ast::StmtKind::Return(expr_opt) => {
                let func_ty = self.get_current_function().ty;
                let func_ret_ty = *self.ssa_ctx.types[func_ty].as_function().unwrap().1;

                // 替换使用闭包的代码
                // let mut ret_val = expr_opt.map(|e| self.build_expr(e)).transpose()?;

                // 改为显式的 if let 处理
                let mut ret_val = None;
                if let Some(e) = expr_opt {
                    ret_val = Some(self.build_expr(e)?);
                }

                if let Some(val) = &ret_val {
                    let val_ty = self.get_value_type(val)?;
                    if val_ty != func_ret_ty {
                        ret_val = Some(self.append_type_cast(val.clone(), val_ty, func_ret_ty)?);
                    }
                }

                let term = ssa::Control::Return { val: ret_val };
                self.terminate_block(term);
            }
            ast::StmtKind::Break => {
                let loop_ctx = self
                    .loop_stack
                    .last()
                    .ok_or_else(|| CompilerError::ssa_gen_error("`break` 出现在循环外部"))?;
                let term = ssa::Control::Jump {
                    target: loop_ctx.exit_block,
                    args: ssa::Values::new(),
                };
                self.terminate_block(term);
            }
            ast::StmtKind::Continue => {
                let loop_ctx = self
                    .loop_stack
                    .last()
                    .ok_or_else(|| CompilerError::ssa_gen_error("`continue` 出现在循环外部"))?;
                let term = ssa::Control::Jump {
                    target: loop_ctx.header_block,
                    args: ssa::Values::new(),
                };
                self.terminate_block(term);
            }
            ast::StmtKind::Empty => {}
        }
        Ok(())
    }
    /// 新增：为大型数组生成优化的初始化代码（循环清零 + 稀疏覆写）。
    /* fn initialize_large_array(
        &mut self,
        base_ptr: ssa::Value,
        ty_ref: TypeRef,
        init_expr: &ast::Expr,
    ) -> CEResult<()> {
        // --- 阶段 1: 生成批量清零循环 ---
        println!("[INFO] initialize_large_array: Phase 1: Generating bulk-zeroing loop.");
        let i32_ty = self.ssa_ctx.int32_ty;
        let i32_ptr_ty = self.ssa_ctx.get_pointer_type(i32_ty);

        // 1.1 设置循环不变量
        let array_size_bytes = self.ssa_ctx.get_type_size(ty_ref);
        let num_words = array_size_bytes / 4;
        let start_ptr_i32 = self.append_bitcast(base_ptr.clone(), i32_ptr_ty)?;
        let end_ptr_i32 = self.append_gep(
            start_ptr_i32.clone(),
            vec![ssa::GepStep::Index {
                scale: 4,
                idx: ssa::Value::Int32(num_words as i32),
            }],
        )?;
        let zero_i32 = ssa::Value::Int32(0);

        // 1.2 创建循环块
        let header_block = self.create_block();
        let body_block = self.create_block();
        let exit_block = self.create_block();

        self.terminate_block(ssa::Control::Jump {
            target: header_block,
            args: ssa::Values::from(vec![start_ptr_i32]),
        });

        // 1.3 构建循环头 (带PHI节点)
        self.switch_to_block(header_block);
        self.ssa_ctx
            .blocks
            .get_mut(header_block)
            .unwrap()
            .as_basic_mut()
            .unwrap()
            .params
            .push(i32_ptr_ty);
        let current_ptr_phi = ssa::Value::BlockParam(header_block, 0);
        let is_less = self.append_inst(ssa::Instruction::Op {
            ty: self.ssa_ctx.bool_ty,
            op: ssa::Op::LtI,
            vals: ssa::Values::from(vec![current_ptr_phi.clone(), end_ptr_i32.clone()]),
        });
        self.terminate_block(ssa::Control::Branch {
            cond: ssa::Value::InstValue(is_less),
            then_block: body_block,
            then_args: ssa::Values::new(),
            else_block: exit_block,
            else_args: ssa::Values::new(),
        });

        // 1.4 构建循环体
        self.switch_to_block(body_block);
        self.append_store(current_ptr_phi.clone(), zero_i32);
        let next_ptr = self.append_gep(
            current_ptr_phi,
            vec![ssa::GepStep::Index {
                scale: 4,
                idx: ssa::Value::Int32(1),
            }],
        )?;
        self.terminate_block(ssa::Control::Jump {
            target: header_block,
            args: ssa::Values::from(vec![next_ptr]),
        });

        // 1.5 切换到出口块，准备进行阶段 2
        self.switch_to_block(exit_block);

        // --- 阶段 2: 生成稀疏覆写指令 ---
        println!(
            "[INFO] initialize_large_array: Phase 2: Generating sparse overwrites for explicit initializers."
        );
        if let ast::ExprKind::InitList(init_list) = &init_expr.kind {
            let mut init_iter = init_list.iter().peekable();
            self.generate_explicit_stores(base_ptr, ty_ref, &mut init_iter)?;
        } else {
            // 理论上不会到达这里，因为我们在 build_decl 中已经检查过
            return Err(CompilerError::ssa_gen_error(
                "大型数组初始化需要一个初始化列表".to_string(),
            ));
        }

        Ok(())
    } */
      fn initialize_large_array(
        &mut self,
        alloc_inst_ref: InstRef, // 接收 Alloc 指令的引用
        base_ptr: ssa::Value,
        ty_ref: TypeRef,
        init_expr: &ast::Expr,
    ) -> CEResult<()> {
        // --- 阶段 1: 生成批量清零循环 (使用整数偏移量) ---
        // 这部分代码保持不变，我们仍然需要为非解释器路径生成标准的 IR
        println!("[INFO] initialize_large_array: Phase 1: Generating bulk-zeroing loop with integer offset.");
        let i32_ty = self.ssa_ctx.int32_ty;
        let i32_ptr_ty = self.ssa_ctx.get_pointer_type(i32_ty);
        let array_size_bytes = self.ssa_ctx.get_type_size(ty_ref);
        let start_offset = ssa::Value::Int32(0);
        let end_offset = ssa::Value::Int32(array_size_bytes as i32);
        let step = ssa::Value::Int32(4);
        let zero_i32 = ssa::Value::Int32(0);
        let base_ptr_i32 = self.append_bitcast(base_ptr.clone(), i32_ptr_ty)?;
        let header_block = self.create_block();
        let body_block = self.create_block();
        let exit_block = self.create_block(); // 这个出口块对元数据至关重要
        self.terminate_block(ssa::Control::Jump {
            target: header_block,
            args: ssa::Values::from(vec![start_offset]),
        });
        self.switch_to_block(header_block);
        self.ssa_ctx
            .blocks
            .get_mut(header_block)
            .unwrap()
            .as_basic_mut()
            .unwrap()
            .params
            .push(i32_ty);
        let current_offset_phi = ssa::Value::BlockParam(header_block, 0);
        let is_less = self.append_inst(ssa::Instruction::Op {
            ty: self.ssa_ctx.bool_ty,
            op: ssa::Op::LtI,
            vals: ssa::Values::from(vec![current_offset_phi.clone(), end_offset.clone()]),
        });
        self.terminate_block(ssa::Control::Branch {
            cond: ssa::Value::InstValue(is_less),
            then_block: body_block,
            then_args: ssa::Values::new(),
            else_block: exit_block,
            else_args: ssa::Values::new(),
        });
        self.switch_to_block(body_block);
        let current_ptr = self.append_gep(
            base_ptr_i32.clone(),
            vec![ssa::GepStep::Index {
                scale: 1,
                idx: current_offset_phi.clone(),
            }],
        )?;
        self.append_store(current_ptr, zero_i32);
        let next_offset = self.append_inst(ssa::Instruction::Op {
            ty: i32_ty,
            op: ssa::Op::AddI,
            vals: ssa::Values::from(vec![current_offset_phi, step]),
        });
        self.terminate_block(ssa::Control::Jump {
            target: header_block,
            args: ssa::Values::from(vec![ssa::Value::InstValue(next_offset)]),
        });
        self.switch_to_block(exit_block);

        // --- 阶段 2: 生成稀疏覆写指令 (保持不变) ---
        // 我们仍然生成这些 Store 指令，以保证 IR 的正确性
        println!(
            "[INFO] initialize_large_array: Phase 2: Generating sparse overwrites for explicit initializers."
        );
        if let ast::ExprKind::InitList(init_list) = &init_expr.kind {
            let mut init_iter = init_list.iter().peekable();
            self.generate_explicit_stores(base_ptr, ty_ref, &mut init_iter)?;
        } else {
            return Err(CompilerError::ssa_gen_error(
                "大型数组初始化需要一个初始化列表".to_string(),
            ));
        }

        // --- 阶段 3: 为解释器生成快速路径元数据 ---
        println!("[INFO] initialize_large_array: Phase 3: Generating fast-path metadata for interpreter.");
        let mut sparse_writes = Vec::new();
        if let ast::ExprKind::InitList(init_list) = &init_expr.kind {
            let const_eval =
                super::const_eval::ConstEvaluator::new(self.ast_ctx, &self.symbol_table);
            let mut init_iter = init_list.iter().peekable();
            // 调用新的辅助函数来收集稀疏值，而不是生成指令
            self.collect_explicit_writes(
                ty_ref,
                &mut init_iter,
                0,
                &const_eval,
                &mut sparse_writes,
            )?;
        }

        let init_info = ssa::ArrayInitInfo {
            sparse_writes,
            init_exit_block: exit_block, // 记录循环后的第一个块
        };

        // 将元数据附加到当前函数
        self.get_current_function_mut()
            .array_init_info
            .insert(alloc_inst_ref, init_info);

        Ok(())
    }


        /// 新增：收集显式初始化器的值和偏移量，用于生成元数据。
    /// 这个函数不生成任何 IR 指令，只进行常量求值和数据收集。
    fn collect_explicit_writes(
        &self,
        current_ty_ref: TypeRef,
        init_iter: &mut std::iter::Peekable<std::slice::Iter<ast::ExprRef>>,
        base_offset: u32,
        const_eval: &super::const_eval::ConstEvaluator,
        writes: &mut Vec<(u32, ssa::Value)>,
    ) -> CEResult<()> {
        if init_iter.peek().is_none() {
            return Ok(());
        }

        let current_ty_data = &self.ssa_ctx.types[current_ty_ref];

        if let ssa::TypeData::Aggregate(agg_ty) = current_ty_data {
            let elem_ty_ref = agg_ty.fields[0];
            let elem_size = self.ssa_ctx.get_type_size(elem_ty_ref);
            let len = match agg_ty.kind {
                ssa::AggKind::Array(ssa::ArrayLen::Const(l)) => l,
                _ => return Ok(()), // 不处理动态数组
            };

            for i in 0..len {
                if init_iter.peek().is_none() {
                    break;
                }
                let current_offset = base_offset + (i * elem_size);
                let next_init_expr_ref = **init_iter.peek().unwrap();
                let next_init_expr = self.ast_ctx.get_expr(next_init_expr_ref).unwrap();

                if self.ssa_ctx.types[elem_ty_ref].is_aggregate() {
                    if let ast::ExprKind::InitList(sub_list) = &next_init_expr.kind {
                        init_iter.next();
                        let mut sub_iter = sub_list.iter().peekable();
                        self.collect_explicit_writes(
                            elem_ty_ref,
                            &mut sub_iter,
                            current_offset,
                            const_eval,
                            writes,
                        )?;
                        continue;
                    }
                }
                self.collect_explicit_writes(
                    elem_ty_ref,
                    init_iter,
                    current_offset,
                    const_eval,
                    writes,
                )?;
            }
        } else {
            // 标量情况
            let init_val_ref = **init_iter.peek().unwrap();
            let init_expr = self.ast_ctx.get_expr(init_val_ref).unwrap();

            if let ast::ExprKind::InitList(sub_list) = &init_expr.kind {
                init_iter.next();
                if !sub_list.is_empty() {
                    let mut sub_iter = sub_list.iter().peekable();
                    self.collect_explicit_writes(
                        current_ty_ref,
                        &mut sub_iter,
                        base_offset,
                        const_eval,
                        writes,
                    )?;
                }
            } else {
                init_iter.next();
                let const_val = const_eval.eval(init_val_ref)?;
                // 只有非零值才需要记录
                let is_zero = match const_val {
                    ssa::Value::Int32(v) => v == 0,
                    ssa::Value::Float32(v) => v == 0.0,
                    _ => false,
                };
                if !is_zero {
                    writes.push((base_offset, const_val));
                }
            }
        }
        Ok(())
    }
    /// 新增：只为显式提供的初始化器生成 Store 指令，用于稀疏覆写。
    fn generate_explicit_stores(
        &mut self,
        base_ptr: ssa::Value,
        current_ty_ref: TypeRef,
        init_iter: &mut std::iter::Peekable<std::slice::Iter<ast::ExprRef>>,
    ) -> CEResult<()> {
        if init_iter.peek().is_none() {
            return Ok(()); // 初始化列表已用尽，提前退出
        }

        let current_ty_data = self.ssa_ctx.types[current_ty_ref].clone();

        if let ssa::TypeData::Aggregate(agg_ty) = current_ty_data {
            let elem_ty_ref = agg_ty.fields[0];
            let len = match agg_ty.kind {
                ssa::AggKind::Array(ssa::ArrayLen::Const(l)) => l,
                _ => {
                    return Err(CompilerError::ssa_gen_error(
                        "动态数组不支持稀疏初始化".to_string(),
                    ));
                }
            };

            for i in 0..len {
                if init_iter.peek().is_none() {
                    break;
                }

                let next_init_expr_ref = **init_iter.peek().unwrap();
                let next_init_expr = self.ast_ctx.get_expr(next_init_expr_ref).unwrap();
                let elem_ptr = self.get_element_ptr(base_ptr.clone(), current_ty_ref, i as i32)?;

                if self.ssa_ctx.types[elem_ty_ref].is_aggregate() {
                    if let ast::ExprKind::InitList(sub_list) = &next_init_expr.kind {
                        init_iter.next(); // 消耗 `{...}`
                        let mut sub_iter = sub_list.iter().peekable();
                        self.generate_explicit_stores(elem_ptr, elem_ty_ref, &mut sub_iter)?;
                        continue;
                    }
                }
                self.generate_explicit_stores(elem_ptr, elem_ty_ref, init_iter)?;
            }
        } else {
            // 标量情况
            let init_val_ref = **init_iter.peek().unwrap();
            let init_expr = self.ast_ctx.get_expr(init_val_ref).unwrap();

            if let ast::ExprKind::InitList(sub_list) = &init_expr.kind {
                init_iter.next(); // 消耗 `{...}`
                if !sub_list.is_empty() {
                    let mut sub_iter = sub_list.iter().peekable();
                    self.generate_explicit_stores(base_ptr, current_ty_ref, &mut sub_iter)?;
                }
                // 如果子列表为空 `{}`, 则什么都不做，因为内存已被清零
            } else {
                init_iter.next(); // 消耗标量表达式
                let mut init_val = self.build_expr(init_val_ref)?;
                let init_val_ty = self.get_value_type(&init_val)?;
                if init_val_ty != current_ty_ref {
                    init_val = self.append_type_cast(init_val, init_val_ty, current_ty_ref)?;
                }
                self.append_store(base_ptr, init_val);
            }
        }
        Ok(())
    }
    fn build_decl(&mut self, decl_ref: ast::DeclRef) -> CEResult<()> {
        let decl = self.ast_ctx.get_decl(decl_ref).unwrap().clone();
        match decl.kind {
            ast::DeclKind::Var(var_decl) => {
                for item in &var_decl.items {
                    println!("[INFO] build_decl: Declaring local var '{}'", item.name);

                    // 根据数组是否有显式大小来决定如何转换类型
                    let var_ty_ref = if item.ty.is_unsized_array() {
                        // 情况1: 数组大小未指定 (e.g., `int x[] = {1, 2};`)
                        if let Some(init_expr_ref) = item.init {
                            let init_expr = self.ast_ctx.get_expr(init_expr_ref).unwrap();
                            if let ast::ExprKind::InitList(init_list) = &init_expr.kind {
                                // 从初始化列表的长度推断数组大小
                                let inferred_size = init_list.len() as u32;

                                // 获取元素类型 (即去掉最外层 `[]` 后的类型)
                                let mut elem_ast_ty = item.ty.clone();
                                elem_ast_ty.dimensions.remove(0);
                                let elem_ty_ref = self.convert_ast_type(&elem_ast_ty)?;

                                // 手动构建SSA数组类型
                                let array_type_data = ssa::TypeData::Aggregate(ssa::AggType {
                                    kind: ssa::AggKind::Array(ssa::ArrayLen::Const(inferred_size)),
                                    fields: vec![elem_ty_ref],
                                });
                                self.ssa_ctx.types.insert(array_type_data)
                            } else {
                                return Err(CompilerError::ssa_gen_error(
                                    "无大小的数组声明需要一个初始化列表来确定大小".to_string(),
                                ));
                            }
                        } else {
                            return Err(CompilerError::ssa_gen_error(
                                "无大小的数组声明需要一个初始化器来确定大小".to_string(),
                            ));
                        }
                    } else {
                        // 情况2: 数组大小已指定 (e.g., `int x[N+1];`)
                        self.convert_ast_type(&item.ty)?
                    };

                    let alloc_inst_ref = self.append_alloc(var_ty_ref, &item.name);
                    let alloc_ptr = ssa::Value::InstValue(alloc_inst_ref);

                    // 关键：对数组类型，立即生成其退化后的指针并缓存。
                    // 这可以确保 Bitcast 指令被放置在支配所有使用点的块中。
                    let mut decayed_ptr_val = None;
                    if self.ssa_ctx.types[var_ty_ref].is_aggregate() {
                        let elem_ty = self.ssa_ctx.types[var_ty_ref]
                            .as_aggregate()
                            .unwrap()
                            .fields[0];
                        let elem_ptr_ty = self.ssa_ctx.get_pointer_type(elem_ty);
                        decayed_ptr_val =
                            Some(self.append_bitcast(alloc_ptr.clone(), elem_ptr_ty)?);
                    }

                    if let Some(init_expr_ref) = item.init {
                        let init_expr = self.ast_ctx.get_expr(init_expr_ref).unwrap();
                        if let ast::ExprKind::InitList(init_list) = &init_expr.kind {
                            // --- 关键优化：为大型数组选择不同的初始化策略 ---
                            let total_elements = self.get_total_element_count(var_ty_ref);

                            if total_elements > LARGE_ARRAY_THRESHOLD {
                                println!(
                                    "[INFO] build_decl: Using optimized loop-based initialization for large array '{}'.",
                                    item.name
                                );
                                self.initialize_large_array(
                                    alloc_inst_ref,
                                    alloc_ptr.clone(),
                                    var_ty_ref,
                                    init_expr,
                                )?;
                            } else {
                                // 对小型数组使用原始的、简单的递归初始化
                                let mut init_iter = init_list.iter().peekable();
                                self.initialize_aggregate(
                                    alloc_ptr.clone(),
                                    var_ty_ref,
                                    &mut init_iter,
                                    0,
                                )?;
                            }
                        } else {
                            let mut init_val = self.build_expr(init_expr_ref)?;
                            let init_ty = self.get_value_type(&init_val)?;
                            if var_ty_ref != init_ty {
                                init_val = self.append_type_cast(init_val, init_ty, var_ty_ref)?;
                            }
                            self.append_store(alloc_ptr.clone(), init_val);
                        }
                    }

                    let symbol = Symbol {
                        name: item.name.clone(),
                        kind: SymbolKind::LocalVar,
                        value: alloc_ptr,
                        ty: self.ssa_ctx.get_pointer_type(var_ty_ref),
                        ast_ty: item.ty.clone(),
                        is_mutable: true,
                        alloc_inst: Some(alloc_inst_ref),
                        scope_depth: self.symbol_table.get_current_scope_depth(),
                        is_address_taken: false,
                        use_count: 0,
                        decayed_ptr: decayed_ptr_val, // 使用预先计算好的值
                    };

                    if let Some(alloc_ref) = symbol.alloc_inst {
                        let meta = ssa::AllocMeta {
                            is_address_taken: symbol.is_address_taken,
                        };
                        self.get_current_function_mut()
                            .alloc_meta
                            .insert(alloc_ref, meta);
                    }

                    self.symbol_table.define(symbol);
                }
            }
            ast::DeclKind::Const(const_decl) => {
                for item in &const_decl.items {
                    let ty_ref = self.convert_ast_type(&item.ty)?;
                    let is_aggregate = self.ssa_ctx.types[ty_ref].is_aggregate();

                    if is_aggregate {
                        // 方案A：常量数组在栈上分配内存并初始化
                        println!(
                            "[INFO] build_decl: Materializing const array '{}' on stack.",
                            item.name
                        );
                        let alloc_inst_ref = self.append_alloc(ty_ref, &item.name);
                        let alloc_ptr = ssa::Value::InstValue(alloc_inst_ref);

                        // ：item.init 不是 Option，直接使用它。
                        let init_expr_ref = item.init;
                        let init_expr = self.ast_ctx.get_expr(init_expr_ref).unwrap();
                        if let ast::ExprKind::InitList(init_list) = &init_expr.kind {
                            let mut init_iter = init_list.iter().peekable();
                            self.initialize_aggregate(
                                alloc_ptr.clone(),
                                ty_ref,
                                &mut init_iter,
                                0,
                            )?;
                        } else {
                            return Err(CompilerError::ssa_gen_error(format!(
                                "常量数组 '{}' 必须使用初始化列表",
                                item.name
                            )));
                        }
                        // 移除 else 分支，因为常量必须初始化。

                        // 关键：同样为在栈上物化的常量数组预先生成退化指针。
                        let mut decayed_ptr_val = None;
                        if self.ssa_ctx.types[ty_ref].is_aggregate() {
                            let elem_ty =
                                self.ssa_ctx.types[ty_ref].as_aggregate().unwrap().fields[0];
                            let elem_ptr_ty = self.ssa_ctx.get_pointer_type(elem_ty);
                            decayed_ptr_val =
                                Some(self.append_bitcast(alloc_ptr.clone(), elem_ptr_ty)?);
                        }

                        let symbol = Symbol {
                            name: item.name.clone(),
                            kind: SymbolKind::LocalVar, // 在代码生成层面，它就像一个局部变量
                            value: alloc_ptr,
                            ty: self.ssa_ctx.get_pointer_type(ty_ref),
                            ast_ty: item.ty.clone(),
                            is_mutable: false, // 但它是不可变的！
                            alloc_inst: Some(alloc_inst_ref),
                            scope_depth: self.symbol_table.get_current_scope_depth(),
                            is_address_taken: false,
                            use_count: 0,
                            decayed_ptr: decayed_ptr_val,
                        };
                        self.symbol_table.define(symbol);
                    } else {
                        // 方案B：标量常量作为纯编译时值
                        let const_eval = super::const_eval::ConstEvaluator::new(
                            self.ast_ctx,
                            &self.symbol_table,
                        );
                        // ：移除 .unwrap()
                        let const_val = const_eval.eval(item.init)?;
                        let symbol = Symbol {
                            name: item.name.clone(),
                            kind: SymbolKind::Const,
                            value: const_val,
                            ty: ty_ref,
                            ast_ty: item.ty.clone(),
                            is_mutable: false,
                            alloc_inst: None,
                            scope_depth: self.symbol_table.get_current_scope_depth(),
                            is_address_taken: false,
                            use_count: 0,
                            decayed_ptr: None,
                        };
                        self.symbol_table.define(symbol);
                    }
                }
            }
            ast::DeclKind::Function(_) => {}
        }
        Ok(())
    }

    /// 递归地处理聚合类型（数组）的初始化。
    /// 这是处理 C 语言复杂初始化规则（如 `int a[2][2] = {1, {2, 3}}`）的核心。
    fn initialize_aggregate(
        &mut self,
        base_ptr: ssa::Value,
        current_ty_ref: TypeRef,
        init_iter: &mut std::iter::Peekable<std::slice::Iter<ast::ExprRef>>,
        depth: usize, // 新增 depth 参数用于日志缩进
    ) -> CEResult<()> {
        let indent = "  ".repeat(depth);
        println!(
            "[INFO] {indent}initialize_aggregate: Enter. Ptr: {:?}, Type: {:?}",
            base_ptr, self.ssa_ctx.types[current_ty_ref]
        );
        let current_ty_data = self.ssa_ctx.types[current_ty_ref].clone();

        if let ssa::TypeData::Aggregate(agg_ty) = current_ty_data {
            let elem_ty_ref = agg_ty.fields[0];
            let len = match agg_ty.kind {
                ssa::AggKind::Array(ssa::ArrayLen::Const(l)) => l,
                _ => {
                    return Err(CompilerError::ssa_gen_error(
                        "动态数组不能使用初始化列表".to_string(),
                    ));
                }
            };

            for i in 0..len {
                // 如果初始化列表提前用完，则后续元素进行零初始化
                if init_iter.peek().is_none() {
                    println!(
                        "[INFO] {indent}  ... Index {}: Initializer list exhausted. Zero-initializing.",
                        i
                    );
                    let elem_ptr =
                        self.get_element_ptr(base_ptr.clone(), current_ty_ref, i as i32)?;
                    self.zero_initialize(elem_ptr, elem_ty_ref)?;
                    continue;
                }

                let next_init_expr_ref = **init_iter.peek().unwrap();
                let next_init_expr = self.ast_ctx.get_expr(next_init_expr_ref).unwrap();
                println!(
                    "[INFO] {indent}  ... Index {}: Peeking at initializer: {:?}",
                    i, next_init_expr.kind
                );
                let elem_ptr = self.get_element_ptr(base_ptr.clone(), current_ty_ref, i as i32)?;

                // C规则：如果当前元素是聚合类型，而初始化器是`{...}`，则消耗`{...}`并递归
                if self.ssa_ctx.types[elem_ty_ref].is_aggregate() {
                    if let ast::ExprKind::InitList(sub_list) = &next_init_expr.kind {
                        println!(
                            "[INFO] {indent}  ... Index {}: Consumed InitList, recursing.",
                            i
                        );
                        init_iter.next(); // 消耗 `{...}`
                        let mut sub_iter = sub_list.iter().peekable();
                        self.initialize_aggregate(elem_ptr, elem_ty_ref, &mut sub_iter, depth + 1)?;
                        // 如果子初始化列表未完全消耗，在SysY中这是未定义行为，我们选择继续
                        continue;
                    }
                }

                // 扁平化处理或标量初始化: 递归调用，但传递当前迭代器
                self.initialize_aggregate(elem_ptr, elem_ty_ref, init_iter, depth + 1)?;
            }
        } else {
            // --- 标量情况 ---
            if init_iter.peek().is_none() {
                println!(
                    "[INFO] {indent}  ... Scalar init: Initializer list exhausted. Zero-initializing."
                );
                self.zero_initialize(base_ptr, current_ty_ref)?;
                return Ok(());
            }

            let init_val_ref = **init_iter.peek().unwrap();
            let init_expr = self.ast_ctx.get_expr(init_val_ref).unwrap();

            // 处理 `int x = {1};` 或 `int x = {};` 的情况
            if let ast::ExprKind::InitList(sub_list) = &init_expr.kind {
                println!("[INFO] {indent}  ... Scalar init: Found braced initializer {{...}}.");
                init_iter.next(); // 消耗 `{...}`
                if sub_list.len() > 1 {
                    return Err(CompilerError::ssa_gen_error(
                        "标量初始化器周围有过多花括号".to_string(),
                    ));
                }
                if sub_list.is_empty() {
                    self.zero_initialize(base_ptr, current_ty_ref)?;
                } else {
                    let mut sub_iter = sub_list.iter().peekable();
                    // 再次调用，这次处理括号内的内容
                    self.initialize_aggregate(base_ptr, current_ty_ref, &mut sub_iter, depth + 1)?;
                }
            } else {
                // 处理 `int x = 1;`
                println!(
                    "[INFO] {indent}  ... Scalar init: Consuming scalar initializer. Calling build_expr."
                );
                init_iter.next(); // 消耗标量表达式
                let mut init_val = self.build_expr(init_val_ref)?;
                println!(
                    "[INFO] {indent}  ... Scalar init: build_expr returned: {:?}. Storing to ptr {:?}.",
                    init_val, base_ptr
                );
                let init_val_ty = self.get_value_type(&init_val)?;
                if init_val_ty != current_ty_ref {
                    init_val = self.append_type_cast(init_val, init_val_ty, current_ty_ref)?;
                }
                self.append_store(base_ptr, init_val);
            }
        }
        Ok(())
    }

    /// 新增辅助函数：递归地将一个类型的所有字段零初始化。
    fn zero_initialize(&mut self, base_ptr: ssa::Value, ty_ref: TypeRef) -> CEResult<()> {
        let ty_data = self.ssa_ctx.types[ty_ref].clone();
        match ty_data {
            ssa::TypeData::Aggregate(agg_ty) => {
                let len = match agg_ty.kind {
                    ssa::AggKind::Array(ssa::ArrayLen::Const(l)) => l,
                    _ => {
                        return Err(CompilerError::ssa_gen_error(
                            "不支持动态数组的零初始化".to_string(),
                        ));
                    }
                };
                let elem_ty_ref = agg_ty.fields[0];
                for i in 0..len {
                    let elem_ptr = self.get_element_ptr(base_ptr.clone(), ty_ref, i as i32)?;
                    self.zero_initialize(elem_ptr, elem_ty_ref)?;
                }
            }
            _ => {
                let zero_val = match ty_data {
                    ssa::TypeData::Int32 => ssa::Value::Int32(0),
                    ssa::TypeData::Float32 => ssa::Value::Float32(0.0),
                    ssa::TypeData::Bool => ssa::Value::Bool(false),
                    ssa::TypeData::Ptr { .. } => ssa::Value::Int32(0),
                    _ => return Ok(()),
                };
                self.append_store(base_ptr, zero_val);
            }
        }
        Ok(())
    }

    /// 辅助函数：获取指向数组元素的指针 (GEP)。
    fn get_element_ptr(
        &mut self,
        array_ptr: ssa::Value,
        array_ty_ref: TypeRef,
        index: i32,
    ) -> CEResult<ssa::Value> {
        let array_ty_data = self.ssa_ctx.types[array_ty_ref]
            .as_aggregate()
            .ok_or_else(|| CompilerError::ssa_gen_error("GEP 的基类型必须是数组".to_string()))?;
        let elem_ty_ref = array_ty_data.fields[0];
        let elem_size = self.ssa_ctx.get_type_size(elem_ty_ref);
        let result_ptr_ty = self.ssa_ctx.get_pointer_type(elem_ty_ref);

        // GEP 指令需要一个指向元素的指针作为基址，以便进行指针运算。
        // 我们收到的 `array_ptr` 是指向整个数组的指针（例如 `ptr<[10 x i32]>`）。
        // 我们需要先将其转换为指向第一个元素的指针（`ptr<i32>`）。
        let base_ptr_decayed = self.append_bitcast(array_ptr, result_ptr_ty)?;

        let path = vec![ssa::GepStep::Index {
            scale: elem_size,
            idx: ssa::Value::Int32(index),
        }];

        let gep_inst = ssa::Instruction::GetElemPtr {
            ty: result_ptr_ty,
            base: base_ptr_decayed,
            path,
        };
        Ok(ssa::Value::InstValue(self.append_inst(gep_inst)))
    }

    fn build_expr(&mut self, expr_ref: ast::ExprRef) -> CEResult<ssa::Value> {
        let expr = self.ast_ctx.get_expr(expr_ref).unwrap().clone();
        let result = match expr.kind {
            ast::ExprKind::Int(val) => Ok(ssa::Value::Int32(val)),
            ast::ExprKind::Float(val) => Ok(ssa::Value::Float32(val)),
            ast::ExprKind::Ident(name) => {
                println!("[INFO] build_expr: Ident '{}'", name);
                // ：最终版本，严格分离不可变读取和可变写入，以解决借用冲突。

                self.symbol_table.increment_use_count(&name);

                // --- 阶段 1: 不可变地查找符号，处理所有可以立即返回的情况 ---
                // 这个作用域只进行只读操作和提前返回。
                {
                    let symbol = self.symbol_table.lookup(&name).ok_or_else(|| {
                        CompilerError::ssa_gen_error(format!("未找到标识符 '{}'", name))
                    })?;

                    match symbol.kind {
                        SymbolKind::LocalVar => {
                            println!("[INFO] build_expr: Ident is LocalVar.");
                            let stored_ty = self.ssa_ctx.get_pointee_type(symbol.ty)?;
                            if self.ssa_ctx.types[stored_ty].is_aggregate() {
                                println!("[INFO] build_expr: LocalVar is aggregate (array).");
                                // 局部数组：检查缓存。
                                // 由于我们的，这里应该总是命中。
                                if let Some(decayed) = &symbol.decayed_ptr {
                                    println!("[INFO] build_expr: Array pointer cache hit.");
                                    return Ok(decayed.clone()); // 缓存命中，直接返回。
                                }
                                // 如果由于某种原因未命中，则会引发错误，而不是生成无效代码。
                                return Err(CompilerError::ssa_gen_error(format!(
                                    "数组 '{}' 的退化指针未在声明时创建",
                                    name
                                )));
                            } else {
                                // 局部标量：加载并返回。
                                println!("[INFO] build_expr: LocalVar is scalar. Appending load.");
                                return Ok(self.append_load(symbol.value.clone(), stored_ty));
                            }
                        }
                        SymbolKind::GlobalVar => {
                            println!(
                                "[INFO] build_expr: Ident is GlobalVar. Deferring to phase 2."
                            );
                            // 全局变量：需要生成指令，将由阶段 2 处理。
                        }
                        SymbolKind::Const | SymbolKind::Function => {
                            // 常量和函数：直接返回值。
                            println!(
                                "[INFO] build_expr: Ident is Const or Function. Returning value directly."
                            );
                            return Ok(symbol.value.clone());
                        }
                    }
                } // `symbol` 的不可变借用在此处结束。

                // --- 阶段 2: 处理需要生成指令的情况 (仅全局变量) ---
                // 此处已没有对 self.symbol_table 的长时借用，可以安全地调用 &mut self 的方法。

                // 我们需要再次查找符号，但这次借用是短暂的。
                let symbol = self.symbol_table.lookup(&name).unwrap();
                match symbol.kind {
                    SymbolKind::GlobalVar => {
                        let symbol_ref = match symbol.value {
                            ssa::Value::Symbol(s_ref) => s_ref,
                            _ => return Err(CompilerError::ssa_gen_error("无效的全局变量符号值")),
                        };
                        let symbol_ty = symbol.ty; // 复制类型，避免后续借用问题

                        // 现在可以安全地生成指令了
                        let load_symbol_inst = ssa::Instruction::LoadSymbol {
                            ty: symbol_ty,
                            symbol: symbol_ref,
                        };
                        let addr_ptr = ssa::Value::InstValue(self.append_inst(load_symbol_inst));

                        let pointee_ty = self.ssa_ctx.get_pointee_type(symbol_ty)?;
                        if self.ssa_ctx.types[pointee_ty].is_aggregate() {
                            // 全局数组 -> 退化为指向第一个元素的指针
                            let elem_ty = self.ssa_ctx.types[pointee_ty]
                                .as_aggregate()
                                .unwrap()
                                .fields[0];
                            let elem_ptr_ty = self.ssa_ctx.get_pointer_type(elem_ty);
                            self.append_bitcast(addr_ptr, elem_ptr_ty)
                        } else {
                            // 全局标量 -> 加载其值
                            Ok(self.append_load(addr_ptr, pointee_ty))
                        }
                    }
                    _ => unreachable!("这些情况已在阶段 1 中处理"),
                }
            }
            // ：将对可结合运算符的处理移到这里，以防止栈溢出
            ast::ExprKind::Binary { op, .. } if op.is_associative() => {
                // --- 对可结合二元运算符进行迭代求值以防止栈溢出 ---
                let mut operands = Vec::new();
                let mut current_expr_ref = expr_ref;

                // 1. 迭代地将表达式树扁平化为一个操作数列表
                // 例如 (a + b) + c -> [a, b, c]
                loop {
                    let current_expr = self.ast_ctx.get_expr(current_expr_ref).unwrap();
                    if let ast::ExprKind::Binary {
                        lhs,
                        op: current_op,
                        rhs,
                    } = &current_expr.kind
                    {
                        if *current_op == op {
                            operands.push(*rhs);
                            current_expr_ref = *lhs;
                            continue;
                        }
                    }
                    operands.push(current_expr_ref);
                    break;
                }
                operands.reverse(); // 我们是从右到左收集的，所以反转以获得正确的求值顺序

                // 2. 迭代地构建表达式
                let mut accumulated_val = self.build_expr(operands[0])?;

                for &operand_ref in &operands[1..] {
                    // 这部分逻辑是从 build_binary_expr 中提取和改编的
                    let mut operand_val = self.build_expr(operand_ref)?;
                    let mut accum_ty = self.get_value_type(&accumulated_val)?;
                    let mut operand_ty = self.get_value_type(&operand_val)?;

                    // 类型提升
                    if accum_ty != operand_ty {
                        if self.ssa_ctx.types[accum_ty].is_float()
                            && self.ssa_ctx.types[operand_ty].is_integer()
                        {
                            operand_val =
                                self.append_type_cast(operand_val, operand_ty, accum_ty)?;
                        } else if self.ssa_ctx.types[accum_ty].is_integer()
                            && self.ssa_ctx.types[operand_ty].is_float()
                        {
                            accumulated_val =
                                self.append_type_cast(accumulated_val, accum_ty, operand_ty)?;
                            accum_ty = operand_ty;
                        }
                    }

                    let on_float = self.ssa_ctx.types[accum_ty].is_float();
                    let final_op = if on_float {
                        self.convert_bin_op_to_float(op)?
                    } else {
                        self.convert_bin_op_to_int(op)?
                    };

                    let inst = ssa::Instruction::Op {
                        ty: accum_ty,
                        op: final_op,
                        vals: ssa::Values::from(vec![accumulated_val, operand_val]),
                    };
                    accumulated_val = ssa::Value::InstValue(self.append_inst(inst));
                }
                Ok(accumulated_val)
            }
            ast::ExprKind::Binary { lhs, op, rhs } => self.build_binary_expr(lhs, op, rhs),
            ast::ExprKind::Unary { op, expr } => self.build_unary_expr(op, expr),
            ast::ExprKind::Call {
                func: func_name,
                args,
            } => {
                let symbol = self
                    .symbol_table
                    .lookup(&func_name)
                    .ok_or_else(|| {
                        CompilerError::ssa_gen_error(format!("未找到函数 '{}'", func_name))
                    })?
                    .clone();

                let func_ref = match symbol.value {
                    ssa::Value::Function(fn_ref) => fn_ref,
                    _ => {
                        return Err(CompilerError::ssa_gen_error(format!(
                            "'{}' 不是一个函数",
                            func_name
                        )));
                    }
                };

                let func_ty_ref = symbol.ty;
                let (params, ret_ty) = {
                    let func_type = &self.ssa_ctx.types[func_ty_ref];
                    let (p, r) = func_type.as_function().unwrap();
                    (p.clone(), *r)
                };

                if args.len() != params.len() {
                    return Err(CompilerError::ssa_gen_error(format!(
                        "函数 '{}' 调用参数数量不匹配：期望 {}, 实际 {}",
                        func_name,
                        params.len(),
                        args.len()
                    )));
                }

                let mut arg_values = Vec::new();
                for (i, &arg_expr_ref) in args.iter().enumerate() {
                    let mut arg_val = self.build_expr(arg_expr_ref)?;
                    let arg_ty = self.get_value_type(&arg_val)?;
                    let param_ty = params[i];
                    if arg_ty != param_ty {
                        arg_val = self.append_type_cast(arg_val, arg_ty, param_ty)?;
                    }
                    arg_values.push(arg_val);
                }

                let inst = ssa::Instruction::CallDirect {
                    ty: ret_ty,
                    func: func_ref,
                    args: ssa::Values::from(arg_values),
                };
                let inst_ref = self.append_inst(inst);
                Ok(ssa::Value::InstValue(inst_ref))
            }
            ast::ExprKind::Index { .. } => {
                // 索引表达式作为右值意味着我们想要加载该位置的值。
                println!(
                    "[INFO] build_expr: Index expression. Will call build_lval to get address, then load."
                );
                // 1. 获取元素的地址（左值）。
                let ptr_val = self.build_lval(expr_ref)?;
                println!(
                    "[INFO] build_expr: ... build_lval returned ptr: {:?}",
                    ptr_val
                );
                let ptr_ty = self.get_value_type(&ptr_val)?;
                let pointee_ty = self.ssa_ctx.get_pointee_type(ptr_ty)?;

                // 2. 如果元素本身是数组（例如 `a[i]` from `int a[M][N]`），
                //    那么它的值是一个指向其第一个元素的指针（数组退化）。
                if self.ssa_ctx.types[pointee_ty].is_aggregate() {
                    println!("[INFO] build_expr: ... Element is an array, decaying to pointer.");
                    let elem_ty = self.ssa_ctx.types[pointee_ty]
                        .as_aggregate()
                        .unwrap()
                        .fields[0];
                    let result_ptr_ty = self.ssa_ctx.get_pointer_type(elem_ty);
                    self.append_bitcast(ptr_val, result_ptr_ty)
                } else {
                    // 关键：否则，它是一个标量，必须加载它。
                    println!("[INFO] build_expr: ... Element is a scalar, appending load.");
                    Ok(self.append_load(ptr_val, pointee_ty))
                }
            }
            ast::ExprKind::Paren(inner_ref) => self.build_expr(inner_ref),
            ast::ExprKind::InitList(_) => Err(CompilerError::ssa_gen_error(
                "初始化列表不能作为独立表达式使用".to_string(),
            )),
        };
        println!("[INFO] build_expr: Exit. Result: {:?}", result);
        result
    }

    fn build_unary_expr(
        &mut self,
        op: ast::UnaryOp,
        expr_ref: ast::ExprRef,
    ) -> CEResult<ssa::Value> {
        let val = self.build_expr(expr_ref)?;
        let val_ty = self.get_value_type(&val)?;

        match op {
            ast::UnaryOp::Plus => Ok(val),
            ast::UnaryOp::Minus => {
                let inst = ssa::Instruction::Op {
                    ty: val_ty,
                    op: ssa::Op::Neg,
                    vals: ssa::Values::from(vec![val]),
                };
                let inst_ref = self.append_inst(inst);
                Ok(ssa::Value::InstValue(inst_ref))
            }
            ast::UnaryOp::Not => {
                let zero = if self.ssa_ctx.types[val_ty].is_float() {
                    ssa::Value::Float32(0.0)
                } else {
                    ssa::Value::Int32(0)
                };
                let cmp_op = if self.ssa_ctx.types[val_ty].is_float() {
                    ssa::Op::EqF
                } else {
                    ssa::Op::EqI
                };
                let inst = ssa::Instruction::Op {
                    ty: self.ssa_ctx.bool_ty,
                    op: cmp_op,
                    vals: ssa::Values::from(vec![val, zero]),
                };
                let inst_ref = self.append_inst(inst);
                Ok(ssa::Value::InstValue(inst_ref))
            }
        }
    }

    fn build_lval(&mut self, expr_ref: ast::ExprRef) -> CEResult<ssa::Value> {
        let expr = self.ast_ctx.get_expr(expr_ref).unwrap().clone();
        println!("[INFO] build_lval: Enter. Expr: {:?}", expr.kind);
        let result = match expr.kind {
            ast::ExprKind::Ident(name) => {
                println!("[INFO] build_lval: Ident '{}'", name);
                let (symbol_kind, symbol_value, symbol_ty) = {
                    let symbol = self.symbol_table.lookup(&name).ok_or_else(|| {
                        CompilerError::ssa_gen_error(format!("未找到标识符 '{}'", name))
                    })?;
                    // ：移除可变性检查。build_lval 的职责是获取地址，而不是检查权限。
                    (symbol.kind, symbol.value.clone(), symbol.ty)
                };
                self.symbol_table.mark_address_taken(&name);

                match symbol_kind {
                    SymbolKind::LocalVar => Ok(symbol_value),
                    SymbolKind::GlobalVar => {
                        let symbol_ref = match symbol_value {
                            ssa::Value::Symbol(s_ref) => s_ref,
                            _ => return Err(CompilerError::ssa_gen_error("无效的全局变量符号值")),
                        };
                        let addr_inst = ssa::Instruction::LoadSymbol {
                            ty: symbol_ty,
                            symbol: symbol_ref,
                        };
                        let inst_ref = self.append_inst(addr_inst);
                        Ok(ssa::Value::InstValue(inst_ref))
                    }
                    _ => Err(CompilerError::ssa_gen_error(format!(
                        "'{}' 不是一个有效的左值",
                        name
                    ))),
                }
            }
            ast::ExprKind::Index { array, index } => {
                println!(
                    "[INFO] build_lval: Index expression. Building base from r-value and index."
                );
                // ：索引操作的基址是一个右值（它应该求值为一个指针）。
                // 例如，在 `a[i]` 中，`a` 首先被求值为一个指向其第一个元素的指针。
                let base_val = self.build_expr(array)?;
                let index_val = self.build_expr(index)?;
                println!(
                    "[INFO] build_lval: ... Base val: {:?}, Index val: {:?}",
                    base_val, index_val
                );

                // 获取基址指针的类型，并从中推断出元素的类型。
                // 这一步现在可以正确处理 ptr<i32> (来自函数参数) 和 ptr<[N x T]> (来自局部数组)
                let base_ptr_ty = self.get_value_type(&base_val)?;
                let elem_ty = self.ssa_ctx.get_pointee_type(base_ptr_ty).map_err(|_| {
                    CompilerError::ssa_gen_error(format!(
                        "索引操作的基址 {:?} 必须是指针类型",
                        base_val
                    ))
                })?;

                let elem_size = self.ssa_ctx.get_type_size(elem_ty);
                // GEP指令的结果仍然是一个指向元素类型的指针。
                let result_ptr_ty = self.ssa_ctx.get_pointer_type(elem_ty);

                // GEP指令直接在指针值上操作。
                let path = vec![ssa::GepStep::Index {
                    scale: elem_size,
                    idx: index_val,
                }];

                let gep_inst = ssa::Instruction::GetElemPtr {
                    ty: result_ptr_ty,
                    base: base_val,
                    path,
                };
                let inst_ref = self.append_inst(gep_inst);
                Ok(ssa::Value::InstValue(inst_ref))
            }
            _ => Err(CompilerError::ssa_gen_error("表达式不是一个有效的左值")),
        };
        println!("[INFO] build_lval: Exit. Result: {:?}", result);
        result
    }

    // --- 控制流构建 ---

    fn analyze_body_for_writes(&self, stmt_ref: ast::StmtRef) -> HashSet<String> {
        let mut written_vars = HashSet::new();
        let mut worklist = vec![stmt_ref];

        while let Some(current_stmt_ref) = worklist.pop() {
            let stmt = self.ast_ctx.get_stmt(current_stmt_ref).unwrap();
            match &stmt.kind {
                ast::StmtKind::Assign { lval, .. } => {
                    if let Ok(name) = self.get_lval_base_name(*lval) {
                        written_vars.insert(name);
                    }
                }
                ast::StmtKind::Block(block_stmt) => {
                    worklist.extend(block_stmt.stmts.iter().rev()); // 逆序推入以保持原始顺序
                }
                ast::StmtKind::If {
                    then_stmt,
                    else_stmt,
                    ..
                } => {
                    worklist.push(*then_stmt);
                    if let Some(else_s) = else_stmt {
                        worklist.push(*else_s);
                    }
                }
                ast::StmtKind::While { body, .. } => {
                    // 递归分析嵌套的 while 循环
                    written_vars.extend(self.analyze_body_for_writes(*body));
                }
                // 其他语句类型不产生写入
                _ => {}
            }
        }
        written_vars
    }

    /// 新增：从一个左值表达式（可能嵌套了数组索引）中提取出最底层的变量名。
    fn get_lval_base_name(&self, lval_ref: ast::ExprRef) -> CEResult<String> {
        let mut current_ref = lval_ref;
        loop {
            let expr = self.ast_ctx.get_expr(current_ref).unwrap();
            match &expr.kind {
                ast::ExprKind::Ident(name) => return Ok(name.clone()),
                ast::ExprKind::Index { array, .. } => current_ref = *array,
                ast::ExprKind::Paren(inner) => current_ref = *inner,
                _ => {
                    return Err(CompilerError::ssa_gen_error(format!(
                        "表达式 {:?} 不是一个有效的左值",
                        expr.kind
                    )));
                }
            }
        }
    }

    fn build_if_stmt(
        &mut self,
        cond_ref: ast::ExprRef,
        then_ref: ast::StmtRef,
        else_opt: Option<ast::StmtRef>,
    ) -> CEResult<()> {
        let then_block = self.create_block();
        let else_block = self.create_block();
        let merge_block = self.create_block();

        // ：将条件表达式的结果显式转换为布尔值。
        // Branch 指令的条件必须是一个布尔类型的 SSA 值，而不是一个字面量。
        let cond_val = self.build_expr(cond_ref)?;
        let cond_ty = self.get_value_type(&cond_val)?;
        let cond_bool = self.append_val_to_bool(cond_val, cond_ty)?;

        let branch_term = ssa::Control::Branch {
            cond: cond_bool, // 现在 cond_bool 是一个 InstValue(bool)
            then_block,
            then_args: ssa::Values::new(),
            else_block,
            else_args: ssa::Values::new(),
        };
        self.terminate_block(branch_term);
        self.switch_to_block(then_block);
        self.build_stmt(then_ref)?;
        if self.cur_block.is_some() {
            self.terminate_block(ssa::Control::Jump {
                target: merge_block,
                args: ssa::Values::new(),
            });
        }
        self.switch_to_block(else_block);
        if let Some(else_ref) = else_opt {
            self.build_stmt(else_ref)?;
        }
        if self.cur_block.is_some() {
            self.terminate_block(ssa::Control::Jump {
                target: merge_block,
                args: ssa::Values::new(),
            });
        }
        self.switch_to_block(merge_block);
        Ok(())
    }

    // FIXME : 需要彻底被修改的局部变量
    fn build_while_stmt(&mut self, cond_ref: ast::ExprRef, body_ref: ast::StmtRef) -> CEResult<()> {
        // 1. 创建循环所需的三个基本块：header (条件), body (循环体), exit (循环后)。
        let header_block = self.create_block();
        let body_block = self.create_block();
        let exit_block = self.create_block();

        // 2. 从当前块无条件跳转到循环头。
        self.terminate_block(ssa::Control::Jump {
            target: header_block,
            args: ssa::Values::new(), // PSSA 中没有 Phi，所以没有参数。
        });

        // 3. 设置循环上下文，以便 `break` 和 `continue` 能找到正确的跳转目标。
        self.loop_stack.push(LoopContext {
            header_block,
            exit_block,
        });

        // 4. 构建循环头 (header_block)，它包含条件判断。
        self.switch_to_block(header_block);
        let cond_val = self.build_expr(cond_ref)?; // build_expr 会生成 load 指令
        let cond_ty = self.get_value_type(&cond_val)?;
        let cond_bool = self.append_val_to_bool(cond_val, cond_ty)?;

        // 根据条件结果，分支到循环体或循环出口。
        self.terminate_block(ssa::Control::Branch {
            cond: cond_bool,
            then_block: body_block,
            then_args: ssa::Values::new(),
            else_block: exit_block,
            else_args: ssa::Values::new(),
        });

        // 5. 构建循环体 (body_block)。
        self.switch_to_block(body_block);
        self.build_stmt(body_ref)?; // build_stmt 会为赋值生成 store 指令

        // 6. 如果循环体没有被 `break` 或 `return` 终止，则在末尾添加跳回循环头的指令。
        if self.cur_block.is_some() {
            self.terminate_block(ssa::Control::Jump {
                target: header_block,
                args: ssa::Values::new(),
            });
        }

        // 7. 弹出循环上下文，并将当前块切换到出口块，以便继续生成后续代码。
        self.loop_stack.pop();
        self.switch_to_block(exit_block);

        Ok(())
    }

    // --- IR 构建与转换辅助函数 ---

    /// 新增：辅助函数，追加一个 GEP (GetElementPtr) 指令。
    /// 这个函数在 `initialize_large_array` 中被用来计算循环中的指针地址。
    fn append_gep(&mut self, base: ssa::Value, path: Vec<ssa::GepStep>) -> CEResult<ssa::Value> {
        // 对于像 `ptr<i32>` 这样的扁平指针进行索引，结果指针的类型不变。
        // 一个更复杂的实现需要沿着路径遍历类型结构来推断结果类型。
        // 但对于当前的循环优化场景，这个实现是正确且足够的。
        let result_ptr_ty = self.get_value_type(&base)?;
        let gep_inst = ssa::Instruction::GetElemPtr {
            ty: result_ptr_ty,
            base,
            path,
        };
        Ok(ssa::Value::InstValue(self.append_inst(gep_inst)))
    }
    /// 辅助函数：追加一个 bitcast 指令。
    fn append_bitcast(&mut self, val: ssa::Value, to_ty: TypeRef) -> CEResult<ssa::Value> {
        let bitcast_inst = ssa::Instruction::Op {
            ty: to_ty,
            op: ssa::Op::Bitcast,
            vals: ssa::Values::from(vec![val]),
        };
        let inst_ref = self.append_inst(bitcast_inst);
        Ok(ssa::Value::InstValue(inst_ref))
    }

    fn build_binary_expr(
        &mut self,
        lhs_ref: ast::ExprRef,
        op: ast::BinOp,
        rhs_ref: ast::ExprRef,
    ) -> CEResult<ssa::Value> {
        if op == ast::BinOp::And || op == ast::BinOp::Or {
            return self.build_short_circuit_expr(lhs_ref, op, rhs_ref);
        }

        let mut lhs_val = self.build_expr(lhs_ref)?;
        let mut rhs_val = self.build_expr(rhs_ref)?;
        let mut lhs_ty = self.get_value_type(&lhs_val)?;
        let mut rhs_ty = self.get_value_type(&rhs_val)?;

        if lhs_ty != rhs_ty {
            let is_lhs_float = self.ssa_ctx.types[lhs_ty].is_float();
            let is_rhs_float = self.ssa_ctx.types[rhs_ty].is_float();
            // --- 关键 1: 将 Bool 视为可提升的整数类型 ---
            let is_lhs_int_like =
                self.ssa_ctx.types[lhs_ty].is_integer() || lhs_ty == self.ssa_ctx.bool_ty;
            let is_rhs_int_like =
                self.ssa_ctx.types[rhs_ty].is_integer() || rhs_ty == self.ssa_ctx.bool_ty;

            if is_lhs_float && is_rhs_int_like {
                rhs_val = self.append_type_cast(rhs_val, rhs_ty, lhs_ty)?;
                rhs_ty = lhs_ty;
            } else if is_lhs_int_like && is_rhs_float {
                lhs_val = self.append_type_cast(lhs_val, lhs_ty, rhs_ty)?;
                lhs_ty = rhs_ty;
            }
        }

        let final_op;
        let result_ty;
        let on_float = self.ssa_ctx.types[lhs_ty].is_float();

        if op.is_comparison() {
            final_op = if on_float {
                self.convert_bin_op_to_float(op)?
            } else {
                self.convert_bin_op_to_int(op)?
            };
            result_ty = self.ssa_ctx.bool_ty;
        } else {
            final_op = if on_float {
                self.convert_bin_op_to_float(op)?
            } else {
                self.convert_bin_op_to_int(op)?
            };
            result_ty = lhs_ty;
        }

        let inst = ssa::Instruction::Op {
            ty: result_ty,
            op: final_op,
            vals: ssa::Values::from(vec![lhs_val, rhs_val]),
        };
        let inst_ref = self.append_inst(inst);
        Ok(ssa::Value::InstValue(inst_ref))
    }

    fn build_short_circuit_expr(
        &mut self,
        lhs_ref: ast::ExprRef,
        op: ast::BinOp,
        rhs_ref: ast::ExprRef,
    ) -> CEResult<ssa::Value> {
        let bool_ty = self.ssa_ctx.bool_ty;
        let true_val = ssa::Value::Bool(true);
        let false_val = ssa::Value::Bool(false);

        let rhs_block = self.create_block();
        let merge_block = self.create_block();
        self.ssa_ctx
            .blocks
            .get_mut(merge_block)
            .unwrap()
            .as_basic_mut()
            .unwrap()
            .params
            .push(bool_ty);

        let lhs_val = self.build_expr(lhs_ref)?;
        let lhs_ty = self.get_value_type(&lhs_val)?;
        let lhs_bool = self.append_val_to_bool(lhs_val, lhs_ty)?;

        match op {
            ast::BinOp::And => {
                let term = ssa::Control::Branch {
                    cond: lhs_bool,
                    then_block: rhs_block,
                    then_args: ssa::Values::new(),
                    else_block: merge_block,
                    // ：为 false 分支提供参数，实现短路
                    else_args: ssa::Values::from(vec![false_val.clone()]),
                };
                self.terminate_block(term);
            }
            ast::BinOp::Or => {
                let term = ssa::Control::Branch {
                    cond: lhs_bool,
                    then_block: merge_block,
                    // ：为 true 分支提供参数，实现短路
                    then_args: ssa::Values::from(vec![true_val.clone()]),
                    else_block: rhs_block,
                    else_args: ssa::Values::new(),
                };
                self.terminate_block(term);
            }
            _ => unreachable!("build_short_circuit_expr should only be called for And/Or"),
        }

        self.switch_to_block(rhs_block);
        let rhs_val = self.build_expr(rhs_ref)?;
        let rhs_ty = self.get_value_type(&rhs_val)?;
        let rhs_bool = self.append_val_to_bool(rhs_val, rhs_ty)?;
        self.terminate_block(ssa::Control::Jump {
            target: merge_block,
            args: ssa::Values::from(vec![rhs_bool]),
        });

        self.switch_to_block(merge_block);
        // 表达式的结果是合并块的第一个参数（Phi 节点）
        Ok(ssa::Value::BlockParam(merge_block, 0))
    }

    fn append_val_to_bool(&mut self, val: ssa::Value, val_ty: TypeRef) -> CEResult<ssa::Value> {
        if val_ty == self.ssa_ctx.bool_ty {
            return Ok(val);
        }

        let is_float = self.ssa_ctx.types[val_ty].is_float();
        let is_int = self.ssa_ctx.types[val_ty].is_integer();

        let zero = if is_float {
            ssa::Value::Float32(0.0)
        } else if is_int {
            ssa::Value::Int32(0)
        } else {
            return Err(CompilerError::ssa_gen_error(format!(
                "无法将类型 {:?} 转换为布尔值",
                self.ssa_ctx.types[val_ty]
            )));
        };

        let op = if is_float { ssa::Op::NeF } else { ssa::Op::NeI };

        let inst = ssa::Instruction::Op {
            ty: self.ssa_ctx.bool_ty,
            op,
            vals: ssa::Values::from(vec![val, zero]),
        };
        let inst_ref = self.append_inst(inst);
        Ok(ssa::Value::InstValue(inst_ref))
    }

    fn append_type_cast(
        &mut self,
        val: ssa::Value,
        from_ty: TypeRef,
        to_ty: TypeRef,
    ) -> CEResult<ssa::Value> {
        // --- 关键 2: 确保 Bool -> Float 的转换也能生成 I2D ---
        let from_is_int_like =
            self.ssa_ctx.types[from_ty].is_integer() || from_ty == self.ssa_ctx.bool_ty;
        let to_is_int = self.ssa_ctx.types[to_ty].is_integer();
        let from_is_float = self.ssa_ctx.types[from_ty].is_float();
        let to_is_float = self.ssa_ctx.types[to_ty].is_float();
        let op = if from_is_int_like && to_is_float {
            ssa::Op::I2D
        } else if from_is_float && to_is_int {
            ssa::Op::D2I(ssa::RoundMode::RoundTowardZero)
        } else {
            return Ok(val);
        };
        let inst = ssa::Instruction::Op {
            ty: to_ty,
            op,
            vals: ssa::Values::from(vec![val]),
        };
        let inst_ref = self.append_inst(inst);
        Ok(ssa::Value::InstValue(inst_ref))
    }

    fn get_value_type(&self, val: &ssa::Value) -> CEResult<TypeRef> {
        match val {
            ssa::Value::Int32(_) => Ok(self.ssa_ctx.int32_ty),
            ssa::Value::Float32(_) => Ok(self.ssa_ctx.f32_ty),
            ssa::Value::Bool(_) => Ok(self.ssa_ctx.bool_ty),
            ssa::Value::Unit => Ok(self.ssa_ctx.unit_ty),
            ssa::Value::InstValue(inst_ref) => {
                let inst = &self.get_current_function().instructions[*inst_ref];
                inst.result_type().ok_or_else(|| {
                    CompilerError::ssa_gen_error(format!("指令 {:?} 不产生值", inst))
                })
            }
            ssa::Value::FnParam(_, param_idx) => {
                let func_ty = self.get_current_function().ty;
                let (params, _) = self.ssa_ctx.types[func_ty].as_function().unwrap();
                Ok(params[*param_idx])
            }
            // ：param_idx 现在直接是 usize，不再是 Ref 类型。
            ssa::Value::BlockParam(block_ref, param_idx) => {
                let block = self.ssa_ctx.blocks[*block_ref].as_basic().unwrap();
                Ok(block.params[*param_idx])
            }
            _ => Err(CompilerError::ssa_gen_error(format!(
                "无法确定值的类型: {:?}",
                val
            ))),
        }
    }

    fn create_block(&mut self) -> BlockRef {
        // FIX: 在全局上下文中创建块以保证 ID 唯一
        let block_data = ssa::BasicBlock {
            id: BlockRef::default(), // 临时 ID
            params: Vec::new(),
            inst: Vec::new(),
            term: None,
        };

        // 1. 在全局 ssa_ctx.blocks 中插入，获取唯一 block_ref
        let block_ref = self
            .ssa_ctx
            .blocks
            .insert(ssa::Block::BasicBlock(block_data));

        // 2. 回填正确的 ID
        if let Some(block) = self.ssa_ctx.blocks.get_mut(block_ref) {
            if let Some(bb) = block.as_basic_mut() {
                bb.id = block_ref;
            }
        }

        // 3. 将新块的引用注册到当前函数
        self.get_current_function_mut().block_list.push(block_ref);
        // 4. 仍然更新 block_owner，因为它对于快速查找很有用
        self.ssa_ctx.block_owner.insert(block_ref, self.func_ref);

        block_ref
    }

    fn switch_to_block(&mut self, block_ref: BlockRef) {
        self.cur_block = Some(block_ref);
    }

    fn terminate_block(&mut self, term: ssa::Control) {
        if let Some(block_ref) = self.cur_block {
            // FIX: 从全局 ssa_ctx.blocks 获取块
            self.ssa_ctx
                .blocks
                .get_mut(block_ref)
                .unwrap()
                .as_basic_mut()
                .unwrap()
                .term = Some(term);
            self.cur_block = None;
        }
    }

    fn append_inst(&mut self, inst: ssa::Instruction) -> InstRef {
        let inst_ref = self.get_current_function_mut().instructions.insert(inst);

        if let Some(block_ref) = self.cur_block {
            self.ssa_ctx
                .blocks
                .get_mut(block_ref)
                .unwrap()
                .as_basic_mut()
                .unwrap()
                .inst
                .push(inst_ref);
        } else {
            panic!("不能在没有当前块的情况下追加指令");
        }
        inst_ref
    }

    fn append_alloc(&mut self, alloc_ty: TypeRef, _name: &str) -> InstRef {
        let mem_ref = self.ssa_ctx.mem_regions.insert(ssa::MemRegion {
            id: MemRef::default(),
            space: ssa::AddressSpace::Stack,
            layout: ssa::Layout {},
            attrs: ssa::MemAttrs::empty(),
        });
        let result_ptr_ty = self.ssa_ctx.get_pointer_type(alloc_ty);
        let alloc_inst = ssa::Instruction::Alloc {
            ty: result_ptr_ty,
            mem: mem_ref,
            fills: ssa::Fill::Undef,
        };
        self.append_inst(alloc_inst)
    }

    fn append_load(&mut self, ptr: ssa::Value, ty: TypeRef) -> ssa::Value {
        println!(
            "[INFO] append_load: Loading type {:?} from ptr {:?}",
            self.ssa_ctx.types[ty], ptr
        );
        let load_inst = ssa::Instruction::Load { ty, ptr };
        let inst_ref = self.append_inst(load_inst);
        ssa::Value::InstValue(inst_ref)
    }

    fn append_store(&mut self, ptr: ssa::Value, val: ssa::Value) {
        /*    println!(
            "[INFO] append_store: Storing value {:?} to ptr {:?}",
            val, ptr
        ); */
        let store_inst = ssa::Instruction::Store {
            ty: self.ssa_ctx.unit_ty,
            ptr,
            val,
        };
        self.append_inst(store_inst);
    }

    fn convert_ast_type(&mut self, ast_ty: &ast::Type) -> CEResult<TypeRef> {
        let mut current_ty = match ast_ty.base {
            ast::BaseType::Int => self.ssa_ctx.int32_ty,
            ast::BaseType::Float => self.ssa_ctx.f32_ty,
            ast::BaseType::Void => self.ssa_ctx.unit_ty,
        };

        // 此处的 const_eval 可以访问 FunctionBuilder 的局部符号表
        let const_eval = super::const_eval::ConstEvaluator::new(self.ast_ctx, &self.symbol_table);

        for dim_expr_opt in ast_ty.dimensions.iter().rev() {
            let dim_size = if let Some(dim_expr_ref) = dim_expr_opt {
                // 使用可以访问局部符号的 ConstEvaluator 求值
                let value = const_eval.eval(*dim_expr_ref)?;
                if let ssa::Value::Int32(val) = value {
                    if val < 0 {
                        return Err(CompilerError::ssa_gen_error("数组维度不能为负".to_string()));
                    }
                    val as u32
                } else {
                    return Err(CompilerError::ssa_gen_error(
                        "数组维度必须是常量整数".to_string(),
                    ));
                }
            } else {
                // 只有在 build_decl 中推断大小失败时才会到这里，这应该是一个错误
                return Err(CompilerError::ssa_gen_error(
                    "在类型转换时遇到了未指定大小的数组维度".to_string(),
                ));
            };

            let array_type_data = ssa::TypeData::Aggregate(ssa::AggType {
                kind: ssa::AggKind::Array(ssa::ArrayLen::Const(dim_size)),
                fields: vec![current_ty],
            });
            current_ty = self.ssa_ctx.types.insert(array_type_data);
        }

        Ok(current_ty)
    }

    fn convert_bin_op_to_int(&self, op: ast::BinOp) -> CEResult<ssa::Op> {
        Ok(match op {
            ast::BinOp::Add => ssa::Op::AddI,
            ast::BinOp::Sub => ssa::Op::SubI,
            ast::BinOp::Mul => ssa::Op::MulI,
            ast::BinOp::Div => ssa::Op::DivI,
            ast::BinOp::Mod => ssa::Op::RemI,
            ast::BinOp::Eq => ssa::Op::EqI,
            ast::BinOp::Ne => ssa::Op::NeI,
            ast::BinOp::Lt => ssa::Op::LtI,
            ast::BinOp::Le => ssa::Op::LeI,
            ast::BinOp::Gt => ssa::Op::GtI,
            ast::BinOp::Ge => ssa::Op::GeI,
            ast::BinOp::And => ssa::Op::LogAnd,
            ast::BinOp::Or => ssa::Op::LogOr,
        })
    }

    fn convert_bin_op_to_float(&self, op: ast::BinOp) -> CEResult<ssa::Op> {
        Ok(match op {
            ast::BinOp::Add => ssa::Op::AddF,
            ast::BinOp::Sub => ssa::Op::SubF,
            ast::BinOp::Mul => ssa::Op::MulF,
            ast::BinOp::Div => ssa::Op::DivF,
            ast::BinOp::Mod => ssa::Op::RemF,
            ast::BinOp::Eq => ssa::Op::EqF,
            ast::BinOp::Ne => ssa::Op::NeF,
            ast::BinOp::Lt => ssa::Op::LtF,
            ast::BinOp::Le => ssa::Op::LeF,
            ast::BinOp::Gt => ssa::Op::GtF,
            ast::BinOp::Ge => ssa::Op::GeF,
            ast::BinOp::And | ast::BinOp::Or => {
                return Err(CompilerError::ssa_gen_error(format!(
                    "逻辑运算符 {:?} 不应直接转换为浮点运算",
                    op
                )));
            }
        })
    }
}
