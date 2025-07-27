//! 暴力的LL -- 等成为瓶颈再说 :)

use super::ast::*;
use crate::{
    lexer::{Token, TokenType},
    prelude::*,
};

pub struct Parser {
    tokens: Vec<Token>,
    current: usize,
    ctx: AstContext,
}

/// --- 关键修复：新增一个辅助函数来解析十六进制浮点数 ---
/// 解析 C 风格的十六进制浮点字面量，例如 "0x1.921fb6p+1"。
/// Rust 的标准库不支持这种格式，所以我们需要手动实现。
fn parse_hex_float(text: &str) -> Option<f32> {
    let text = text.to_lowercase();
    // 移除 "0x" 前缀
    let text = text.strip_prefix("0x")?;

    // 按 'p' 分割尾数和指数
    let (mantissa_str, exponent_str) = text.split_once('p')?;

    // 解析尾数
    let mut mantissa_val: f64 = 0.0;
    if let Some((whole_str, frac_str)) = mantissa_str.split_once('.') {
        // 同时有整数和小数部分
        if !whole_str.is_empty() {
            mantissa_val += i64::from_str_radix(whole_str, 16).ok()? as f64;
        }
        if !frac_str.is_empty() {
            let mut frac_part = 0.0;
            let mut divisor = 16.0;
            for c in frac_str.chars() {
                let digit = c.to_digit(16)? as f64;
                frac_part += digit / divisor;
                divisor *= 16.0;
            }
            mantissa_val += frac_part;
        }
    } else {
        // 只有整数部分
        mantissa_val = i64::from_str_radix(mantissa_str, 16).ok()? as f64;
    }

    // 解析指数
    let exponent_val = exponent_str.parse::<i32>().ok()?;

    // 计算最终值
    let final_val = mantissa_val * 2.0_f64.powi(exponent_val);
    Some(final_val as f32)
}

impl Parser {
    pub fn new(tokens: Vec<Token>) -> Self {
        Self {
            tokens,
            current: 0,
            ctx: AstContext::new(),
        }
    }

    pub fn parse(mut self) -> Result<(AstContext, CompUnitRef), CompilerError> {
        let comp_unit = self.parse_comp_unit()?;
        let comp_unit_ref = self.ctx.add_comp_unit(comp_unit);
        Ok((self.ctx, comp_unit_ref))
    }

    // ========================================================================
    // Utils
    // ========================================================================

    /// TODO: 计算常量表达式的值
    fn eval_const_expr(&self, expr_ref: ExprRef) -> Option<i32> {
        let expr = self.ctx.exprs.get(expr_ref)?;
        match &expr.kind {
            ExprKind::Int(value) => Some(*value),
            ExprKind::Ident(_) => {
                // TODO: 在符号表中查找常量值
                None
            }
            ExprKind::Binary { lhs, op, rhs } => {
                let lhs_val = self.eval_const_expr(*lhs)?;
                let rhs_val = self.eval_const_expr(*rhs)?;
                match op {
                    BinOp::Add => Some(lhs_val + rhs_val),
                    BinOp::Sub => Some(lhs_val - rhs_val),
                    BinOp::Mul => Some(lhs_val * rhs_val),
                    BinOp::Div => {
                        if rhs_val != 0 {
                            Some(lhs_val / rhs_val)
                        } else {
                            None
                        }
                    }
                    BinOp::Mod => {
                        if rhs_val != 0 {
                            Some(lhs_val % rhs_val)
                        } else {
                            None
                        }
                    }
                    _ => None, // TODO
                }
            }
            ExprKind::Unary { op, expr } => {
                let val = self.eval_const_expr(*expr)?;
                match op {
                    UnaryOp::Plus => Some(val),
                    UnaryOp::Minus => Some(-val),
                    UnaryOp::Not => Some(if val == 0 { 1 } else { 0 }),
                }
            }
            ExprKind::Paren(inner) => self.eval_const_expr(*inner),
            _ => None, // TODO 常量表达式
        }
    }

