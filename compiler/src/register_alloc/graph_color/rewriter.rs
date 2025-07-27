//! 负责在寄存器分配后重写函数代码。
//!
//! 这包括两个主要任务：
//! 1. **成功分配后**: 将所有虚拟寄存器操作数替换为分配给它们的物理寄存器，
//!    并移除因合并而变得多余的移动指令。
//! 2. **需要溢出时**: 为被选为溢出的虚拟寄存器在每次使用前插入加载指令，
//!    在每次定义后插入存储指令。

use crate::{
    register_alloc::{
        liveness::{LiveReg, get_inst_use_def, get_term_use_def},
        target_info::{PhysicalReg, TargetInfo},
    },
    virtual_rv::ir::{CallDest, FSlot, Slot, VirtRvFunc, VirtRvInst, VirtRvTerm},
};
use std::collections::{HashMap, HashSet};

pub struct Rewriter<'a> {
    // 优化：使用 Vec 切片引用代替 HashMap
    int_allocations: &'a [Option<PhysicalReg>],
    float_allocations: &'a [Option<PhysicalReg>],
    target: &'a TargetInfo,
}

impl<'a> Rewriter<'a> {
    pub fn new(
        int_allocations: &'a [Option<PhysicalReg>],
        float_allocations: &'a [Option<PhysicalReg>],
        target: &'a TargetInfo,
    ) -> Self {
        Self {
            int_allocations,
            float_allocations,
            target,
        }
    }

    /// 成功分配后，重写整个函数。
    pub fn rewrite_function(&mut self, func: &mut VirtRvFunc) {
        for block in func.blocks.values_mut() {
            let mut new_insts = Vec::with_capacity(block.insts.len());
            for inst in std::mem::take(&mut block.insts) {
                if self.is_coalesced_move(&inst) {
                    continue;
                }
                new_insts.push(self.rewrite_inst(inst));
            }
            block.insts = new_insts;
            block.term = self.rewrite_term(block.term.clone());
        }
    }

