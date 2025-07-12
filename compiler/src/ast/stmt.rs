use super::expr::Expr;
use super::decl::DeclId;
use crate::lexer::source_manager::SourceLoc;

pub enum StmtKind<'ast> {
    /// Empty statement `;`
    Null,
    Block(CompoundStmt<'ast>),
    Decl(DeclStmt<'ast>),
    If(IfStmt<'ast>),
    While(WhileStmt<'ast>),
    Value(Expr<'ast>),
    Break,
    Continue,
    Return(ReturnStmt<'ast>),
}

// Represents one statement
pub struct Stmt<'ast> {
    pub kind: StmtKind<'ast>,
    // loc: SourceLoc
    pub loc: SourceLoc,
}

/// Represents a group of
/// statements in a block
/// `{Stmt Stmt}`
pub struct CompoundStmt<'ast> {
    pub content: Vec<&'ast Stmt<'ast>>,
}

pub struct DeclStmt<'ast> {
    pub decl: DeclId<'ast>,
}

// Sysy2022 does not allow var decl or initialize in if stmt
//
// bitflags! {
//     pub struct IfStmtFlags: u8 {
//         const HAS_ELSE = 0b00000001;
//         // if (int x = 10) { /*...*/ }
//         const HAS_VAR  = 0b00000010;
//         // if (int x = 10; x % 2) { /*...*/ }
//         const HAS_INIT = 0b00000100;
//     }
// }

pub struct IfStmt<'ast> {
    pub cond: &'ast Stmt<'ast>,
    pub then_block: &'ast Stmt<'ast>,
    pub else_block: Option<&'ast Stmt<'ast>>,
}

pub struct WhileStmt<'ast> {
    pub cond: &'ast Stmt<'ast>,
    pub body: &'ast Stmt<'ast>,
}

pub struct ReturnStmt<'ast> {
    pub expr: Option<&'ast Stmt<'ast>>,
}
