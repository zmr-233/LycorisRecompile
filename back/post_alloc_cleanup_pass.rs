use crate::{
    compiler_log,
    prelude::*,
    // 1. 导入 ssa 模块以访问 ssa::ir::Value
    ssa,
    virtual_rv::ir::{VirtRvInst, VirtRvProg},
};

/// 在寄存器分配后运行的清理 Pass。
///
/// 此 Pass 的主要任务是移除由寄存器分配过程产生的冗余指令，
/// 最典型的就是 `mv t0, t0` 这样的身份移动指令。
#[derive(derive_new::new, Debug)]
pub struct PostAllocCleanupPass;

impl CompilerPass for PostAllocCleanupPass {
    fn name(&self) -> &'static str {
        "post-alloc-cleanup"
    }

    fn stage(&self) -> CompilerStage {
        // 它的阶段就是我们新定义的 VirtualAsmOpt
        CompilerStage::VirtualAsmOpt
    }

    fn run(&mut self, ctx: &mut CompilerContext) -> CEResult<()> {
        let stage = self.stage();
        compiler_log!(info, stage, "--- Running Post-Allocation Cleanup Pass ---");

        let vr_prog = ctx.virtual_rv_prog.as_mut().ok_or_else(|| {
            CompilerError::pipeline_error("Virtual RV program not found for cleanup pass.")
        })?;

        Self::cleanup_program(vr_prog);

        compiler_log!(info, stage, "--- Finished Post-Allocation Cleanup Pass ---");
        Ok(())
    }

    // 2. 完整替换 write_output 函数
    fn write_output(&self, ctx: &CompilerContext, writer: &mut dyn std::io::Write) -> CEResult<()> {
        let prog = ctx.virtual_rv_prog.as_ref().ok_or_else(|| {
            CompilerError::pipeline_error("Virtual RV program not found for writing output.")
        })?;

        // 辅助闭包，用于统一处理 I/O 错误
        let map_io_err =
            |e: std::io::Error| CompilerError::virtual_rv_pass_error("Failed to write cleaned IR", e);

        writeln!(writer, "; Final IR with Physical Registers (post-cleanup):")
            .map_err(map_io_err)?;

        // --- 打印全局变量 ---
        if !prog.globals.is_empty() {
            writeln!(writer, "\n=== Globals ===").map_err(map_io_err)?;
            let mut sorted_globals: Vec<_> = prog.globals.values().collect();
            sorted_globals.sort_by_key(|g| &g.label);

            for global in sorted_globals {
                let ssa_ctx_ref = ctx.ssa_context.as_ref().unwrap();
                let directive = match &global.init_data {
                    Some(ssa::ir::Value::Aggregate(vals)) if vals.is_empty() => {
                        let size = ssa_ctx_ref.get_type_size(global.ty);
                        format!(".space {}", size)
                    }
                    Some(init) => format!(".word {:?}", init),
                    None => {
                        let size = ssa_ctx_ref.get_type_size(global.ty);
                        format!(".space {}", size)
                    }
                };
                writeln!(writer, "{}: {}", global.label, directive).map_err(map_io_err)?;
            }
        }

        // --- 打印函数 ---
        if !prog.funcs.is_empty() {
            writeln!(writer, "\n=== Functions ===").map_err(map_io_err)?;
            let mut sorted_funcs: Vec<_> = prog.funcs.values().collect();
            sorted_funcs.sort_by_key(|f| &f.name);

            for (i, func) in sorted_funcs.iter().enumerate() {
                if i > 0 {
                    writeln!(writer).map_err(map_io_err)?;
                }
                // VirtRvFunc 已经实现了 Display，所以可以直接打印
                write!(writer, "{}", func).map_err(map_io_err)?;
            }
        }

        Ok(())
    }
}

impl PostAllocCleanupPass {
    /// 遍历程序中的所有指令，移除身份移动。
    fn cleanup_program(prog: &mut VirtRvProg) {
        for func in prog.funcs.values_mut() {
            for block in func.blocks.values_mut() {
                // 使用 retain 方法高效地移除满足条件的指令
                block.insts.retain(|inst| !Self::is_identity_move(inst));
            }
        }
    }

    /// 判断一条指令是否是 `mv reg, reg` 或 `fmv.d freg, freg`。
    ///
    /// 注意：此时的 Slot/FSlot 已经代表物理寄存器了，
    /// 但它们的类型仍然是 Slot/FSlot，所以比较逻辑不变。
    fn is_identity_move(inst: &VirtRvInst) -> bool {
        match inst {
            VirtRvInst::Mv(d, s) => d == s,
            VirtRvInst::FmvD(d, s) => d == s,
            _ => false,
        }
    }
}
