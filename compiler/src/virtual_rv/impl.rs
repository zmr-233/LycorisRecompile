use super::{ir::*, translator::Translator};
use crate::{
    pipeline::{CompilerContext, CompilerPass, CompilerStage},
    prelude::*,
    ssa::ir as ssa,
};
use std::io::Write;

/// 将 SSA IR 转换为 Virtual RV IR 的编译遍 (Pass)。
///
/// 这个 Pass 负责协调 `Translator`，后者执行实际的转换逻辑。
/// 它是编译管线中从前端/中端到后端的桥梁。
#[derive(derive_new::new, Debug)]
pub struct SSAToVirtRvPass;

impl CompilerPass for SSAToVirtRvPass {
    fn name(&self) -> &'static str {
        "ssa-to-virtual-rv"
    }

    fn stage(&self) -> CompilerStage {
        CompilerStage::VirtualASM
    }

    /// 执行转换的核心逻辑。
    fn run(&mut self, ctx: &mut CompilerContext) -> CEResult<()> {
        // 1. 从上下文中获取 SSA IR，如果不存在则返回错误。
        let ssa_ctx = ctx.ssa_context.as_ref().ok_or_else(|| {
            CompilerError::pipeline_error("在 SSA-to-VirtualRV 阶段未找到 SSA 上下文。")
        })?;

        // 2. 创建转换器实例。
        let translator = Translator::new(ssa_ctx);

        // 3. 执行翻译过程。
        let vr_prog = translator.translate()?;

        // 4. 将生成的 Virtual RV 程序存储回主上下文中。
        ctx.virtual_rv_prog = Some(vr_prog);
        ctx.cur_stage = self.stage();

        Ok(())
    }

    /// 将生成的 Virtual RV IR 写入指定的输出流。
    ///
    /// 这个方法对于调试和验证 IR 转换的正确性至关重要。
    /// 它会以一种类似于汇编的格式，清晰地打印出所有全局变量、函数和指令。
    fn write_output(&self, ctx: &CompilerContext, writer: &mut dyn Write) -> CEResult<()> {
        let prog = ctx
            .virtual_rv_prog
            .as_ref()
            .ok_or_else(|| CompilerError::pipeline_error("在写入输出时未找到 Virtual RV 程序。"))?;

        // 定义一个闭包来统一处理 I/O 错误转换，使代码更简洁
        let map_io_err = |e: std::io::Error| {
            CompilerError::pipeline_error(format!("I/O error during write: {}", e))
        };

        // --- 1. 输出全局变量 ---
                if !prog.globals.is_empty() {
            writeln!(writer, "\n=== Globals ===").map_err(map_io_err)?;
            let mut sorted_globals: Vec<_> = prog.globals.values().collect();
            sorted_globals.sort_by_key(|g| &g.label);

            for global in sorted_globals {
                let ssa_ctx_ref = ctx.ssa_context.as_ref().unwrap();
                // 根据初始化数据生成不同的汇编伪指令
                let directive = match &global.init_data {
                    // 新增逻辑：如果初始化数据是空的聚合体，并且类型是数组，
                    // 那么我们应该将其视为 .space/.bss 分配。
                    Some(crate::ssa::ir::Value::Aggregate(vals)) if vals.is_empty() => {
                        let size = ssa_ctx_ref.get_type_size(global.ty);
                        format!(".space {}", size)
                    }
                    // 对于有具体初始化数据的，继续使用 .word
                    Some(init) => {
                        format!(".word {:?}", init)
                    }
                    // 对于完全没有初始化数据的，也使用 .space
                    None => {
                        let size = ssa_ctx_ref.get_type_size(global.ty);
                        format!(".space {}", size)
                    }
                };
                writeln!(writer, "{}: {}", global.label, directive).map_err(map_io_err)?;
            }
        }

        // --- 2. 输出函数 ---
        writeln!(writer, "=== Functions ===").map_err(map_io_err)?;
        let mut sorted_funcs: Vec<_> = prog.funcs.values().collect();
        sorted_funcs.sort_by_key(|f| &f.name);

        for (i, func) in sorted_funcs.iter().enumerate() {
            if i > 0 {
                writeln!(writer).map_err(map_io_err)?; // 在函数之间添加空行
            }

            // 格式化函数签名
            let args: Vec<String> = func.args.iter().map(|s| s.to_string()).collect();
            let fargs: Vec<String> = func.fargs.iter().map(|f| f.to_string()).collect();
            let all_args = [args, fargs].concat().join(", ");
            writeln!(writer, "fn {}({}) {{", func.name, all_args).map_err(map_io_err)?;

            // 为了确定性输出，按标签对基本块进行排序
            let mut sorted_blocks: Vec<_> = func.blocks.values().collect();
            sorted_blocks.sort_by_key(|b| b.label);

            for block in sorted_blocks {
                writeln!(writer, "{}:", block.label).map_err(map_io_err)?;
                for inst in &block.insts {
                    writeln!(writer, "    {}", inst).map_err(map_io_err)?;
                }
                writeln!(writer, "    {}", block.term).map_err(map_io_err)?;
            }
            writeln!(writer, "}}").map_err(map_io_err)?;
        }

        Ok(())
    }


}



