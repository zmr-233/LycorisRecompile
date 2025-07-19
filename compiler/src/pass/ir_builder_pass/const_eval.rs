use super::symbol_table::{SymbolKind, SymbolTable};
use crate::{
    parser::ast::{self, UnaryOp},
    prelude::*,
    ssa::ir as ssa,
};

/// 在编译时对 AST 表达式进行求值。
///
/// 它能够处理字面量、对其他常量的引用以及基本的二元运算。
/// 这对于初始化全局常量是必需的。
pub struct ConstEvaluator<'a> {
    ast_ctx: &'a ast::AstContext,
    symbols: &'a SymbolTable,
}

impl<'a> ConstEvaluator<'a> {
    pub fn new(ast_ctx: &'a ast::AstContext, symbols: &'a SymbolTable) -> Self {
        Self { ast_ctx, symbols }
    }

    /// 对给定的表达式进行求值。
    pub fn eval(&self, expr_ref: ast::ExprRef) -> CEResult<ssa::Value> {
        let expr = self.ast_ctx.get_expr(expr_ref).unwrap();
        println!("[INFO] ConstEvaluator: Evaluating expr: {:?}", expr.kind);
        let result = match &expr.kind {
            ast::ExprKind::Int(val) => Ok(ssa::Value::Int32(*val)),
            ast::ExprKind::Float(val) => Ok(ssa::Value::Float32(*val)),
            ast::ExprKind::Ident(name) => self.eval_ident(name),
            ast::ExprKind::Binary { lhs, op, rhs } => self.eval_binary(*lhs, *op, *rhs),
            ast::ExprKind::Unary { op, expr } => self.eval_unary(*op, *expr),
            ast::ExprKind::Paren(inner) => self.eval(*inner),
            ast::ExprKind::InitList(items) => self.eval_init_list(items),
            _ => Err(CompilerError::const_eval_error(format!(
                "表达式 {:?} 不是一个有效的常量表达式",
                expr.kind
            ))),
        };
        println!("[INFO] ConstEvaluator: Result: {:?}", result);
        result
    }

    fn eval_ident(&self, name: &str) -> CEResult<ssa::Value> {
        match self.symbols.lookup(name) {
            Some(symbol) if symbol.kind == SymbolKind::Const => Ok(symbol.value.clone()),
            Some(_) => Err(CompilerError::const_eval_error(format!(
                "标识符 '{}' 不是一个常量",
                name
            ))),
            None => Err(CompilerError::const_eval_error(format!(
                "在常量表达式中未找到标识符 '{}'",
                name
            ))),
        }
    }

    fn eval_init_list(&self, items: &[ast::ExprRef]) -> CEResult<ssa::Value> {
        let mut const_values = Vec::new();
        for &item_expr_ref in items {
            let item_val = self.eval(item_expr_ref)?;
            const_values.push(item_val);
        }
        Ok(ssa::Value::Aggregate(const_values))
    }

