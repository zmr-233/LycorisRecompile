use crate::prelude::*;

// Re-export refmap types for external use
pub use crate::utils::refmap::{CompUnitRef, DeclRef, ExprRef, StmtRef};
use derive_new::new;
use strum::{Display, EnumIs, EnumIter};

// ============================================================================
// 类型系统
// ============================================================================

/// 基本类型
#[derive(Debug, Clone, Copy, PartialEq, Eq, Display, EnumIs, EnumIter)]
pub enum BaseType {
    #[strum(serialize = "int")]
    Int,
    #[strum(serialize = "float")]
    Float,
    #[strum(serialize = "void")]
    Void,
}

/// 完整类型 -- 数组
#[derive(Debug, Clone, PartialEq, Eq, new)]
pub struct Type {
    pub base: BaseType,
    /// 数组维度表达式的引用。
    /// `None` 代表未指定大小的维度，例如 `int x[]`。
    /// `Some(expr_ref)` 代表一个需要被求值的表达式，例如 `int x[10]` 或 `int x[N+1]`。
    pub dimensions: Vec<Option<ExprRef>>,
}

impl Type {
    /// 检查此类型是否表示一个具有未指定大小的最外层维度的数组。
    /// 例如 `int x[]`。
    pub fn is_unsized_array(&self) -> bool {
        self.dimensions.get(0).map_or(false, |d| d.is_none())
    }

    /// 为具有未指定大小的数组设置最外层维度。
    /// 这用于从初始化列表推断数组大小。
    /// 注意：此方法现在需要修改AST，这通常不推荐。更好的方法是在FunctionBuilder中处理。
    /// 为了兼容之前的修复，我们暂时保留一个修改过的版本，但它现在需要一个AstContext。
    /// 一个更清洁的设计将完全在FunctionBuilder中处理大小推断。
    pub fn set_outermost_dimension(&mut self, size: i32, ctx: &mut AstContext) {
        if let Some(dim) = self.dimensions.get_mut(0) {
            if dim.is_none() {
                let size_expr = Expr::new(ExprKind::Int(size));
                let size_expr_ref = ctx.add_expr(size_expr);
                *dim = Some(size_expr_ref);
            }
        }
    }
}

// ============================================================================
// 编译单元
// ============================================================================

/// 编译单元 - AST根节点
#[derive(Debug, Clone, PartialEq, new)]
pub struct CompUnit {
    pub items: Vec<DeclRef>,
}

// ============================================================================
// 声明系统
// ============================================================================

/// 声明种类
#[derive(Debug, Clone, PartialEq)]
pub enum DeclKind {
    Const(ConstDecl),   // 常量
    Var(VarDecl),       // 变量
    Function(FuncDecl), // 函数
}

/// 声明节点
#[derive(Debug, Clone, PartialEq, new)]
pub struct Decl {
    pub kind: DeclKind,
}

/// 常量声明
#[derive(Debug, Clone, PartialEq, new)]
pub struct ConstDecl {
    pub base_type: BaseType,
    pub items: Vec<ConstDefItem>,
}

/// 常量定义项
#[derive(Debug, Clone, PartialEq, new)]
pub struct ConstDefItem {
    pub name: String,
    pub ty: Type,
    pub init: ExprRef, // 常量初始化表达式
}

/// 变量声明  
#[derive(Debug, Clone, PartialEq, new)]
pub struct VarDecl {
    pub base_type: BaseType,
    pub items: Vec<VarDefItem>,
}

/// 变量定义项
#[derive(Debug, Clone, PartialEq, new)]
pub struct VarDefItem {
    pub name: String,
    pub ty: Type,
    pub init: Option<ExprRef>, // 可选的初始化表达式
}

/// 函数声明
#[derive(Debug, Clone, PartialEq, new)]
pub struct FuncDecl {
    pub return_type: BaseType,
    pub name: String,
    pub params: Vec<FuncParam>,
    pub body: Option<StmtRef>, // None表示函数声明，Some表示函数定义
}

/// 函数参数
#[derive(Debug, Clone, PartialEq, new)]
pub struct FuncParam {
    pub name: String,
    pub ty: Type,
}

// ============================================================================
// 语句系统
// ============================================================================

/// 语句种类
#[derive(Debug, Clone, PartialEq)]
pub enum StmtKind {
    /// 空语句: ;
    Empty,
    /// 表达式语句: expr;
    Expr(ExprRef),
    /// 赋值语句: lval = expr;
    Assign { lval: ExprRef, rval: ExprRef },
    /// 语句块: { stmt1; stmt2; ... }
    Block(BlockStmt),
    /// if语句: if (cond) then_stmt [else else_stmt]
    If {
        cond: ExprRef,
        then_stmt: StmtRef,
        else_stmt: Option<StmtRef>,
    },
    /// while循环: while (cond) body  
    While { cond: ExprRef, body: StmtRef },
    /// break语句
    Break,
    /// continue语句
    Continue,
    /// return语句: return [expr];
    Return(Option<ExprRef>),
    /// 声明语句: int x = 5;
    Decl(DeclRef),
}

