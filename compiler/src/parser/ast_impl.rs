//! AST -- Visitor

use super::ast::*;
use crate::utils::refmap::{CompUnitRef, DeclRef, ExprRef, StmtRef};
use std::fmt::{self, Display, Formatter};

impl Display for Type {
    fn fmt(&self, f: &mut Formatter) -> fmt::Result {
        write!(f, "{}", self.base)?;
        for dim in &self.dimensions {
            match dim {
                Some(size) => write!(f, "[{}]", size)?,
                None => write!(f, "[]")?,
            }
        }
        Ok(())
    }
}

impl AstContext {
    /// 格式化表达式为字符串
    pub fn fmt_expr(&self, expr_ref: ExprRef) -> String {
        if let Some(expr) = self.get_expr(expr_ref) {
            self.fmt_expr_inner(expr)
        } else {
            "<invalid_expr>".to_string()
        }
    }

    fn fmt_expr_inner(&self, expr: &Expr) -> String {
        match &expr.kind {
            ExprKind::Int(n) => n.to_string(),
            ExprKind::Float(f) => f.to_string(),
            ExprKind::Ident(name) => name.clone(),
            ExprKind::Binary { lhs, op, rhs } => {
                format!("({} {} {})", self.fmt_expr(*lhs), op, self.fmt_expr(*rhs))
            }
            ExprKind::Unary { op, expr } => {
                format!("({}{})", op, self.fmt_expr(*expr))
            }
            ExprKind::Call { func, args } => {
                let args_str = args
                    .iter()
                    .map(|arg| self.fmt_expr(*arg))
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("{}({})", func, args_str)
            }
            ExprKind::Index { array, index } => {
                format!("{}[{}]", self.fmt_expr(*array), self.fmt_expr(*index))
            }
            ExprKind::InitList(exprs) => {
                let exprs_str = exprs
                    .iter()
                    .map(|e| self.fmt_expr(*e))
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("{{{}}}", exprs_str)
            }
            ExprKind::Paren(expr) => {
                format!("({})", self.fmt_expr(*expr))
            }
        }
    }

    /// 格式化语句为字符串  
    pub fn fmt_stmt(&self, stmt_ref: StmtRef, indent: usize) -> String {
        if let Some(stmt) = self.get_stmt(stmt_ref) {
            self.fmt_stmt_inner(stmt, indent)
        } else {
            format!("{}// <invalid_stmt>", "  ".repeat(indent))
        }
    }

    fn fmt_stmt_inner(&self, stmt: &Stmt, indent: usize) -> String {
        let ind = "  ".repeat(indent);
        match &stmt.kind {
            StmtKind::Empty => format!("{};", ind),
            StmtKind::Expr(expr) => {
                format!("{}{};", ind, self.fmt_expr(*expr))
            }
            StmtKind::Assign { lval, rval } => {
                format!(
                    "{}{} = {};",
                    ind,
                    self.fmt_expr(*lval),
                    self.fmt_expr(*rval)
                )
            }
            StmtKind::Block(block) => {
                let mut result = format!("{}{{", ind);
                for stmt_ref in &block.stmts {
                    result.push('\n');
                    result.push_str(&self.fmt_stmt(*stmt_ref, indent + 1));
                }
                result.push('\n');
                result.push_str(&format!("{}}}", ind));
                result
            }
            StmtKind::If {
                cond,
                then_stmt,
                else_stmt,
            } => {
                let mut result = format!("{}if ({}) ", ind, self.fmt_expr(*cond));
                result.push_str(&self.fmt_stmt(*then_stmt, indent));
                if let Some(else_ref) = else_stmt {
                    result.push_str(&format!("\n{}else ", ind));
                    result.push_str(&self.fmt_stmt(*else_ref, indent));
                }
                result
            }
            StmtKind::While { cond, body } => {
                format!(
                    "{}while ({}) {}",
                    ind,
                    self.fmt_expr(*cond),
                    self.fmt_stmt(*body, indent)
                )
            }
            StmtKind::Break => format!("{}break;", ind),
            StmtKind::Continue => format!("{}continue;", ind),
            StmtKind::Return(expr_opt) => match expr_opt {
                Some(expr) => format!("{}return {};", ind, self.fmt_expr(*expr)),
                None => format!("{}return;", ind),
            },
            StmtKind::Decl(decl_ref) => {
                format!("{}{}", ind, self.fmt_decl(*decl_ref))
            }
        }
    }

    /// 格式化声明为字符串
    pub fn fmt_decl(&self, decl_ref: DeclRef) -> String {
        if let Some(decl) = self.get_decl(decl_ref) {
            self.fmt_decl_inner(decl)
        } else {
            "// <invalid_decl>".to_string()
        }
    }

    fn fmt_decl_inner(&self, decl: &Decl) -> String {
        match &decl.kind {
            DeclKind::Const(const_decl) => {
                let items_str = const_decl
                    .items
                    .iter()
                    .map(|item| format!("{} = {}", item.name, self.fmt_expr(item.init)))
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("const {} {};", const_decl.base_type, items_str)
            }
            DeclKind::Var(var_decl) => {
                let items_str = var_decl
                    .items
                    .iter()
                    .map(|item| {
                        let mut s = item.name.clone();
                        if let Some(init) = item.init {
                            s.push_str(&format!(" = {}", self.fmt_expr(init)));
                        }
                        s
                    })
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("{} {};", var_decl.base_type, items_str)
            }
            DeclKind::Function(func_decl) => {
                let params_str = func_decl
                    .params
                    .iter()
                    .map(|p| format!("{} {}", p.ty, p.name))
                    .collect::<Vec<_>>()
                    .join(", ");

                let mut result = format!(
                    "{} {}({})",
                    func_decl.return_type, func_decl.name, params_str
                );

                if let Some(body_ref) = func_decl.body {
                    result.push(' ');
                    result.push_str(&self.fmt_stmt(body_ref, 0));
                } else {
                    result.push(';');
                }
                result
            }
        }
    }