    /// 当前token
    fn current_token(&self) -> &Token {
        static EOF_TOKEN: std::sync::LazyLock<Token> = std::sync::LazyLock::new(|| {
            Token::simple(TokenType::Eof, crate::lexer::TokenPos::new(0, 0, 0, 0))
        });
        self.tokens.get(self.current).unwrap_or(&EOF_TOKEN)
    }

    /// 检查当前token类型
    fn check(&self, expected: TokenType) -> bool {
        self.current_token().kind == expected
    }

    /// 前进到下一个token
    fn advance(&mut self) -> &Token {
        if !self.is_at_end() {
            self.current += 1;
        }
        self.previous()
    }

    /// 是否到达末尾
    fn is_at_end(&self) -> bool {
        self.current_token().kind == TokenType::Eof
    }

    /// 前一个token
    fn previous(&self) -> &Token {
        &self.tokens[self.current - 1]
    }

    /// 消费token
    fn eat(&mut self, expected: TokenType, msg: &str) -> Result<&Token, CompilerError> {
        if self.check(expected) {
            Ok(self.advance())
        } else {
            let token = self.current_token();
            Err(CompilerError::parse_error(
                token.pos.line,
                token.pos.column,
                &format!("{}, got {:?}", msg, token.kind),
            ))
        }
    }

    /// 匹配token
    fn match_token(&mut self, token_type: TokenType) -> bool {
        if self.check(token_type) {
            self.advance();
            true
        } else {
            false
        }
    }

    // ========================================================================
    // 语法解析
    // ========================================================================

    /// CompUnit → { Decl | FuncDef }
    fn parse_comp_unit(&mut self) -> Result<CompUnit, CompilerError> {
        let mut items = Vec::new();

        while !self.is_at_end() {
            let decl = self.parse_decl()?;
            let decl_ref = self.ctx.add_decl(decl);
            items.push(decl_ref);
        }

        Ok(CompUnit::new(items))
    }

    /// Decl → ConstDecl | VarDecl | FuncDef
    fn parse_decl(&mut self) -> Result<Decl, CompilerError> {
        if self.check(TokenType::Const) {
            self.parse_const_decl()
        } else if self.check(TokenType::Int)
            || self.check(TokenType::Float)
            || self.check(TokenType::Void)
        {
            self.parse_var_or_func_decl()
        } else {
            let token = self.current_token();
            Err(CompilerError::parse_error(
                token.pos.line,
                token.pos.column,
                "Expected declaration",
            ))
        }
    }

    /// ConstDecl → 'const' BType ConstDef { ',' ConstDef } ';'
    fn parse_const_decl(&mut self) -> Result<Decl, CompilerError> {
        self.eat(TokenType::Const, "Expected 'const'")?;
        let base_type = self.parse_base_type()?;

        let mut items = Vec::new();
        items.push(self.parse_const_def_item(base_type)?);

        while self.match_token(TokenType::Comma) {
            items.push(self.parse_const_def_item(base_type)?);
        }

        self.eat(TokenType::Semi, "Expected ';' after const declaration")?;
        Ok(Decl::new(DeclKind::Const(ConstDecl::new(base_type, items))))
    }

    /// ConstDef → Ident { '[' ConstExp ']' } '=' ConstInitVal
    fn parse_const_def_item(&mut self, base_type: BaseType) -> Result<ConstDefItem, CompilerError> {
        let name_token = self.eat(TokenType::Ident, "Expected identifier")?;
        let name = name_token.text.clone();

        let mut dimensions = Vec::new();
        while self.match_token(TokenType::LBrack) {
            let size_expr = self.parse_expression()?;
            let size_expr_ref = self.ctx.add_expr(size_expr);

            dimensions.push(Some(size_expr_ref));
            self.eat(TokenType::RBrack, "Expected ']'")?;
        }

        let ty = Type::new(base_type, dimensions);
        self.eat(TokenType::Assign, "Expected '=' in const definition")?;
        let init_expr = self.parse_expression()?;
        let init_ref = self.ctx.add_expr(init_expr);

        Ok(ConstDefItem::new(name, ty, init_ref))
    }

