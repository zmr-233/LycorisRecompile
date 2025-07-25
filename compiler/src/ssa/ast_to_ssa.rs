//! AST 到 SSA IR 的转换
//!
//! 这个模块负责将解析器生成的 AST 转换为 SSA 形式的中间表示

use super::builder::SSABuilder;
use super::ir::*;
use crate::parser::ast::{self, AstContext};
use crate::parser::ast_impl::AstVisitor;
use crate::prelude::*;
use std::collections::{HashMap, HashSet};

/// AST 到 SSA 的转换器
pub struct AstToSsa {
    /// SSA 构建器
    builder: SSABuilder,
    /// 变量名映射
    var_names: RefMap<VarName, String>,
    /// 变量类型映射 - 跟踪每个变量的类型
    var_types: HashMap<VarName, Type>,
    /// 当前函数
    current_func: Option<Func>,
    /// 当前块
    current_block: Option<Block>,
    /// 循环上下文 - (continue_target, break_target)
    loop_stack: Vec<(Block, Block)>,
    /// 函数名到函数引用的映射
    func_map: HashMap<String, Func>,
    /// 全局变量名到全局引用的映射
    global_map: HashMap<String, Global>,
}

/// 执行 AST 到 SSA 的转换
pub fn convert_ast_to_ssa(
    ctx: &AstContext,
    ast_root: ast::CompUnitRef,
    module_name: String,
) -> Module {
    let mut converter = AstToSsa::new(module_name);
    converter.convert(ctx, ast_root)
}

impl AstToSsa {
    /// 获取模块引用（供 runtime.rs 使用）
    pub(super) fn module(&self) -> &Module {
        &self.builder.module
    }

    /// 获取模块可变引用（供 runtime.rs 使用）
    pub(super) fn module_mut(&mut self) -> &mut Module {
        &mut self.builder.module
    }

    /// 添加函数到映射（供 runtime.rs 使用）
    pub(super) fn add_func_mapping(&mut self, name: String, func: Func) {
        self.func_map.insert(name, func);
    }

    /// 创建新的转换器
    pub fn new(module_name: String) -> Self {
        let module = Module::new(module_name);
        Self {
            builder: SSABuilder::new(module),
            var_names: RefMap::new(),
            var_types: HashMap::new(),
            current_func: None,
            current_block: None,
            loop_stack: Vec::new(),
            func_map: HashMap::new(),
            global_map: HashMap::new(),
        }
    }

    /// 转换 AST 到 SSA
    pub fn convert(mut self, ctx: &AstContext, ast_root: ast::CompUnitRef) -> Module {
        // 第一遍：收集全局声明（函数、变量、常量）
        self.collect_globals(ctx, ast_root);

        // 执行内存访问分析
        let mut memory_analyzer = super::memory_analysis::MemoryAccessAnalyzer::new(ctx);
        let (func_reads, func_writes, func_modified_params) = memory_analyzer.analyze(ast_root);

        // 更新函数的读写信息和签名
        for (func_name, read_names) in func_reads {
            if let Some(&func_ref) = self.func_map.get(&func_name) {
                if let Some(func_node) = self.builder.module.pool.functions.get_mut(func_ref) {
                    // 将全局变量名称转换为 Global引用
                    for name in read_names {
                        if let Some(&global) = self.global_map.get(&name) {
                            func_node.reads.insert(global);
                        }
                    }
                }
            }
        }

        // 令牌类型
        let token_ty = self.builder.module.token_ty();

        for (func_name, write_names) in func_writes {
            if let Some(&func_ref) = self.func_map.get(&func_name) {
                // 将全局变量名称转换为 Global引用
                let mut writes_set = HashSet::new();
                for name in write_names {
                    if let Some(&global) = self.global_map.get(&name) {
                        writes_set.insert(global);
                    }
                }

                // 更新函数节点
                if let Some(func_node) = self.builder.module.pool.functions.get_mut(func_ref) {
                    // 更新函数签名，为每个写入的全局变量添加令牌返回值
                    for _ in &writes_set {
                        func_node.signature.returns.push(token_ty);
                    }

                    func_node.writes = writes_set;
                }
            }
        }

        // 更新函数签名，为被修改的数组参数添加令牌返回值
        for (func_name, modified_param_indices) in func_modified_params {
            if let Some(&func_ref) = self.func_map.get(&func_name) {
                if let Some(func_node) = self.builder.module.pool.functions.get_mut(func_ref) {
                    // 为每个被修改的数组参数添加令牌返回值
                    for _ in &modified_param_indices {
                        func_node.signature.returns.push(token_ty);
                    }
                    // 记录哪些参数被修改了
                    func_node.modified_params = modified_param_indices;
                }
            }
        }

        // 第二遍：访问编译单元，构建SSA
        self.visit_comp_unit(ctx, ast_root);

        // 密封所有块
        self.builder.seal_all_blocks();

        // 设置入口函数
        if let Some(&main_func) = self.func_map.get("main") {
            self.builder.module.entry = Some(main_func);
        }

        // 返回构建的模块
        // 由于 SSABuilder 实现了 Drop，我们需要手动提取
        std::mem::replace(&mut self.builder.module, Module::new("empty".to_string()))
    }

    /// 第一遍遍历：收集全局声明
    fn collect_globals(&mut self, ctx: &AstContext, comp_unit_ref: ast::CompUnitRef) {
        // 首先注册所有运行时函数
        self.register_runtime_functions();
        if let Some(comp_unit) = ctx.comp_units.get(comp_unit_ref) {
            for &decl_ref in &comp_unit.items {
                if let Some(decl) = ctx.decls.get(decl_ref) {
                    match &decl.kind {
                        ast::DeclKind::Function(func_decl) => {
                            // 创建函数签名
                            let mut params = Vec::new();
                            for param in &func_decl.params {
                                let ty = if param.ty.dimensions.is_empty() {
                                    self.get_type(&param.ty)
                                } else {
                                    self.get_array_type(&param.ty)
                                };

                                if !param.ty.dimensions.is_empty() {
                                    // 数组参数需要指针和令牌
                                    params.push(ty);
                                    params.push(self.builder.module.token_ty());
                                } else {
                                    params.push(ty);
                                }
                            }

                            let ret_ty = self.get_type(&ast::TypeNode {
                                base: func_decl.return_type,
                                dimensions: vec![],
                            });
                            let returns = if func_decl.return_type == ast::BaseType::Void {
                                vec![]
                            } else {
                                vec![ret_ty]
                            };

                            let signature = FunctionSignature { params, returns };

                            // 创建函数节点
                            let func_node = FuncNode {
                                name: func_decl.name.clone(),
                                signature,
                                entry: Block::default(),
                                span: None,
                                is_external: func_decl.body.is_none(),
                                reads: HashSet::new(),
                                writes: HashSet::new(),
                                modified_params: HashSet::new(),
                                next_index: 0,
                            };

                            let func = self.builder.module.pool.functions.insert(func_node);
                            self.func_map.insert(func_decl.name.clone(), func);

                            // 如果是外部函数，记录使用
                            if func_decl.body.is_none() {
                                self.builder
                                    .module
                                    .used_extfuncs
                                    .insert(func_decl.name.clone());
                            }
                        }
                        ast::DeclKind::Const(const_decl) => {
                            // 全局常量在第二遍处理
                        }
                        ast::DeclKind::Var(var_decl) => {
                            // 全局变量在第二遍处理
                        }
                    }
                }
            }
        }
    }

