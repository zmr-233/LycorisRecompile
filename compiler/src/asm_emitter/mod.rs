//! 汇编发射器模块。
//!
//! 此模块是编译管线的最后阶段，负责将经过寄存器分配和栈帧管理的
//! `virtual_rv` IR 转换为最终的目标架构（RISC-V 64）汇编代码文件。
//!
//! 工作流程如下：
//! 1.  **`AsmEmitterPass`**: 作为主入口，协调整个过程。
//! 2.  **`lower` (降低)**: `Lowerer` 遍历 `virtual_rv` 程序，将其指令
//!     一对一或一对多地转换为 `asm_emitter::ir` 中定义的、更具体的 `AsmInst`。
//!     这个过程会处理伪指令的展开（例如 `li`, `la`）和虚拟指令到具体指令的映射。
//! 3.  **`writer` (写入)**: `Writer` 接收 `AsmProg`，并将其格式化为
//!     符合汇编器语法的文本，写入到最终的 `.s` 文件中。

pub mod ir;
pub mod lower;
pub mod writer;

use crate::{
    compiler_log,
    pipeline::{CompilerContext, CompilerPass, CompilerStage},
    prelude::*,
};
use lower::Lowerer;
use writer::Writer;

/// 将 Virtual RV IR 转换为最终汇编代码的编译遍 (Pass)。
#[derive(derive_new::new, Debug)]
pub struct AsmEmitterPass;

impl CompilerPass for AsmEmitterPass {
    fn name(&self) -> &'static str {
        "asm-emitter"
    }

    fn stage(&self) -> CompilerStage {
        CompilerStage::ASM
    }

    /// 对于汇编发射器，核心逻辑在 `write_output` 中，因为它直接产生最终产物。
    /// `run` 方法仅用于记录日志和更新编译阶段。
    fn run(&mut self, ctx: &mut CompilerContext) -> CEResult<()> {
        let stage = self.stage();
        compiler_log!(info, stage, "--- Running Assembly Emitter Pass ---");

        // 实际的降低和写入操作在 `write_output` 中执行，
        // 因为这是管线中唯一需要生成文本输出的地方。
        // 此 Pass 不会向上下文中添加新的 IR 结构供后续 Pass 使用。

        ctx.cur_stage = stage;
        compiler_log!(info, stage, "--- Finished Assembly Emitter Pass ---");
        Ok(())
    }

    /// 执行从 Virtual RV IR 到文本汇编的完整转换和写入过程。
    fn write_output(&self, ctx: &CompilerContext, writer: &mut dyn std::io::Write) -> CEResult<()> {
        // 1. 从上下文中获取最终的、已分配寄存器的 Virtual RV 程序。
        let vr_prog = ctx.virtual_rv_prog.as_ref().ok_or_else(|| {
            CompilerError::pipeline_error("在汇编发射阶段未找到 Virtual RV 程序。")
        })?;
        let ssa_ctx = ctx
            .ssa_context
            .as_ref()
            .ok_or_else(|| CompilerError::pipeline_error("在汇编发射阶段未找到 SSA 上下文。"))?;

        // 2. 实例化 Lowerer 并将 Virtual RV IR 降低为具体的 Asm IR。
        let mut lowerer = Lowerer::new();
        let asm_prog = lowerer.lower_prog(vr_prog, ssa_ctx)?;

        // 3. 实例化 Writer 并将 Asm IR 序列化为文本汇编，写入到输出流。
        let mut asm_writer = Writer::new(writer);
        asm_writer.write_prog(&asm_prog)?;

        Ok(())
    }
}