    /// 解析变量声明 / 函数定义
    fn parse_var_or_func_decl(&mut self) -> Result<Decl, CompilerError> {
        let base_type = self.parse_base_type()?;
        let name_token = self.eat(TokenType::Ident, "Expected identifier")?;
        let name = name_token.text.clone();

        // 检查是否函数定义 -- 后面跟着 '('
        if self.check(TokenType::LParen) {
            self.parse_func_decl(base_type, name)
        } else {
            self.parse_var_decl(base_type, name)
        }
    }

    /// VarDecl → BType VarDef { ',' VarDef } ';'
    fn parse_var_decl(
        &mut self,
        base_type: BaseType,
        first_name: String,
    ) -> Result<Decl, CompilerError> {
        let mut items = Vec::new();

        // 解析第一变量
        let first_item = self.parse_var_def_item(base_type, first_name)?;
        items.push(first_item);

        // 解析其他变量
        while self.match_token(TokenType::Comma) {
            let name_token = self.eat(TokenType::Ident, "Expected identifier")?;
            let name = name_token.text.clone();
            let item = self.parse_var_def_item(base_type, name)?;
            items.push(item);
        }

        self.eat(TokenType::Semi, "Expected ';' after variable declaration")?;
        Ok(Decl::new(DeclKind::Var(VarDecl::new(base_type, items))))
    }

    /// VarDef → Ident { '[' ConstExp ']' } [ '=' InitVal ]
    fn parse_var_def_item(
        &mut self,
        base_type: BaseType,
        name: String,
    ) -> Result<VarDefItem, CompilerError> {
        let mut dimensions = Vec::new();
        while self.match_token(TokenType::LBrack) {
            // 检查是否是 `[]` (未指定大小)
            if self.check(TokenType::RBrack) {
                dimensions.push(None);
            } else {
                let size_expr = self.parse_expression()?;
                let size_expr_ref = self.ctx.add_expr(size_expr);
                // 不要在这里求值，直接存储表达式引用
                dimensions.push(Some(size_expr_ref));
            }
            self.eat(TokenType::RBrack, "Expected ']'")?;
        }

        let ty = Type::new(base_type, dimensions);
        let init = if self.match_token(TokenType::Assign) {
            let init_expr = self.parse_expression()?;
            let init_ref = self.ctx.add_expr(init_expr);
            Some(init_ref)
        } else {
            None
        };

        Ok(VarDefItem::new(name, ty, init))
    }

    /// FuncDef → FuncType Ident '(' [FuncFParams] ')' Block
    fn parse_func_decl(
        &mut self,
        return_type: BaseType,
        name: String,
    ) -> Result<Decl, CompilerError> {
        self.eat(TokenType::LParen, "Expected '(' in function declaration")?;

        let mut params = Vec::new();
        if !self.check(TokenType::RParen) {
            params.push(self.parse_func_param()?);
            while self.match_token(TokenType::Comma) {
                params.push(self.parse_func_param()?);
            }
        }

        self.eat(TokenType::RParen, "Expected ')' after parameters")?;

        let body = if self.check(TokenType::LBrace) {
            let block = self.parse_block_stmt()?;
            let stmt = Stmt::new(StmtKind::Block(block));
            let stmt_ref = self.ctx.add_stmt(stmt);
            Some(stmt_ref)
        } else {
            self.eat(TokenType::Semi, "Expected ';' after function declaration")?;
            None
        };

        Ok(Decl::new(DeclKind::Function(FuncDecl::new(
            return_type,
            name,
            params,
            body,
        ))))
    }