    /// 获取或创建变量名
    fn get_or_create_var(&mut self, name: &str) -> VarName {
        // 使用 RefMap 的双向查找功能 find() 方法
        if let Some(var) = self.var_names.find(&name.to_string()) {
            var
        } else {
            // 使用 intern 而不是 insert，因为 intern 会重用已存在的值
            self.var_names.intern(&name.to_string())
        }
    }

    /// 创建新的基本块
    fn create_block(&mut self) -> Block {
        let func = self.current_func.expect("在函数外创建块");
        self.builder.create_block(func)
    }

    /// 设置当前块并完成前一个块
    fn set_current_block(&mut self, block: Block) {
        if let Some(prev_block) = self.current_block {
            self.builder.finish_block(prev_block);
        }
        self.current_block = Some(block);
    }

    /// 添加指令到当前块
    fn add_inst(&mut self, inst: Instruction) -> Inst {
        let block = self.current_block.expect("没有当前块");
        self.builder.add_inst(block, inst)
    }

    /// 定义变量
    fn def_var(&mut self, var: VarName, val: ValueToken) {
        let block = self.current_block.expect("没有当前块");
        self.builder.def_var(var, val, block);
    }

    /// 使用变量
    fn use_var(&mut self, var: VarName, ty: Type) -> ValueToken {
        let block = self.current_block.expect("没有当前块");
        self.builder.use_var(block, var, ty)
    }

    /// 获取类型
    fn get_type(&mut self, ty: &ast::TypeNode) -> Type {
        match ty.base {
            ast::BaseType::Int => self.builder.module.int32_t,
            ast::BaseType::Float => self.builder.module.float32_t,
            ast::BaseType::Void => self.builder.module.unit_t,
        }
    }

    /// 获取数组类型
    fn get_array_type(&mut self, elem_ty: &ast::TypeNode) -> Type {
        let elem = self.get_type(elem_ty);
        let dims: Vec<Option<u32>> = elem_ty
            .dimensions
            .iter()
            .map(|&d| d.map(|v| v as u32))
            .collect();
        let dims_ref = self.builder.module.pool.type_dims.intern(&dims);
        self.builder.module.arptr_ty(elem, dims_ref)
    }

    /// 检查当前块是否有终结指令
    fn has_terminator(&self) -> bool {
        if let Some(block) = self.current_block {
            let block_data = &self.builder.module.pool.blocks[block];
            if let Some(&last_inst) = block_data.insts.last() {
                matches!(
                    self.builder.module.pool.insts[last_inst],
                    Instruction::Jump { .. }
                        | Instruction::Branch { .. }
                        | Instruction::Return { .. }
                        | Instruction::Unreachable
                )
            } else {
                false
            }
        } else {
            false
        }
    }
}

impl AstVisitor<()> for AstToSsa {
    fn visit_comp_unit(&mut self, ctx: &AstContext, comp_unit_ref: ast::CompUnitRef) -> () {
        if let Some(comp_unit) = ctx.comp_units.get(comp_unit_ref) {
            for &decl_ref in &comp_unit.items {
                self.visit_decl(ctx, decl_ref);
            }
        }
    }

    fn visit_decl(&mut self, ctx: &AstContext, decl_ref: ast::DeclRef) -> () {
        if let Some(decl) = ctx.decls.get(decl_ref) {
            match &decl.kind {
                ast::DeclKind::Function(func_decl) => {
                    self.handle_func_decl(func_decl, ctx);
                }
                ast::DeclKind::Const(const_decl) => {
                    self.handle_const_decl(const_decl, ctx);
                }
                ast::DeclKind::Var(var_decl) => {
                    self.handle_var_decl(var_decl, ctx);
                }
            }
        }
    }