    /// 格式化整个编译单元
    pub fn fmt_comp_unit(&self, comp_unit_ref: CompUnitRef) -> String {
        if let Some(comp_unit) = self.get_comp_unit(comp_unit_ref) {
            comp_unit
                .items
                .iter()
                .map(|decl_ref| self.fmt_decl(*decl_ref))
                .collect::<Vec<_>>()
                .join("\n\n")
        } else {
            "// <invalid_comp_unit>".to_string()
        }
    }
}

// ============================================================================
// Visitor
// ============================================================================

pub trait AstVisitor<T = ()>
where
    T: Default,
{
    fn visit_comp_unit(&mut self, ctx: &AstContext, comp_unit_ref: CompUnitRef) -> T {
        self.walk_comp_unit(ctx, comp_unit_ref)
    }

    fn visit_decl(&mut self, ctx: &AstContext, decl_ref: DeclRef) -> T {
        self.walk_decl(ctx, decl_ref)
    }

    fn visit_stmt(&mut self, ctx: &AstContext, stmt_ref: StmtRef) -> T {
        self.walk_stmt(ctx, stmt_ref)
    }

    fn visit_expr(&mut self, ctx: &AstContext, expr_ref: ExprRef) -> T {
        self.walk_expr(ctx, expr_ref)
    }

    // 默认遍历
    fn walk_comp_unit(&mut self, ctx: &AstContext, comp_unit_ref: CompUnitRef) -> T {
        if let Some(comp_unit) = ctx.get_comp_unit(comp_unit_ref) {
            for decl_ref in &comp_unit.items {
                self.visit_decl(ctx, *decl_ref);
            }
        }
        Default::default()
    }

    fn walk_decl(&mut self, ctx: &AstContext, decl_ref: DeclRef) -> T {
        if let Some(decl) = ctx.get_decl(decl_ref) {
            match &decl.kind {
                DeclKind::Const(const_decl) => {
                    for item in &const_decl.items {
                        self.visit_expr(ctx, item.init);
                    }
                }
                DeclKind::Var(var_decl) => {
                    for item in &var_decl.items {
                        if let Some(init) = item.init {
                            self.visit_expr(ctx, init);
                        }
                    }
                }
                DeclKind::Function(func_decl) => {
                    if let Some(body) = func_decl.body {
                        self.visit_stmt(ctx, body);
                    }
                }
            }
        }
        Default::default()
    }

    fn walk_stmt(&mut self, ctx: &AstContext, stmt_ref: StmtRef) -> T {
        if let Some(stmt) = ctx.get_stmt(stmt_ref) {
            match &stmt.kind {
                StmtKind::Expr(expr) => {
                    self.visit_expr(ctx, *expr);
                }
                StmtKind::Assign { lval, rval } => {
                    self.visit_expr(ctx, *lval);
                    self.visit_expr(ctx, *rval);
                }
                StmtKind::Block(block) => {
                    for stmt_ref in &block.stmts {
                        self.visit_stmt(ctx, *stmt_ref);
                    }
                }
                StmtKind::If {
                    cond,
                    then_stmt,
                    else_stmt,
                } => {
                    self.visit_expr(ctx, *cond);
                    self.visit_stmt(ctx, *then_stmt);
                    if let Some(else_ref) = else_stmt {
                        self.visit_stmt(ctx, *else_ref);
                    }
                }
                StmtKind::While { cond, body } => {
                    self.visit_expr(ctx, *cond);
                    self.visit_stmt(ctx, *body);
                }
                StmtKind::Return(expr_opt) => {
                    if let Some(expr) = expr_opt {
                        self.visit_expr(ctx, *expr);
                    }
                }
                StmtKind::Decl(decl_ref) => {
                    self.visit_decl(ctx, *decl_ref);
                }
                _ => {} // Empty, Break, Continue
            }
        }
        Default::default()
    }

    fn walk_expr(&mut self, ctx: &AstContext, expr_ref: ExprRef) -> T {
        if let Some(expr) = ctx.get_expr(expr_ref) {
            match &expr.kind {
                ExprKind::Binary { lhs, rhs, .. } => {
                    self.visit_expr(ctx, *lhs);
                    self.visit_expr(ctx, *rhs);
                }
                ExprKind::Unary { expr, .. } => {
                    self.visit_expr(ctx, *expr);
                }
                ExprKind::Call { args, .. } => {
                    for arg in args {
                        self.visit_expr(ctx, *arg);
                    }
                }
                ExprKind::Index { array, index } => {
                    self.visit_expr(ctx, *array);
                    self.visit_expr(ctx, *index);
                }
                ExprKind::InitList(exprs) => {
                    for expr in exprs {
                        self.visit_expr(ctx, *expr);
                    }
                }
                ExprKind::Paren(expr) => {
                    self.visit_expr(ctx, *expr);
                }
                _ => {} // Int, Float, Ident -- 叶子节点
            }
        }
        Default::default()
    }
}
