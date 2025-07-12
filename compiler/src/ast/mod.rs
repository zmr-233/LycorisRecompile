//! AST Module
//! Sysy2022 syntax
//! 翻譯單元      CompUnit → [ CompUnit ] ( Decl | FuncDef )
//! 聲明          Decl → ConstDecl | VarDecl
//! 常量聲明      ConstDecl → 'const' BType ConstDef { ',' ConstDef } ';'
//! 基本類型      BType → 'int' | 'float'
//! 常數定義      ConstDef → Ident { '[' ConstExp ']' } '=' ConstInitVal
//! 常數初值      ConstInitVal → ConstExp
//!                              | '{' [ ConstInitVal { ',' ConstInitVal } ] '}'
//! 变量声明      VarDecl → BType VarDef { ',' VarDef } ';'
//! 變量定義      VarDef → Ident { '[' ConstExp ']' }
//!                      | Ident { '[' ConstExp ']' } '=' InitVal
//! 变量初值      InitVal → Exp | '{' [ InitVal { ',' InitVal } ] '}'
//! 函数定义      FuncDef → FuncType Ident '(' [FuncFParams] ')' Block
//! 函数类型      FuncType → 'void' | 'int' | 'float'
//! 函数形参表    FuncFParams → FuncFParam { ',' FuncFParam }
//! 函数形参      FuncFParam → BType Ident ['[' ']' { '[' Exp ']' }]
//! 语句块        Block → '{' { BlockItem } '}'
//! 语句块项      BlockItem → Decl | Stmt
//! 语句          Stmt → LVal '=' Exp ';' | [Exp] ';' | Block
//!                       | 'if' '( Cond ')' Stmt [ 'else' Stmt ]
//!                       | 'while' '(' Cond ')' Stmt
//!                       | 'break' ';' | 'continue' ';'
//!                       | 'return' [Exp] ';'
//! 表达式        Exp → AddExp 注：SysY 表达式是 int/float 型
//! 条件表达式    Cond → LOrExp
//! 左值表达式    LVal → Ident {'[' Exp ']'}
//! 基本表达式    PrimaryExp → '(' Exp ')' | LVal | Number
//! 数值          Number → IntConst | floatConst
//! 一元表达式    UnaryExp → PrimaryExp | Ident '(' [FuncRParams] ')'
//!                       | UnaryOp UnaryExp
//! 单目运算符    UnaryOp → '+' | '−' | '!' 注：'!'仅出现在条件表达式中
//! 函数实参表    FuncRParams → Exp { ',' Exp }
//! 乘除模表达式  MulExp → UnaryExp | MulExp ('*' | '/' | '%') UnaryExp
//! 加减表达式    AddExp → MulExp | AddExp ('+' | '−') MulExp
//! 关系表达式    RelExp → AddExp | RelExp ('<' | '>' | '<=' | '>=') AddExp
//! 相等性表达式  EqExp → RelExp | EqExp ('==' | '!=') RelExp
//! 逻辑与表达式  LAndExp → EqExp | LAndExp '&&' EqExp
//! 逻辑或表达式  LOrExp → LAndExp | LOrExp '||' LAndExp
//! 常量表达式    ConstExp → AddExp 注：使用的 Ident 必须是常量
pub mod ctx;
pub mod decl;
pub mod dump;
pub mod expr;
pub mod stmt;
pub mod types;

pub trait AstNodeDisplay<'ast> {
    fn get_str(&self, ctx: &'ast ctx::ASTContext<'ast>) -> String;
}

pub trait ReadOnlyRecursiveAstVisitor<'ast>: Sized {
    fn visit_stmt(&self, ctx: &'ast ctx::ASTContext<'ast>, stmt: &'ast stmt::Stmt<'ast>) {
        walk_stmt(self, ctx, stmt)
    }

    fn visit_decl(&self, ctx: &'ast ctx::ASTContext<'ast>, decl: &'ast decl::Decl<'ast>) {
        walk_decl(self, ctx, decl)
    }

    fn visit_expr(&self, ctx: &'ast ctx::ASTContext<'ast>, expr: &expr::Expr<'ast>) {
        walk_expr(self, ctx, expr);
    }

    fn visit_type(&self, ctx: &'ast ctx::ASTContext<'ast>, ty: &'ast types::QualType<'ast>) {
        walk_type(self, ctx, ty);
    }
}