    fn eval_binary(
        &self,
        lhs_ref: ast::ExprRef,
        op: ast::BinOp,
        rhs_ref: ast::ExprRef,
    ) -> CEResult<ssa::Value> {
        // --- 短路求值 ---
        if op == ast::BinOp::And || op == ast::BinOp::Or {
            let lhs_val = self.eval(lhs_ref)?;
            let lhs_is_true = match lhs_val {
                ssa::Value::Int32(v) => v != 0,
                ssa::Value::Float32(v) => v != 0.0,
                _ => {
                    return Err(CompilerError::const_eval_error(
                        "逻辑运算的操作数必须是数值类型".to_string(),
                    ));
                }
            };

            if op == ast::BinOp::And && !lhs_is_true {
                return Ok(ssa::Value::Int32(0)); // 短路：LHS is false, result is false
            }
            if op == ast::BinOp::Or && lhs_is_true {
                return Ok(ssa::Value::Int32(1)); // 短路：LHS is true, result is true
            }

            // 未短路，继续求值 RHS
            let rhs_val = self.eval(rhs_ref)?;
            let rhs_is_true = match rhs_val {
                ssa::Value::Int32(v) => v != 0,
                ssa::Value::Float32(v) => v != 0.0,
                _ => {
                    return Err(CompilerError::const_eval_error(
                        "逻辑运算的操作数必须是数值类型".to_string(),
                    ));
                }
            };
            return Ok(ssa::Value::Int32(rhs_is_true as i32));
        }

        // --- 非短路运算 (算术和比较) ---
        let lhs = self.eval(lhs_ref)?;
        let rhs = self.eval(rhs_ref)?;

        match (lhs, rhs) {
            (ssa::Value::Int32(l), ssa::Value::Int32(r)) => {
                let result = match op {
                    ast::BinOp::Add => l.wrapping_add(r),
                    ast::BinOp::Sub => l.wrapping_sub(r),
                    ast::BinOp::Mul => l.wrapping_mul(r),
                    ast::BinOp::Div => l.checked_div(r).ok_or_else(|| {
                        CompilerError::const_eval_error("常量表达式中出现整数除零".to_string())
                    })?,
                    ast::BinOp::Mod => l.checked_rem(r).ok_or_else(|| {
                        CompilerError::const_eval_error("常量表达式中出现整数除零".to_string())
                    })?,
                    ast::BinOp::Eq => (l == r) as i32,
                    ast::BinOp::Ne => (l != r) as i32,
                    ast::BinOp::Lt => (l < r) as i32,
                    ast::BinOp::Le => (l <= r) as i32,
                    ast::BinOp::Gt => (l > r) as i32,
                    ast::BinOp::Ge => (l >= r) as i32,
                    _ => unreachable!("Logical ops handled by short-circuiting"),
                };
                Ok(ssa::Value::Int32(result))
            }
            (ssa::Value::Float32(l), ssa::Value::Float32(r)) => self.eval_binary_float(l, r, op),
            (ssa::Value::Int32(l), ssa::Value::Float32(r)) => {
                self.eval_binary_float(l as f32, r, op)
            }
            (ssa::Value::Float32(l), ssa::Value::Int32(r)) => {
                self.eval_binary_float(l, r as f32, op)
            }
            _ => Err(CompilerError::const_eval_error(
                "常量表达式中的二元运算类型不匹配或不支持".to_string(),
            )),
        }
    }

    /// Helper to evaluate binary operations on two f32 values.
    fn eval_binary_float(&self, l: f32, r: f32, op: ast::BinOp) -> CEResult<ssa::Value> {
        // Comparisons on floats return an integer (0 or 1).
        if op.is_comparison() {
            let result = match op {
                ast::BinOp::Eq => (l == r) as i32,
                ast::BinOp::Ne => (l != r) as i32,
                ast::BinOp::Lt => (l < r) as i32,
                ast::BinOp::Le => (l <= r) as i32,
                ast::BinOp::Gt => (l > r) as i32,
                ast::BinOp::Ge => (l >= r) as i32,
                _ => unreachable!(),
            };
            return Ok(ssa::Value::Int32(result));
        }

        // Arithmetic ops return a float.
        let result = match op {
            ast::BinOp::Add => l + r,
            ast::BinOp::Sub => l - r,
            ast::BinOp::Mul => l * r,
            ast::BinOp::Div => l / r, // In Rust, division by zero for floats is well-defined.
            ast::BinOp::Mod => l % r,
            _ => {
                return Err(CompilerError::const_eval_error(format!(
                    "不支持的浮点常量算术运算: {:?}",
                    op
                )));
            }
        };
        Ok(ssa::Value::Float32(result))
    }

    fn eval_unary(&self, op: UnaryOp, expr_ref: ast::ExprRef) -> CEResult<ssa::Value> {
        let val = self.eval(expr_ref)?;
        match op {
            UnaryOp::Plus => Ok(val), // No-op
            UnaryOp::Minus => match val {
                ssa::Value::Int32(i) => Ok(ssa::Value::Int32(-i)),
                ssa::Value::Float32(f) => Ok(ssa::Value::Float32(-f)),
                _ => Err(CompilerError::const_eval_error(
                    "一元负号只能用于整数或浮点数".to_string(),
                )),
            },
            UnaryOp::Not => match val {
                ssa::Value::Int32(i) => Ok(ssa::Value::Int32((i == 0) as i32)),
                ssa::Value::Float32(f) => Ok(ssa::Value::Int32((f == 0.0) as i32)),
                _ => Err(CompilerError::const_eval_error(
                    "逻辑非只能用于整数或浮点数".to_string(),
                )),
            },
        }
    }
}
