//! 根据寄存器分配的结果重写 Virtual RV IR。
//!
//! 此模块是寄存器分配的最后一步，负责将 `linear_scan` 模块做出的抽象决策
//! 应用到实际的 IR 上。它的核心职责包括：
//!
//! 1.  **替换虚拟寄存器**: 遍历所有指令，将已成功分配的虚拟寄存器 (`Slot`, `FSlot`)
//!     替换为它们对应的物理寄存器 (`PhysicalReg`)。
//! 2.  **插入溢出代码 (Spill Code)**:
//!     - 为所有被标记为溢出的虚拟寄存器在函数栈帧中分配空间。
//!     - 在每次 **使用 (use)** 一个溢出的虚拟寄存器之前，插入一条从栈加载到
//!       临时物理寄存器的指令。
//!     - 在每次 **定义 (def)** 一个溢出的虚拟寄存-器之后，插入一条将临时物理寄存器
//!       的值存储回栈的指令。
//! 3.  **处理并行移动**: 通过分阶段（加载 -> 重写指令 -> 存储）的方式，
//!     正确处理像 `a=b, b=a` 这样的并行赋值语义，避免读写冲突。
//! 4.  **更新栈帧布局**: 将溢出所需的总空间大小记录在 `func.layout` 中，
//!     供后续的 `PostAllocCleanupPass` 使用以生成最终的函数序言和尾声。

use super::{
    linear_scan::Allocation,
    liveness::{LiveReg, get_inst_use_def, get_term_use_def},
    target_info::{PhysicalReg, TargetInfo},
};
use crate::{
    prelude::*,
    regalloc_log,
    virtual_rv::ir::{self as vr, FSlot, Slot, VirtRvInst, VirtRvTerm},
};
use std::collections::{HashMap, HashSet};

/// IR 重写器。
///
/// 负责将虚拟寄存器替换为物理寄存器，并插入溢出代码（加载/存储）。
pub struct Rewriter<'a> {
    func: &'a mut vr::VirtRvFunc,
    target: &'a TargetInfo,
    allocation: Allocation,
    /// 映射：溢出的虚拟寄存器 -> 其在栈上的偏移量。
    spill_offsets: HashMap<LiveReg, i32>,
    /// 用于溢出加载/存储的临时整数物理寄存器。
    /// 我们选择 t5, t6，因为它们是调用者保存的寄存器。
    temp_int_regs: [PhysicalReg; 2],
    /// 用于溢出加载/存储的临时浮点物理寄存器。
    temp_float_regs: [PhysicalReg; 2],
}

impl<'a> Rewriter<'a> {
    /// 创建一个新的重写器实例。
    pub fn new(
        func: &'a mut vr::VirtRvFunc,
        target: &'a TargetInfo,
        allocation: Allocation,
    ) -> Self {
        Self {
            func,
            target,
            allocation,
            spill_offsets: HashMap::new(),
            // RISC-V ABI 中，t5, t6 和 ft10, ft11 是最临时的寄存器。
            temp_int_regs: [PhysicalReg::T5, PhysicalReg::T6],
            temp_float_regs: [PhysicalReg::Ft10, PhysicalReg::Ft11],
        }
    }

    /// 运行重写过程。
    pub fn run(&mut self) -> CEResult<()> {
        regalloc_log!(info, "开始为函数 '{}' 重写 IR", self.func.name);

        self.assign_spill_slots();

        let block_labels: Vec<_> = self.func.blocks.keys().copied().collect();
        for label in block_labels {
            self.rewrite_block(label)?;
        }

        regalloc_log!(info, "函数 '{}' 的 IR 重写完成", self.func.name);
        Ok(())
    }

    fn assign_spill_slots(&mut self) {
        for &vreg in &self.allocation.int_spills {
            let offset = self.func.layout.allocate_stack_slot(8, 8);
            self.spill_offsets.insert(LiveReg::Int(vreg), offset);
        }
        for &vreg in &self.allocation.float_spills {
            let offset = self.func.layout.allocate_stack_slot(8, 8);
            self.spill_offsets.insert(LiveReg::Float(vreg), offset);
        }
    }

