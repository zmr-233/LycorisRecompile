use crate::{
    compiler_log,
    prelude::*,
    ssa::ir::{self as ssa, Instruction, Value, Values},
    utils::refmap::FnRef,
};
use std::io::Write;

/// 一个简单的 Pass，用于将对 `starttime()` 和 `stoptime()` 的调用
/// 分别替换为对 `_sysy_starttime(0)` 和 `_sysy_stoptime(0)` 的调用。
///
/// SysY 标准库将 `starttime()` 定义为 `_sysy_starttime(__LINE__)` 的宏。
/// 我们的前端为了简化，将 `starttime()` 和 `stoptime()` 解析为无参数的函数调用。
/// 这个 Pass 负责将这些调用转换为它们在链接时对应的、带参数的底层函数调用。
#[derive(Debug, Default, derive_new::new)]
pub struct SysyTimePass;

impl CompilerPass for SysyTimePass {
    fn name(&self) -> &'static str {
        "sysy-time-expand"
    }

    fn stage(&self) -> CompilerStage {
        CompilerStage::SSAOpt
    }

    fn run(&mut self, ctx: &mut CompilerContext) -> CEResult<()> {
        let ssa_ctx = ctx.ssa_context.as_mut().ok_or_else(|| {
            CompilerError::ssa_gen_error("SSA context not found for SysyTimePass.")
        })?;

        // 1. 首先，在所有函数中查找 _sysy_starttime 和 _sysy_stoptime 的 FnRef。
        // 这样可以避免在循环中重复查找。
        let mut sysy_starttime_ref = None;
        let mut sysy_stoptime_ref = None;

        for (fn_ref, func) in &ssa_ctx.functions {
            if func.name == "_sysy_starttime" {
                sysy_starttime_ref = Some(fn_ref);
            } else if func.name == "_sysy_stoptime" {
                sysy_stoptime_ref = Some(fn_ref);
            }
        }

        // 如果找不到目标函数，就没有必要继续执行。
        if sysy_starttime_ref.is_none() && sysy_stoptime_ref.is_none() {
            compiler_log!(
                warn,
                self.stage(),
                "Could not find _sysy_starttime or _sysy_stoptime functions. Skipping pass."
            );
            return Ok(());
        }

        // 2. 遍历所有函数的所有指令，进行替换。
        let func_refs: Vec<FnRef> = ssa_ctx.functions.keys().collect();
        for func_ref in func_refs {
            // --- 修复借用冲突 ---
            // 阶段 1: 收集需要修改的指令和目标类型
            let mut replacements = Vec::new();
            let func = &ssa_ctx.functions[func_ref]; // 只进行不可变借用
            // 修复：移除模式匹配中的 '&'，因为 .keys() 返回的是值 (InstRef)，而不是引用
            for inst_ref in func.instructions.keys() {
                if let Some(Instruction::CallDirect {
                    func: called_fn_ref,
                    ..
                }) = func.instructions.get(inst_ref)
                {
                    let called_func_name = &ssa_ctx.functions[*called_fn_ref].name;
                    match called_func_name.as_str() {
                        "starttime" => replacements.push((inst_ref, "starttime")),
                        "stoptime" => replacements.push((inst_ref, "stoptime")),
                        _ => {}
                    }
                }
            }

            // 阶段 2: 执行修改
            if !replacements.is_empty() {
                let func = ssa_ctx.functions.get_mut(func_ref).unwrap(); // 现在可以安全地进行可变借用
                for (inst_ref, target_name) in replacements {
                    if let Some(Instruction::CallDirect {
                        func: called_fn_ref,
                        args,
                        ..
                    }) = func.instructions.get_mut(inst_ref)
                    {
                        match target_name {
                            "starttime" => {
                                if let Some(target_ref) = sysy_starttime_ref {
                                    compiler_log!(
                                        trace,
                                        self.stage(),
                                        "Replacing call to starttime() in function '{}'",
                                        func.name
                                    );
                                    *called_fn_ref = target_ref;
                                    *args = Values(vec![Value::Int32(0)]);
                                }
                            }
                            "stoptime" => {
                                if let Some(target_ref) = sysy_stoptime_ref {
                                    compiler_log!(
                                        trace,
                                        self.stage(),
                                        "Replacing call to stoptime() in function '{}'",
                                        func.name
                                    );
                                    *called_fn_ref = target_ref;
                                    *args = Values(vec![Value::Int32(0)]);
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
        }

        Ok(())
    }

    fn write_output(&self, _ctx: &CompilerContext, _writer: &mut dyn Write) -> CEResult<()> {
        // 这个 Pass 不产生独立的输出，因此此方法为空。
        Ok(())
    }
}