    fn visit_stmt(&mut self, ctx: &AstContext, stmt_ref: ast::StmtRef) -> () {
        if let Some(stmt) = ctx.stmts.get(stmt_ref) {
            match &stmt.kind {
                ast::StmtKind::Block(block) => {
                    for &item in &block.stmts {
                        self.visit_stmt(ctx, item);
                    }
                }
                ast::StmtKind::Assign { lval, rval } => {
                    let rval_value = self.handle_expr(ctx, *rval);
                    self.handle_assign_expr(ctx, *lval, rval_value);
                }
                ast::StmtKind::Expr(expr_ref) => {
                    self.visit_expr(ctx, *expr_ref);
                }
                ast::StmtKind::If {
                    cond,
                    then_stmt,
                    else_stmt,
                } => {
                    let cond_val = self.handle_expr(ctx, *cond).0;

                    let then_block = self.create_block();
                    let else_block = else_stmt.as_ref().map(|_| self.create_block());
                    let merge_block = self.create_block();

                    // 条件分支
                    // 使用 insert 而不是 intern，确保每个指令有独立的参数向量
                    let empty_args = self.builder.module.pool.value_vecs.insert(vec![]);
                    let branch = self.add_inst(Instruction::Branch {
                        cond: cond_val,
                        then_target: then_block,
                        then_args: empty_args,
                        else_target: else_block.unwrap_or(merge_block),
                        else_args: empty_args,
                    });

                    // 声明前驱
                    self.builder.declare_block_pred(then_block, branch);
                    if let Some(else_blk) = else_block {
                        self.builder.declare_block_pred(else_blk, branch);
                    } else {
                        self.builder.declare_block_pred(merge_block, branch);
                    }

                    // then_block 只有一个前驱，可以立即密封
                    self.builder.seal_block(then_block);

                    // else_block（如果有）也只有一个前驱，可以立即密封
                    if let Some(else_blk) = else_block {
                        self.builder.seal_block(else_blk);
                    }

                    // Then 分支
                    self.set_current_block(then_block);
                    self.visit_stmt(ctx, *then_stmt);
                    if !self.has_terminator() {
                        // 使用 insert 创建独立的参数向量
                        let empty_args = self.builder.module.pool.value_vecs.insert(vec![]);
                        let jump = self.add_inst(Instruction::Jump {
                            target: merge_block,
                            args: empty_args,
                        });
                        self.builder.declare_block_pred(merge_block, jump);
                    }

                    // Else 分支
                    if let Some((else_blk, else_stmt)) = else_block.zip(else_stmt.as_ref()) {
                        self.set_current_block(else_blk);
                        self.visit_stmt(ctx, *else_stmt);
                        if !self.has_terminator() {
                            // 使用 insert 创建独立的参数向量
                            let empty_args = self.builder.module.pool.value_vecs.insert(vec![]);
                            let jump = self.add_inst(Instruction::Jump {
                                target: merge_block,
                                args: empty_args,
                            });
                            self.builder.declare_block_pred(merge_block, jump);
                        }
                    }

                    // 密封 merge 块，此时它的所有前驱都已知
                    // 根据 Braun 算法，当一个块的所有前驱都已添加时，应立即密封
                    self.builder.seal_block(merge_block);

                    self.set_current_block(merge_block);
                }
                ast::StmtKind::While { cond, body } => {
                    let cond_block = self.create_block();
                    let body_block = self.create_block();
                    let exit_block = self.create_block();

                    // 跳转到条件块
                    // 使用 insert 创建独立的参数向量
                    let empty_args = self.builder.module.pool.value_vecs.insert(vec![]);
                    let jump_cond = self.add_inst(Instruction::Jump {
                        target: cond_block,
                        args: empty_args,
                    });
                    self.builder.declare_block_pred(cond_block, jump_cond);

                    // 条件块
                    self.set_current_block(cond_block);
                    let cond_val = self.handle_expr(ctx, *cond).0;
                    // 使用 insert 创建独立的参数向量
                    let empty_args = self.builder.module.pool.value_vecs.insert(vec![]);
                    let branch = self.add_inst(Instruction::Branch {
                        cond: cond_val,
                        then_target: body_block,
                        then_args: empty_args,
                        else_target: exit_block,
                        else_args: empty_args,
                    });
                    self.builder.declare_block_pred(body_block, branch);
                    self.builder.declare_block_pred(exit_block, branch);

                    // body_block 只有一个前驱，可以立即密封
                    self.builder.seal_block(body_block);
                    // exit_block 不能立即密封，因为可能有 break 语句

                    // 循环体
                    self.loop_stack.push((cond_block, exit_block));
                    self.set_current_block(body_block);
                    self.visit_stmt(ctx, *body);
                    if !self.has_terminator() {
                        // 使用 insert 创建独立的参数向量
                        let empty_args = self.builder.module.pool.value_vecs.insert(vec![]);
                        let jump_back = self.add_inst(Instruction::Jump {
                            target: cond_block,
                            args: empty_args,
                        });
                        self.builder.declare_block_pred(cond_block, jump_back);
                    }
                    self.loop_stack.pop();

                    // 现在所有到条件块的前驱都已添加，可以密封它
                    self.builder.seal_block(cond_block);

                    // exit_block 不能在这里密封，因为可能还有 break 语句
                    // 它会在函数结束时被密封

                    self.set_current_block(exit_block);
                }
                ast::StmtKind::Break => {
                    let break_target = self.loop_stack.last().expect("在循环外使用 break").1;
                    // 使用 insert 创建独立的参数向量
                    let empty_args = self.builder.module.pool.value_vecs.insert(vec![]);
                    let jump = self.add_inst(Instruction::Jump {
                        target: break_target,
                        args: empty_args,
                    });
                    self.builder.declare_block_pred(break_target, jump);
                }
                ast::StmtKind::Continue => {
                    let continue_target = self.loop_stack.last().expect("在循环外使用 continue").0;
                    // 使用 insert 创建独立的参数向量
                    let empty_args = self.builder.module.pool.value_vecs.insert(vec![]);
                    let jump = self.add_inst(Instruction::Jump {
                        target: continue_target,
                        args: empty_args,
                    });
                    self.builder.declare_block_pred(continue_target, jump);
                }
                ast::StmtKind::Return(expr_opt) => {
                    let mut returns = if let Some(expr_ref) = expr_opt {
                        let ret_val = self.handle_expr(ctx, *expr_ref).0;
                        vec![ret_val]
                    } else {
                        vec![]
                    };

                    // 添加被修改的数组参数的令牌
                    if let Some(func) = self.current_func {
                        // 获取函数定义以找到参数名称
                        let func_name = self.builder.module.pool.functions[func].name.clone();

                        // 查找 AST 中的函数定义以获取参数名称
                        let mut param_names = Vec::new();
                        for comp_unit_ref in ctx.comp_units.keys() {
                            if let Some(comp_unit) = ctx.get_comp_unit(comp_unit_ref) {
                                for &decl_ref in &comp_unit.items {
                                    if let Some(decl) = ctx.get_decl(decl_ref) {
                                        if let ast::DeclKind::Function(func_decl) = &decl.kind {
                                            if func_decl.name == func_name {
                                                for param in &func_decl.params {
                                                    param_names.push(param.name.clone());
                                                }
                                                break;
                                            }
                                        }
                                    }
                                }
                            }
                        }

                        // 先收集需要的数据，避免借用冲突
                        let modified_params_and_writes = {
                            let func_data = &self.builder.module.pool.functions[func];
                            let mut modified_params: Vec<_> =
                                func_data.modified_params.iter().cloned().collect();
                            modified_params.sort();

                            let writes_list: Vec<_> = func_data
                                .writes
                                .iter()
                                .map(|&global| {
                                    let global_node = &self.builder.module.pool.globals[global];
                                    global_node.name.clone()
                                })
                                .collect();

                            (modified_params, writes_list)
                        };

                        let (modified_params, writes_list) = modified_params_and_writes;

                        // 对于每个被修改的参数，获取其当前令牌值
                        for param_idx in modified_params {
                            if param_idx < param_names.len() {
                                let param_name = &param_names[param_idx];
                                let param_var = self.get_or_create_var(param_name);
                                if let Some(&ty) = self.var_types.get(&param_var) {
                                    if let TypeNode::ArrayPtr { .. } =
                                        self.builder.module.get_ty(ty)
                                    {
                                        // 获取当前的令牌值
                                        let (_, token) = self.use_var(param_var, ty);
                                        if let Some(token_val) = token {
                                            returns.push(token_val);
                                        }
                                    }
                                }
                            }
                        }

                        // 添加被修改的全局变量的令牌

                        let token_ty = self.builder.module.token_ty();
                        for global_name in writes_list {
                            let token_var_name = format!("{}_token", global_name);
                            let token_var = self.get_or_create_var(&token_var_name);
                            if self.var_types.contains_key(&token_var) {
                                let token_val = self.use_var(token_var, token_ty).0;
                                returns.push(token_val);
                            }
                        }
                    }

                    let returns_ref = self.builder.module.pool.value_vecs.intern(&returns);
                    self.add_inst(Instruction::Return {
                        returns: returns_ref,
                    });
                }
                ast::StmtKind::Empty => {}
                ast::StmtKind::Decl(decl_ref) => {
                    self.visit_decl(ctx, *decl_ref);
                }
            }
        }
    }

    fn visit_expr(&mut self, ctx: &AstContext, expr_ref: ast::ExprRef) -> () {
        // Trait 要求返回 ()，我们在内部使用 handle_expr
        self.handle_expr(ctx, expr_ref);
    }
}

