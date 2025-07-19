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
        CompilerStage::VirtualASM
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

        // 关键修复：为所有可能被保存的寄存器预留空间。
        // 我们在局部变量分配区之前，先留出这部分空间。
        // +1 是为 ra 寄存器。
        let saved_reg_area_size =
            ((target.callee_saved_general.len() + target.callee_saved_float.len() + 1) * 8) as i32;

        // 从预留空间之后开始计算局部变量的偏移量。
        let mut total_locals_size: i32 = saved_reg_area_size;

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

        // 为了确定性布局和潜在的更优空间利用，按对齐要求降序排序
        allocs.sort_by_key(|&(_, _, align)| std::cmp::Reverse(align));

        // 从帧指针(fp)分配负向偏移量。
        // 栈向下增长，因此局部变量位于负偏移处。
        for (dest, size, align) in allocs {
            // 将当前总大小向上对齐到当前变量所需的对齐边界
            let alignment = align as i32;
            total_locals_size = (total_locals_size + alignment - 1) & !(alignment - 1);

            // 偏移量是负的。它等于对齐后的总大小加上当前变量的大小。
            let offset = -(total_locals_size + size as i32);
            local_offsets.insert(dest, offset);

            // 累加总大小
            total_locals_size += size as i32;
        }

        // 将计算结果存储到函数布局中，供后续 Pass 使用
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
                    // 替换为: addi dest, fp, offset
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