    fn rewrite_block(&mut self, label: vr::VirtRvBlockLabel) -> CEResult<()> {
        let mut block = self.func.blocks.remove(&label).unwrap();
        let mut new_insts = Vec::with_capacity(block.insts.len() * 2);

        for mut inst in block.insts.drain(..) {
            self.rewrite_inst(&mut inst, &mut new_insts);
        }

        // 重写终结符
        self.rewrite_term(&mut block.term, &mut new_insts);

        block.insts = new_insts;
        self.func.blocks.insert(label, block);
        Ok(())
    }

    /// 核心重写逻辑：重写单条指令，并将结果（可能是一或多条指令）放入 `new_insts`。
    fn rewrite_inst(&self, inst: &mut VirtRvInst, new_insts: &mut Vec<VirtRvInst>) {
        // 宏来简化操作数物化
        macro_rules! materialize_slot {
            ($slot:expr, $tmp_idx:expr) => {
                self.materialize_slot(*$slot, $tmp_idx, new_insts)
            };
        }
        macro_rules! materialize_fslot {
            ($fslot:expr, $tmp_idx:expr) => {
                self.materialize_fslot(*$fslot, $tmp_idx, new_insts)
            };
        }
        macro_rules! commit_slot {
            ($vreg:expr, $preg_slot:expr) => {
                self.commit_slot(*$vreg, $preg_slot, new_insts)
            };
        }
        macro_rules! commit_fslot {
            ($vfreg:expr, $preg_fslot:expr) => {
                self.commit_fslot(*$vfreg, $preg_fslot, new_insts)
            };
        }

        // --- 关键修复：先克隆指令，避免借用冲突 ---
        // 我们将对克隆出来的 `new_inst` 进行修改，而不是原始的 `inst`。
        let mut new_inst = inst.clone();

        use VirtRvInst::*;
        match inst {
            Add(d, s1, s2)
            | Sub(d, s1, s2)
            | Mul(d, s1, s2)
            | Div(d, s1, s2)
            | Rem(d, s1, s2)
            | Divu(d, s1, s2)
            | Remu(d, s1, s2)
            | Addw(d, s1, s2)
            | Subw(d, s1, s2)
            | Mulw(d, s1, s2)
            | Divw(d, s1, s2)
            | Remw(d, s1, s2)
            | And(d, s1, s2)
            | Or(d, s1, s2)
            | Xor(d, s1, s2)
            | Sll(d, s1, s2)
            | Srl(d, s1, s2)
            | Sra(d, s1, s2)
            | Sllw(d, s1, s2)
            | Srlw(d, s1, s2)
            | Sraw(d, s1, s2)
            | Slt(d, s1, s2)
            | Sltu(d, s1, s2) => {
                let p_s1 = materialize_slot!(s1, 0);
                let p_s2 = materialize_slot!(s2, 1);
                let p_d = self.get_dest_slot(d);
                new_inst.set_operands(&[p_d.into(), p_s1.into(), p_s2.into()]);
                new_insts.push(new_inst);
                commit_slot!(d, p_d);
            }
            // --- 关键修复：分离 match 分支 ---
            // 分支 1: 处理带 i32 立即数的指令
            Addi(d, s, imm)
            | Addiw(d, s, imm)
            | Xori(d, s, imm)
            | Slti(d, s, imm)
            | Sltiu(d, s, imm) => {
                let p_s = materialize_slot!(s, 0);
                let p_d = self.get_dest_slot(d);
                new_inst.set_operands(&[p_d.into(), p_s.into(), (*imm).into()]);
                new_insts.push(new_inst);
                commit_slot!(d, p_d);
            }
            // 分支 2: 处理带 u32 立即数（移位量）的指令
            Slli(d, s, imm)
            | Srli(d, s, imm)
            | Srai(d, s, imm)
            | Slliw(d, s, imm)
            | Srliw(d, s, imm)
            | Sraiw(d, s, imm) => {
                let p_s = materialize_slot!(s, 0);
                let p_d = self.get_dest_slot(d);
                // (*imm).into() 现在将调用为 u32 实现的 From trait
                new_inst.set_operands(&[p_d.into(), p_s.into(), (*imm).into()]);
                new_insts.push(new_inst);
                commit_slot!(d, p_d);
            }
            Seqz(d, s) | Snez(d, s) | SextW(d, s) | Neg(d, s) | Mv(d, s) => {
                let p_s = materialize_slot!(s, 0);
                let p_d = self.get_dest_slot(d);
                new_inst.set_operands(&[p_d.into(), p_s.into()]);
                new_insts.push(new_inst);
                commit_slot!(d, p_d);
            }
            Lw(d, base, _) | Ld(d, base, _) => {
                let p_base = materialize_slot!(base, 0);
                let p_d = self.get_dest_slot(d);
                new_inst.set_operands(&[p_d.into(), p_base.into()]);
                new_insts.push(new_inst);
                commit_slot!(d, p_d);
            }
            Sw(src, base, _) | Sd(src, base, _) => {
                let p_src = materialize_slot!(src, 0);
                let p_base = materialize_slot!(base, 1);
                new_inst.set_operands(&[p_src.into(), p_base.into()]);
                new_insts.push(new_inst);
            }
            Fld(d, base, _) => {
                let p_base = materialize_slot!(base, 0);
                let p_d = self.get_dest_fslot(d);
                new_inst.set_operands(&[p_d.into(), p_base.into()]);
                new_insts.push(new_inst);
                commit_fslot!(d, p_d);
            }
            Fsd(src, base, _) => {
                let p_src = materialize_fslot!(src, 0);
                let p_base = materialize_slot!(base, 1);
                new_inst.set_operands(&[p_src.into(), p_base.into()]);
                new_insts.push(new_inst);
            }
            FaddD(d, s1, s2) | FsubD(d, s1, s2) | FmulD(d, s1, s2) | FdivD(d, s1, s2) => {
                let p_s1 = materialize_fslot!(s1, 0);
                let p_s2 = materialize_fslot!(s2, 1);
                let p_d = self.get_dest_fslot(d);
                new_inst.set_operands(&[p_d.into(), p_s1.into(), p_s2.into()]);
                new_insts.push(new_inst);
                commit_fslot!(d, p_d);
            }
            FeqD(d, s1, s2) | FltD(d, s1, s2) | FleD(d, s1, s2) => {
                let p_s1 = materialize_fslot!(s1, 0);
                let p_s2 = materialize_fslot!(s2, 1);
                let p_d = self.get_dest_slot(d);
                new_inst.set_operands(&[p_d.into(), p_s1.into(), p_s2.into()]);
                new_insts.push(new_inst);
                commit_slot!(d, p_d);
            }
            FcvtDS(d, s) | FnegD(d, s) | FmvD(d, s) => {
                let p_s = materialize_fslot!(s, 0);
                let p_d = self.get_dest_fslot(d);
                new_inst.set_operands(&[p_d.into(), p_s.into()]);
                new_insts.push(new_inst);
                commit_fslot!(d, p_d);
            }
            FcvtDW(d, s) => {
                let p_s = materialize_slot!(s, 0);
                let p_d = self.get_dest_fslot(d);
                new_inst.set_operands(&[p_d.into(), p_s.into()]);
                new_insts.push(new_inst);
                commit_fslot!(d, p_d);
            }
            FcvtWD(d, s) => {
                let p_s = materialize_fslot!(s, 0);
                let p_d = self.get_dest_slot(d);
                new_inst.set_operands(&[p_d.into(), p_s.into()]);
                new_insts.push(new_inst);
                commit_slot!(d, p_d);
            }
            FmvXW(d, s) => {
                let p_s = materialize_slot!(s, 0);
                let p_d = self.get_dest_fslot(d);
                new_inst.set_operands(&[p_d.into(), p_s.into()]);
                new_insts.push(new_inst);
                commit_fslot!(d, p_d);
            }
            FmvWX(d, s) => {
                let p_s = materialize_fslot!(s, 0);
                let p_d = self.get_dest_slot(d);
                new_inst.set_operands(&[p_d.into(), p_s.into()]);
                new_insts.push(new_inst);
                commit_slot!(d, p_d);
            }
            Li(d, _) | La(d, _) | Lga(d, _) | StackAlloc { dest: d, .. } => {
                let p_d = self.get_dest_slot(d);
                new_inst.set_operands(&[p_d.into()]);
                new_insts.push(new_inst);
                commit_slot!(d, p_d);
            }
            Call {
                dest, args, fargs, ..
            } => {
                // Materialize all args before the call
                let p_args: Vec<_> = args
                    .iter()
                    .enumerate()
                    .map(|(i, s)| self.materialize_slot(*s, i % 2, new_insts))
                    .collect();
                let p_fargs: Vec<_> = fargs
                    .iter()
                    .enumerate()
                    .map(|(i, s)| self.materialize_fslot(*s, i % 2, new_insts))
                    .collect();

                new_inst.set_operands(&[p_args.into(), p_fargs.into()]);
                new_insts.push(new_inst);

                // Commit destination after the call
                match dest {
                    vr::CallDest::Int(d) => {
                        let p_d = self.get_dest_slot(d);
                        // The return value is already in the correct physical register (a0)
                        // If p_d is different, we need a move.
                        if p_d.0 != self.target.return_val_reg as u32 {
                            new_insts
                                .push(VirtRvInst::Mv(p_d, Slot(self.target.return_val_reg as u32)));
                        }
                        self.commit_slot(*d, p_d, new_insts);
                    }
                    vr::CallDest::Float(d) => {
                        let p_d = self.get_dest_fslot(d);
                        if p_d.0
                            != (self.target.float_return_val_reg as u32 - PhysicalReg::Ft0 as u32)
                        {
                            new_insts.push(VirtRvInst::FmvD(
                                p_d,
                                FSlot(
                                    self.target.float_return_val_reg as u32
                                        - PhysicalReg::Ft0 as u32,
                                ),
                            ));
                        }
                        self.commit_fslot(*d, p_d, new_insts);
                    }
                    vr::CallDest::None => {}
                }
            }
            CallIndirect { .. } => unimplemented!("Rewriter for CallIndirect"),
        }
    }

