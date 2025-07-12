//! 语法解析模块

pub mod ast;
pub mod ast_impl;
pub mod parse;

#[cfg(test)]
mod ast_test;
#[cfg(test)]
mod parse_test;

use super::{CompilerContext, CompilerError, CompilerPass, CompilerStage};
use parse::Parser;

#[derive(derive_new::new, Debug)]
pub struct ParserPass;

impl CompilerPass for ParserPass {
    fn name(&self) -> &'static str {
        "parser"
    }

    fn run(&mut self, ctx: &mut CompilerContext) -> Result<(), CompilerError> {
        let tokens = ctx
            .tokens
            .as_ref()
            .ok_or_else(|| CompilerError::parse_error(0, 0, "No tokens?"))?
            .clone();

        let parser = Parser::new(tokens);
        let (ast_context, ast_root) = parser.parse()?;

        // 直接输出
        if ctx.settings.stage == CompilerStage::Parser {
            if let Some(output_file) = &ctx.settings.target {
                self.write_ast_to_file(&ast_context, ast_root, &output_file.to_string_lossy())?;
            } else {
                self.print_ast(&ast_context, ast_root);
            }
        }

        ctx.cur_stage = CompilerStage::Parser;
        ctx.ast_context = Some(ast_context);
        ctx.ast_root = Some(ast_root);

        Ok(())
    }

    fn stage(&self) -> CompilerStage {
        CompilerStage::Parser
    }
}

impl ParserPass {
    fn print_ast(&self, ast_context: &ast::AstContext, ast_root: ast::CompUnitRef) {
        println!("AST parsing completed successfully");
        println!("{}", ast_context.format_ast(ast_root));
    }

    fn write_ast_to_file(
        &self,
        ast_context: &ast::AstContext,
        ast_root: ast::CompUnitRef,
        output_file: &str,
    ) -> Result<(), CompilerError> {
        use std::io::Write;

        let mut file = std::fs::File::create(output_file).map_err(|e| {
            CompilerError::parse_error(0, 0, &format!("Failed to create output file: {}", e))
        })?;

        writeln!(file, "AST parsing completed successfully").map_err(|e| {
            CompilerError::parse_error(0, 0, &format!("Failed to write to file: {}", e))
        })?;

        writeln!(file, "{}", ast_context.format_ast(ast_root)).map_err(|e| {
            CompilerError::parse_error(0, 0, &format!("Failed to write to file: {}", e))
        })?;

        Ok(())
    }
}
