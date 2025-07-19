//! IR Rewriter for Register Allocation.
//!
//! 此模块负责两个关键转换：
//! 1.  **溢出代码插入**: 当着色算法无法为虚拟寄存器找到颜色时，它会决定“溢出”该寄存器。
//!     此模块将重写函数体，在定义溢出寄存器后插入 Store 指令将其存入栈中，
//!     并在使用它之前插入 Load 指令从栈中加载。此过程会引入新的临时虚拟寄存器。
//! 2.  **最终分配应用**: 成功找到着色方案后，此模块将代码中所有虚拟寄存器
//!     替换为其分配到的物理寄存器，完成分配过程。

use super::{
    color::{Allocation, SpillSet},
    liveness::{LiveReg, get_inst_use_def, get_term_use_def},
    target_info::{PhysicalReg, TargetInfo},
};
use crate::{
    regalloc_log,
    virtual_rv::ir::{self as vr, VirtRvFunc, VirtRvInst, VirtRvTerm},
};
use std::collections::HashMap;

// --- 公共 API ---

/// 根据溢出集重写函数，插入加载和存储指令。
pub fn rewrite_for_spill(func: &mut vr::VirtRvFunc, spills: &SpillSet, target: &TargetInfo) {
    let mut rewriter = SpillRewriter::new(func, spills, target);
    rewriter.run();
}

/// 将成功的寄存器分配方案应用到函数代码中。
pub fn apply_allocation(func: &mut vr::VirtRvFunc, allocation: &Allocation) {
    regalloc_log!(info, "应用最终寄存器分配方案到函数 '{}'", func.name);

    let mut final_map: HashMap<LiveReg, LiveReg> = HashMap::new();
    for (vreg, preg) in allocation {
        final_map.insert(*vreg, physical_to_livereg(*preg));
    }

    for block in func.blocks.values_mut() {
        let original_insts = std::mem::take(&mut block.insts);
        let mut new_insts = Vec::with_capacity(original_insts.len());

        for inst in original_insts {
            // --- 关键修复：简化 Call 指令处理逻辑 ---

            // 1. 对所有指令（包括Call）统一进行寄存器重映射
            let mut rewritten_inst = inst.clone();
            rewritten_inst.remap_regs(&final_map);
            new_insts.push(rewritten_inst);

            // 2. 如果刚刚处理的是一条有返回值的 Call 指令，
            //    则在其后插入一条必要的 move 指令。
            if let vr::VirtRvInst::Call { dest, .. } = &inst {
                if let Some(vreg) = call_dest_to_livereg(*dest) {
                    // 找到为该调用结果分配的物理寄存器
                    if let Some(&preg_livereg) = final_map.get(&vreg) {
                        // 获取ABI规定的物理返回寄存器
                        let return_livereg =
                            physical_to_livereg(get_return_reg_for_livereg(vreg));

                        // 如果分配到的寄存器和ABI返回寄存器不同，则需要移动
                        if preg_livereg != return_livereg {
                            let mv_inst = create_move_inst(preg_livereg, return_livereg);
                            new_insts.push(mv_inst);
                        }
                    }
                    // 如果 vreg 被溢出，则不执行任何操作，因为溢出代码已经处理了它。
                }
            }
        }
        block.insts = new_insts;
        block.term.remap_regs(&final_map);
    }

    // 清空函数签名中的虚拟寄存器列表，因为它们已过时
    func.args.clear();
    func.fargs.clear();
}

// --- 内部实现 ---

/// 封装溢出重写逻辑的结构体。
struct SpillRewriter<'a> {
    func: &'a mut vr::VirtRvFunc,
    spills: &'a SpillSet,
    target: &'a TargetInfo,
    spill_map: HashMap<LiveReg, i32>,
    next_stack_offset: i32,
}

impl<'a> SpillRewriter<'a> {
    fn new(func: &'a mut vr::VirtRvFunc, spills: &'a SpillSet, target: &'a TargetInfo) -> Self {
        Self {
            func,
            spills,
            target,
            spill_map: HashMap::new(),
            // 栈向下增长，所以偏移量为负。为简单起见，所有槽都为8字节以保证对齐。
            next_stack_offset: -8,
        }
    }

