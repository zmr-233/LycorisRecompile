//! 栈结构 & 栈槽
//!
//! ```plain
//!   (high address)
//!                              |          ...              |
//!                              | caller frames             |
//!                              |          ...              |
//!                              +===========================+
//!                              |          ...              |
//!                              | stack args                |
//! Canonical Frame Address -->  | (accessed via FP)         |
//!                              +---------------------------+
//! SP at function entry ----->  | return address            |
//!                              +---------------------------+
//! FP after prologue -------->  | FP (pushed by prologue)   |
//!                              +---------------------------+           -----
//!                              |          ...              |             |
//!                              | clobbered callee-saves    |             |
//! unwind-frame base -------->  | (pushed by prologue)      |             |
//!                              +---------------------------+   -----     |
//!                              |          ...              |     |       |
//!                              | spill slots               |     |       |
//!                              | (accessed via SP)         |   fixed   active
//!                              |          ...              |   frame    size
//!                              | stack slots               |  storage    |
//!                              | (accessed via SP)         |    size     |
//!                              | (alloc'd by prologue)     |     |       |
//!                              +---------------------------+   -----     |
//!                              | [alignment as needed]     |             |
//!                              |          ...              |             |
//!                              | args for largest call     |             |
//! SP ----------------------->  | (alloc'd by prologue)     |             |
//!                              +===========================+           -----
//!
//!   (low address)
//! ```
use super::reg::*;
use crate::{define_index, prelude::*};
use std::{collections::HashSet, fmt::Debug};

// 定义Slot为StackSlot
define_index!(SlotId, SlotStorage, SlotData);

/// 语义类别
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, strum::Display, strum::EnumDiscriminants)]
#[strum_discriminants(vis(pub))]
#[strum_discriminants(name(SlotKindDisc))]
#[strum_discriminants(derive(strum::Display))]
pub enum SlotKind {
    /// 来自SSA IR的固定栈对象
    FixedObject { ir_slot: StackSlot },
    /// 为保存被调用者寄存器预留 -- 应该是物理寄存器
    CalleeSaved { preg: Reg },
    /// 为寄存器分配器溢出创建 -- 虚拟寄存器
    Spill { vreg: Reg },
    /// 传出参数
    OutgoingArg,
    /// 传入参数
    IncomingArg { vreg: Reg }, // 参数的虚拟寄存器
    /// 为TailCall重用栈的占位符
    ExtendTailArg,
    /// 返回地址槽
    ReturnAddress,
    /// FP地址槽
    FpAddress,
}

impl SlotKindDisc {
    pub fn is_persistent_slot(&self) -> bool {
        use SlotKindDisc::*;
        !matches!(self, OutgoingArg | ExtendTailArg)
    }
}

// 无需 pub fn disc(&self) -> SlotKindDisc
// 自动为 SlotKindDisc 生成into()

/// 单个栈槽信息
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SlotData {
    pub id: SlotId,
    pub kind: SlotKind,
    pub size: usize,
    pub align: u8, // 2^align
    // 注意: 偏移量在“最终化”阶段之前都是 None
    pub fp_offset: Option<i64>, // 相对于fp位置
    pub sp_offset: Option<i64>, // 相对于sp位置
}

// impl SlotData {
//     pub fn is_persistent_slot(&self) -> bool {
//         !matches!(self.kind, SlotKind::OutgoingArg | SlotKind::ExtendTailArg)
//     }
// }

/// 函数栈帧布局 -- 包含每一个栈槽的偏移量
#[derive(Debug, Default, Clone)]
pub struct StackLayout {
    slots: SlotStorage, // 等价于 Vec<SlotData>
    // --------- 高地址
    /// 栈上传入参数 低地址->高地址: 按照函数签名的原始顺序排列
    incoming_args: Vec<SlotId>,
    // 调整SP以预留 tail_args_size 给TailCall -- 这就是一个纯粹的占位符
    extend_tail_args: Vec<SlotId>,
    // -------------------------------------- SP at function entry
    /// 返回地址
    return_address: Option<SlotId>,
    /// 旧的FP
    old_fp: Option<SlotId>,
    // -------------------------------------- FP after prologue
    /// 被调用者保存寄存器
    callee_saves: Vec<SlotId>,
    /// 固定的StackSlotData结构 -- 栈上数组
    fixed_objects: Vec<SlotId>,
    /// 溢出寄存器
    spill_slots: Vec<SlotId>,
    /// 栈上传出参数
    outgoing_args: Vec<SlotId>,
    // --------- 低地址

