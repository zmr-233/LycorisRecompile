use super::ReadOnlyRecursiveAstVisitor;
use super::ctx::ASTContext;
use super::decl::Decl;
use super::expr::Expr;
use super::stmt::Stmt;
use super::types::QualType;
use super::walk_decl;
use super::walk_expr;
use super::walk_stmt;
use super::walk_type;

const INDENT: char = ' ';
const TOPSIGN: char = '`';
const BRANCH: char = '-';
const LINE: char = '|';

pub struct AstDumper<'ast> {
    ctx: &'ast ASTContext<'ast>,
    // record previous characters
    sign_stack: Vec<char>,
}

impl<'ast> AstDumper<'ast> {
    pub fn new(ctx: &'ast ASTContext<'ast>) -> Self {
        Self {
            ctx,
            sign_stack: vec![],
        }
    }

    fn dump_indent(&self) {
        for ch in &self.sign_stack {
            print!("{ch}");
        }
    }

    fn dump_label(&self, label: String) {
        self.dump_indent();
        println!("{label}");
    }
}

// We only dump decl, stmt and expr.
impl<'ast> ReadOnlyRecursiveAstVisitor<'ast> for AstDumper<'ast> {
    fn visit_stmt(&self, ctx: &'ast ASTContext<'ast>, stmt: &'ast Stmt<'ast>) {
        walk_stmt(self, ctx, stmt)
    }

    fn visit_decl(&self, ctx: &'ast ASTContext<'ast>, decl: &'ast Decl<'ast>) {
        walk_decl(self, ctx, decl)
    }

    fn visit_expr(&self, ctx: &'ast ASTContext<'ast>, expr: &Expr<'ast>) {
        walk_expr(self, ctx, expr);
    }

    fn visit_type(&self, ctx: &'ast ASTContext<'ast>, ty: &'ast QualType<'ast>) {
        walk_type(self, ctx, ty);
    }
}