    pub fn rewrite_for_spills(
        func: &mut VirtRvFunc,
        spills: &HashSet<LiveReg>,
        target: &TargetInfo,
    ) {
        // --- 关键修复：解构 func 以分离对字段的可变借用 ---
        // 这样我们就可以在迭代 `blocks` 的同时修改 `slot_count` 和 `layout`。
        let VirtRvFunc {
            blocks,
            slot_count,
            fslot_count,
            layout,
            .. // 其他字段在此函数中是只读的
        } = func;

        // 1. 为所有溢出的虚拟寄存器分配栈槽。
        let mut spill_map = HashMap::new();
        for &spilled_reg in spills {
            // 假设所有溢出值都使用8字节对齐的槽
            let size = 8;
            let align = 8;
            let offset = layout.allocate_stack_slot(size, align);
            spill_map.insert(spilled_reg, offset);
        }

        // 确保溢出区域大小是16字节对齐的
        layout.spill_area_size = (layout.spill_area_size + 15) & !15;
        // 使用帧指针 (s0) 作为基址来访问溢出槽
        let fp_slot = Slot(target.frame_pointer_reg as u32);

        // 2. 遍历每一个基本块，独立地重写它们
        for block in blocks.values_mut() {
            let mut new_insts = Vec::with_capacity(block.insts.len() * 2);

            // 4. 遍历块中的每一条原始指令
            for inst in std::mem::take(&mut block.insts) {
                let (uses, defs) = get_inst_use_def(&inst, target);
                let mut rewritten_inst = inst.clone();

                // --- 5. 处理所有使用的寄存器 (Uses) ---
                for u in &uses {
                    // 如果这个 use 是一个溢出寄存器
                    if let Some(&offset) = spill_map.get(u) {
                        // --- 关键修复：不再检查或复用，总是创建新的临时寄存器 ---
                        let new_temp = match u {
                            LiveReg::Int(_) => {
                                let id = *slot_count;
                                *slot_count += 1;
                                LiveReg::Int(Slot(id))
                            }
                            LiveReg::Float(_) => {
                                let id = *fslot_count;
                                *fslot_count += 1;
                                LiveReg::Float(FSlot(id))
                            }
                        };
                        let load_inst = match new_temp {
                            LiveReg::Int(s) => VirtRvInst::Ld(s, fp_slot, offset),
                            LiveReg::Float(f) => VirtRvInst::Flw(f, fp_slot, offset),
                        };
                        new_insts.push(load_inst);

                        // 将指令中的 u 重映射到其对应的临时寄存器
                        rewritten_inst.remap_operands(&HashMap::from([(*u, new_temp)]));
                    }
                }

                // --- 6. 处理所有定义的寄存器 (Defs) ---
                let mut stores_to_add = Vec::new();
                for d in &defs {
                    // 如果这个 def 是一个溢出寄存器
                    if let Some(&offset) = spill_map.get(d) {
                        // --- 关键修复：总是创建新的临时寄存器 ---
                        let temp_reg = match d {
                            LiveReg::Int(_) => {
                                let id = *slot_count;
                                *slot_count += 1;
                                LiveReg::Int(Slot(id))
                            }
                            LiveReg::Float(_) => {
                                let id = *fslot_count;
                                *fslot_count += 1;
                                LiveReg::Float(FSlot(id))
                            }
                        };

                        // 将指令中的 d 重映射到其对应的临时寄存器
                        rewritten_inst.remap_operands(&HashMap::from([(*d, temp_reg)]));

                        // 在指令执行后，需要将临时寄存器中的新值存回栈中
                        let store_inst = match temp_reg {
                            LiveReg::Int(s) => VirtRvInst::Sd(s, fp_slot, offset),
                            LiveReg::Float(f) => VirtRvInst::Fsw(f, fp_slot, offset),
                        };
                        stores_to_add.push(store_inst);
                    }
                }

                // 将重写后的指令添加到新指令列表中
                new_insts.push(rewritten_inst);
                // 将所有需要的存储指令紧随其后添加
                new_insts.extend(stores_to_add);
            }

            // --- 7. 处理终结符指令 (Terminator) ---
            let (term_uses, _) = get_term_use_def(&block.term);
            if !term_uses.is_empty() {
                let mut prefix_insts = Vec::new();
                for u in &term_uses {
                    if let Some(&offset) = spill_map.get(u) {
                        // --- 关键修复：总是创建新的临时寄存器 ---
                        let new_temp = match u {
                            LiveReg::Int(_) => {
                                let id = *slot_count;
                                *slot_count += 1;
                                LiveReg::Int(Slot(id))
                            }
                            LiveReg::Float(_) => {
                                let id = *fslot_count;
                                *fslot_count += 1;
                                LiveReg::Float(FSlot(id))
                            }
                        };
                        let load_inst = match new_temp {
                            LiveReg::Int(s) => VirtRvInst::Ld(s, fp_slot, offset),
                            LiveReg::Float(f) => VirtRvInst::Flw(f, fp_slot, offset),
                        };
                        prefix_insts.push(load_inst);
                        block.term.remap_operands(&HashMap::from([(*u, new_temp)]));
                    }
                }
                // 将加载指令插入到终结符之前
                new_insts.extend(prefix_insts);
            }

            // 用新生成的指令列表替换旧的
            block.insts = new_insts;
        }
    }

    fn p_slot(&self, s: Slot) -> Slot {
        self.int_allocations
            .get(s.0 as usize)
            .and_then(|opt| *opt)
            .map_or(s, |p| p.into())
    }

    fn p_fslot(&self, f: FSlot) -> FSlot {
        self.float_allocations
            .get(f.0 as usize)
            .and_then(|opt| *opt)
            .map_or(f, |p| p.into())
    }

    fn is_coalesced_move(&self, inst: &VirtRvInst) -> bool {
        match inst {
            VirtRvInst::Mv(d, s) => self.p_slot(*d) == self.p_slot(*s),
            VirtRvInst::FmvS(d, s) => self.p_fslot(*d) == self.p_fslot(*s),
            _ => false,
        }
    }