impl AstToSsa {
    /// 处理表达式并返回值
    fn handle_expr(&mut self, ctx: &AstContext, expr_ref: ast::ExprRef) -> ValueToken {
        if let Some(expr) = ctx.exprs.get(expr_ref) {
            match &expr.kind {
                ast::ExprKind::Int(i) => {
                    let v = Value::int32_val(self.builder.module.int32_t, *i);
                    (v, None)
                }
                ast::ExprKind::Float(f) => {
                    let v = Value::float32_val(self.builder.module.float32_t, *f);
                    (v, None)
                }
                ast::ExprKind::Ident(name) => {
                    // 首先检查是否是全局变量
                    if let Some(&global_ref) = self.global_map.get(name) {
                        let global = &self.builder.module.pool.globals[global_ref];
                        let dims_data = &self.builder.module.pool.type_dims[global.dims];

                        if dims_data.len() == 1 && dims_data[0] == Some(1) {
                            // 全局标量 - 使用 GlobalScalarGet
                            let ptr_ty = self.builder.module.arptr_ty(global.ty, global.dims);

                            // 使用令牌变量
                            let token_var_name = format!("{}_token", name);
                            let token_var = self.get_or_create_var(&token_var_name);
                            let token_ty = self.builder.module.token_ty();

                            // 如果还没有记录类型，添加它
                            if !self.var_types.contains_key(&token_var) {
                                self.var_types.insert(token_var, token_ty);
                            }

                            // 总是通过 use_var 获取令牌值
                            let token_val = self.use_var(token_var, token_ty).0;

                            let get_inst = self.add_inst(Instruction::GlobalScalarGet {
                                global: Value::GlobalSymbol {
                                    ty: ptr_ty,
                                    sym: global_ref,
                                },
                                token: token_val,
                            });
                            let results = self.builder.inst_results(get_inst, 1);
                            (results[0], None)
                        } else {
                            // 全局数组 - 返回 GlobalSymbol 作为指针
                            let ptr_ty = self.builder.module.arptr_ty(global.ty, global.dims);
                            let ptr_val = Value::GlobalSymbol {
                                ty: ptr_ty,
                                sym: global_ref,
                            };

                            // 使用令牌变量
                            let token_var_name = format!("{}_token", name);
                            let token_var = self.get_or_create_var(&token_var_name);
                            let token_ty = self.builder.module.token_ty();

                            // 如果还没有记录类型，添加它
                            if !self.var_types.contains_key(&token_var) {
                                self.var_types.insert(token_var, token_ty);
                            }

                            // 总是通过 use_var 获取令牌值
                            // 这会让 Braun 算法正确处理未定义的情况
                            let token_val = self.use_var(token_var, token_ty).0;

                            (ptr_val, Some(token_val))
                        }
                    } else {
                        // 局部变量
                        let var = self.get_or_create_var(name);
                        // 从变量类型映射中获取类型
                        let ty = self
                            .var_types
                            .get(&var)
                            .copied()
                            .unwrap_or(self.builder.module.int32_t);
                        // use_var 返回的就是 (Value, Option<Value>)，对于数组会包含令牌
                        self.use_var(var, ty)
                    }
                }
                ast::ExprKind::Binary { .. } => {
                    // 使用迭代方法处理二元表达式，避免栈溢出
                    self.handle_binary_expr_iterative(ctx, expr_ref)
                }
                ast::ExprKind::Unary { op, expr } => {
                    let val = self.handle_expr(ctx, *expr).0;

                    let ssa_op = match op {
                        ast::UnaryOp::Plus => {
                            // 正号不改变值，直接返回原值
                            return (val, None);
                        }
                        ast::UnaryOp::Minus => UnaryOp::INeg,
                        ast::UnaryOp::Not => UnaryOp::Not,
                    };

                    let inst = self.add_inst(Instruction::Unary { op: ssa_op, val });
                    let results = self.builder.inst_results(inst, 1);
                    (results[0], None)
                }
                ast::ExprKind::Call { func, args } => {
                    // 处理函数调用
                    if let Some(&func_ref) = self.func_map.get(func) {
                        // 提前收集需要的信息，避免借用冲突
                        let return_count;
                        let writes_list: Vec<(Global, String)>;
                        let reads_set;
                        let modified_params_set;
                        {
                            let func_data = &self.builder.module.pool.functions[func_ref];
                            return_count = func_data.signature.returns.len();
                            writes_list = func_data
                                .writes
                                .iter()
                                .map(|&global| {
                                    let global_node = &self.builder.module.pool.globals[global];
                                    (global, global_node.name.clone())
                                })
                                .collect();
                            reads_set = func_data.reads.clone();
                            modified_params_set = func_data.modified_params.clone();
                        }

                        // 收集调用前所有全局变量的当前令牌
                        let token_ty = self.builder.module.token_ty();
                        let global_names: Vec<(Global, String)> = reads_set
                            .iter()
                            .chain(writes_list.iter().map(|(g, _)| g))
                            .map(|&global| {
                                let global_node = &self.builder.module.pool.globals[global];
                                (global, global_node.name.clone())
                            })
                            .collect();

                        for (_global, global_name) in global_names {
                            let var_name = self.get_or_create_var(&global_name);
                            // 通过 use_var 确保读写依赖
                            self.use_var(var_name, token_ty);
                        }

                        // 处理参数，记录数组参数的信息
                        let mut arg_vals = Vec::new();
                        let mut array_param_info = Vec::new(); // (参数索引, 值的变量名)

                        for (param_idx, arg) in args.iter().enumerate() {
                            let (val, token) = self.handle_expr(ctx, *arg);
                            arg_vals.push(val);
                            if let Some(tok) = token {
                                arg_vals.push(tok); // 数组参数需要传递令牌

                                // 记录数组参数信息，用于后续更新token
                                if let ast::ExprKind::Ident(name) =
                                    &ctx.exprs.get(*arg).unwrap().kind
                                {
                                    array_param_info.push((param_idx, name.clone()));
                                }
                            }
                        }

                        let args_ref = self.builder.module.pool.value_vecs.intern(&arg_vals);
                        let call_inst = self.add_inst(Instruction::Call {
                            func: func_ref,
                            args: args_ref,
                        });

                        // 获取所有返回值
                        let results = self.builder.inst_results(call_inst, return_count);

                        // 计算各部分返回值的位置
                        let has_original_return =
                            return_count > writes_list.len() + modified_params_set.len();
                        let original_return_count = if has_original_return { 1 } else { 0 };
                        let global_token_start = original_return_count + modified_params_set.len();

                        // 更新被修改的数组参数的令牌
                        let mut modified_params_sorted: Vec<_> =
                            modified_params_set.iter().cloned().collect();
                        modified_params_sorted.sort();

                        for (i, param_idx) in modified_params_sorted.iter().enumerate() {
                            let token_idx = original_return_count + i;
                            if token_idx < results.len() {
                                // 找到对应的参数信息
                                if let Some((_, param_name)) =
                                    array_param_info.iter().find(|(idx, _)| idx == param_idx)
                                {
                                    let var_name = self.get_or_create_var(param_name);
                                    // 获取数组变量的当前值（指针），只更新令牌部分
                                    if let Some(&ty) = self.var_types.get(&var_name) {
                                        let (current_ptr, _) = self.use_var(var_name, ty);
                                        self.def_var(
                                            var_name,
                                            (current_ptr, Some(results[token_idx])),
                                        );
                                    }
                                }
                            }
                        }

                        // 更新所有被写入的全局变量的令牌
                        for (i, (_global, global_name)) in writes_list.iter().enumerate() {
                            let token_idx = global_token_start + i;
                            if token_idx < results.len() {
                                // 更新令牌变量，而不是全局变量本身
                                let token_var_name = format!("{}_token", global_name);
                                let token_var = self.get_or_create_var(&token_var_name);
                                self.def_var(token_var, (results[token_idx], None));
                            }
                        }

                        // 返回函数的主要返回值
                        if original_return_count == 0 {
                            let zero = Value::int32_val(self.builder.module.int32_t, 0);
                            (zero, None)
                        } else {
                            (results[0], None)
                        }
                    } else {
                        // 未定义的函数，返回默认值
                        let zero = Value::int32_val(self.builder.module.int32_t, 0);
                        (zero, None)
                    }
                }
                ast::ExprKind::Index { array, index } => {
                    // 处理数组索引 - 需要收集所有索引（对于多维数组）
                    let mut indices = vec![];
                    let mut current_expr = expr_ref;
                    let mut base_array = None;

                    // 递归收集所有索引
                    loop {
                        if let Some(expr) = ctx.exprs.get(current_expr) {
                            if let ast::ExprKind::Index { array, index } = &expr.kind {
                                let (idx_val, _) = self.handle_expr(ctx, *index);
                                indices.push(idx_val);
                                current_expr = *array;
                            } else {
                                base_array = Some(current_expr);
                                break;
                            }
                        } else {
                            break;
                        }
                    }

                    // 反转索引顺序（因为我们是从外向内收集的）
                    indices.reverse();

                    if let Some(base) = base_array {
                        let (arr_ptr, arr_token) = self.handle_expr(ctx, base);

                        // 获取数组类型信息以判断是否完全索引
                        let arr_ty = arr_ptr.ty();
                        if let TypeNode::ArrayPtr { elem, dims } =
                            self.builder.module.get_ty(arr_ty)
                        {
                            let dims_data = &self.builder.module.pool.type_dims[*dims];
                            let num_dims = dims_data.len();

                            if indices.len() == num_dims {
                                // 完全索引访问，使用 ArrayGet
                                let indices_ref =
                                    self.builder.module.pool.value_vecs.intern(&indices);

                                // 如果没有令牌，说明可能是编译器错误
                                let token = arr_token.expect("数组访问缺少内存令牌");

                                let get_inst = self.add_inst(Instruction::ArrayGet {
                                    ptr: arr_ptr,
                                    indices: indices_ref,
                                    token,
                                });

                                let results = self.builder.inst_results(get_inst, 1);
                                (results[0], None)
                            } else if indices.len() < num_dims {
                                // 部分索引访问，使用 ArraySlice
                                let sdims_ref =
                                    self.builder.module.pool.value_vecs.intern(&indices);
                                let slice_inst = self.add_inst(Instruction::ArraySlice {
                                    ptr: arr_ptr,
                                    sdims: sdims_ref,
                                });

                                let results = self.builder.inst_results(slice_inst, 1);
                                // ArraySlice 返回的是新的数组指针，仍需要原始令牌
                                (results[0], arr_token)
                            } else {
                                // 索引过多，错误
                                panic!("数组索引维度过多");
                            }
                        } else {
                            // 不是数组指针类型
                            let zero = Value::int32_val(self.builder.module.int32_t, 0);
                            (zero, None)
                        }
                    } else {
                        // 没有找到基础数组
                        let zero = Value::int32_val(self.builder.module.int32_t, 0);
                        (zero, None)
                    }
                }
                ast::ExprKind::InitList(items) => {
                    // 初始化列表通常用于数组初始化
                    // 这里返回一个占位值，实际初始化在变量声明处处理
                    let zero = Value::int32_val(self.builder.module.int32_t, 0);
                    (zero, None)
                }
                ast::ExprKind::Paren(inner) => {
                    // 括号表达式直接返回内部表达式的值
                    self.handle_expr(ctx, *inner)
                }
            }
        } else {
            let zero = Value::int32_val(self.builder.module.int32_t, 0);
            (zero, None)
        }
    }

