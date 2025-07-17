use crate::{compiler_log, prelude::*};

/// Memory SSA 优化器
/// 
/// 基于 Memory SSA 信息执行各种内存相关的优化
#[derive(Debug, Default, derive_new::new)]
pub struct MemorySSAOptimizer;

impl CompilerPass for MemorySSAOptimizer {
    fn name(&self) -> &'static str {
        "memory-ssa-optimizer"
    }

    fn stage(&self) -> CompilerStage {
        CompilerStage::SSAOpt
    }

    fn run(&mut self, ctx: &mut CompilerContext) -> CEResult<()> {
        compiler_log!(info, self.stage(), "Running Memory SSA Optimizations...");
        
        let _ssa_ctx = ctx.ssa_context.as_mut().ok_or_else(|| {
            CompilerError::ssa_gen_error("SSA context not found for Memory SSA optimization.")
        })?;

        // TODO: 在这里实现各种基于 Memory SSA 的优化
        // 例如：
        // - 冗余加载消除 (Redundant Load Elimination)
        // - 死存储消除 (Dead Store Elimination)  
        // - 存储转发 (Store Forwarding)
        
        compiler_log!(info, self.stage(), "Finished Memory SSA Optimizations.");
        Ok(())
    }

    fn write_output(&self, ctx: &CompilerContext, writer: &mut dyn std::io::Write) -> CEResult<()> {
        let ssa_ctx = ctx.ssa_context.as_ref().ok_or_else(|| {
            CompilerError::ssa_gen_error("No SSA Context found for writing after Memory SSA optimization.")
        })?;

        write!(writer, "{}", ssa_ctx.format()).map_err(|e| {
            CompilerError::ssa_gen_error(format!("Failed to write SSA IR after Memory SSA optimization: {}", e))
        })
    }
}