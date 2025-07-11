use super::decl::DeclId;
use super::types::QualType;
use super::stmt::Stmt;

pub enum ExprKind<'ast> {
    Int(IntLiteral),
    Float(FloatLiteral),
    Paren(ParenExpr<'ast>),
    CallFunc(CallExpr<'ast>),
    // Char(CharLiteral),
    // String(StringLiteral),
    DeclRef(DeclRefExpr<'ast>),
    BinaryOp(BinaryOp<'ast>),
    UnaryOp(UnaryOp<'ast>),
    ImplicitValueInit(ImplicitValueInitExpr<'ast>),
    ImplicitCast(ImplicitCastExpr<'ast>),
    InitList(InitListExpr<'ast>),
}

pub struct Expr<'ast> {
    pub kind: ExprKind<'ast>,
}

pub struct IntLiteral {
    pub value: i32,
}

pub struct FloatLiteral {
    pub value: f32,
}

// Sysy2022 does not have char or string type
// pub struct CharLiteral {
//     pub value: u8,
// }
// 
// pub struct StringLiteral {
//     pub value: String,
// }

pub struct DeclRefExpr<'ast> {
    pub id: DeclId<'ast>,
}

pub struct CallExpr<'ast> {
    pub callee: &'ast Stmt<'ast>,
    pub params: Vec<&'ast Stmt<'ast>>,
}

pub struct ParenExpr<'ast> {
    pub inner: &'ast Stmt<'ast>,
}

pub enum BinaryOpKind {
    // Arithmetic operators
    Plus,    // +
    Minus,   // -
    Mul,     // *
    Div,     // /
    Percent, // %

    // Comparision operators
    Eq,  // ==
    Neq, // !=
    Lt,  // <
    Gt,  // >
    Le,  // <=
    Ge,  // >=

    // Logic operators
    LogicalAnd,
    LogicalOr,

    // Assignment operators
    Assign,
    PlusAssign,
    MinusAssign,
    MulAssign,
    DivAssign,
    ModAssign,
    AndAssign,
    OrAssign,
    XorAssign,
    LShiftAssign,
    RShiftAssign,
}

pub struct BinaryOp<'ast> {
    pub kind: BinaryOpKind,
    pub lhs: &'ast Stmt<'ast>,
    pub rhs: &'ast Stmt<'ast>,
}

pub enum UnaryOpKind {
    LogicalNot, // !
    Inc,        // ++
    Dec,        // --
    DeRef,      // *
}

pub struct UnaryOp<'ast> {
    pub kind: UnaryOpKind,
    pub subexpr: &'ast Stmt<'ast>,
}

pub enum CastKind {
    IntToFloat,
    FloatToInt,
    FunctionToPointerDecay,
    ArrayToPointerDecay,
    LValueToRValue,
}

pub struct ImplicitCastExpr<'ast> {
    pub subexpr: &'ast Stmt<'ast>,
    pub cast_type: &'ast QualType<'ast>,
    pub kind: CastKind,
}

pub struct ImplicitValueInitExpr<'ast> {
    pub target_type: &'ast QualType<'ast>,
}

pub struct InitListExpr<'ast> {
    pub array_filler: Option<&'ast Stmt<'ast>>,
    pub subexpr: Vec<&'ast Stmt<'ast>>,
    pub target_type: &'ast QualType<'ast>,
}
