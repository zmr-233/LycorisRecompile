pub mod ast_to_pssa;
pub mod ir;
pub mod ir_fmt;
pub mod ir_impl;
pub mod pssa_to_ssa;

// #[cfg(test)]
// mod ir_test;

use self::ast_to_pssa::ast_to_pssa;
use self::ir::Module;
// use self::ir_fmt::ModulePrinter;
use crate::prelude::*;

#[derive(derive_new::new, Debug)]
pub struct SSAPass {
    /// 存储转换后的SSA模块
    #[new(default)]
    module: Option<Module>,
}

impl CompilerPass for SSAPass {
    fn name(&self) -> &'static str {
        "ssa"
    }

    fn run(&mut self, ctx: &mut CompilerContext) -> CEResult<()> {
        // 获取AST
        let ast_ctx = ctx
            .ast_context
            .as_ref()
            .ok_or_else(|| CompilerError::MissingInput("No AST context available".to_string()))?;
        let ast_root = ctx
            .ast_root
            .ok_or_else(|| CompilerError::MissingInput("No AST root available".to_string()))?;

        // 获取模块名称
        let module_name = ctx
            .settings
            .target
            .as_ref()
            .and_then(|p| p.file_name())
            .and_then(|os| os.to_str())
            .unwrap_or("<UNKNOWN>")
            .to_string();

        // 第一阶段：AST → PSSA
        log::info!("Converting AST to PSSA...");
        let pssa_module = ast_to_pssa(ast_ctx, module_name, ast_root).map_err(|e| {
            CompilerError::Internal(format!("AST to PSSA conversion failed: {}", e))
        })?;

        // TODO: 第二阶段：PSSA → SSA（完整SSA构造）
        // 目前直接使用PSSA作为结果
        log::info!("PSSA conversion completed");

        // 保存结果
        self.module = Some(pssa_module);
        ctx.cur_stage = CompilerStage::SSA;

        Ok(())
    }

    fn stage(&self) -> CompilerStage {
        CompilerStage::SSA
    }

    fn write_output(&self, ctx: &CompilerContext, writer: &mut dyn std::io::Write) -> CEResult<()> {
        // if let Some(module) = &self.module {
        //     let printer = ModulePrinter::new(module);
        //     write!(writer, "{}", printer)?;
        // } else {
        //     return Err(CompilerError::Internal(
        //         "No SSA module to output".to_string(),
        //     ));
        // }
        Ok(())
    }
}