pub fn walk_stmt<'ast, V: ReadOnlyRecursiveAstVisitor<'ast>>(
    v: &V,
    ctx: &'ast ctx::ASTContext<'ast>,
    stmt: &'ast stmt::Stmt<'ast>,
) {
    match &stmt.kind {
        stmt::StmtKind::Null => {}
        stmt::StmtKind::Break => {}
        stmt::StmtKind::Continue => {}
        stmt::StmtKind::Block(block) => {
            for s in &block.content {
                v.visit_stmt(ctx, s);
            }
        }
        stmt::StmtKind::Decl(ds) => match ctx.get_decl_ref_by_id(ds.decl) {
            Ok(decl) => {
                v.visit_decl(ctx, decl);
            }
            Err(_) => {
                eprintln!("Failed to get decl: id not in table");
                return;
            }
        },
        stmt::StmtKind::While(ws) => {
            v.visit_stmt(ctx, ws.cond);
            v.visit_stmt(ctx, ws.body);
        }
        stmt::StmtKind::If(is) => {
            v.visit_stmt(ctx, is.cond);
            v.visit_stmt(ctx, is.then_block);
            match is.else_block {
                Some(stmts) => {
                    v.visit_stmt(ctx, stmts);
                }
                None => {}
            }
        }
        stmt::StmtKind::Value(vs) => {
            v.visit_expr(ctx, vs);
        }
        stmt::StmtKind::Return(rs) => match rs.expr {
            Some(e) => {
                v.visit_stmt(ctx, e);
            }
            None => {}
        },
    }
}

fn walk_expr<'ast, V: ReadOnlyRecursiveAstVisitor<'ast>>(
    v: &V,
    ctx: &'ast ctx::ASTContext<'ast>,
    expr: &expr::Expr<'ast>,
) {
    match &expr.kind {
        expr::ExprKind::Int(_) => {}
        expr::ExprKind::Float(_) => {}
        expr::ExprKind::CallFunc(ce) => {
            v.visit_stmt(ctx, ce.callee);
            for p in &ce.params {
                v.visit_stmt(ctx, p);
            }
        }
        expr::ExprKind::DeclRef(dre) => match ctx.get_decl_ref_by_id(dre.id) {
            Ok(decl) => {
                v.visit_decl(ctx, decl);
            }
            Err(_) => {
                eprintln!("Failed to get decl: id not in table");
                return;
            }
        },
        expr::ExprKind::Paren(pe) => {
            v.visit_stmt(ctx, pe.inner);
        }
        expr::ExprKind::BinaryOp(bo) => {
            v.visit_stmt(ctx, bo.lhs);
            v.visit_stmt(ctx, bo.rhs);
        }
        expr::ExprKind::UnaryOp(uo) => {
            v.visit_stmt(ctx, uo.subexpr);
        }
        expr::ExprKind::ImplicitValueInit(ivi) => {
            v.visit_type(ctx, ivi.target_type);
        }
        expr::ExprKind::ImplicitCast(ic) => {
            v.visit_stmt(ctx, ic.subexpr);
            v.visit_type(ctx, ic.cast_type);
        }
        expr::ExprKind::InitList(il) => {
            match il.array_filler {
                Some(af) => {
                    v.visit_stmt(ctx, af);
                }
                None => {}
            }
            for se in &il.subexpr {
                v.visit_stmt(ctx, se);
            }
            v.visit_type(ctx, il.target_type);
        }
    }
}

pub fn walk_decl<'ast, V: ReadOnlyRecursiveAstVisitor<'ast>>(
    v: &V,
    ctx: &'ast ctx::ASTContext<'ast>,
    decl: &'ast decl::Decl<'ast>,
) {
    match &decl.kind {
        decl::DeclKind::CompUnit(cu) => {
            for d in &cu.decls {
                match ctx.get_decl_ref_by_id(*d) {
                    Ok(declref) => {
                        v.visit_decl(ctx, declref);
                    }
                    Err(_) => {
                        eprintln!("Decl id not in table");
                        continue;
                    }
                }
            }
        }
        decl::DeclKind::Function(f) => {
            v.visit_type(ctx, f.ret_type);
            for d in &f.params {
                match ctx.get_decl_ref_by_id(*d) {
                    Ok(declref) => {
                        v.visit_decl(ctx, declref);
                    }
                    Err(_) => {
                        eprintln!("Decl id not in table");
                        continue;
                    }
                }
            }
            match f.body {
                Some(b) => {
                    v.visit_stmt(ctx, b);
                }
                None => {}
            }
        }
        decl::DeclKind::Var(vd) => {
            v.visit_type(ctx, vd.var_type);
            match vd.init_val {
                Some(iv) => {
                    v.visit_stmt(ctx, iv);
                }
                None => {}
            }
        }
        decl::DeclKind::ParamVar(pv) => {
            v.visit_type(ctx, pv.param_type);
        }
    }
}

pub fn walk_type<'ast, V: ReadOnlyRecursiveAstVisitor<'ast>>(
    v: &V,
    ctx: &'ast ctx::ASTContext<'ast>,
    ty: &'ast types::QualType<'ast>,
) {
    match &ty.raw_type {
        types::TypeKind::Builtin(_) => {}
        types::TypeKind::Pointer(ptr) => {
            v.visit_type(ctx, ptr.pointee_type);
        }
        types::TypeKind::Function(f) => {
            v.visit_type(ctx, f.ret_type);
            for ty in &f.param_type {
                v.visit_type(ctx, ty);
            }
        }
        types::TypeKind::Array(arr) => {
            v.visit_type(ctx, arr.elem_type);
        }
    }
}
