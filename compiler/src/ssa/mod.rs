pub mod ast_to_ssa;
pub mod builder;
pub mod ir;
pub mod ir_fmt;
pub mod ir_impl;
pub mod memory_analysis;
pub mod runtime;

use crate::prelude::*;
use std::io::Write;

/// SSA Pass - 将 AST 转换为 SSA IR
#[derive(derive_new::new, Debug)]
pub struct SSAPass;

impl CompilerPass for SSAPass {
    fn name(&self) -> &'static str {
        "ssa"
    }

    fn run(&mut self, ctx: &mut CompilerContext) -> CEResult<()> {
        // 获取 AST
        let ast_ctx = ctx
            .ast_context
            .as_ref()
            .ok_or_else(|| CompilerError::ssa_error("No AST context"))?;
        let ast_root = ctx
            .ast_root
            .ok_or_else(|| CompilerError::ssa_error("No AST root"))?;

        // 获取模块名
        let module_name = ctx
            .settings
            .sources
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("main")
            .to_string();

        // 执行 AST 到 SSA 转换
        let module = ast_to_ssa::convert_ast_to_ssa(ast_ctx, ast_root, module_name);

        // 存储结果
        ctx.cur_stage = CompilerStage::SSA;
        ctx.ssa_module = Some(module);

        Ok(())
    }

    fn stage(&self) -> CompilerStage {
        CompilerStage::SSA
    }

    fn write_output(&self, ctx: &CompilerContext, writer: &mut dyn Write) -> CEResult<()> {
        let module = ctx
            .ssa_module
            .as_ref()
            .ok_or_else(|| CompilerError::ssa_error("No SSA module"))?;

        write!(writer, "{}", module)
            .map_err(|e| CompilerError::ssa_error(&format!("Write error: {}", e)))?;

        Ok(())
    }
}