    /// 处理函数声明
    fn handle_func_decl(&mut self, func_decl: &ast::FuncDecl, ctx: &AstContext) {
        // 函数已经在第一遍遍历中创建，这里只处理函数体
        let func = *self
            .func_map
            .get(&func_decl.name)
            .expect("函数未在第一遍遍历中创建");

        // 如果是外部函数，没有函数体，直接返回
        if func_decl.body.is_none() {
            return;
        }

        // 收集参数信息
        let mut param_names = Vec::new();
        for param in &func_decl.params {
            let ty = if param.ty.dimensions.is_empty() {
                self.get_type(&param.ty)
            } else {
                self.get_array_type(&param.ty)
            };

            if !param.ty.dimensions.is_empty() {
                param_names.push((param.name.clone(), ty, true));
            } else {
                param_names.push((param.name.clone(), ty, false));
            }
        }

        let returns = if func_decl.return_type == ast::BaseType::Void {
            vec![]
        } else {
            vec![self.get_type(&ast::TypeNode {
                base: func_decl.return_type,
                dimensions: vec![],
            })]
        };

        self.current_func = Some(func);

        // 创建入口块
        let entry_block = self.create_block();
        self.builder.module.pool.functions[func].entry = entry_block;
        self.set_current_block(entry_block);

        // 入口块没有前驱，可以立即密封
        self.builder.seal_block(entry_block);

        // 添加参数
        let mut param_idx = 0;
        for (name, ty, is_array) in param_names {
            let var = self.get_or_create_var(&name);
            if is_array {
                let ptr_val = Value::FnParam {
                    ty,
                    func,
                    idx: param_idx,
                };
                let token_val = Value::FnParam {
                    ty: self.builder.module.token_ty(),
                    func,
                    idx: param_idx + 1,
                };
                self.def_var(var, (ptr_val, Some(token_val)));
                self.var_types.insert(var, ty);
                param_idx += 2;
            } else {
                let val = Value::FnParam {
                    ty,
                    func,
                    idx: param_idx,
                };
                self.def_var(var, (val, None));
                self.var_types.insert(var, ty);
                param_idx += 1;
            }
        }

        // 在入口块中为全局变量的令牌提供初始值
        // 这确保了 Braun 算法在后续块中能正确找到定义
        let token_ty = self.builder.module.token_ty();
        let globals: Vec<(String, Global)> = self
            .global_map
            .iter()
            .map(|(name, &global)| (name.clone(), global))
            .collect();

        for (global_name, global_ref) in globals {
            let token_var_name = format!("{}_token", global_name);
            let token_var = self.get_or_create_var(&token_var_name);

            // 记录类型
            if !self.var_types.contains_key(&token_var) {
                self.var_types.insert(token_var, token_ty);
            }

            // 在入口块定义初始令牌值
            let initial_token = Value::GlobalSymbol {
                ty: token_ty,
                sym: global_ref,
            };
            self.def_var(token_var, (initial_token, None));
        }

        // 访问函数体
        if let Some(body) = func_decl.body {
            self.visit_stmt(ctx, body);
        }

        // 添加默认返回
        if !self.has_terminator() {
            let empty_vec = vec![];
            if returns.is_empty() {
                let returns_ref = self.builder.module.pool.value_vecs.intern(&empty_vec);
                self.add_inst(Instruction::Return {
                    returns: returns_ref,
                });
            } else {
                // 返回默认值
                let zero = match returns[0] {
                    ty if ty == self.builder.module.int32_t => Value::int32_val(ty, 0),
                    ty if ty == self.builder.module.float32_t => Value::float32_val(ty, 0.0),
                    ty if ty == self.builder.module.bool_t => Value::bool_val(ty, false),
                    _ => Value::unit_val(returns[0]),
                };
                let returns_vec = vec![zero];
                let returns_ref = self.builder.module.pool.value_vecs.intern(&returns_vec);
                self.add_inst(Instruction::Return {
                    returns: returns_ref,
                });
            }
        }

        // 完成当前块
        if let Some(block) = self.current_block {
            self.builder.finish_block(block);
        }

        // 密封所有未密封的块
        // 这会处理那些由于可能的 break/continue 而延迟密封的块
        self.builder.seal_all_blocks();

        self.current_func = None;
        self.current_block = None;
    }

