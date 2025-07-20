//! 活跃性分析模块。
//!
//! 此模块负责计算在每个程序点的活跃虚拟寄存器集合。
//! 活跃性分析是构建干扰图的基础。一个虚拟寄存器在某点是“活跃”的，
//! 如果它持有的值在未来的某个执行路径上可能会被使用。
//!
//! 我们使用一个经典的反向数据流分析方法来解决这个问题：
//!
//! 1.  **数据流值**: 活跃的虚拟寄存器集合。
//! 2.  **方向**: 反向分析 (从块的出口到入口)。
//! 3.  **数据流方程**:
//!     - `live_out[B] = UNION(live_in[S])` for all successors `S` of block `B`.
//!     - `live_in[B] = use[B] UNION (live_out[B] - def[B])`.
//!
//! 整个过程在一个 `LivenessAnalyzer` 结构体中完成，最终产出 `LivenessInfo`。

use super::target_info::{PhysicalReg, TargetInfo};
use crate::{
    regalloc_log,
    virtual_rv::ir::{self as vr, VirtRvBlock, VirtRvFunc, VirtRvInst, VirtRvTerm},
};
use std::collections::{HashMap, HashSet};

/// 统一表示整数和浮点虚拟寄存器，以便在分析中统一处理。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum LiveReg {
    Int(vr::Slot),
    Float(vr::FSlot),
}

// --- 新增 From 实现，解决 linear_scan.rs 中的 trait bound 错误 ---
// 这允许 Slot 和 FSlot 能够被无缝转换为 LiveReg，满足泛型约束。
impl From<vr::Slot> for LiveReg {
    fn from(slot: vr::Slot) -> Self {
        LiveReg::Int(slot)
    }
}

impl From<vr::FSlot> for LiveReg {
    fn from(fslot: vr::FSlot) -> Self {
        LiveReg::Float(fslot)
    }
}

/// 一个活跃虚拟寄存器的集合。
pub type LiveSet = HashSet<LiveReg>;

/// 存储一个函数完整的活跃性分析结果。
#[derive(Debug, Default)]
pub struct LivenessInfo {
    /// 映射：基本块 -> 在该块入口处活跃的虚拟寄存器集合。
    pub live_in: HashMap<vr::VirtRvBlockLabel, LiveSet>,
    /// 映射：基本块 -> 在该块出口处活跃的虚拟寄存器集合。
    pub live_out: HashMap<vr::VirtRvBlockLabel, LiveSet>,
}

/// 执行活跃性分析的主函数。
pub fn analyze(func: &VirtRvFunc, target: &TargetInfo) -> LivenessInfo {
    let mut analyzer = LivenessAnalyzer::new(func, target);
    analyzer.run()
}

/// 活跃性分析的内部工作结构体。
struct LivenessAnalyzer<'a> {
    func: &'a VirtRvFunc,
    target: &'a TargetInfo,
    /// 控制流图：后继节点
    successors: HashMap<vr::VirtRvBlockLabel, Vec<vr::VirtRvBlockLabel>>,
    /// 控制流图：前驱节点
    predecessors: HashMap<vr::VirtRvBlockLabel, Vec<vr::VirtRvBlockLabel>>,
    /// 每个块定义的虚拟寄存器集合
    def_sets: HashMap<vr::VirtRvBlockLabel, LiveSet>,
    /// 每个块使用的虚拟寄存器集合
    use_sets: HashMap<vr::VirtRvBlockLabel, LiveSet>,
    /// 最终的分析结果
    result: LivenessInfo,
}

impl<'a> LivenessAnalyzer<'a> {
    fn new(func: &'a VirtRvFunc, target: &'a TargetInfo) -> Self {
        Self {
            func,
            target,
            successors: HashMap::new(),
            predecessors: HashMap::new(),
            def_sets: HashMap::new(),
            use_sets: HashMap::new(),
            result: LivenessInfo::default(),
        }
    }