    /// 重写终结符。
    fn rewrite_term(&self, term: &mut VirtRvTerm, new_insts: &mut Vec<VirtRvInst>) {
        use VirtRvTerm::*;
        match term {
            J(_) | Unreachable => {} // No operands to rewrite
            Branch { cond, .. } => {
                *cond = self.materialize_slot(*cond, 0, new_insts);
            }
            Ret { int_val, float_val } => {
                if let Some(s) = int_val {
                    *s = self.materialize_slot(*s, 0, new_insts);
                }
                if let Some(fs) = float_val {
                    *fs = self.materialize_fslot(*fs, 0, new_insts);
                }
            }
            TailCall { .. } | TailCallIndirect { .. } => unimplemented!("Rewriter for TailCall"),
        }
        // 关键修复：删除这一行。
        // Rewriter 的工作是修改块内的指令和终结符，而不是将终结符转换为指令。
        // 转换工作由后续的 Lowerer Pass 完成。
        // new_insts.push(VirtRvInst::from_term(term.clone()));
    }

    /// Helper: 确保一个虚拟寄存器 `vreg` 的值在一个物理寄存器中。
    /// 如果 `vreg` 已分配，返回其物理寄存器。
    /// 如果 `vreg` 已溢出，生成加载指令到指定的临时寄存器，并返回该临时寄存器。
    fn materialize_slot(
        &self,
        vreg: Slot,
        tmp_idx: usize,
        new_insts: &mut Vec<VirtRvInst>,
    ) -> Slot {
        if let Some(&preg) = self.allocation.int_map.get(&vreg) {
            Slot(preg as u32)
        } else if let Some(&offset) = self.spill_offsets.get(&LiveReg::Int(vreg)) {
            let tmp_reg = self.temp_int_regs[tmp_idx];
            new_insts.push(VirtRvInst::Ld(
                Slot(tmp_reg as u32),
                Slot(self.target.frame_pointer_reg as u32),
                offset,
            ));
            Slot(tmp_reg as u32)
        } else {
            vreg // Dead code, should not happen in well-formed IR
        }
    }