    /// FuncFParam → BType Ident ['[' ']' { '[' Exp ']' }]
    fn parse_func_param(&mut self) -> Result<FuncParam, CompilerError> {
        let base_type = self.parse_base_type()?;
        let name_token = self.eat(TokenType::Ident, "Expected parameter name")?;
        let name = name_token.text.clone();

        let mut dimensions = Vec::new();
        if self.match_token(TokenType::LBrack) {
            // 函数参数中的数组第一维总是未指定的，例如 `int arr[]`
            self.eat(TokenType::RBrack, "Expected ']'")?;
            dimensions.push(None);

            // SysY 规范不支持多维数组参数，但这里为了稳健性，我们解析后续维度
            while self.match_token(TokenType::LBrack) {
                let size_expr = self.parse_expression()?;
                let size_expr_ref = self.ctx.add_expr(size_expr);
                // 错误：不再调用 eval_const_expr，直接存储表达式引用
                dimensions.push(Some(size_expr_ref));
                self.eat(TokenType::RBrack, "Expected ']'")?;
            }
        }

        let ty = Type::new(base_type, dimensions);
        Ok(FuncParam::new(name, ty))
    }

    /// BType → 'int' | 'float' | 'void'
    fn parse_base_type(&mut self) -> Result<BaseType, CompilerError> {
        if self.match_token(TokenType::Int) {
            Ok(BaseType::Int)
        } else if self.match_token(TokenType::Float) {
            Ok(BaseType::Float)
        } else if self.match_token(TokenType::Void) {
            Ok(BaseType::Void)
        } else {
            let token = self.current_token();
            Err(CompilerError::parse_error(
                token.pos.line,
                token.pos.column,
                "Expected type specifier",
            ))
        }
    }

    /// Block → '{' { BlockItem } '}'
    fn parse_block_stmt(&mut self) -> Result<BlockStmt, CompilerError> {
        self.eat(TokenType::LBrace, "Expected '{'")?;

        let mut stmts = Vec::new();
        while !self.check(TokenType::RBrace) && !self.is_at_end() {
            let stmt = self.parse_stmt()?;
            let stmt_ref = self.ctx.add_stmt(stmt);
            stmts.push(stmt_ref);
        }

        self.eat(TokenType::RBrace, "Expected '}'")?;
        Ok(BlockStmt::new(stmts))
    }

    /// Stmt → LVal '=' Exp ';' | [Exp] ';' | Block | IfStmt | WhileStmt | BreakStmt | ContinueStmt | ReturnStmt
    fn parse_stmt(&mut self) -> Result<Stmt, CompilerError> {
        match self.current_token().kind {
            TokenType::LBrace => {
                let block = self.parse_block_stmt()?;
                Ok(Stmt::new(StmtKind::Block(block)))
            }
            TokenType::If => self.parse_if_stmt(),
            TokenType::While => self.parse_while_stmt(),
            TokenType::Break => {
                self.advance();
                self.eat(TokenType::Semi, "Expected ';' after 'break'")?;
                Ok(Stmt::new(StmtKind::Break))
            }
            TokenType::Continue => {
                self.advance();
                self.eat(TokenType::Semi, "Expected ';' after 'continue'")?;
                Ok(Stmt::new(StmtKind::Continue))
            }
            TokenType::Return => self.parse_return_stmt(),
            TokenType::Semi => {
                self.advance();
                Ok(Stmt::new(StmtKind::Empty))
            }
            TokenType::Int | TokenType::Float | TokenType::Const => {
                let decl = self.parse_decl()?;
                let decl_ref = self.ctx.add_decl(decl);
                Ok(Stmt::new(StmtKind::Decl(decl_ref)))
            }
            _ => {
                // 表达式语句 / 赋值语句
                let expr = self.parse_expression()?;

                if self.match_token(TokenType::Assign) {
                    let rval = self.parse_expression()?;
                    let lval_ref = self.ctx.add_expr(expr);
                    let rval_ref = self.ctx.add_expr(rval);
                    self.eat(TokenType::Semi, "Expected ';' after assignment")?;
                    Ok(Stmt::new(StmtKind::Assign {
                        lval: lval_ref,
                        rval: rval_ref,
                    }))
                } else {
                    let expr_ref = self.ctx.add_expr(expr);
                    self.eat(TokenType::Semi, "Expected ';' after expression")?;
                    Ok(Stmt::new(StmtKind::Expr(expr_ref)))
                }
            }
        }
    }

