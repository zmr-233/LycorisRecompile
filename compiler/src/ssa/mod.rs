pub mod ast_to_pssa;
pub mod ir;
pub mod ir_fmt;
pub mod ir_impl;
pub mod memory_token_analysis;
pub mod pssa_to_ssa;
pub mod runtime;
pub mod ssa_analysis;
pub mod ssa_optimize;

use self::ast_to_pssa::ast_to_pssa;
use self::memory_token_analysis::MemoryTokenAnalyzer;
use self::pssa_to_ssa::pssa_to_ssa;
use self::ssa_optimize::DeadCodeEliminator;
// use self::ir_fmt::ModulePrinter;
use crate::prelude::*;

#[derive(derive_new::new, Debug)]
pub struct SSAPass {}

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

        // 获取模块名称 -- 从源文件名获取
        let module_name = std::path::Path::new(&ctx.settings.sources)
            .file_stem()
            .and_then(|os| os.to_str())
            .unwrap_or("main")
            .to_string();

        // 第一阶段 AST → PSSA
        log::info!("Converting AST to PSSA...");
        let mut pssa_module = ast_to_pssa(ast_ctx, module_name, ast_root).map_err(|e| {
            CompilerError::Internal(format!("AST to PSSA conversion failed: {}", e))
        })?;

        // 注意: 在PSSA上必须执行死代码消除，否则会有无法消除的 @placeholder
        log::info!("Eliminating dead code in PSSA...");
        if DeadCodeEliminator::eliminate_module(&mut pssa_module)
            .map_err(|e| CompilerError::Internal(format!("Dead code elimination failed: {}", e)))?
        {
            log::info!("Dead code elimination removed unreachable blocks");
        }

        // 第二阶段 PSSA → SSA
        log::info!("Converting PSSA to full SSA...");
        let mut ssa_module = pssa_to_ssa(pssa_module).map_err(|e| {
            CompilerError::Internal(format!("PSSA to SSA conversion failed: {}", e))
        })?;

        // 第三阶段 内存令牌分析和修复
        log::info!("Analyzing and fixing memory tokens...");
        let token_analyzer = MemoryTokenAnalyzer::new();
        token_analyzer
            .analyze_and_fix(&mut ssa_module)
            .map_err(|e| CompilerError::Internal(format!("Memory token analysis failed: {}", e)))?;

        log::info!("SSA conversion completed");

        // 保存结果到中心上下文
        ctx.ssa_module = Some(ssa_module);
        ctx.cur_stage = CompilerStage::SSA;

        Ok(())
    }

    fn stage(&self) -> CompilerStage {
        CompilerStage::SSA
    }

    fn write_output(&self, ctx: &CompilerContext, writer: &mut dyn std::io::Write) -> CEResult<()> {
        if let Some(module) = &ctx.ssa_module {
            write!(writer, "{}", module)?;
        } else {
            return Err(CompilerError::Internal(
                "No SSA module to output".to_string(),
            ));
        }
        Ok(())
    }
}