    /// 运行完整的分析流程。
    fn run(&mut self) -> LivenessInfo {
        regalloc_log!(info, "开始对函数 '{}' 进行活跃性分析", self.func.name);

        // 步骤 1: 构建控制流图 (CFG)
        self.compute_cfg();

        // 步骤 2: 计算每个基本块的 use 和 def 集合
        self.compute_use_def();

        // 步骤 3: 通过不动点迭代求解数据流方程
        self.solve_dataflow();

        regalloc_log!(info, "函数 '{}' 的活跃性分析完成", self.func.name);
        // 返回填充好的结果
        std::mem::take(&mut self.result)
    }

    /// 步骤 1: 构建控制流图。
    fn compute_cfg(&mut self) {
        for (label, block) in &self.func.blocks {
            self.successors.entry(*label).or_default();
            self.predecessors.entry(*label).or_default();

            let successors = get_block_successors(&block.term);
            for succ_label in &successors {
                self.predecessors
                    .entry(*succ_label)
                    .or_default()
                    .push(*label);
            }
            self.successors.insert(*label, successors);
        }
    }

    /// 步骤 2: 计算所有基本块的 use 和 def 集合。
    fn compute_use_def(&mut self) {
        for (label, block) in &self.func.blocks {
            let mut def = LiveSet::new();
            let mut r#use = LiveSet::new();

            // 遍历指令来计算 use 和 def
            for inst in &block.insts {
                let (inst_use, inst_def) = get_inst_use_def(inst, self.target);
                // use[B] = use[B] U (inst_use - def[B])
                r#use.extend(inst_use.difference(&def));
                // def[B] = def[B] U inst_def
                def.extend(inst_def);
            }

            // 处理终结符
            let (term_use, term_def) = get_term_use_def(&block.term, self.target);
            r#use.extend(term_use.difference(&def));
            def.extend(term_def);

            self.def_sets.insert(*label, def);
            self.use_sets.insert(*label, r#use);
        }
    }

    /// 步骤 3: 求解数据流方程。
    fn solve_dataflow(&mut self) {
        // 关键修复：获取控制流图的逆后序（RPO）
        // 这是进行反向数据流分析时最高效的迭代顺序。
        let rpo = super::live_interval::get_rpo(self.func);

        let mut changed = true;
        while changed {
            changed = false;

            // 关键修复：按逆后序遍历块。
            // 这确保了活跃性信息能以最快的速度在CFG中反向传播，
            // 特别是能正确处理循环，确保循环变量的活跃性被正确计算。
            for &label in rpo.iter().rev() {
                // --- 计算 live_out ---
                // live_out[B] = UNION(live_in[S]) for all successors S of B
                let mut new_live_out = LiveSet::new();
                if let Some(succs) = self.successors.get(&label) {
                    for succ_label in succs {
                        if let Some(succ_live_in) = self.result.live_in.get(succ_label) {
                            new_live_out.extend(succ_live_in);
                        }
                    }
                }

                // --- 计算 live_in ---
                // live_in[B] = use[B] UNION (live_out[B] - def[B])
                let use_b = self.use_sets.get(&label).unwrap();
                let def_b = self.def_sets.get(&label).unwrap();
                let mut live_out_minus_def = new_live_out.clone();
                live_out_minus_def.retain(|v| !def_b.contains(v));

                let mut new_live_in = use_b.clone();
                new_live_in.extend(live_out_minus_def);

                // --- 检查是否有变化 ---
                let old_live_in = self.result.live_in.entry(label).or_default();
                if *old_live_in != new_live_in {
                    *old_live_in = new_live_in;
                    changed = true;
                }

                // 更新 live_out
                self.result.live_out.insert(label, new_live_out);
            }
        }
    }
}

// --- 辅助函数 ---

/// 从块的终结符获取其所有后继块。
fn get_block_successors(term: &VirtRvTerm) -> Vec<vr::VirtRvBlockLabel> {
    match term {
        VirtRvTerm::J(target) => vec![*target],
        VirtRvTerm::Branch {
            then_target,
            else_target,
            ..
        } => vec![*then_target, *else_target],
        VirtRvTerm::Ret { .. } | VirtRvTerm::Unreachable => vec![],
        // 尾调用没有显式的后继块，它直接转移控制权
        VirtRvTerm::TailCall { .. } | VirtRvTerm::TailCallIndirect { .. } => vec![],
    }
}

/// 获取单条指令的 use 和 def 集合。
pub fn get_inst_use_def(inst: &VirtRvInst, target: &TargetInfo) -> (LiveSet, LiveSet) {
    let mut r#use = LiveSet::new();
    let mut def = LiveSet::new();

    // 辅助宏
    // 修复 1: 在宏末尾添加分号，使其成为返回 () 的语句块，解决 mismatched types 错误。
    macro_rules! u_int { ($($s:expr),*) => { $(r#use.insert(LiveReg::Int($s));)* ; }; }
    macro_rules! u_float { ($($s:expr),*) => { $(r#use.insert(LiveReg::Float($s));)* ; }; }
    macro_rules! d_int {
        ($s:expr) => {
            def.insert(LiveReg::Int($s));
        };
    }
    macro_rules! d_float {
        ($s:expr) => {
            def.insert(LiveReg::Float($s));
        };
    }

    match inst {
        // R-Type
        VirtRvInst::Add(d, s1, s2)
        | VirtRvInst::Sub(d, s1, s2)
        | VirtRvInst::Mul(d, s1, s2)
        | VirtRvInst::Div(d, s1, s2)
        | VirtRvInst::Divu(d, s1, s2)
        | VirtRvInst::Rem(d, s1, s2)
        | VirtRvInst::Remu(d, s1, s2)
        | VirtRvInst::Addw(d, s1, s2)
        | VirtRvInst::Subw(d, s1, s2)
        | VirtRvInst::Mulw(d, s1, s2)
        | VirtRvInst::Divw(d, s1, s2)
        | VirtRvInst::Remw(d, s1, s2)
        | VirtRvInst::And(d, s1, s2)
        | VirtRvInst::Or(d, s1, s2)
        | VirtRvInst::Xor(d, s1, s2)
        | VirtRvInst::Sll(d, s1, s2)
        | VirtRvInst::Srl(d, s1, s2)
        | VirtRvInst::Sra(d, s1, s2)
        | VirtRvInst::Sllw(d, s1, s2)
        | VirtRvInst::Srlw(d, s1, s2)
        | VirtRvInst::Sraw(d, s1, s2)
        | VirtRvInst::Slt(d, s1, s2)
        | VirtRvInst::Sltu(d, s1, s2) => {
            d_int!(*d);
            u_int!(*s1, *s2);
        }
        // I-Type
        VirtRvInst::Addi(d, s, _)
        | VirtRvInst::Addiw(d, s, _)
        | VirtRvInst::Xori(d, s, _)
        | VirtRvInst::Slti(d, s, _)
        | VirtRvInst::Sltiu(d, s, _)
        | VirtRvInst::Slli(d, s, _)
        | VirtRvInst::Srli(d, s, _)
        | VirtRvInst::Srai(d, s, _)
        | VirtRvInst::Slliw(d, s, _)
        | VirtRvInst::Srliw(d, s, _)
        | VirtRvInst::Sraiw(d, s, _) => {
            d_int!(*d);
            u_int!(*s);
        }
        // U-Type
        VirtRvInst::Seqz(d, s)
        | VirtRvInst::Snez(d, s)
        | VirtRvInst::SextW(d, s)
        | VirtRvInst::Neg(d, s)
        | VirtRvInst::Mv(d, s) => {
            d_int!(*d);
            u_int!(*s);
        }
        // Memory
        VirtRvInst::Lw(d, base, _) | VirtRvInst::Ld(d, base, _) => {
            d_int!(*d);
            u_int!(*base);
        }
        VirtRvInst::Sw(src, base, _) | VirtRvInst::Sd(src, base, _) => {
            u_int!(*src, *base);
        }
        VirtRvInst::Fld(d, base, _) => {
            d_float!(*d);
            u_int!(*base);
        }
        VirtRvInst::Fsd(src, base, _) => {
            u_float!(*src);
            u_int!(*base);
        }
        // Float
        VirtRvInst::FaddD(d, s1, s2)
        | VirtRvInst::FsubD(d, s1, s2)
        | VirtRvInst::FmulD(d, s1, s2)
        | VirtRvInst::FdivD(d, s1, s2) => {
            d_float!(*d);
            u_float!(*s1, *s2);
        }
        VirtRvInst::FeqD(d, s1, s2) | VirtRvInst::FltD(d, s1, s2) | VirtRvInst::FleD(d, s1, s2) => {
            d_int!(*d);
            u_float!(*s1, *s2);
        }
        VirtRvInst::FcvtDS(d, s) => {
            d_float!(*d);
            u_float!(*s);
        }
        VirtRvInst::FcvtDW(d, s) => {
            d_float!(*d);
            u_int!(*s);
        }
        VirtRvInst::FcvtWD(d, s) => {
            d_int!(*d);
            u_float!(*s);
        }
        VirtRvInst::FnegD(d, s) | VirtRvInst::FmvD(d, s) => {
            d_float!(*d);
            u_float!(*s);
        }
        VirtRvInst::FmvXW(d, s) => {
            d_float!(*d);
            u_int!(*s);
        }
        VirtRvInst::FmvWX(d, s) => {
            d_int!(*d);
            u_float!(*s);
        }
        // Load Immediate/Address
        VirtRvInst::Li(d, _) | VirtRvInst::La(d, _) | VirtRvInst::Lga(d, _) => {
            d_int!(*d);
        }
        // Call
        VirtRvInst::Call {
            dest, args, fargs, ..
        } => {
            // Use: all arguments
            args.iter().for_each(|s| {
                u_int!(*s);
            });
            fargs.iter().for_each(|s| {
                u_float!(*s);
            });
            // Def: destination register and all caller-saved registers
            // 修复 2: 将 match 的每个臂都包装在 {} 中，以确保它们的类型都是 ()，
            // 解决 `match` arms have incompatible types 错误。
            match dest {
                vr::CallDest::Int(s) => {
                    d_int!(*s);
                }
                vr::CallDest::Float(s) => {
                    d_float!(*s);
                }
                vr::CallDest::None => {}
            };
            // All caller-saved registers are considered "defined" (clobbered) by the call.
            def.extend(
                target
                    .caller_saved_general
                    .iter()
                    // 关键修复：删除之前添加的 .filter()，确保 a0 被正确视为由 call 定义（覆盖）
                    .map(|&r| LiveReg::Int(vr::Slot(r as u32))),
            );
            def.extend(
                target
                    .caller_saved_float
                    .iter()
                    // 关键修复：同样删除浮点寄存器的 filter
                    .map(|&r| {
                        // 附带修复一个潜在的bug：正确计算FSlot索引
                        let fslot_idx = r as u32 - (PhysicalReg::Ft0 as u32);
                        LiveReg::Float(vr::FSlot(fslot_idx))
                    }),
            );
        }
        VirtRvInst::CallIndirect { .. } => {
            unimplemented!("Liveness for CallIndirect is not yet implemented.");
        }
        VirtRvInst::StackAlloc { dest, .. } => {
            d_int!(*dest);
        }
    }

    (r#use, def)
}

/// 获取终结符指令的 use 和 def 集合。
pub fn get_term_use_def(term: &VirtRvTerm, target: &TargetInfo) -> (LiveSet, LiveSet) {
    let mut r#use = LiveSet::new();
    let def = LiveSet::new(); // Terminators usually don't define registers

    match term {
        VirtRvTerm::J(_) | VirtRvTerm::Unreachable => {}
        VirtRvTerm::Branch { cond, .. } => {
            r#use.insert(LiveReg::Int(*cond));
        }
        VirtRvTerm::Ret { int_val, float_val } => {
            // A `ret` implicitly uses the return value registers and the return address register.
            if let Some(s) = int_val {
                r#use.insert(LiveReg::Int(*s));
            }
            if let Some(s) = float_val {
                r#use.insert(LiveReg::Float(*s));
            }
            // According to ABI, `ra` is used by `ret`.
            r#use.insert(LiveReg::Int(vr::Slot(PhysicalReg::Ra as u32)));
        }
        VirtRvTerm::TailCall { .. } | VirtRvTerm::TailCallIndirect { .. } => {
            unimplemented!("Liveness for TailCall is not yet implemented.");
        }
    }

    (r#use, def)
}