    /// IfStmt → 'if' '(' Cond ')' Stmt [ 'else' Stmt ]
    fn parse_if_stmt(&mut self) -> Result<Stmt, CompilerError> {
        self.eat(TokenType::If, "Expected 'if'")?;
        self.eat(TokenType::LParen, "Expected '(' after 'if'")?;
        let cond = self.parse_expression()?;
        let cond_ref = self.ctx.add_expr(cond);
        self.eat(TokenType::RParen, "Expected ')' after condition")?;

        let then_stmt = self.parse_stmt()?;
        let then_ref = self.ctx.add_stmt(then_stmt);

        let else_stmt = if self.match_token(TokenType::Else) {
            let else_s = self.parse_stmt()?;
            let else_ref = self.ctx.add_stmt(else_s);
            Some(else_ref)
        } else {
            None
        };

        Ok(Stmt::new(StmtKind::If {
            cond: cond_ref,
            then_stmt: then_ref,
            else_stmt,
        }))
    }

    /// WhileStmt → 'while' '(' Cond ')' Stmt
    fn parse_while_stmt(&mut self) -> Result<Stmt, CompilerError> {
        self.eat(TokenType::While, "Expected 'while'")?;
        self.eat(TokenType::LParen, "Expected '(' after 'while'")?;
        let cond = self.parse_expression()?;
        let cond_ref = self.ctx.add_expr(cond);
        self.eat(TokenType::RParen, "Expected ')' after condition")?;

        let body = self.parse_stmt()?;
        let body_ref = self.ctx.add_stmt(body);

        Ok(Stmt::new(StmtKind::While {
            cond: cond_ref,
            body: body_ref,
        }))
    }

    /// ReturnStmt → 'return' [Exp] ';'
    fn parse_return_stmt(&mut self) -> Result<Stmt, CompilerError> {
        self.eat(TokenType::Return, "Expected 'return'")?;

        let expr = if self.check(TokenType::Semi) {
            None
        } else {
            let e = self.parse_expression()?;
            let e_ref = self.ctx.add_expr(e);
            Some(e_ref)
        };

        self.eat(TokenType::Semi, "Expected ';' after return")?;
        Ok(Stmt::new(StmtKind::Return(expr)))
    }

    /// 表达式解析 -- 运算符优先级LL
    fn parse_expression(&mut self) -> Result<Expr, CompilerError> {
        self.parse_logical_or()
    }

    /// LogicalOr → LogicalAnd { '||' LogicalAnd }
    fn parse_logical_or(&mut self) -> Result<Expr, CompilerError> {
        let mut expr = self.parse_logical_and()?;

        while self.match_token(TokenType::Or) {
            let rhs = self.parse_logical_and()?;
            let lhs_ref = self.ctx.add_expr(expr);
            let rhs_ref = self.ctx.add_expr(rhs);
            expr = Expr::new(ExprKind::Binary {
                lhs: lhs_ref,
                op: BinOp::Or,
                rhs: rhs_ref,
            });
        }

        Ok(expr)
    }

    /// LogicalAnd → Equality { '&&' Equality }
    fn parse_logical_and(&mut self) -> Result<Expr, CompilerError> {
        let mut expr = self.parse_equality()?;

        while self.match_token(TokenType::And) {
            let rhs = self.parse_equality()?;
            let lhs_ref = self.ctx.add_expr(expr);
            let rhs_ref = self.ctx.add_expr(rhs);
            expr = Expr::new(ExprKind::Binary {
                lhs: lhs_ref,
                op: BinOp::And,
                rhs: rhs_ref,
            });
        }

        Ok(expr)
    }

    /// Equality → Relational { ('==' | '!=') Relational }
    fn parse_equality(&mut self) -> Result<Expr, CompilerError> {
        let mut expr = self.parse_relational()?;

        while let Some(op) = self.match_equality_op() {
            let rhs = self.parse_relational()?;
            let lhs_ref = self.ctx.add_expr(expr);
            let rhs_ref = self.ctx.add_expr(rhs);
            expr = Expr::new(ExprKind::Binary {
                lhs: lhs_ref,
                op,
                rhs: rhs_ref,
            });
        }

        Ok(expr)
    }

