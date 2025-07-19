use super::symbol_table::{Symbol, SymbolKind, SymbolTable};
use crate::{
    parser::ast,
    prelude::*,
    ssa::ir::{self as ssa, Instruction},
};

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

            // 修复：将传入的参数值存储到其栈分配中。
            // 这是 mem2reg 正确工作的前提。
            // 修复：直接使用 prelude 导入的 FnParamRef，而不是通过私有的 ssa:: 路径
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
                .get_current_function()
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
                self.get_current_function_mut()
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

    fn build_stmt(&mut self, stmt_ref: ast::StmtRef) -> CEResult<()> {
        let stmt = self.ast_ctx.get_stmt(stmt_ref).unwrap().clone();
        match stmt.kind {
            ast::StmtKind::Decl(decl_ref) => self.build_decl(decl_ref)?,
            ast::StmtKind::Expr(expr_ref) => {
                self.build_expr(expr_ref)?;
            }
            ast::StmtKind::Assign { lval, rval } => {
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

    fn build_decl(&mut self, decl_ref: ast::DeclRef) -> CEResult<()> {
        let decl = self.ast_ctx.get_decl(decl_ref).unwrap().clone();
        match decl.kind {
            ast::DeclKind::Var(var_decl) => {
                for item in &var_decl.items {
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

                    if let Some(init_expr_ref) = item.init {
                        let init_expr = self.ast_ctx.get_expr(init_expr_ref).unwrap();
                        if let ast::ExprKind::InitList(init_list) = &init_expr.kind {
                            self.build_array_init(alloc_ptr.clone(), var_ty_ref, init_list)?;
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
                        decayed_ptr: None, // 新增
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
                    let const_val = self.build_expr(item.init)?;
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
                        decayed_ptr: None, // 新增
                    };
                    self.symbol_table.define(symbol);
                }
            }
            ast::DeclKind::Function(_) => {}
        }
        Ok(())
    }

    fn build_array_init(
        &mut self,
        array_base_ptr: ssa::Value,
        array_ty: TypeRef,
        init_list: &[ast::ExprRef],
    ) -> CEResult<()> {
        if init_list.is_empty() {
            return Ok(());
        }

        let array_ty_data = self.ssa_ctx.types[array_ty].as_aggregate().ok_or_else(|| {
            CompilerError::ssa_gen_error("初始化列表只能用于数组类型".to_string())
        })?;
        let elem_ty = array_ty_data.fields[0];
        let elem_ptr_ty = self.ssa_ctx.get_pointer_type(elem_ty);

        let base_ptr_for_gep = if self.get_value_type(&array_base_ptr)? == elem_ptr_ty {
            array_base_ptr
        } else {
            let bitcast_inst = ssa::Instruction::Op {
                ty: elem_ptr_ty,
                op: ssa::Op::Bitcast,
                vals: ssa::Values::from(vec![array_base_ptr]),
            };
            let inst_ref = self.append_inst(bitcast_inst);
            ssa::Value::InstValue(inst_ref)
        };

        for (i, &init_val_ref) in init_list.iter().enumerate() {
            let index_val = ssa::Value::Int32(i as i32);
            let elem_size = self.ssa_ctx.get_type_size(elem_ty);
            let path = vec![ssa::GepStep::Index {
                scale: elem_size,
                idx: index_val,
            }];
            let gep_inst = ssa::Instruction::GetElemPtr {
                ty: elem_ptr_ty,
                base: base_ptr_for_gep.clone(),
                path,
            };
            let elem_ptr = ssa::Value::InstValue(self.append_inst(gep_inst));

            let mut init_val = self.build_expr(init_val_ref)?;
            let init_val_ty = self.get_value_type(&init_val)?;
            if init_val_ty != elem_ty {
                init_val = self.append_type_cast(init_val, init_val_ty, elem_ty)?;
            }

            self.append_store(elem_ptr, init_val);
        }

        Ok(())
    }

    fn build_expr(&mut self, expr_ref: ast::ExprRef) -> CEResult<ssa::Value> {
        let expr = self.ast_ctx.get_expr(expr_ref).unwrap().clone();
        match expr.kind {
            ast::ExprKind::Int(val) => Ok(ssa::Value::Int32(val)),
            ast::ExprKind::Float(val) => Ok(ssa::Value::Float32(val)),
            ast::ExprKind::Ident(name) => {
                // 修复：最终修复版本，严格分离不可变读取和可变写入，以解决借用冲突。

                self.symbol_table.increment_use_count(&name);

                // --- 阶段 1: 不可变地查找符号，处理所有可以立即返回的情况 ---
                // 这个作用域只进行只读操作和提前返回。
                {
                    let symbol = self.symbol_table.lookup(&name).ok_or_else(|| {
                        CompilerError::ssa_gen_error(format!("未找到标识符 '{}'", name))
                    })?;

                    match symbol.kind {
                        SymbolKind::LocalVar => {
                            let stored_ty = self.ssa_ctx.get_pointee_type(symbol.ty)?;
                            if self.ssa_ctx.types[stored_ty].is_aggregate() {
                                // 局部数组：检查缓存。
                                if let Some(decayed) = &symbol.decayed_ptr {
                                    return Ok(decayed.clone()); // 缓存命中，直接返回。
                                }
                                // 缓存未命中，将由阶段 2 处理。
                            } else {
                                // 局部标量：加载并返回。
                                return Ok(self.append_load(symbol.value.clone(), stored_ty));
                            }
                        }
                        SymbolKind::GlobalVar => {
                            // 全局变量：需要生成指令，将由阶段 2 处理。
                        }
                        SymbolKind::Const | SymbolKind::Function => {
                            // 常量和函数：直接返回值。
                            return Ok(symbol.value.clone());
                        }
                    }
                } // `symbol` 的不可变借用在此处结束。

                // --- 阶段 2: 处理需要生成指令的情况 (全局变量 和 局部数组缓存未命中) ---
                // 此处已没有对 self.symbol_table 的长时借用，可以安全地调用 &mut self 的方法。

                // 我们需要再次查找符号，但这次借用是短暂的。
                let symbol = self.symbol_table.lookup(&name).unwrap();
                match symbol.kind {
                    SymbolKind::LocalVar => {
                        // 从 `symbol` 提取所需信息，以便尽快结束其不可变借用。
                        let alloc_ptr = symbol.value.clone();
                        let symbol_ty = symbol.ty;

                        // 现在 `symbol` 的借用已结束，可以安全地对 `self.symbol_table` 进行可变借用。
                        self.symbol_table.mark_address_taken(&name);

                        // 此处必然是局部数组的缓存未命中情况。
                        // 使用之前提取的信息。
                        let pointee_ty = self.ssa_ctx.get_pointee_type(symbol_ty)?;

                        let elem_ty = self.ssa_ctx.types[pointee_ty]
                            .as_aggregate()
                            .unwrap()
                            .fields[0];
                        let elem_ptr_ty = self.ssa_ctx.get_pointer_type(elem_ty);
                        let result_ptr = self.append_bitcast(alloc_ptr, elem_ptr_ty)?;

                        // 更新缓存
                        self.symbol_table.lookup_mut(&name).unwrap().decayed_ptr =
                            Some(result_ptr.clone());

                        Ok(result_ptr)
                    }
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
                // 1. 获取元素的地址（左值）。
                let ptr_val = self.build_lval(expr_ref)?;
                let ptr_ty = self.get_value_type(&ptr_val)?;
                let pointee_ty = self.ssa_ctx.get_pointee_type(ptr_ty)?;

                // 2. 如果元素本身是数组（例如 `a[i]` from `int a[M][N]`），
                //    那么它的值是一个指向其第一个元素的指针（退化）。
                if self.ssa_ctx.types[pointee_ty].is_aggregate() {
                    let elem_ty = self.ssa_ctx.types[pointee_ty]
                        .as_aggregate()
                        .unwrap()
                        .fields[0];
                    let result_ptr_ty = self.ssa_ctx.get_pointer_type(elem_ty);
                    self.append_bitcast(ptr_val, result_ptr_ty)
                } else {
                    // 否则，它是一个标量，加载它。
                    Ok(self.append_load(ptr_val, pointee_ty))
                }
            }
            ast::ExprKind::Paren(inner_ref) => self.build_expr(inner_ref),
            ast::ExprKind::InitList(_) => Err(CompilerError::ssa_gen_error(
                "初始化列表不能作为独立表达式使用".to_string(),
            )),
        }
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
        match expr.kind {
            ast::ExprKind::Ident(name) => {
                let (symbol_kind, symbol_value, symbol_ty) = {
                    let symbol = self.symbol_table.lookup(&name).ok_or_else(|| {
                        CompilerError::ssa_gen_error(format!("未找到标识符 '{}'", name))
                    })?;
                    if !symbol.is_mutable {
                        return Err(CompilerError::ssa_gen_error(format!(
                            "不能对不可变符号 '{}' 赋值",
                            name
                        )));
                    }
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
                // 在处理索引之前，我们必须标记基数组的地址已被获取。
                // 我们需要检查 `array` 表达式是否是一个简单的标识符。
                let array_expr = self.ast_ctx.get_expr(array).unwrap();
                if let ast::ExprKind::Ident(array_name) = &array_expr.kind {
                    self.symbol_table.mark_address_taken(array_name);
                }

                // `array` 是一个表达式，其计算结果应该是一个指针。
                // 经过上面的修改，`build_expr(array)` 现在总是返回一个退化后的指针，类型为 `ptr<T>`。
                let base_ptr = self.build_expr(array)?;
                let index_val = self.build_expr(index)?;

                let base_ptr_ty = self.get_value_type(&base_ptr)?;
                // `pointee_type` 现在就是我们要索引的元素类型 `T`。
                let elem_ty = self.ssa_ctx.get_pointee_type(base_ptr_ty)?;
                let elem_size = self.ssa_ctx.get_type_size(elem_ty);

                let path = vec![ssa::GepStep::Index {
                    scale: elem_size,
                    idx: index_val,
                }];

                // GEP 指令现在非常直接：基于 `ptr<T>` 进行索引。
                let gep_inst = ssa::Instruction::GetElemPtr {
                    ty: base_ptr_ty, // 结果类型与基指针类型相同, ptr<T>
                    base: base_ptr,
                    path,
                };
                let inst_ref = self.append_inst(gep_inst);
                Ok(ssa::Value::InstValue(inst_ref))
            }
            _ => Err(CompilerError::ssa_gen_error("表达式不是一个有效的左值")),
        }
    }

    // --- 控制流构建 ---

    fn build_if_stmt(
        &mut self,
        cond_ref: ast::ExprRef,
        then_ref: ast::StmtRef,
        else_opt: Option<ast::StmtRef>,
    ) -> CEResult<()> {
        let then_block = self.create_block();
        let else_block = self.create_block();
        let merge_block = self.create_block();
        let cond_val = self.build_expr(cond_ref)?;
        let branch_term = ssa::Control::Branch {
            cond: cond_val,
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

    fn build_while_stmt(&mut self, cond_ref: ast::ExprRef, body_ref: ast::StmtRef) -> CEResult<()> {
        let header_block = self.create_block();
        let body_block = self.create_block();
        let exit_block = self.create_block();
        self.terminate_block(ssa::Control::Jump {
            target: header_block,
            args: ssa::Values::new(),
        });
        self.loop_stack.push(LoopContext {
            header_block,
            exit_block,
        });
        self.switch_to_block(header_block);
        let cond_val = self.build_expr(cond_ref)?;
        let branch_term = ssa::Control::Branch {
            cond: cond_val,
            then_block: body_block,
            then_args: ssa::Values::new(),
            else_block: exit_block,
            else_args: ssa::Values::new(),
        };
        self.terminate_block(branch_term);
        self.switch_to_block(body_block);
        self.build_stmt(body_ref)?;
        if self.cur_block.is_some() {
            self.terminate_block(ssa::Control::Jump {
                target: header_block,
                args: ssa::Values::new(),
            });
        }
        self.loop_stack.pop();
        self.switch_to_block(exit_block);
        Ok(())
    }

    // --- IR 构建与转换辅助函数 ---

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

            if is_lhs_float && self.ssa_ctx.types[rhs_ty].is_integer() {
                rhs_val = self.append_type_cast(rhs_val, rhs_ty, lhs_ty)?;
                rhs_ty = lhs_ty;
            } else if self.ssa_ctx.types[lhs_ty].is_integer() && is_rhs_float {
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
        self.get_current_function_mut()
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
                    else_args: ssa::Values::from(vec![false_val]),
                };
                self.terminate_block(term);
            }
            ast::BinOp::Or => {
                let term = ssa::Control::Branch {
                    cond: lhs_bool,
                    then_block: merge_block,
                    then_args: ssa::Values::from(vec![true_val]),
                    else_block: rhs_block,
                    else_args: ssa::Values::new(),
                };
                self.terminate_block(term);
            }
            _ => unreachable!(),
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
        let block_param_ref = {
            let mut temp_map: RefMap<BlockParamRef, ()> = RefMap::with_key();
            temp_map.insert(());
            temp_map.keys().next().unwrap()
        };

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
        let from_is_int = self.ssa_ctx.types[from_ty].is_integer();
        let to_is_int = self.ssa_ctx.types[to_ty].is_integer();
        let from_is_float = self.ssa_ctx.types[from_ty].is_float();
        let to_is_float = self.ssa_ctx.types[to_ty].is_float();
        let op = if from_is_int && to_is_float {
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
            // 修复：param_idx 现在直接是 usize，不再是 Ref 类型。
            ssa::Value::BlockParam(block_ref, param_idx) => {
                let block = self.get_current_function().blocks[*block_ref]
                    .as_basic()
                    .unwrap();
                Ok(block.params[*param_idx])
            }
            _ => Err(CompilerError::ssa_gen_error(format!(
                "无法确定值的类型: {:?}",
                val
            ))),
        }
    }

    fn create_block(&mut self) -> BlockRef {
        let block_data = ssa::BasicBlock {
            id: BlockRef::default(),
            params: Vec::new(),
            inst: Vec::new(),
            term: None,
        };
        let block_ref = self
            .get_current_function_mut()
            .blocks
            .insert(ssa::Block::BasicBlock(block_data));
        self.get_current_function_mut()
            .blocks
            .get_mut(block_ref)
            .unwrap()
            .as_basic_mut()
            .unwrap()
            .id = block_ref;
        block_ref
    }

    fn switch_to_block(&mut self, block_ref: BlockRef) {
        self.cur_block = Some(block_ref);
    }

    fn terminate_block(&mut self, term: ssa::Control) {
        if let Some(block_ref) = self.cur_block {
            self.get_current_function_mut()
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
            self.get_current_function_mut()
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
        let load_inst = ssa::Instruction::Load { ty, ptr };
        let inst_ref = self.append_inst(load_inst);
        ssa::Value::InstValue(inst_ref)
    }

    fn append_store(&mut self, ptr: ssa::Value, val: ssa::Value) {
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