    /// 执行完整的重写流程。
    fn run(&mut self) {
        if self.spills.is_empty() {
            return;
        }
        regalloc_log!(
            info,
            "重写函数 '{}' 以处理 {} 个溢出节点",
            self.func.name,
            self.spills.len()
        );

        self.allocate_stack_slots();

        // 修复借用冲突：先收集块标签，再逐个处理块，避免对 self 的长期可变借用。
        let block_labels: Vec<_> = self.func.blocks.keys().copied().collect();
        for label in block_labels {
            // 从块中取出所有指令和终结符进行处理
            let (original_insts, mut term) = {
                let block = self.func.blocks.get_mut(&label).unwrap();
                (std::mem::take(&mut block.insts), block.term.clone())
            };

            let mut new_insts = Vec::with_capacity(original_insts.len() * 2);
            for inst in &original_insts {
                self.rewrite_instruction(inst, &mut new_insts);
            }

            self.rewrite_terminator(&mut term, &mut new_insts);

            // 将重写后的指令和终结符放回块中
            let block = self.func.blocks.get_mut(&label).unwrap();
            block.insts = new_insts;
            block.term = term;
        }
    }

    /// 为所有需要溢出的虚拟寄存器分配栈槽，并更新函数的栈大小。
    fn allocate_stack_slots(&mut self) {
        for &spilled_reg in self.spills {
            self.spill_map.insert(spilled_reg, self.next_stack_offset);
            self.next_stack_offset -= 8; // 假设所有溢出都占用8字节
        }

        // 严谨实现：计算最终需要的栈大小并进行16字节对齐（RISC-V ABI 要求）。
        let required_size = self.next_stack_offset.abs() as u32;
        self.func.layout.stack_size = (required_size + 15) & !15;
    }

    /// 重写单条指令，插入加载/存储。
    fn rewrite_instruction(&mut self, inst: &vr::VirtRvInst, new_insts: &mut Vec<vr::VirtRvInst>) {
        let (uses, defs) = get_inst_use_def(inst, self.target);
        let mut replacement_map: HashMap<LiveReg, LiveReg> = HashMap::new();
        let frame_pointer = vr::Slot(self.target.frame_pointer_reg as u32);

        // 修复借用冲突：先收集需要重载的信息，再执行修改。
        let mut reloads_needed = Vec::new();
        for used_reg in &uses {
            if let Some(&offset) = self.spill_map.get(used_reg) {
                reloads_needed.push((*used_reg, offset));
            }
        }

        // 1. 为所有被使用的溢出寄存器插入重载 (Load) 指令
        for (used_reg, offset) in reloads_needed {
            let temp_reg = self.new_temp_for(used_reg);
            let load_inst = match temp_reg {
                // 关键修复：使用 Ld (64位加载)
                LiveReg::Int(slot) => vr::VirtRvInst::Ld(slot, frame_pointer, offset),
                LiveReg::Float(fslot) => vr::VirtRvInst::Fld(fslot, frame_pointer, offset),
            };
            new_insts.push(load_inst);
            replacement_map.insert(used_reg, temp_reg);
        }

        // 2. 用新的临时寄存器替换原指令中的使用点
        let mut rewritten_inst = inst.clone();
        rewritten_inst.remap_regs(&replacement_map);
        new_insts.push(rewritten_inst);

        // 3. 为所有被定义的溢出寄存器插入溢出 (Store) 指令
        for def_reg in &defs {
            if let Some(&offset) = self.spill_map.get(def_reg) {
                let store_inst = match def_reg {
                    // 关键修复：使用 Sd (64位存储)
                    LiveReg::Int(slot) => vr::VirtRvInst::Sd(*slot, frame_pointer, offset),
                    LiveReg::Float(fslot) => vr::VirtRvInst::Fsd(*fslot, frame_pointer, offset),
                };
                new_insts.push(store_inst);
            }
        }
    }

    /// 重写终结符，主要处理其使用的寄存器。
    fn rewrite_terminator(
        &mut self,
        term: &mut vr::VirtRvTerm,
        insts_before_term: &mut Vec<vr::VirtRvInst>,
    ) {
        let (uses, _) = get_term_use_def(term, self.target);
        let mut replacement_map: HashMap<LiveReg, LiveReg> = HashMap::new();
        let frame_pointer = vr::Slot(self.target.frame_pointer_reg as u32);

        // 修复借用冲突：同样先收集信息再修改。
        let mut reloads_needed = Vec::new();
        for used_reg in &uses {
            if let Some(&offset) = self.spill_map.get(used_reg) {
                reloads_needed.push((*used_reg, offset));
            }
        }

        for (used_reg, offset) in reloads_needed {
            let temp_reg = self.new_temp_for(used_reg);
            let load_inst = match temp_reg {
                // 关键修复：使用 Ld (64位加载)
                LiveReg::Int(slot) => vr::VirtRvInst::Ld(slot, frame_pointer, offset),
                LiveReg::Float(fslot) => vr::VirtRvInst::Fld(fslot, frame_pointer, offset),
            };
            insts_before_term.push(load_inst);
            replacement_map.insert(used_reg, temp_reg);
        }

        term.remap_regs(&replacement_map);
    }