    fn materialize_fslot(
        &self,
        vreg: FSlot,
        tmp_idx: usize,
        new_insts: &mut Vec<VirtRvInst>,
    ) -> FSlot {
        if let Some(&preg) = self.allocation.float_map.get(&vreg) {
            FSlot(preg as u32 - PhysicalReg::Ft0 as u32)
        } else if let Some(&offset) = self.spill_offsets.get(&LiveReg::Float(vreg)) {
            let tmp_reg = self.temp_float_regs[tmp_idx];
            new_insts.push(VirtRvInst::Fld(
                FSlot(tmp_reg as u32 - PhysicalReg::Ft0 as u32),
                Slot(self.target.frame_pointer_reg as u32),
                offset,
            ));
            FSlot(tmp_reg as u32 - PhysicalReg::Ft0 as u32)
        } else {
            vreg
        }
    }

    /// Helper: 获取一个目标虚拟寄存器将被写入的物理寄存器。
    /// 如果已分配，返回其物理寄存器。
    /// 如果已溢出，返回一个临时寄存器。
    fn get_dest_slot(&self, vreg: &Slot) -> Slot {
        if let Some(&preg) = self.allocation.int_map.get(vreg) {
            Slot(preg as u32)
        } else if self.spill_offsets.contains_key(&LiveReg::Int(*vreg)) {
            // --- 根本性修复：为溢出的目标操作数，总是选择第一个临时寄存器 (t5) ---
            // 这可以安全地重用第一个源操作数的临时寄存器（如果它也被溢出），
            // 从而避免与可能使用第二个临时寄存器 (t6) 的第二个源操作数发生冲突。
            // 例如，对于 add d, s1, s2，如果三者都溢出，代码会是：
            //   ld t5, [stack_for_s1]
            //   ld t6, [stack_for_s2]
            //   add t5, t5, t6  <-- 安全！t5的旧值被读取后才被覆盖。
            //   sd t5, [stack_for_d]
            Slot(self.temp_int_regs[0] as u32)
        } else {
            *vreg
        }
    }