    fn rewrite_inst(&self, inst: VirtRvInst) -> VirtRvInst {
        use VirtRvInst::*;
        match inst {
            Add(d, s1, s2) => Add(self.p_slot(d), self.p_slot(s1), self.p_slot(s2)),
            Sub(d, s1, s2) => Sub(self.p_slot(d), self.p_slot(s1), self.p_slot(s2)),
            Mul(d, s1, s2) => Mul(self.p_slot(d), self.p_slot(s1), self.p_slot(s2)),
            Div(d, s1, s2) => Div(self.p_slot(d), self.p_slot(s1), self.p_slot(s2)),
            Divu(d, s1, s2) => Divu(self.p_slot(d), self.p_slot(s1), self.p_slot(s2)),
            Rem(d, s1, s2) => Rem(self.p_slot(d), self.p_slot(s1), self.p_slot(s2)),
            Remu(d, s1, s2) => Remu(self.p_slot(d), self.p_slot(s1), self.p_slot(s2)),
            Addw(d, s1, s2) => Addw(self.p_slot(d), self.p_slot(s1), self.p_slot(s2)),
            Subw(d, s1, s2) => Subw(self.p_slot(d), self.p_slot(s1), self.p_slot(s2)),
            Mulw(d, s1, s2) => Mulw(self.p_slot(d), self.p_slot(s1), self.p_slot(s2)),
            Divw(d, s1, s2) => Divw(self.p_slot(d), self.p_slot(s1), self.p_slot(s2)),
            Remw(d, s1, s2) => Remw(self.p_slot(d), self.p_slot(s1), self.p_slot(s2)),
            And(d, s1, s2) => And(self.p_slot(d), self.p_slot(s1), self.p_slot(s2)),
            Or(d, s1, s2) => Or(self.p_slot(d), self.p_slot(s1), self.p_slot(s2)),
            Xor(d, s1, s2) => Xor(self.p_slot(d), self.p_slot(s1), self.p_slot(s2)),
            Sll(d, s1, s2) => Sll(self.p_slot(d), self.p_slot(s1), self.p_slot(s2)),
            Srl(d, s1, s2) => Srl(self.p_slot(d), self.p_slot(s1), self.p_slot(s2)),
            Sra(d, s1, s2) => Sra(self.p_slot(d), self.p_slot(s1), self.p_slot(s2)),
            Sllw(d, s1, s2) => Sllw(self.p_slot(d), self.p_slot(s1), self.p_slot(s2)),
            Srlw(d, s1, s2) => Srlw(self.p_slot(d), self.p_slot(s1), self.p_slot(s2)),
            Sraw(d, s1, s2) => Sraw(self.p_slot(d), self.p_slot(s1), self.p_slot(s2)),
            Slt(d, s1, s2) => Slt(self.p_slot(d), self.p_slot(s1), self.p_slot(s2)),
            Sltu(d, s1, s2) => Sltu(self.p_slot(d), self.p_slot(s1), self.p_slot(s2)),
            Addi(d, s, i) => Addi(self.p_slot(d), self.p_slot(s), i),
            Addiw(d, s, i) => Addiw(self.p_slot(d), self.p_slot(s), i),
            Xori(d, s, i) => Xori(self.p_slot(d), self.p_slot(s), i),
            Slti(d, s, i) => Slti(self.p_slot(d), self.p_slot(s), i),
            Sltiu(d, s, i) => Sltiu(self.p_slot(d), self.p_slot(s), i),
            Slli(d, s, i) => Slli(self.p_slot(d), self.p_slot(s), i),
            Srli(d, s, i) => Srli(self.p_slot(d), self.p_slot(s), i),
            Srai(d, s, i) => Srai(self.p_slot(d), self.p_slot(s), i),
            Slliw(d, s, i) => Slliw(self.p_slot(d), self.p_slot(s), i),
            Srliw(d, s, i) => Srliw(self.p_slot(d), self.p_slot(s), i),
            Sraiw(d, s, i) => Sraiw(self.p_slot(d), self.p_slot(s), i),
            Seqz(d, s) => Seqz(self.p_slot(d), self.p_slot(s)),
            Snez(d, s) => Snez(self.p_slot(d), self.p_slot(s)),
            SextW(d, s) => SextW(self.p_slot(d), self.p_slot(s)),
            Neg(d, s) => Neg(self.p_slot(d), self.p_slot(s)),
            Mv(d, s) => Mv(self.p_slot(d), self.p_slot(s)),
            Lw(d, b, o) => Lw(self.p_slot(d), self.p_slot(b), o),
            Sw(s, b, o) => Sw(self.p_slot(s), self.p_slot(b), o),
            Ld(d, b, o) => Ld(self.p_slot(d), self.p_slot(b), o),
            Sd(s, b, o) => Sd(self.p_slot(s), self.p_slot(b), o),
            Flw(d, b, o) => Flw(self.p_fslot(d), self.p_slot(b), o),
            Fsw(s, b, o) => Fsw(self.p_fslot(s), self.p_slot(b), o),
            FaddS(d, s1, s2) => FaddS(self.p_fslot(d), self.p_fslot(s1), self.p_fslot(s2)),
            FsubS(d, s1, s2) => FsubS(self.p_fslot(d), self.p_fslot(s1), self.p_fslot(s2)),
            FmulS(d, s1, s2) => FmulS(self.p_fslot(d), self.p_fslot(s1), self.p_fslot(s2)),
            FdivS(d, s1, s2) => FdivS(self.p_fslot(d), self.p_fslot(s1), self.p_fslot(s2)),
            FeqS(d, s1, s2) => FeqS(self.p_slot(d), self.p_fslot(s1), self.p_fslot(s2)),
            FltS(d, s1, s2) => FltS(self.p_slot(d), self.p_fslot(s1), self.p_fslot(s2)),
            FleS(d, s1, s2) => FleS(self.p_slot(d), self.p_fslot(s1), self.p_fslot(s2)),
            FcvtSW(d, s) => FcvtSW(self.p_fslot(d), self.p_slot(s)),
            FcvtWS(d, s, mode) => FcvtWS(self.p_slot(d), self.p_fslot(s), mode),
            FnegS(d, s) => FnegS(self.p_fslot(d), self.p_fslot(s)),
            FmvS(d, s) => FmvS(self.p_fslot(d), self.p_fslot(s)),
            // 修正: FmvXW (dest: FSlot, src: Slot)
            FmvXW(d, s) => FmvXW(self.p_fslot(d), self.p_slot(s)),
            // 修正: FmvWX (dest: Slot, src: FSlot)
            FmvWX(d, s) => FmvWX(self.p_slot(d), self.p_fslot(s)),
            Li(d, i) => Li(self.p_slot(d), i),
            La(d, l) => La(self.p_slot(d), l),
            Lga(d, l) => Lga(self.p_slot(d), l),
            Call {
                dest,
                func,
                args,
                fargs,
            } => Call {
                dest: dest.map_allocs(|s| self.p_slot(s), |f| self.p_fslot(f)),
                func,
                args: args.into_iter().map(|s| self.p_slot(s)).collect(),
                fargs: fargs.into_iter().map(|f| self.p_fslot(f)).collect(),
            },
            CallIndirect {
                dest,
                func_ptr,
                args,
                fargs,
            } => CallIndirect {
                dest: dest.map_allocs(|s| self.p_slot(s), |f| self.p_fslot(f)),
                func_ptr: self.p_slot(func_ptr),
                args: args.into_iter().map(|s| self.p_slot(s)).collect(),
                fargs: fargs.into_iter().map(|f| self.p_fslot(f)).collect(),
            },
            StackAlloc { .. } => panic!("StackAlloc should have been eliminated before rewriting."),
        }
    }