    fn match_equality_op(&mut self) -> Option<BinOp> {
        if self.match_token(TokenType::Eq) {
            Some(BinOp::Eq)
        } else if self.match_token(TokenType::Ne) {
            Some(BinOp::Ne)
        } else {
            None
        }
    }

    /// Relational → Additive { ('<' | '<=' | '>' | '>=') Additive }
    fn parse_relational(&mut self) -> Result<Expr, CompilerError> {
        let mut expr = self.parse_additive()?;

        while let Some(op) = self.match_relational_op() {
            let rhs = self.parse_additive()?;
            let lhs_ref = self.ctx.add_expr(expr);
            let rhs_ref = self.ctx.add_expr(rhs);
            expr = Expr::new(ExprKind::Binary {
                lhs: lhs_ref,
                op,
                rhs: rhs_ref,
            });
        }

        Ok(expr)
    }

    fn match_relational_op(&mut self) -> Option<BinOp> {
        if self.match_token(TokenType::Lt) {
            Some(BinOp::Lt)
        } else if self.match_token(TokenType::Le) {
            Some(BinOp::Le)
        } else if self.match_token(TokenType::Gt) {
            Some(BinOp::Gt)
        } else if self.match_token(TokenType::Ge) {
            Some(BinOp::Ge)
        } else {
            None
        }
    }

    /// Additive → Multiplicative { ('+' | '-') Multiplicative }
    fn parse_additive(&mut self) -> Result<Expr, CompilerError> {
        let mut expr = self.parse_multiplicative()?;

        while let Some(op) = self.match_additive_op() {
            let rhs = self.parse_multiplicative()?;
            let lhs_ref = self.ctx.add_expr(expr);
            let rhs_ref = self.ctx.add_expr(rhs);
            expr = Expr::new(ExprKind::Binary {
                lhs: lhs_ref,
                op,
                rhs: rhs_ref,
            });
        }

        Ok(expr)
    }

    fn match_additive_op(&mut self) -> Option<BinOp> {
        if self.match_token(TokenType::Plus) {
            Some(BinOp::Add)
        } else if self.match_token(TokenType::Minus) {
            Some(BinOp::Sub)
        } else {
            None
        }
    }

    /// Multiplicative → Unary { ('*' | '/' | '%') Unary }
    fn parse_multiplicative(&mut self) -> Result<Expr, CompilerError> {
        let mut expr = self.parse_unary()?;

        while let Some(op) = self.match_multiplicative_op() {
            let rhs = self.parse_unary()?;
            let lhs_ref = self.ctx.add_expr(expr);
            let rhs_ref = self.ctx.add_expr(rhs);
            expr = Expr::new(ExprKind::Binary {
                lhs: lhs_ref,
                op,
                rhs: rhs_ref,
            });
        }

        Ok(expr)
    }

    fn match_multiplicative_op(&mut self) -> Option<BinOp> {
        if self.match_token(TokenType::Star) {
            Some(BinOp::Mul)
        } else if self.match_token(TokenType::Slash) {
            Some(BinOp::Div)
        } else if self.match_token(TokenType::Percent) {
            Some(BinOp::Mod)
        } else {
            None
        }
    }

    /// Unary → ('+' | '-' | '!') Unary | Postfix
    fn parse_unary(&mut self) -> Result<Expr, CompilerError> {
        if let Some(op) = self.match_unary_op() {
            let expr = self.parse_unary()?;
            let expr_ref = self.ctx.add_expr(expr);
            Ok(Expr::new(ExprKind::Unary { op, expr: expr_ref }))
        } else {
            self.parse_postfix()
        }
    }

    fn match_unary_op(&mut self) -> Option<UnaryOp> {
        if self.match_token(TokenType::Plus) {
            Some(UnaryOp::Plus)
        } else if self.match_token(TokenType::Minus) {
            Some(UnaryOp::Minus)
        } else if self.match_token(TokenType::Not) {
            Some(UnaryOp::Not)
        } else {
            None
        }
    }

