//! 内存访问分析模块
//! 用于在 AST 转换为 SSA 之前，分析每个函数对全局变量的读写行为

use crate::parser::ast::*;
use crate::parser::ast_impl::AstVisitor;
use std::collections::{HashMap, HashSet};

/// 内存访问分析器
/// 分析每个函数对全局变量和数组参数的读写行为
pub struct MemoryAccessAnalyzer<'a> {
    /// AST 上下文
    ctx: &'a AstContext,
    /// 当前分析的函数名
    current_func: Option<String>,
    /// 函数名到其读写全局变量名称集合的映射
    func_reads: HashMap<String, HashSet<String>>,
    func_writes: HashMap<String, HashSet<String>>,
    /// 全局变量名称集合
    global_names: HashSet<String>,
    /// 当前函数的数组参数名称集合
    current_array_params: HashSet<String>,
    /// 函数名到其修改的数组参数索引集合的映射
    func_modified_params: HashMap<String, HashSet<usize>>,
    /// 当前是否在左值上下文中（用于区分读写）
    in_lvalue_context: bool,
}

impl<'a> MemoryAccessAnalyzer<'a> {
    /// 创建新的分析器
    pub fn new(ctx: &'a AstContext) -> Self {
        Self {
            ctx,
            current_func: None,
            func_reads: HashMap::new(),
            func_writes: HashMap::new(),
            global_names: HashSet::new(),
            current_array_params: HashSet::new(),
            func_modified_params: HashMap::new(),
            in_lvalue_context: false,
        }
    }

    /// 分析整个 AST，收集所有函数的内存访问信息
    pub fn analyze(
        &mut self,
        comp_unit_ref: CompUnitRef,
    ) -> (
        HashMap<String, HashSet<String>>, // 全局读
        HashMap<String, HashSet<String>>, // 全局写
        HashMap<String, HashSet<usize>>,  // 修改的参数索引
    ) {
        // 使用 visitor 模式遍历 AST
        self.visit_comp_unit(self.ctx, comp_unit_ref);

        (
            self.func_reads.clone(),
            self.func_writes.clone(),
            self.func_modified_params.clone(),
        )
    }

    /// 记录对全局变量或数组参数的访问
    fn record_access(&mut self, name: &str, is_write: bool) {
        if let Some(func_name) = &self.current_func {
            // 检查是否是全局变量
            if self.global_names.contains(name) {
                if is_write {
                    self.func_writes
                        .get_mut(func_name)
                        .unwrap()
                        .insert(name.to_string());
                } else {
                    self.func_reads
                        .get_mut(func_name)
                        .unwrap()
                        .insert(name.to_string());
                }
            }
            // 检查是否是数组参数
            else if self.current_array_params.contains(name) && is_write {
                // 需要找到参数的索引
                if let Some(comp_unit_ref) = self.ctx.comp_units.keys().next() {
                    if let Some(comp_unit) = self.ctx.get_comp_unit(comp_unit_ref) {
                        for &decl_ref in &comp_unit.items {
                            if let Some(decl) = self.ctx.get_decl(decl_ref) {
                                if let DeclKind::Function(func_decl) = &decl.kind {
                                    if func_decl.name == *func_name {
                                        for (idx, param) in func_decl.params.iter().enumerate() {
                                            if param.name == name {
                                                self.func_modified_params
                                                    .get_mut(func_name)
                                                    .unwrap()
                                                    .insert(idx);
                                                break;
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

impl<'a> AstVisitor for MemoryAccessAnalyzer<'a> {
    fn visit_comp_unit(&mut self, ctx: &AstContext, comp_unit_ref: CompUnitRef) {
        if let Some(comp_unit) = ctx.get_comp_unit(comp_unit_ref) {
            // 首先收集所有全局变量
            for &decl_ref in &comp_unit.items {
                if let Some(decl) = ctx.get_decl(decl_ref) {
                    match &decl.kind {
                        DeclKind::Var(var_decl) => {
                            // 在函数外定义的是全局变量
                            for item in &var_decl.items {
                                self.global_names.insert(item.name.clone());
                            }
                        }
                        DeclKind::Const(const_decl) => {
                            // 全局常量
                            for item in &const_decl.items {
                                self.global_names.insert(item.name.clone());
                            }
                        }
                        DeclKind::Function(func_decl) => {
                            // 分析函数
                            if let Some(body) = &func_decl.body {
                                self.current_func = Some(func_decl.name.clone());
                                self.func_reads
                                    .insert(func_decl.name.clone(), HashSet::new());
                                self.func_writes
                                    .insert(func_decl.name.clone(), HashSet::new());
                                self.func_modified_params
                                    .insert(func_decl.name.clone(), HashSet::new());

                                // 收集数组参数
                                self.current_array_params.clear();
                                for (_idx, param) in func_decl.params.iter().enumerate() {
                                    if !param.ty.dimensions.is_empty() {
                                        self.current_array_params.insert(param.name.clone());
                                    }
                                }

                                self.visit_stmt(ctx, *body);
                            }
                        }
                    }
                }
            }
        }
    }

    fn visit_stmt(&mut self, ctx: &AstContext, stmt_ref: StmtRef) {
        if let Some(stmt) = ctx.get_stmt(stmt_ref) {
            match &stmt.kind {
                StmtKind::Assign { lval, rval } => {
                    // 右值是读取
                    self.visit_expr(ctx, *rval);
                    // 左值是写入
                    self.in_lvalue_context = true;
                    self.visit_expr(ctx, *lval);
                    self.in_lvalue_context = false;
                }
                _ => self.walk_stmt(ctx, stmt_ref),
            }
        }
    }

    fn visit_expr(&mut self, ctx: &AstContext, expr_ref: ExprRef) {
        if let Some(expr) = ctx.get_expr(expr_ref) {
            match &expr.kind {
                ExprKind::Ident(name) => {
                    // 记录对全局变量或数组参数的访问
                    self.record_access(name, self.in_lvalue_context);
                }
                ExprKind::Index { array, index } => {
                    // 索引表达式始终是读取
                    let saved_context = self.in_lvalue_context;
                    self.in_lvalue_context = false;
                    self.visit_expr(ctx, *index);
                    self.in_lvalue_context = saved_context;
                    // 数组部分继承当前上下文
                    self.visit_expr(ctx, *array);
                }
                _ => self.walk_expr(ctx, expr_ref),
            }
        }
    }
}