    /// 处理常量声明
    fn handle_const_decl(&mut self, const_decl: &ast::ConstDecl, ctx: &AstContext) {
        if self.current_func.is_none() {
            // 全局常量
            for item in &const_decl.items {
                let elem_ty = self.get_type(&item.ty);

                if item.ty.dimensions.is_empty() {
                    // 全局标量常量 - 视作 [1] 数组
                    let dims = vec![Some(1u32)];
                    let dims_ref = self.builder.module.pool.type_dims.intern(&dims);

                    // 计算常量值
                    if let Some(const_val) = self.eval_const_expr(ctx, item.init) {
                        let values = vec![const_val];
                        let vals_ref = self.builder.module.pool.value_vecs.intern(&values);
                        let init = ArrayInit::List { vals: vals_ref };

                        let global = GlobalNode {
                            name: item.name.clone(),
                            ty: elem_ty,
                            dims: dims_ref,
                            init,
                            is_const: true,
                            span: None,
                        };

                        let global_ref = self.builder.module.pool.globals.insert(global);
                        self.global_map.insert(item.name.clone(), global_ref);
                    }
                } else {
                    // 全局常量数组
                    let dims: Vec<Option<u32>> = item
                        .ty
                        .dimensions
                        .iter()
                        .map(|&d| d.map(|v| v as u32))
                        .collect();
                    let dims_ref = self.builder.module.pool.type_dims.intern(&dims);

                    let init = self.parse_array_init(ctx, item.init, &item.ty);

                    let global = GlobalNode {
                        name: item.name.clone(),
                        ty: elem_ty,
                        dims: dims_ref,
                        init,
                        is_const: true,
                        span: None,
                    };

                    let global_ref = self.builder.module.pool.globals.insert(global);
                    self.global_map.insert(item.name.clone(), global_ref);
                }
            }
        } else {
            // 局部常量 - 作为普通变量处理
            for item in &const_decl.items {
                let var = self.get_or_create_var(&item.name);
                let ty = if item.ty.dimensions.is_empty() {
                    self.get_type(&item.ty)
                } else {
                    self.get_array_type(&item.ty)
                };

                // 计算常量值
                let val = self.handle_expr(ctx, item.init);
                self.def_var(var, val);
                self.var_types.insert(var, ty);
            }
        }
    }

    /// 处理变量声明
    fn handle_var_decl(&mut self, var_decl: &ast::VarDecl, ctx: &AstContext) {
        if self.current_func.is_none() {
            // 全局变量
            for item in &var_decl.items {
                let elem_ty = self.get_type(&item.ty);

                if item.ty.dimensions.is_empty() {
                    // 全局标量变量 - 视作 [1] 数组
                    let dims = vec![Some(1u32)];
                    let dims_ref = self.builder.module.pool.type_dims.intern(&dims);

                    let init = if let Some(init_expr) = item.init {
                        if let Some(const_val) = self.eval_const_expr(ctx, init_expr) {
                            let values = vec![const_val];
                            let vals_ref = self.builder.module.pool.value_vecs.intern(&values);
                            ArrayInit::List { vals: vals_ref }
                        } else {
                            ArrayInit::Zero
                        }
                    } else {
                        ArrayInit::Zero
                    };

                    let global = GlobalNode {
                        name: item.name.clone(),
                        ty: elem_ty,
                        dims: dims_ref,
                        init,
                        is_const: false,
                        span: None,
                    };

                    let global_ref = self.builder.module.pool.globals.insert(global);
                    self.global_map.insert(item.name.clone(), global_ref);
                } else {
                    // 全局数组
                    let dims: Vec<Option<u32>> = item
                        .ty
                        .dimensions
                        .iter()
                        .map(|&d| d.map(|v| v as u32))
                        .collect();
                    let dims_ref = self.builder.module.pool.type_dims.intern(&dims);

                    let init = if let Some(init_expr) = item.init {
                        self.parse_array_init(ctx, init_expr, &item.ty)
                    } else {
                        ArrayInit::Zero
                    };

                    let global = GlobalNode {
                        name: item.name.clone(),
                        ty: elem_ty,
                        dims: dims_ref,
                        init,
                        is_const: false,
                        span: None,
                    };

                    let global_ref = self.builder.module.pool.globals.insert(global);
                    self.global_map.insert(item.name.clone(), global_ref);
                }
            }
        } else {
            // 局部变量
            for item in &var_decl.items {
                let var = self.get_or_create_var(&item.name);
                let ty = if item.ty.dimensions.is_empty() {
                    self.get_type(&item.ty)
                } else {
                    self.get_array_type(&item.ty)
                };
                self.var_types.insert(var, ty);

                if !item.ty.dimensions.is_empty() {
                    // 局部数组变量
                    let elem_ty = self.get_type(&item.ty);
                    let dims: Vec<Option<u32>> = item
                        .ty
                        .dimensions
                        .iter()
                        .map(|&d| d.map(|v| v as u32))
                        .collect();
                    let dims_ref = self.builder.module.pool.type_dims.intern(&dims);

                    let init = if let Some(init_expr) = item.init {
                        self.parse_array_init(ctx, init_expr, &item.ty)
                    } else {
                        ArrayInit::Undef
                    };

                    let alloc = self.add_inst(Instruction::ArrayAlloc {
                        elem: elem_ty,
                        dims: dims_ref,
                        is_const: false,
                        mem_loc: MemoryLocation::Stack,
                        init,
                    });

                    let results = self.builder.inst_results(alloc, 2);
                    self.def_var(var, (results[0], Some(results[1])));
                } else {
                    // 局部标量变量
                    let val = if let Some(init_expr) = item.init {
                        self.handle_expr(ctx, init_expr).0
                    } else {
                        // 默认初始化
                        match ty {
                            ty if ty == self.builder.module.int32_t => Value::int32_val(ty, 0),
                            ty if ty == self.builder.module.float32_t => {
                                Value::float32_val(ty, 0.0)
                            }
                            ty if ty == self.builder.module.bool_t => Value::bool_val(ty, false),
                            _ => Value::unit_val(ty),
                        }
                    };
                    self.def_var(var, (val, None));
                }
            }
        }
    }