    fn get_dest_fslot(&self, vreg: &FSlot) -> FSlot {
        if let Some(&preg) = self.allocation.float_map.get(vreg) {
            FSlot(preg as u32 - PhysicalReg::Ft0 as u32)
        } else if self.spill_offsets.contains_key(&LiveReg::Float(*vreg)) {
            // --- 根本性修复：同样，为浮点目标使用第一个临时寄存器 (ft10) ---
            FSlot(self.temp_float_regs[0] as u32 - PhysicalReg::Ft0 as u32)
        } else {
            *vreg
        }
    }

    /// Helper: 如果一个目标虚拟寄存器被溢出，则在指令执行后，
    /// 生成一条从临时寄存器存储回其栈槽的指令。
    fn commit_slot(&self, vreg: Slot, preg_slot: Slot, new_insts: &mut Vec<VirtRvInst>) {
        if let Some(&offset) = self.spill_offsets.get(&LiveReg::Int(vreg)) {
            new_insts.push(VirtRvInst::Sd(
                preg_slot,
                Slot(self.target.frame_pointer_reg as u32),
                offset,
            ));
        }
    }

    fn commit_fslot(&self, vreg: FSlot, preg_fslot: FSlot, new_insts: &mut Vec<VirtRvInst>) {
        if let Some(&offset) = self.spill_offsets.get(&LiveReg::Float(vreg)) {
            new_insts.push(VirtRvInst::Fsd(
                preg_fslot,
                Slot(self.target.frame_pointer_reg as u32),
                offset,
            ));
        }
    }
}