    // === 布局计算结果 ===
    /// 传入参数大小
    incoming_args_size: u32,
    /// 预留给尾调用栈上参数的大小
    /// 注意不是叠加关系, 而应该是附加关系, 用于在incoming_args_size不够TailCall重用栈帧时扩大
    /// extend_tail_args_size = 0.(incoming_args_size.max(tail_args_size) - incoming_args_size)
    tail_args_size: u32,
    /// Callee-save区域的总大小
    callee_saves_size: u32,
    /// 固定对象区域的总大小
    fixed_objects_size: u32,
    /// 溢出区域的总大小
    spill_slots_size: u32,
    /// 为传出调用准备的最大参数区大小
    outgoing_args_size: u32,
    /// 整个栈帧的总大小 从FP到SP的总大小 (不含 incoming_args 和 setup_area)
    /// ⚠️RISC-V ABI强制要求栈指针在函数调用边界处必须保持16字节对齐
    total_frame_size: u32,
    // 布局是否已最终化 -- 防止在错误时间点访问偏移量
    finalized: bool,
    // === 用于查询的映射 ===
    // 注意: 映射应该由外部进行管理, 这不是StackLayout的职责
}

impl StackLayout {
    pub fn new() -> Self {
        Self::default()
    }

    /// 添加栈槽
    pub fn add_slot(&mut self, mut slot_data: SlotData) -> SlotId {
        // 计算将要分配的索引
        let slot_id = SlotId::new(self.slots.len());
        // 设置正确的 id
        slot_data.id = slot_id;
        // slots.push 会返回相同的索引
        let pushed_id = self.slots.push(slot_data);
        debug_assert_eq!(slot_id, pushed_id);
        slot_id
    }

    /// 添加 incoming_args 槽
    pub fn add_incoming_arg(&mut self, slot_id: SlotId) {
        self.incoming_args.push(slot_id);
    }

    /// 添加 outgoing_args 槽
    pub fn add_outgoing_arg(&mut self, slot_id: SlotId) {
        self.outgoing_args.push(slot_id);
    }

    /// 添加 extend_tail_args 槽
    pub fn add_extend_tail_arg(&mut self, slot_id: SlotId) {
        self.extend_tail_args.push(slot_id);
    }

    /// 添加 fixed_objects 槽
    pub fn add_fixed_object(&mut self, slot_id: SlotId) {
        self.fixed_objects.push(slot_id);
    }

    /// 添加 spill_slots 槽
    pub fn add_spill_slot(&mut self, slot_id: SlotId) {
        self.spill_slots.push(slot_id);
    }

    /// 设置 outgoing_args_size
    pub fn set_outgoing_args_size(&mut self, size: u32) {
        self.outgoing_args_size = size;
    }

    /// 设置 tail_args_size
    pub fn set_tail_args_size(&mut self, size: u32) {
        self.tail_args_size = size;
    }

    /// 获取栈槽数量
    pub fn slot_count(&self) -> usize {
        self.slots.len()
    }

    /// 获取 incoming_args 数量
    pub fn incoming_args_count(&self) -> usize {
        self.incoming_args.len()
    }

    /// 获取栈槽数据
    pub fn get_slotdata(&self, slot_id: SlotId) -> Option<&SlotData> {
        self.slots.get(slot_id)
    }

    pub fn get_disc(&self, slot_id: SlotId) -> SlotKindDisc {
        self.get_slotdata(slot_id)
            .expect("试图获取未分配的栈槽的kind")
            .kind
            .into()
    }

    /// 获取outgoing_args栈
    pub fn get_outgoing_arg(&self, idx: usize) -> Option<SlotId> {
        if idx >= self.outgoing_args.len() {
            return None;
        }
        Some(self.outgoing_args[idx])
    }