    /// 为给定的溢出寄存器创建一个新的同类型临时虚拟寄存器。
    fn new_temp_for(&mut self, reg: LiveReg) -> LiveReg {
        match reg {
            LiveReg::Int(_) => {
                let slot = vr::Slot(self.func.slot_count);
                self.func.slot_count += 1;
                LiveReg::Int(slot)
            }
            LiveReg::Float(_) => {
                let fslot = vr::FSlot(self.func.fslot_count);
                self.func.fslot_count += 1;
                LiveReg::Float(fslot)
            }
        }
    }
}

/// 一个帮助在 IR 节点中替换寄存器的 trait。
trait RemapRegs {
    fn remap_regs(&mut self, map: &HashMap<LiveReg, LiveReg>);
}

impl RemapRegs for vr::VirtRvInst {
    fn remap_regs(&mut self, map: &HashMap<LiveReg, LiveReg>) {
        let mut remap_s = |s: &mut vr::Slot| {
            if let Some(&LiveReg::Int(new_s)) = map.get(&LiveReg::Int(*s)) {
                *s = new_s;
            }
        };
        let mut remap_f = |fs: &mut vr::FSlot| {
            if let Some(&LiveReg::Float(new_fs)) = map.get(&LiveReg::Float(*fs)) {
                *fs = new_fs;
            }
        };
        let mut remap_dest = |dest: &mut vr::CallDest| match dest {
            vr::CallDest::Int(s) => remap_s(s),
            vr::CallDest::Float(fs) => remap_f(fs),
            vr::CallDest::None => {}
        };

        use vr::VirtRvInst::*;
        match self {
            Add(d, s1, s2)
            | Sub(d, s1, s2)
            | Mul(d, s1, s2)
            | Div(d, s1, s2)
            | Divu(d, s1, s2)
            | Rem(d, s1, s2)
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
                remap_s(d);
                remap_s(s1);
                remap_s(s2);
            }
            Addi(d, s, _)
            | Addiw(d, s, _)
            | Xori(d, s, _)
            | Slti(d, s, _)
            | Sltiu(d, s, _)
            | Slli(d, s, _)
            | Srli(d, s, _)
            | Srai(d, s, _)
            | Slliw(d, s, _)
            | Srliw(d, s, _)
            | Sraiw(d, s, _) => {
                remap_s(d);
                remap_s(s);
            }
            Seqz(d, s) | Snez(d, s) | SextW(d, s) | Neg(d, s) | Mv(d, s) => {
                remap_s(d);
                remap_s(s);
            }
            Lw(d, base, _) | Ld(d, base, _) => {
                remap_s(d);
                remap_s(base);
            }
            Sw(src, base, _) | Sd(src, base, _) => {
                remap_s(src);
                remap_s(base);
            }
            Fld(d, base, _) => {
                remap_f(d);
                remap_s(base);
            }
            Fsd(src, base, _) => {
                remap_f(src);
                remap_s(base);
            }
            FaddD(d, s1, s2) | FsubD(d, s1, s2) | FmulD(d, s1, s2) | FdivD(d, s1, s2) => {
                remap_f(d);
                remap_f(s1);
                remap_f(s2);
            }
            FeqD(d, s1, s2) | FltD(d, s1, s2) | FleD(d, s1, s2) => {
                remap_s(d);
                remap_f(s1);
                remap_f(s2);
            }
            FcvtDS(d, s) => {
                remap_f(d);
                remap_f(s);
            }
            FcvtDW(d, s) => {
                remap_f(d);
                remap_s(s);
            }
            FcvtWD(d, s) => {
                remap_s(d);
                remap_f(s);
            }
            FnegD(d, s) | FmvD(d, s) => {
                remap_f(d);
                remap_f(s);
            }
            FmvXW(d, s) => {
                remap_f(d);
                remap_s(s);
            }
            FmvWX(d, s) => {
                remap_s(d);
                remap_f(s);
            }
            Li(d, _) | La(d, _) | Lga(d, _) => {
                remap_s(d);
            }
            Call {
                dest, args, fargs, ..
            } => {
                remap_dest(dest);
                args.iter_mut().for_each(|s| remap_s(s));
                fargs.iter_mut().for_each(|fs| remap_f(fs));
            }
            CallIndirect {
                dest,
                func_ptr,
                args,
                fargs,
            } => {
                remap_dest(dest);
                remap_s(func_ptr);
                args.iter_mut().for_each(|s| remap_s(s));
                fargs.iter_mut().for_each(|fs| remap_f(fs));
            }
            StackAlloc { dest, .. } => {
                remap_s(dest);
            }
        }
    }
}

