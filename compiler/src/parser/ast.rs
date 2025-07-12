use crate::utils::refmap::RefMap;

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
    /// 数组维度 -- 非数组Vec![] & Vec![None] 是未指定大小的维度
    pub dimensions: Vec<Option<i32>>,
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

/// 一元运算符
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

    /// 打印字符串
    pub fn format_ast(&self, root: CompUnitRef) -> String {
        let mut output = String::new();
        if let Some(comp_unit) = self.get_comp_unit(root) {
            output.push_str("CompUnit {\n");
            for (i, &decl_ref) in comp_unit.items.iter().enumerate() {
                output.push_str(&format!("  [{}] {}\n", i, self.format_decl(decl_ref, 1)));
            }
            output.push_str("}\n");
        }
        output
    }

    fn format_decl(&self, decl_ref: DeclRef, indent: usize) -> String {
        let indent_str = "  ".repeat(indent);
        if let Some(decl) = self.get_decl(decl_ref) {
            match &decl.kind {
                DeclKind::Const(const_decl) => {
                    let mut result = format!("ConstDecl({:?}) {{\n", const_decl.base_type);
                    for (i, item) in const_decl.items.iter().enumerate() {
                        result.push_str(&format!(
                            "{}  [{}] {}: {} = {}\n",
                            indent_str,
                            i,
                            item.name,
                            item.ty,
                            self.format_expr(item.init, indent + 2)
                        ));
                    }
                    result.push_str(&format!("{}}}", indent_str));
                    result
                }
                DeclKind::Var(var_decl) => {
                    let mut result = format!("VarDecl({:?}) {{\n", var_decl.base_type);
                    for (i, item) in var_decl.items.iter().enumerate() {
                        let init_str = if let Some(init) = item.init {
                            format!(" = {}", self.format_expr(init, indent + 2))
                        } else {
                            String::new()
                        };
                        result.push_str(&format!(
                            "{}  [{}] {}: {}{}\n",
                            indent_str, i, item.name, item.ty, init_str
                        ));
                    }
                    result.push_str(&format!("{}}}", indent_str));
                    result
                }
                DeclKind::Function(func_decl) => {
                    let mut result =
                        format!("FuncDecl({:?} {}(", func_decl.return_type, func_decl.name);
                    for (i, param) in func_decl.params.iter().enumerate() {
                        if i > 0 {
                            result.push_str(", ");
                        }
                        result.push_str(&format!("{}: {}", param.name, param.ty));
                    }
                    result.push_str(")");

                    if let Some(body) = func_decl.body {
                        result.push_str(" {\n");
                        result.push_str(&format!(
                            "{}  body: {}\n",
                            indent_str,
                            self.format_stmt(body, indent + 1)
                        ));
                        result.push_str(&format!("{}}}", indent_str));
                    } else {
                        result.push(';');
                    }
                    result.push(')'); // 闭合 FuncDecl(
                    result
                }
            }
        } else {
            "InvalidDecl".to_string()
        }
    }

    fn format_stmt(&self, stmt_ref: StmtRef, indent: usize) -> String {
        let indent_str = "  ".repeat(indent);
        if let Some(stmt) = self.get_stmt(stmt_ref) {
            match &stmt.kind {
                StmtKind::Empty => "Empty".to_string(),
                StmtKind::Expr(expr_ref) => {
                    format!("ExprStmt({})", self.format_expr(*expr_ref, indent))
                }
                StmtKind::Assign { lval, rval } => {
                    format!(
                        "Assign({} = {})",
                        self.format_expr(*lval, indent),
                        self.format_expr(*rval, indent)
                    )
                }
                StmtKind::Block(block) => {
                    let mut result = format!("Block({} stmts) {{\n", block.stmts.len());
                    for (i, &stmt_ref) in block.stmts.iter().enumerate() {
                        result.push_str(&format!(
                            "{}  [{}] {}\n",
                            indent_str,
                            i,
                            self.format_stmt(stmt_ref, indent + 1)
                        ));
                    }
                    result.push_str(&format!("{}}}", indent_str));
                    result
                }
                StmtKind::If {
                    cond,
                    then_stmt,
                    else_stmt,
                } => {
                    let mut result = format!("If({}) {{\n", self.format_expr(*cond, indent));
                    result.push_str(&format!(
                        "{}  then: {}\n",
                        indent_str,
                        self.format_stmt(*then_stmt, indent + 1)
                    ));
                    if let Some(else_ref) = else_stmt {
                        result.push_str(&format!(
                            "{}  else: {}\n",
                            indent_str,
                            self.format_stmt(*else_ref, indent + 1)
                        ));
                    }
                    result.push_str(&format!("{}}}", indent_str));
                    result
                }
                StmtKind::While { cond, body } => {
                    format!(
                        "While({}) {{\n{}  body: {}\n{}}}",
                        self.format_expr(*cond, indent),
                        indent_str,
                        self.format_stmt(*body, indent + 1),
                        indent_str
                    )
                }
                StmtKind::Break => "Break".to_string(),
                StmtKind::Continue => "Continue".to_string(),
                StmtKind::Return(expr_opt) => {
                    if let Some(expr_ref) = expr_opt {
                        format!("Return({})", self.format_expr(*expr_ref, indent))
                    } else {
                        "Return(void)".to_string()
                    }
                }
                StmtKind::Decl(decl_ref) => {
                    format!("DeclStmt({})", self.format_decl(*decl_ref, indent + 1))
                }
            }
        } else {
            "InvalidStmt".to_string()
        }
    }

    fn format_expr(&self, expr_ref: ExprRef, indent: usize) -> String {
        if let Some(expr) = self.get_expr(expr_ref) {
            match &expr.kind {
                ExprKind::Int(n) => n.to_string(),
                ExprKind::Float(f) => f.to_string(),
                ExprKind::Ident(name) => name.clone(),
                ExprKind::Binary { lhs, op, rhs } => {
                    format!(
                        "({} {} {})",
                        self.format_expr(*lhs, indent),
                        op,
                        self.format_expr(*rhs, indent)
                    )
                }
                ExprKind::Unary { op, expr } => {
                    format!("({}{})", op, self.format_expr(*expr, indent))
                }
                ExprKind::Call { func, args } => {
                    let mut result = format!("{}(", func);
                    for (i, &arg_ref) in args.iter().enumerate() {
                        if i > 0 {
                            result.push_str(", ");
                        }
                        result.push_str(&self.format_expr(arg_ref, indent));
                    }
                    result.push(')');
                    result
                }
                ExprKind::Index { array, index } => {
                    format!(
                        "{}[{}]",
                        self.format_expr(*array, indent),
                        self.format_expr(*index, indent)
                    )
                }
                ExprKind::Paren(inner) => {
                    format!("({})", self.format_expr(*inner, indent))
                }
                ExprKind::InitList(exprs) => {
                    let mut result = String::from("{");
                    for (i, &expr_ref) in exprs.iter().enumerate() {
                        if i > 0 {
                            result.push_str(", ");
                        }
                        result.push_str(&self.format_expr(expr_ref, indent));
                    }
                    result.push('}');
                    result
                }
            }
        } else {
            "<invalid_expr>".to_string()
        }
    }
}