/// 语句节点
#[derive(Debug, Clone, PartialEq, new)]
pub struct Stmt {
    pub kind: StmtKind,
}

/// 语句块
#[derive(Debug, Clone, PartialEq, new)]
pub struct BlockStmt {
    pub stmts: Vec<StmtRef>,
}

// ============================================================================
// 表达式系统
// ============================================================================

/// 二元运算符
#[derive(Debug, Clone, Copy, PartialEq, Eq, Display, EnumIs, EnumIter)]
pub enum BinOp {
    // 算术运算
    #[strum(serialize = "+")]
    Add,
    #[strum(serialize = "-")]
    Sub,
    #[strum(serialize = "*")]
    Mul,
    #[strum(serialize = "/")]
    Div,
    #[strum(serialize = "%")]
    Mod,

    // 比较运算
    #[strum(serialize = "<")]
    Lt,
    #[strum(serialize = "<=")]
    Le,
    #[strum(serialize = ">")]
    Gt,
    #[strum(serialize = ">=")]
    Ge,
    #[strum(serialize = "==")]
    Eq,
    #[strum(serialize = "!=")]
    Ne,

    // 逻辑运算
    #[strum(serialize = "&&")]
    And,
    #[strum(serialize = "||")]
    Or,
}

impl BinOp {
    /// 检查此二元运算符是否为比较运算符。
    pub fn is_comparison(&self) -> bool {
        matches!(
            self,
            BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge | BinOp::Eq | BinOp::Ne
        )
    }

    /// 新增：检查运算符是否是可结合的，以便进行扁平化处理。
    pub fn is_associative(&self) -> bool {
        matches!(
            self,
            BinOp::Add | BinOp::Mul // | BinOp::And | BinOp::Or <-- 移除这两项
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Display, EnumIs, EnumIter)]
pub enum UnaryOp {
    #[strum(serialize = "+")]
    Plus,
    #[strum(serialize = "-")]
    Minus,
    #[strum(serialize = "!")]
    Not,
}

/// 表达式种类
#[derive(Debug, Clone, PartialEq)]
pub enum ExprKind {
    /// 整数字面量
    Int(i32),
    /// 浮点字面量  
    Float(f32),
    /// 标识符引用
    Ident(String),
    /// 二元运算: lhs op rhs
    Binary {
        lhs: ExprRef,
        op: BinOp,
        rhs: ExprRef,
    },
    /// 一元运算: op expr
    Unary { op: UnaryOp, expr: ExprRef },
    /// 函数调用: func(args...)
    Call { func: String, args: Vec<ExprRef> },
    /// 数组访问: array[index]  
    Index { array: ExprRef, index: ExprRef },
    /// 初始化列表: {expr1, expr2, ...}
    InitList(Vec<ExprRef>),
    /// 括号表达式: (expr)
    Paren(ExprRef),
}

/// 表达式节点
#[derive(Debug, Clone, PartialEq, new)]
pub struct Expr {
    pub kind: ExprKind,
}

// ============================================================================
// AST上下文
// ============================================================================

/// AST上下文
#[derive(Debug, Default)]
pub struct AstContext {
    pub comp_units: RefMap<CompUnitRef, CompUnit>,
    pub decls: RefMap<DeclRef, Decl>,
    pub stmts: RefMap<StmtRef, Stmt>,
    pub exprs: RefMap<ExprRef, Expr>,
}

impl AstContext {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_comp_unit(&mut self, comp_unit: CompUnit) -> CompUnitRef {
        self.comp_units.insert(comp_unit)
    }

    pub fn add_decl(&mut self, decl: Decl) -> DeclRef {
        self.decls.insert(decl)
    }

    pub fn add_stmt(&mut self, stmt: Stmt) -> StmtRef {
        self.stmts.insert(stmt)
    }

    pub fn add_expr(&mut self, expr: Expr) -> ExprRef {
        self.exprs.insert(expr)
    }

    pub fn get_comp_unit(&self, r: CompUnitRef) -> Option<&CompUnit> {
        self.comp_units.get(r)
    }

    pub fn get_decl(&self, r: DeclRef) -> Option<&Decl> {
        self.decls.get(r)
    }

    pub fn get_stmt(&self, r: StmtRef) -> Option<&Stmt> {
        self.stmts.get(r)
    }

    pub fn get_expr(&self, r: ExprRef) -> Option<&Expr> {
        self.exprs.get(r)
    }
}