    /// 获取tail_args栈
    /// ⚠️TailCall会复用incoming_arg的栈
    pub fn get_tail_arg(&self, idx: usize) -> Option<SlotId> {
        let in_len = self.incoming_args.len();
        let ex_len = self.extend_tail_args.len();
        if idx >= in_len + ex_len {
            None
        } else if idx < ex_len {
            // 参数索引落在为尾调用扩展的范围内
            Some(self.extend_tail_args[idx])
        } else {
            // 参数索引落在原始 incoming_args 的范围内
            Some(self.incoming_args[idx - ex_len])
        }
    }
}

// ===================================================================
// 最终栈布局计算
// ===================================================================
impl StackLayout {
    /// 添加 callee_saves 槽
    pub fn add_callee_save(&mut self, slot_id: SlotId) {
        self.callee_saves.push(slot_id);
    }

    /// 设置返回地址槽
    pub fn set_return_address(&mut self, slot_id: SlotId) {
        self.return_address = Some(slot_id);
    }

    /// 设置旧FP槽
    pub fn set_old_fp(&mut self, slot_id: SlotId) {
        self.old_fp = Some(slot_id);
    }

    /// 获取总栈帧大小（必须在finalize后调用）
    pub fn total_frame_size(&self) -> u32 {
        assert!(self.finalized, "栈布局尚未最终化");
        self.total_frame_size
    }

    /// 是否已经最终化
    pub fn is_finalized(&self) -> bool {
        self.finalized
    }

    /// 获取返回地址槽ID
    pub fn return_address(&self) -> Option<SlotId> {
        self.return_address
    }

