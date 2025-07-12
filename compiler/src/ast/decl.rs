use super::AstNodeDisplay;
use super::ctx::ASTContext;
use super::stmt::Stmt;
use super::types::QualType;
use crate::lexer::source_manager::SourceLoc;
use id_arena;
use std::option::Option;

pub type DeclId<'ast> = id_arena::Id<Decl<'ast>>;

pub enum DeclKind<'ast> {
    CompUnit(CompUnitDecl<'ast>),
    Function(FunctionDecl<'ast>),
    Var(VarDecl<'ast>),
    ParamVar(ParamVarDecl<'ast>),
}

pub struct Decl<'ast> {
    pub kind: DeclKind<'ast>,
    pub loc: SourceLoc,
}

impl<'ast> AstNodeDisplay<'ast> for Decl<'ast> {
    fn get_str(&self, ctx: &'ast ASTContext<'ast>) -> String {
        match &self.kind {
            DeclKind::CompUnit(_) => {
                format!("CompUnitDecl")
            }
            _ => {
                String::new()
            }
        }
    }
}

pub struct CompUnitDecl<'ast> {
    pub decls: Vec<DeclId<'ast>>,
}

pub struct FunctionDecl<'ast> {
    pub name: String,
    pub ret_type: &'ast QualType<'ast>,
    pub params: Vec<DeclId<'ast>>,
    pub body: Option<&'ast Stmt<'ast>>,
}

pub struct VarDecl<'ast> {
    pub var_name: String,
    pub var_type: &'ast QualType<'ast>,
    pub init_val: Option<&'ast Stmt<'ast>>,
}

pub struct ParamVarDecl<'ast> {
    pub param_name: Option<String>,
    pub param_type: &'ast QualType<'ast>,
}