    /// Postfix → Primary { '[' Exp ']' | '(' [ArgList] ')' }
    fn parse_postfix(&mut self) -> Result<Expr, CompilerError> {
        let mut expr = self.parse_primary()?;

        loop {
            if self.match_token(TokenType::LBrack) {
                let index = self.parse_expression()?;
                let array_ref = self.ctx.add_expr(expr);
                let index_ref = self.ctx.add_expr(index);
                self.eat(TokenType::RBrack, "Expected ']'")?;
                expr = Expr::new(ExprKind::Index {
                    array: array_ref,
                    index: index_ref,
                });
            } else if self.match_token(TokenType::LParen) {
                // Function Call:
                if let ExprKind::Ident(func_name) = &expr.kind {
                    let func_name = func_name.clone();
                    let mut args = Vec::new();

                    if !self.check(TokenType::RParen) {
                        let expr = self.parse_expression()?;
                        args.push(self.ctx.add_expr(expr));
                        while self.match_token(TokenType::Comma) {
                            let expr = self.parse_expression()?;
                            args.push(self.ctx.add_expr(expr));
                        }
                    }

                    self.eat(TokenType::RParen, "Expected ')'")?;
                    expr = Expr::new(ExprKind::Call {
                        func: func_name,
                        args,
                    });
                } else {
                    return Err(CompilerError::parse_error(
                        self.current_token().pos.line,
                        self.current_token().pos.column,
                        "Invalid function call",
                    ));
                }
            } else {
                break;
            }
        }

        Ok(expr)
    }

    /// Primary → Number | Ident | '(' Exp ')' | '{' [ExpList] '}'
    fn parse_primary(&mut self) -> Result<Expr, CompilerError> {
        match &self.current_token().kind {
            TokenType::IntLit => {
                let token = self.advance();
                let text = &token.text;

                // --- 关键修复：根据前缀选择正确的进制进行解析 ---
                let value = if text.starts_with("0x") || text.starts_with("0X") {
                    // 十六进制: 去掉 "0x" 前缀，使用基数 16 解析
                    i32::from_str_radix(&text[2..], 16).unwrap_or(0)
                } else if text.starts_with('0') && text.len() > 1 {
                    // 八进制: 直接使用基数 8 解析
                    i32::from_str_radix(text, 8).unwrap_or(0)
                } else {
                    // 十进制
                    text.parse::<i32>().unwrap_or(0)
                };

                Ok(Expr::new(ExprKind::Int(value)))
            }
            TokenType::FloatLit => {
                let token = self.advance();
                let text = &token.text;
                // --- 关键修复：区分十进制浮点数和十六进制浮点数 ---
                let value = if text.starts_with("0x") || text.starts_with("0X") {
                    parse_hex_float(text).unwrap_or(0.0)
                } else {
                    text.parse::<f32>().unwrap_or(0.0)
                };
                Ok(Expr::new(ExprKind::Float(value)))
            }
            TokenType::Ident => {
                let token = self.advance();
                Ok(Expr::new(ExprKind::Ident(token.text.clone())))
            }
            TokenType::LParen => {
                self.advance();
                let expr = self.parse_expression()?;
                self.eat(TokenType::RParen, "Expected ')'")?;
                let expr_ref = self.ctx.add_expr(expr);
                Ok(Expr::new(ExprKind::Paren(expr_ref)))
            }
            TokenType::LBrace => {
                self.advance();
                let mut exprs = Vec::new();

                if !self.check(TokenType::RBrace) {
                    let expr = self.parse_expression()?;
                    exprs.push(self.ctx.add_expr(expr));
                    while self.match_token(TokenType::Comma) {
                        let expr = self.parse_expression()?;
                        exprs.push(self.ctx.add_expr(expr));
                    }
                }

                self.eat(TokenType::RBrace, "Expected '}'")?;
                Ok(Expr::new(ExprKind::InitList(exprs)))
            }
            _ => {
                let token = self.current_token();
                Err(CompilerError::parse_error(
                    token.pos.line,
                    token.pos.column,
                    &format!("Unexpected token {:?}", token.kind),
                ))
            }
        }
    }
}
