use crate::{
    compiler_log,
    prelude::*,
    register_alloc::target_info::{PhysicalReg, TargetInfo},
    virtual_rv::ir::{VirtRvFunc, VirtRvInst},
};
use std::collections::HashMap;

/// 在寄存器分配前运行，为局部栈分配计算布局。
#[derive(derive_new::new, Debug)]
pub struct StackLayoutPass;

impl CompilerPass for StackLayoutPass {
    fn name(&self) -> &'static str {
        "stack-layout"
    }

    fn stage(&self) -> CompilerStage {
        // 在核心 VirtualASM 阶段，寄存器分配之前运行。
        CompilerStage::VirtualAsmOpt
    }

    fn run(&mut self, ctx: &mut CompilerContext) -> CEResult<()> {
        let stage = self.stage();
        compiler_log!(info, stage, "--- Running Stack Layout Pass ---");

        let vr_prog = ctx.virtual_rv_prog.as_mut().ok_or_else(|| {
            CompilerError::pipeline_error("Virtual RV program not found for stack layout pass.")
        })?;

        let target = TargetInfo::new();

        for func in vr_prog.funcs.values_mut() {
            if func.blocks.is_empty() {
                continue;
            }
            Self::layout_function(func, &target)?;
        }

        compiler_log!(info, stage, "--- Finished Stack Layout Pass ---");
        Ok(())
    }

    fn write_output(
        &self,
        _ctx: &CompilerContext,
        _writer: &mut dyn std::io::Write,
    ) -> CEResult<()> {
        // 此 Pass 就地修改 IR，其结果将在下一个 Pass 的输出中可见。
        Ok(())
    }
}

impl StackLayoutPass {
    /// 处理单个函数。
        fn layout_function(func: &mut VirtRvFunc, target: &TargetInfo) -> CEResult<()> {
        let mut local_offsets = HashMap::new();
        let mut allocs = Vec::new();

        for block in func.blocks.values() {
            for inst in &block.insts {
                if let VirtRvInst::StackAlloc { dest, size, align } = inst {
                    allocs.push((*dest, *size, *align));
                }
            }
        }

        if allocs.is_empty() {
            func.layout.locals_total_size = 0;
            return Ok(());
        }

        allocs.sort_by_key(|&(_, _, align)| std::cmp::Reverse(align));

        // 局部变量区域从偏移量 0 开始向下增长（负方向）。
        let mut current_offset: i32 = 0;

        for (dest, size, align) in allocs {
            let alignment = align as i32;
            // 将当前偏移量向下舍入到对齐边界
            current_offset = (current_offset - size as i32) & !(alignment - 1);
            local_offsets.insert(dest, current_offset);
        }

        // total_locals_size 是整个局部变量区域的大小（一个正数）。
        let total_locals_size = -current_offset;

        func.layout.local_offsets = local_offsets.clone();
        func.layout.locals_total_size = total_locals_size as u32;

        // 重写 IR，用 `addi` 指令替换 `StackAlloc`
        let fp_reg = target.frame_pointer_reg;
        let fp_slot = crate::virtual_rv::ir::Slot(fp_reg as u32);

        for block in func.blocks.values_mut() {
            let mut new_insts = Vec::with_capacity(block.insts.len());
            for inst in std::mem::take(&mut block.insts) {
                if let VirtRvInst::StackAlloc { dest, .. } = inst {
                    let offset = local_offsets[&dest];
                    new_insts.push(VirtRvInst::Addi(dest, fp_slot, offset));
                } else {
                    new_insts.push(inst);
                }
            }
            block.insts = new_insts;
        }

        Ok(())
    }
}