impl RemapRegs for vr::VirtRvTerm {
    fn remap_regs(&mut self, map: &HashMap<LiveReg, LiveReg>) {
        let mut remap_s = |s: &mut vr::Slot| {
            if let Some(&LiveReg::Int(new_s)) = map.get(&LiveReg::Int(*s)) {
                *s = new_s;
            }
        };
        let mut remap_f = |fs: &mut vr::FSlot| {
            if let Some(&LiveReg::Float(new_fs)) = map.get(&LiveReg::Float(*fs)) {
                *fs = new_fs;
            }
        };

        use vr::VirtRvTerm::*;
        match self {
            J(_) | Unreachable => {}
            Branch { cond, .. } => {
                remap_s(cond);
            }
            Ret { int_val, float_val } => {
                if let Some(s) = int_val {
                    remap_s(s);
                }
                if let Some(fs) = float_val {
                    remap_f(fs);
                }
            }
            TailCall { args, fargs, .. } => {
                args.iter_mut().for_each(|s| remap_s(s));
                fargs.iter_mut().for_each(|fs| remap_f(fs));
            }
            TailCallIndirect {
                func_ptr,
                args,
                fargs,
            } => {
                remap_s(func_ptr);
                args.iter_mut().for_each(|s| remap_s(s));
                fargs.iter_mut().for_each(|fs| remap_f(fs));
            }
        }
    }
}

/// 辅助函数：将物理寄存器转换为 LiveReg 表示。
fn physical_to_livereg(preg: PhysicalReg) -> LiveReg {
    use PhysicalReg::*;
    let preg_u32 = preg as u32;

    // 修复：使用 if/else if 代替不支持的 enum 范围模式
    if preg_u32 <= T6 as u32 {
        // 这是一个通用寄存器
        LiveReg::Int(vr::Slot(preg_u32))
    } else if preg_u32 <= Ft11 as u32 {
        // 这是一个浮点寄存器
        // 浮点寄存器 f0, f1, ... 对应 FSlot(0), FSlot(1), ...
        LiveReg::Float(vr::FSlot(preg_u32 - (Ft0 as u32)))
    } else {
        // 这不应该发生，除非 target_info.rs 中的定义有误
        panic!("无法将无效的物理寄存器 {:?} 转换为 LiveReg", preg);
    }
}

// --- 在文件末尾添加以下几个辅助函数 ---

/// 辅助函数：将 CallDest 转换为 LiveReg（如果可能）。
fn call_dest_to_livereg(dest: vr::CallDest) -> Option<LiveReg> {
    match dest {
        vr::CallDest::Int(s) => Some(LiveReg::Int(s)),
        vr::CallDest::Float(f) => Some(LiveReg::Float(f)),
        vr::CallDest::None => None,
    }
}

/// 辅助函数：根据 LiveReg 类型获取对应的物理返回寄存器。
fn get_return_reg_for_livereg(reg: LiveReg) -> PhysicalReg {
    match reg {
        LiveReg::Int(_) => PhysicalReg::A0,
        LiveReg::Float(_) => PhysicalReg::Fa0,
    }
}

/// 辅助函数：根据 LiveReg 类型创建对应的 move 指令。
fn create_move_inst(dest: LiveReg, src: LiveReg) -> vr::VirtRvInst {
    match (dest, src) {
        (LiveReg::Int(d), LiveReg::Int(s)) => vr::VirtRvInst::Mv(d, s),
        (LiveReg::Float(d), LiveReg::Float(s)) => vr::VirtRvInst::FmvD(d, s),
        _ => panic!("Mismatched types for move instruction"),
    }
}