    /// 处理赋值表达式
    fn handle_assign_expr(&mut self, ctx: &AstContext, lval_expr: ast::ExprRef, rval: ValueToken) {
        if let Some(expr) = ctx.exprs.get(lval_expr) {
            match &expr.kind {
                ast::ExprKind::Ident(name) => {
                    // 检查是否是全局变量
                    if let Some(&global_ref) = self.global_map.get(name) {
                        // 提取所需信息以避免借用冲突
                        let (global_ty_val, global_dims, is_scalar) = {
                            let global = &self.builder.module.pool.globals[global_ref];
                            let dims_data = &self.builder.module.pool.type_dims[global.dims];
                            let is_scalar = dims_data.len() == 1 && dims_data[0] == Some(1);
                            (global.ty, global.dims, is_scalar)
                        };

                        if is_scalar {
                            // 全局标量 - 使用 GlobalScalarSet
                            let (val, _) = rval;
                            let token_ty = self.builder.module.token_ty();

                            // 使用令牌变量
                            let token_var_name = format!("{}_token", name);
                            let token_var = self.get_or_create_var(&token_var_name);

                            // 如果还没有记录类型，添加它
                            if !self.var_types.contains_key(&token_var) {
                                self.var_types.insert(token_var, token_ty);
                            }

                            // 总是通过 use_var 获取令牌值
                            let token_val = self.use_var(token_var, token_ty).0;

                            let global_ty =
                                self.builder.module.arptr_ty(global_ty_val, global_dims);
                            let global_val = Value::GlobalSymbol {
                                ty: global_ty,
                                sym: global_ref,
                            };
                            let set_inst = self.add_inst(Instruction::GlobalScalarSet {
                                global: global_val,
                                value: val,
                                token: token_val,
                            });

                            // 获取新的令牌并更新令牌变量
                            let results = self.builder.inst_results(set_inst, 1);
                            let new_token = results[0];
                            self.def_var(token_var, (new_token, None));
                        } else {
                            // 全局数组不能直接赋值
                            panic!("不能对全局数组进行整体赋值");
                        }
                    } else {
                        // 局部变量
                        let var = self.get_or_create_var(name);
                        self.def_var(var, rval);
                    }
                }
                ast::ExprKind::Index { array, index } => {
                    // 处理数组赋值 - 需要收集所有索引（对于多维数组）
                    let mut indices = vec![];
                    let mut current_expr = lval_expr;
                    let mut base_array_expr = None;

                    // 递归收集所有索引
                    loop {
                        if let Some(expr) = ctx.exprs.get(current_expr) {
                            if let ast::ExprKind::Index { array, index } = &expr.kind {
                                let (idx_val, _) = self.handle_expr(ctx, *index);
                                indices.push(idx_val);
                                current_expr = *array;
                            } else {
                                base_array_expr = Some(current_expr);
                                break;
                            }
                        } else {
                            break;
                        }
                    }

                    // 反转索引顺序（因为我们是从外向内收集的）
                    indices.reverse();

                    if let Some(base_expr) = base_array_expr {
                        let (arr_ptr, arr_token) = self.handle_expr(ctx, base_expr);
                        let (rval_val, _) = rval;

                        // 获取令牌，如果没有说明是编译器错误
                        let token = arr_token.expect("数组赋值缺少内存令牌");

                        // 执行数组写入
                        let indices_ref = self.builder.module.pool.value_vecs.intern(&indices);
                        let put_inst = self.add_inst(Instruction::ArrayPut {
                            ptr: arr_ptr,
                            indices: indices_ref,
                            value: rval_val,
                            token,
                        });

                        // 获取新的令牌
                        let results = self.builder.inst_results(put_inst, 1);
                        let new_token = results[0];

                        // 更新数组的令牌
                        // 需要找到数组变量并更新其令牌
                        if let Some(expr) = ctx.exprs.get(base_expr) {
                            if let ast::ExprKind::Ident(arr_name) = &expr.kind {
                                // 检查是否是全局数组
                                if let Some(&global_ref) = self.global_map.get(arr_name) {
                                    // 对于全局数组，创建令牌变量来跟踪令牌变化
                                    let token_var_name = format!("{}_token", arr_name);
                                    let token_var = self.get_or_create_var(&token_var_name);
                                    self.def_var(token_var, (new_token, None));
                                } else {
                                    // 局部数组
                                    let arr_var = self.get_or_create_var(arr_name);
                                    self.def_var(arr_var, (arr_ptr, Some(new_token)));
                                }
                            }
                        }
                    }
                }
                _ => {
                    // 不是有效的左值
                    panic!("无效的左值表达式");
                }
            }
        }
    }

    /// 解析数组初始化
    fn parse_array_init(
        &mut self,
        ctx: &AstContext,
        init_expr: ast::ExprRef,
        array_ty: &ast::TypeNode,
    ) -> ArrayInit {
        // 计算数组总大小
        let dims: Vec<usize> = array_ty
            .dimensions
            .iter()
            .filter_map(|d| d.map(|v| v as usize))
            .collect();

        if dims.is_empty() {
            return ArrayInit::Zero;
        }

        let total_size: usize = dims.iter().product();
        if total_size == 0 {
            return ArrayInit::Zero;
        }

        // 收集初始化值
        let mut values = Vec::new();
        if let Some(expr) = ctx.exprs.get(init_expr) {
            match &expr.kind {
                ast::ExprKind::InitList(items) => {
                    if items.is_empty() {
                        // 空初始化列表 {} -> 全部零初始化
                        return ArrayInit::Zero;
                    }
                    // 处理多维数组初始化
                    self.parse_array_init_list(ctx, items, &dims, 0, &mut values);
                }
                _ => {
                    // 单个值初始化整个数组 -- 不应该发生
                    // 如果是全局变量，使用常量求值
                    let val = if self.current_func.is_none() {
                        self.eval_const_expr(ctx, init_expr)
                            .expect("全局数组初始化必须是常量表达式")
                    } else {
                        self.handle_expr(ctx, init_expr).0
                    };
                    values.push(val);
                }
            }
        }

        // 填充剩余的元素为零
        let elem_ty = self.get_type(array_ty);
        let zero_val = match elem_ty {
            ty if ty == self.builder.module.int32_t => Value::int32_val(ty, 0),
            ty if ty == self.builder.module.float32_t => Value::float32_val(ty, 0.0),
            ty if ty == self.builder.module.bool_t => Value::bool_val(ty, false),
            _ => Value::unit_val(elem_ty),
        };

        while values.len() < total_size {
            values.push(zero_val.clone());
        }

        // 截断多余的元素
        values.truncate(total_size);

        let values_ref = self.builder.module.pool.value_vecs.intern(&values);
        ArrayInit::List { vals: values_ref }
    }