    fn rewrite_term(&self, term: VirtRvTerm) -> VirtRvTerm {
        use VirtRvTerm::*;
        match term {
            J(l) => J(l),
            Branch {
                cond,
                then_target,
                else_target,
            } => Branch {
                cond: self.p_slot(cond),
                then_target,
                else_target,
            },
            Ret { int_val, float_val } => Ret {
                int_val: int_val.map(|s| self.p_slot(s)),
                float_val: float_val.map(|f| self.p_fslot(f)),
            },
            TailCall { func, args, fargs } => TailCall {
                func,
                args: args.into_iter().map(|s| self.p_slot(s)).collect(),
                fargs: fargs.into_iter().map(|f| self.p_fslot(f)).collect(),
            },
            TailCallIndirect {
                func_ptr,
                args,
                fargs,
            } => TailCallIndirect {
                func_ptr: self.p_slot(func_ptr),
                args: args.into_iter().map(|s| self.p_slot(s)).collect(),
                fargs: fargs.into_iter().map(|f| self.p_fslot(f)).collect(),
            },
            Unreachable => Unreachable,
        }
    }
}

/// 一个 trait，用于将指令中的操作数（寄存器）进行重映射。
trait Remapable {
    fn remap_operands(&mut self, remap: &HashMap<LiveReg, LiveReg>);
}

