use super::builder::MemorySSABuilder;
use crate::{compiler_log, prelude::*};

/// Memory SSA 分析 Pass
/// 
/// 为所有函数构建 Memory SSA 表示，为后续的内存优化奠定基础
#[derive(Debug, Default, derive_new::new)]
pub struct MemorySSAAnalysis;

impl CompilerPass for MemorySSAAnalysis {
    fn name(&self) -> &'static str {
        "memory-ssa-analysis"
    }

    fn stage(&self) -> CompilerStage {
        CompilerStage::SSAOpt
    }

    fn run(&mut self, ctx: &mut CompilerContext) -> CEResult<()> {
        compiler_log!(info, self.stage(), "Running Memory SSA Analysis...");
        
        let ssa_ctx = ctx.ssa_context.as_mut().ok_or_else(|| {
            CompilerError::ssa_gen_error("SSA context not found for Memory SSA analysis.")
        })?;

        // 对每个函数构建 Memory SSA
        let func_refs: Vec<FnRef> = ssa_ctx.functions.keys().collect();
        for func_ref in func_refs {
            if !ssa_ctx.functions[func_ref].blocks.is_empty() {
                compiler_log!(
                    info,
                    self.stage(),
                    "Building Memory SSA for function: '{}'",
                    ssa_ctx.functions[func_ref].name
                );
                
                let mut builder = MemorySSABuilder::new(ssa_ctx, func_ref);
                builder.build()?;
            }
        }
        
        compiler_log!(info, self.stage(), "Finished Memory SSA Analysis.");
        Ok(())
    }

    fn write_output(&self, ctx: &CompilerContext, writer: &mut dyn std::io::Write) -> CEResult<()> {
        let ssa_ctx = ctx.ssa_context.as_ref().ok_or_else(|| {
            CompilerError::ssa_gen_error("No SSA Context found for writing after Memory SSA.")
        })?;

        write!(writer, "{}", ssa_ctx.format()).map_err(|e| {
            CompilerError::ssa_gen_error(format!("Failed to write SSA IR after Memory SSA: {}", e))
        })
    }
}