    /// 获取旧FP槽ID
    pub fn old_fp(&self) -> Option<SlotId> {
        self.old_fp
    }
    /// 最终化栈布局 - 计算所有偏移量和大小
    pub fn finalize(&mut self) {
        if self.finalized {
            return;
        }

        // =================================================================================
        // 定义FP模型
        // 本编译器代码生成器采用的FP模型:
        // FP (s0) 在 prologue 后指向函数入口时的 SP 值 (sp_entry)。
        // 这意味着所有由调用者放置在栈上的传入参数，都可以通过 FP 的正向偏移量 (从0开始) 访问。
        //
        //   (高地址)
        //                              +---------------------------+
        //   ...                        | incoming_arg[N]           | FP + offset
        //                              +---------------------------+
        //                              | incoming_arg[0]           | FP + 0
        // FP (s0) after prologue -->   +---------------------------+
        // (SP at function entry)
        //                              |          ...              |
        //                              | callee-saves, locals...   | FP - offset
        //                              |          ...              |
        // SP after prologue ------>    +---------------------------+
        //   (低地址)
        // =================================================================================
        // =================================================================================
        // 步骤 1: 计算 FP 正向偏移量 (高地址区域 - incoming_args 和为尾调用准备的扩展槽)
        // [FIX] 核心错误修正：
        // 基于上述FP模型，由调用者传递的第一个栈参数位于 FP+0 的位置。
        // 因此，计算偏移量必须从 0 开始，而不是 16。
        // 之前的 16 是基于一个不同的FP模型（FP指向栈上保存的旧FP），与我们的代码生成器不符。
        let mut current_positive_fp_offset = 0i64;

        // 辅助函数，用于为槽分配正向偏移量并处理对齐
        let assign_positive_offset = |offset: &mut i64, slot: &mut SlotData| {
            // 栈上传参至少8字节对齐
            let align = (1u64 << slot.align).max(8);
            let align_mask = !(align - 1);
            // 向上对齐当前偏移量以满足槽的对齐要求
            let aligned_offset = (*offset + (align - 1) as i64) & align_mask as i64;
            slot.fp_offset = Some(aligned_offset);
            // 更新下一个可用偏移量
            *offset = aligned_offset + slot.size as i64;
        };

        // 1.1 首先为尾调用扩展槽分配空间 (它们在参数区底部)
        for &slot_id in &self.extend_tail_args {
            assign_positive_offset(&mut current_positive_fp_offset, &mut self.slots[slot_id]);
        }

        // 1.2 接着为常规传入参数分配空间
        for &slot_id in &self.incoming_args {
            assign_positive_offset(&mut current_positive_fp_offset, &mut self.slots[slot_id]);
        }

        // 1.3 计算总的传入参数区域大小
        let total_arg_area_size = if current_positive_fp_offset > 0 {
            current_positive_fp_offset as u32
        } else {
            0
        };

        self.incoming_args_size = total_arg_area_size.max(self.tail_args_size);

        // =================================================================================
        // 步骤 2: 计算 FP 负向偏移量 (低地址区域)
        // =================================================================================
        let mut current_negative_fp_offset = 0i64;

        let assign_negative_offset = |offset: &mut i64, slot: &mut SlotData| {
            let align = 1u64 << slot.align.max(3); // RISC-V 栈对象至少8字节对齐
            let align_mask = !(align - 1);
            // 先减去大小，再将结果向下对齐
            *offset -= slot.size as i64;
            *offset &= align_mask as i64;
            slot.fp_offset = Some(*offset);
        };

        // 2.1 收集所有需要保存在当前栈帧的槽，使用 HashSet 去重
        let mut slots_to_layout_in_frame = Vec::new();
        let mut laid_out = HashSet::new();

        // 按照惯例，先保存 FP
        if let Some(slot_id) = self.old_fp {
            if laid_out.insert(slot_id) {
                slots_to_layout_in_frame.push(slot_id);
            }
        }
        // 再保存 RA
        if let Some(slot_id) = self.return_address {
            if laid_out.insert(slot_id) {
                slots_to_layout_in_frame.push(slot_id);
            }
        }
        // 然后是其他 callee-saved 寄存器
        for &slot_id in &self.callee_saves {
            if laid_out.insert(slot_id) {
                slots_to_layout_in_frame.push(slot_id);
            }
        }

        // 2.2 分配 callee_saves (包括 old_fp 和 return_address)
        let callee_saves_start = current_negative_fp_offset;
        for &slot_id in &slots_to_layout_in_frame {
            assign_negative_offset(&mut current_negative_fp_offset, &mut self.slots[slot_id]);
        }
        self.callee_saves_size = (callee_saves_start - current_negative_fp_offset) as u32;

        // 2.3 分配 fixed_objects
        let fixed_objects_start = current_negative_fp_offset;
        for &slot_id in &self.fixed_objects {
            assign_negative_offset(&mut current_negative_fp_offset, &mut self.slots[slot_id]);
        }
        self.fixed_objects_size = (fixed_objects_start - current_negative_fp_offset) as u32;

        // 2.4 分配 spill_slots
        let spill_slots_start = current_negative_fp_offset;
        for &slot_id in &self.spill_slots {
            assign_negative_offset(&mut current_negative_fp_offset, &mut self.slots[slot_id]);
        }
        self.spill_slots_size = (spill_slots_start - current_negative_fp_offset) as u32;

        // =================================================================================
        // 步骤 3: 计算总栈帧大小并对齐到 16 字节
        // =================================================================================
        let persistent_frame_size = -current_negative_fp_offset as u32;
        let unaligned_size = persistent_frame_size + self.outgoing_args_size;
        self.total_frame_size = (unaligned_size + 15) & !15;

        // =================================================================================
        // 步骤 4: 计算所有槽相对于 SP 的偏移量
        // =================================================================================
        let mut current_sp_offset = 0i64;
        for &slot_id in &self.outgoing_args {
            let slot = &mut self.slots[slot_id];
            slot.sp_offset = Some(current_sp_offset);
            slot.fp_offset = Some(current_sp_offset - self.total_frame_size as i64);
            current_sp_offset += slot.size as i64;
        }

        for slot in self.slots.iter_mut() {
            if matches!(slot.kind, SlotKind::OutgoingArg) {
                continue;
            }

            if let Some(fp_offset) = slot.fp_offset {
                slot.sp_offset = Some(fp_offset + self.total_frame_size as i64);
            }
        }

        self.finalized = true;
    }
}
