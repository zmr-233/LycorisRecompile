use super::decl::{CompUnitDecl, Decl, DeclId, DeclKind, FunctionDecl, ParamVarDecl, VarDecl};
use super::expr::{
    BinaryOp, BinaryOpKind, CallExpr, CastKind, DeclRefExpr, Expr, ExprKind, FloatLiteral,
    ImplicitCastExpr, ImplicitValueInitExpr, InitListExpr, IntLiteral, ParenExpr, UnaryOp,
    UnaryOpKind,
};
use super::stmt::{CompoundStmt, DeclStmt, IfStmt, ReturnStmt, Stmt, StmtKind, WhileStmt};
// use crate::lexer::Lexer;
use super::err::ASTContextError;
use super::err::ASTContextErrorType;
use super::types::{ArrType, BType, FuncType, PtrType, QualType, TypeKind};
use crate::lexer::source_manager::SourceLoc;
use id_arena;
use typed_arena;

pub struct ASTContext<'ast> {
    ast_root: Option<DeclId<'ast>>,
    // Allocator
    decls: id_arena::Arena<Decl<'ast>>,
    stmts: typed_arena::Arena<Stmt<'ast>>,
    types: typed_arena::Arena<QualType<'ast>>,
}

impl<'ast> ASTContext<'ast> {
    pub fn new() -> Self {
        Self {
            ast_root: None,
            decls: id_arena::Arena::new(),
            stmts: typed_arena::Arena::new(),
            types: typed_arena::Arena::new(),
        }
    }

    // pub fn create_by_lexer(lexer: &Lexer) -> Self {
    //     // Parse lexed tokens
    //     Self {
    //         ast_root: None,
    //         decls: id_arena::Arena::new(),
    //         stmts: typed_arena::Arena::new(),
    //         types: typed_arena::Arena::new(),
    //     }
    // }

    // DeclId
    fn get_decl_ref_by_id(
        &'ast self,
        id: DeclId<'ast>,
    ) -> Result<&'ast Decl<'ast>, ASTContextError> {
        let res = self.decls.get(id);
        if res.is_none() {
            Err(ASTContextError {
                kind: ASTContextErrorType::DeclIdNotFound,
                message: None,
                loc: None,
            })
        } else {
            Ok(res.unwrap())
        }
    }

    // AST Node Creator
    fn create_comp_unit_decl_id(&mut self, decls: Vec<DeclId<'ast>>) -> DeclId<'ast> {
        self.decls.alloc(Decl {
            kind: DeclKind::CompUnit(CompUnitDecl { decls }),
            loc: 0,
        })
    }

    fn create_func_decl_id(
        &mut self,
        loc: SourceLoc,
        name: String,
        ret_type: &'ast QualType<'ast>,
        params: Vec<DeclId<'ast>>,
        body: Option<&'ast Stmt<'ast>>,
    ) -> DeclId<'ast> {
        self.decls.alloc(Decl {
            kind: DeclKind::Function(FunctionDecl {
                name,
                ret_type,
                params,
                body,
            }),
            loc,
        })
    }