    /// 解析多维数组初始化列表
    fn parse_array_init_list(
        &mut self,
        ctx: &AstContext,
        items: &[ast::ExprRef],
        dims: &[usize],
        dim_idx: usize,
        values: &mut Vec<Value>,
    ) {
        if dim_idx >= dims.len() {
            return;
        }

        // 计算当前维度每个元素占用的空间
        let elem_size = if dim_idx + 1 < dims.len() {
            dims[dim_idx + 1..].iter().product()
        } else {
            1
        };

        for &item in items {
            if let Some(expr) = ctx.exprs.get(item) {
                match &expr.kind {
                    ast::ExprKind::InitList(sub_items) => {
                        if dim_idx + 1 < dims.len() {
                            // 嵌套初始化列表，递归处理下一维度
                            let old_len = values.len();
                            self.parse_array_init_list(ctx, sub_items, dims, dim_idx + 1, values);
                            // 填充当前子数组剩余元素
                            let expected_len = old_len + elem_size;
                            while values.len() < expected_len {
                                // 使用默认的int32类型作为零值
                                values.push(Value::int32_val(self.builder.module.int32_t, 0));
                            }
                        } else {
                            // 最内层仍然是初始化列表，展开处理
                            for &sub_item in sub_items {
                                // 如果是全局变量，使用常量求值
                                let val = if self.current_func.is_none() {
                                    self.eval_const_expr(ctx, sub_item)
                                        .expect("全局数组初始化必须是常量表达式")
                                } else {
                                    self.handle_expr(ctx, sub_item).0
                                };
                                values.push(val);
                            }
                        }
                    }
                    _ => {
                        // 标量值
                        // 如果是全局变量，使用常量求值
                        let val = if self.current_func.is_none() {
                            self.eval_const_expr(ctx, item)
                                .expect("全局数组初始化必须是常量表达式")
                        } else {
                            self.handle_expr(ctx, item).0
                        };
                        values.push(val);
                    }
                }
            }
        }
    }

    /// 计算常量表达式的值
    fn eval_const_expr(&mut self, ctx: &AstContext, expr_ref: ast::ExprRef) -> Option<Value> {
        if let Some(expr) = ctx.exprs.get(expr_ref) {
            match &expr.kind {
                ast::ExprKind::Int(i) => Some(Value::int32_val(self.builder.module.int32_t, *i)),
                ast::ExprKind::Float(f) => {
                    Some(Value::float32_val(self.builder.module.float32_t, *f))
                }
                ast::ExprKind::Unary { op, expr } => {
                    let val = self.eval_const_expr(ctx, *expr)?;
                    match (op, val) {
                        (ast::UnaryOp::Plus, v) => Some(v),
                        (
                            ast::UnaryOp::Minus,
                            Value::Const {
                                ty,
                                c: ConstValue::Int32 { val },
                            },
                        ) => Some(Value::int32_val(ty, -val)),
                        (
                            ast::UnaryOp::Minus,
                            Value::Const {
                                ty,
                                c: ConstValue::Float32 { val },
                            },
                        ) => Some(Value::float32_val(ty, -val)),
                        (
                            ast::UnaryOp::Not,
                            Value::Const {
                                ty,
                                c: ConstValue::Int32 { val },
                            },
                        ) => Some(Value::bool_val(self.builder.module.bool_t, val == 0)),
                        _ => None,
                    }
                }
                ast::ExprKind::Binary { op, lhs, rhs } => {
                    let lhs_val = self.eval_const_expr(ctx, *lhs)?;
                    let rhs_val = self.eval_const_expr(ctx, *rhs)?;

                    match (lhs_val, rhs_val) {
                        (
                            Value::Const {
                                ty,
                                c: ConstValue::Int32 { val: l },
                            },
                            Value::Const {
                                c: ConstValue::Int32 { val: r },
                                ..
                            },
                        ) => {
                            let result = match op {
                                ast::BinOp::Add => Some(l + r),
                                ast::BinOp::Sub => Some(l - r),
                                ast::BinOp::Mul => Some(l * r),
                                ast::BinOp::Div if r != 0 => Some(l / r),
                                ast::BinOp::Mod if r != 0 => Some(l % r),
                                _ => None,
                            };
                            result.map(|v| Value::int32_val(ty, v))
                        }
                        (
                            Value::Const {
                                ty,
                                c: ConstValue::Float32 { val: l },
                            },
                            Value::Const {
                                c: ConstValue::Float32 { val: r },
                                ..
                            },
                        ) => {
                            let result = match op {
                                ast::BinOp::Add => Some(l + r),
                                ast::BinOp::Sub => Some(l - r),
                                ast::BinOp::Mul => Some(l * r),
                                ast::BinOp::Div if r != 0.0 => Some(l / r),
                                _ => None,
                            };
                            result.map(|v| Value::float32_val(ty, v))
                        }
                        _ => None,
                    }
                }
                ast::ExprKind::Paren(inner) => self.eval_const_expr(ctx, *inner),
                _ => None,
            }
        } else {
            None
        }
    }

    /// 迭代处理二元表达式，避免深度递归导致栈溢出
    fn handle_binary_expr_iterative(
        &mut self,
        ctx: &AstContext,
        expr_ref: ast::ExprRef,
    ) -> ValueToken {
        // 用于存储待处理的操作数和操作符的栈
        #[derive(Debug)]
        enum StackItem {
            Value(Value),
            Expr(ast::ExprRef),
            Op(Op),
        }

        let mut stack = Vec::new();
        let mut current_expr = expr_ref;

        // 第一阶段：将表达式树展平到栈中
        loop {
            if let Some(expr) = ctx.exprs.get(current_expr) {
                match &expr.kind {
                    ast::ExprKind::Binary { op, lhs, rhs } => {
                        // 将右操作数和操作符推入栈
                        stack.push(StackItem::Expr(*rhs));

                        let ssa_op = match op {
                            ast::BinOp::Add => Op::IAdd,
                            ast::BinOp::Sub => Op::ISub,
                            ast::BinOp::Mul => Op::IMul,
                            ast::BinOp::Div => Op::IDiv,
                            ast::BinOp::Mod => Op::IMod,
                            ast::BinOp::Lt => Op::Lt,
                            ast::BinOp::Le => Op::Le,
                            ast::BinOp::Gt => Op::Gt,
                            ast::BinOp::Ge => Op::Ge,
                            ast::BinOp::Eq => Op::Eq,
                            ast::BinOp::Ne => Op::Ne,
                            ast::BinOp::And => Op::And,
                            ast::BinOp::Or => Op::Or,
                        };
                        stack.push(StackItem::Op(ssa_op));

                        // 继续处理左操作数
                        current_expr = *lhs;
                    }
                    _ => {
                        // 非二元表达式，直接求值
                        let (val, _) = self.handle_expr(ctx, current_expr);
                        stack.push(StackItem::Value(val));
                        break;
                    }
                }
            } else {
                // 表达式不存在，返回默认值
                let zero = Value::int32_val(self.builder.module.int32_t, 0);
                return (zero, None);
            }
        }

        // 第二阶段：从栈中构建结果
        let mut result = None;

        while let Some(item) = stack.pop() {
            match item {
                StackItem::Value(val) => {
                    result = Some(val);
                }
                StackItem::Op(op) => {
                    if let Some(lhs_val) = result {
                        if let Some(StackItem::Expr(rhs_expr)) = stack.pop() {
                            // 计算右操作数
                            let (rhs_val, _) = self.handle_expr(ctx, rhs_expr);

                            // 执行二元运算
                            let inst = self.add_inst(Instruction::Binary {
                                op,
                                lhs: lhs_val,
                                rhs: rhs_val,
                            });
                            let results = self.builder.inst_results(inst, 1);
                            result = Some(results[0]);
                        }
                    }
                }
                StackItem::Expr(_) => {
                    // 不应该到达这里
                    unreachable!("Unexpected Expr in stack");
                }
            }
        }

        let final_result =
            result.unwrap_or_else(|| Value::int32_val(self.builder.module.int32_t, 0));

        (final_result, None)
    }
}