impl Remapable for VirtRvInst {
    fn remap_operands(&mut self, remap: &HashMap<LiveReg, LiveReg>) {
        let remap_s = |s: &mut Slot| {
            if let Some(LiveReg::Int(new_s)) = remap.get(&LiveReg::Int(*s)) {
                *s = *new_s;
            }
        };
        let remap_f = |f: &mut FSlot| {
            if let Some(LiveReg::Float(new_f)) = remap.get(&LiveReg::Float(*f)) {
                *f = *new_f;
            }
        };

        use VirtRvInst::*;
        match self {
            // R-Type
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
            // I-Type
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
            // Unary
            Seqz(d, s) | Snez(d, s) | SextW(d, s) | Neg(d, s) | Mv(d, s) => {
                remap_s(d);
                remap_s(s);
            }
            // Load/Store
            Lw(d, b, _) | Ld(d, b, _) => {
                remap_s(d);
                remap_s(b);
            }
            Sw(s, b, _) | Sd(s, b, _) => {
                remap_s(s);
                remap_s(b);
            }
            // Float Load/Store
            Flw(d, b, _) => {
                remap_f(d);
                remap_s(b);
            }
            Fsw(s, b, _) => {
                remap_f(s);
                remap_s(b);
            }
            // Float R-Type
            FaddS(d, s1, s2) | FsubS(d, s1, s2) | FmulS(d, s1, s2) | FdivS(d, s1, s2) => {
                remap_f(d);
                remap_f(s1);
                remap_f(s2);
            }
            // Float Compare
            FeqS(d, s1, s2) | FltS(d, s1, s2) | FleS(d, s1, s2) => {
                remap_s(d);
                remap_f(s1);
                remap_f(s2);
            }
            // Float Unary/Convert
            FcvtSW(d, s) => {
                remap_f(d);
                remap_s(s);
            }
               FcvtWS(d, s, _) => { 
                remap_s(d);
                remap_f(s);
            }
            FnegS(d, s) | FmvS(d, s) => {
                remap_f(d);
                remap_f(s);
            }
            // 修正: FmvXW (dest: FSlot, src: Slot)
            FmvXW(d, s) => {
                remap_f(d);
                remap_s(s);
            }
            // 修正: FmvWX (dest: Slot, src: FSlot)
            FmvWX(d, s) => {
                remap_s(d);
                remap_f(s);
            }
            // Call
            Call {
                dest, args, fargs, ..
            } => {
                dest.remap_operands(remap);
                for s in args.iter_mut() {
                    remap_s(s);
                }
                for f in fargs.iter_mut() {
                    remap_f(f);
                }
            }
            CallIndirect {
                dest,
                func_ptr,
                args,
                fargs,
            } => {
                dest.remap_operands(remap);
                remap_s(func_ptr);
                for s in args.iter_mut() {
                    remap_s(s);
                }
                for f in fargs.iter_mut() {
                    remap_f(f);
                }
            }
            // Others
            Li(d, _) | La(d, _) | Lga(d, _) => remap_s(d),
            StackAlloc { dest, .. } => remap_s(dest),
        }
    }
}

impl Remapable for VirtRvTerm {
    fn remap_operands(&mut self, remap: &HashMap<LiveReg, LiveReg>) {
        let remap_s = |s: &mut Slot| {
            if let Some(LiveReg::Int(new_s)) = remap.get(&LiveReg::Int(*s)) {
                *s = *new_s;
            }
        };
        let remap_f = |f: &mut FSlot| {
            if let Some(LiveReg::Float(new_f)) = remap.get(&LiveReg::Float(*f)) {
                *f = *new_f;
            }
        };

        use VirtRvTerm::*;
        match self {
            Branch { cond, .. } => remap_s(cond),
            Ret { int_val, float_val } => {
                if let Some(s) = int_val {
                    remap_s(s);
                }
                if let Some(f) = float_val {
                    remap_f(f);
                }
            }
            TailCall { args, fargs, .. } => {
                for s in args {
                    remap_s(s);
                }
                for f in fargs {
                    remap_f(f);
                }
            }
            TailCallIndirect {
                func_ptr,
                args,
                fargs,
            } => {
                remap_s(func_ptr);
                for s in args {
                    remap_s(s);
                }
                for f in fargs {
                    remap_f(f);
                }
            }
            J(_) | Unreachable => {}
        }
    }
}

impl Remapable for CallDest {
    fn remap_operands(&mut self, remap: &HashMap<LiveReg, LiveReg>) {
        match self {
            CallDest::Int(s) => {
                if let Some(LiveReg::Int(new_s)) = remap.get(&LiveReg::Int(*s)) {
                    *s = *new_s;
                }
            }
            CallDest::Float(f) => {
                if let Some(LiveReg::Float(new_f)) = remap.get(&LiveReg::Float(*f)) {
                    *f = *new_f;
                }
            }
            CallDest::None => {}
        }
    }
}

impl CallDest {
    fn as_live_reg(&self) -> Option<LiveReg> {
        match self {
            CallDest::Int(s) => Some(LiveReg::Int(*s)),
            CallDest::Float(f) => Some(LiveReg::Float(*f)),
            CallDest::None => None,
        }
    }

    fn map_allocs(self, map_s: impl Fn(Slot) -> Slot, map_f: impl Fn(FSlot) -> FSlot) -> Self {
        match self {
            CallDest::Int(s) => CallDest::Int(map_s(s)),
            CallDest::Float(f) => CallDest::Float(map_f(f)),
            CallDest::None => CallDest::None,
        }
    }
}