    fn create_var_decl_id(
        &mut self,
        loc: SourceLoc,
        var_name: String,
        var_type: &'ast QualType<'ast>,
        init_val: Option<&'ast Stmt<'ast>>,
    ) -> DeclId<'ast> {
        self.decls.alloc(Decl {
            kind: DeclKind::Var(VarDecl {
                var_name,
                var_type,
                init_val,
            }),
            loc,
        })
    }

    fn create_param_var_decl_id(
        &mut self,
        loc: SourceLoc,
        param_name: Option<String>,
        param_type: &'ast QualType<'ast>,
    ) -> DeclId<'ast> {
        self.decls.alloc(Decl {
            kind: DeclKind::ParamVar(ParamVarDecl {
                param_name,
                param_type,
            }),
            loc,
        })
    }

    // Stmt
    fn create_null_stmt(&'ast mut self, loc: SourceLoc) -> &'ast Stmt<'ast> {
        self.stmts.alloc(Stmt {
            kind: StmtKind::Null,
            loc,
        })
    }

    fn create_compound_stmt(
        &'ast mut self,
        loc: SourceLoc,
        content: Vec<&'ast Stmt<'ast>>,
    ) -> &'ast Stmt<'ast> {
        self.stmts.alloc(Stmt {
            loc,
            kind: StmtKind::Block(CompoundStmt { content }),
        })
    }

    fn create_decl_stmt(&'ast mut self, loc: SourceLoc, decl: DeclId<'ast>) -> &'ast Stmt<'ast> {
        self.stmts.alloc(Stmt {
            loc,
            kind: StmtKind::Decl(DeclStmt { decl }),
        })
    }

    fn create_if_stmt(
        &'ast mut self,
        loc: SourceLoc,
        cond: &'ast Stmt<'ast>,
        then_block: &'ast Stmt<'ast>,
        else_block: Option<&'ast Stmt<'ast>>,
    ) -> &'ast Stmt<'ast> {
        self.stmts.alloc(Stmt {
            loc,
            kind: StmtKind::If(IfStmt {
                cond,
                then_block,
                else_block,
            }),
        })
    }

    fn create_while_stmt(
        &'ast mut self,
        loc: SourceLoc,
        cond: &'ast Stmt,
        body: &'ast Stmt<'ast>,
    ) -> &'ast Stmt<'ast> {
        self.stmts.alloc(Stmt {
            loc,
            kind: StmtKind::While(WhileStmt { cond, body }),
        })
    }

    fn create_return_stmt(
        &'ast mut self,
        loc: SourceLoc,
        expr: Option<&'ast Stmt<'ast>>,
    ) -> &'ast Stmt<'ast> {
        self.stmts.alloc(Stmt {
            loc,
            kind: StmtKind::Return(ReturnStmt { expr }),
        })
    }

    fn create_break_stmt(&'ast mut self, loc: SourceLoc) -> &'ast Stmt<'ast> {
        self.stmts.alloc(Stmt {
            loc,
            kind: StmtKind::Break,
        })
    }

    fn create_continue_stmt(&'ast mut self, loc: SourceLoc) -> &'ast Stmt<'ast> {
        self.stmts.alloc(Stmt {
            loc,
            kind: StmtKind::Continue,
        })
    }

    // Expr
    fn create_int_literal(&'ast mut self, loc: SourceLoc, value: i32) -> &'ast Stmt<'ast> {
        self.stmts.alloc(Stmt {
            loc,
            kind: StmtKind::Value(Expr {
                kind: ExprKind::Int(IntLiteral { value }),
            }),
        })
    }

    fn create_float_literal(&'ast mut self, loc: SourceLoc, value: f32) -> &'ast Stmt<'ast> {
        self.stmts.alloc(Stmt {
            loc,
            kind: StmtKind::Value(Expr {
                kind: ExprKind::Float(FloatLiteral { value }),
            }),
        })
    }

    fn create_decl_ref_expr(&'ast mut self, loc: SourceLoc, id: DeclId<'ast>) -> &'ast Stmt<'ast> {
        self.stmts.alloc(Stmt {
            loc,
            kind: StmtKind::Value(Expr {
                kind: ExprKind::DeclRef(DeclRefExpr { id }),
            }),
        })
    }

    fn create_call_expr(
        &'ast mut self,
        loc: SourceLoc,
        callee: &'ast Stmt<'ast>,
        params: Vec<&'ast Stmt<'ast>>,
    ) -> &'ast Stmt<'ast> {
        self.stmts.alloc(Stmt {
            loc,
            kind: StmtKind::Value(Expr {
                kind: ExprKind::CallFunc(CallExpr { callee, params }),
            }),
        })
    }

    fn create_paren_expr(
        &'ast mut self,
        loc: SourceLoc,
        inner: &'ast Stmt<'ast>,
    ) -> &'ast Stmt<'ast> {
        self.stmts.alloc(Stmt {
            loc,
            kind: StmtKind::Value(Expr {
                kind: ExprKind::Paren(ParenExpr { inner }),
            }),
        })
    }

    fn create_binary_op(
        &'ast mut self,
        loc: SourceLoc,
        kind: BinaryOpKind,
        lhs: &'ast Stmt<'ast>,
        rhs: &'ast Stmt<'ast>,
    ) -> &'ast Stmt<'ast> {
        self.stmts.alloc(Stmt {
            loc,
            kind: StmtKind::Value(Expr {
                kind: ExprKind::BinaryOp(BinaryOp { kind, lhs, rhs }),
            }),
        })
    }

    fn create_unary_op(
        &'ast mut self,
        loc: SourceLoc,
        kind: UnaryOpKind,
        subexpr: &'ast Stmt<'ast>,
    ) -> &'ast Stmt<'ast> {
        self.stmts.alloc(Stmt {
            loc,
            kind: StmtKind::Value(Expr {
                kind: ExprKind::UnaryOp(UnaryOp { kind, subexpr }),
            }),
        })
    }

    fn create_implicit_cast_expr(
        &'ast mut self,
        loc: SourceLoc,
        subexpr: &'ast Stmt<'ast>,
        cast_type: &'ast QualType<'ast>,
        kind: CastKind,
    ) -> &'ast Stmt<'ast> {
        self.stmts.alloc(Stmt {
            loc,
            kind: StmtKind::Value(Expr {
                kind: ExprKind::ImplicitCast(ImplicitCastExpr {
                    kind,
                    subexpr,
                    cast_type,
                }),
            }),
        })
    }

    fn create_implicit_value_init_expr(
        &'ast mut self,
        loc: SourceLoc,
        target_type: &'ast QualType<'ast>,
    ) -> &'ast Stmt<'ast> {
        self.stmts.alloc(Stmt {
            loc,
            kind: StmtKind::Value(Expr {
                kind: ExprKind::ImplicitValueInit(ImplicitValueInitExpr { target_type }),
            }),
        })
    }

    fn create_init_list_expr(
        &'ast mut self,
        loc: SourceLoc,
        array_filler: Option<&'ast Stmt<'ast>>,
        subexpr: Vec<&'ast Stmt<'ast>>,
        target_type: &'ast QualType<'ast>,
    ) -> &'ast Stmt<'ast> {
        self.stmts.alloc(Stmt {
            loc,
            kind: StmtKind::Value(Expr {
                kind: ExprKind::InitList(InitListExpr {
                    array_filler,
                    subexpr,
                    target_type,
                }),
            }),
        })
    }

    // Types
    fn create_builtin_type(&'ast mut self, kind: BType, is_const: bool) -> &'ast QualType<'ast> {
        self.types.alloc(QualType {
            raw_type: TypeKind::Builtin(kind),
            is_const,
        })
    }

    fn create_ptr_type(
        &'ast mut self,
        is_const: bool,
        pointee_type: &'ast QualType<'ast>,
    ) -> &'ast QualType<'ast> {
        self.types.alloc(QualType {
            raw_type: TypeKind::Pointer(PtrType { pointee_type }),
            is_const,
        })
    }

    fn create_function_type(
        &'ast mut self,
        is_const: bool,
        ret_type: &'ast QualType<'ast>,
        param_type: Vec<&'ast QualType<'ast>>,
    ) -> &'ast QualType<'ast> {
        self.types.alloc(QualType {
            raw_type: TypeKind::Function(FuncType {
                ret_type,
                param_type,
            }),
            is_const,
        })
    }

    fn create_array_type(
        &'ast mut self,
        is_const: bool,
        elem_type: &'ast QualType<'ast>,
        elem_num: usize,
    ) -> &'ast QualType<'ast> {
        self.types.alloc(QualType {
            raw_type: TypeKind::Array(ArrType {
                elem_type,
                elem_num,
            }),
            is_const,
        })
    }
}
