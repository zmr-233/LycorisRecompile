//! 活跃性分析 (Liveness Analysis) 的实现。
//!
//! 此模块计算在程序中每个点的活跃虚拟寄存器集合。
//! “活跃”意味着一个寄存器的当前值在未来可能会被读取。
//! 这是构建活跃区间和干扰图的基础。

use crate::{
    prelude::*,
    register_alloc::target_info::{PhysicalReg, TargetInfo},
    // 修复 1: 在这里导入 CallDest
    virtual_rv::ir::{CallDest, FSlot, Slot, VirtRvBlockLabel, VirtRvFunc, VirtRvInst, VirtRvTerm},
};
use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt; // 新增：导入格式化模块

/// 一个统一的枚举，用于表示整数或浮点虚拟寄存器。
/// 这使得数据流集合可以同时处理两种类型的寄存器。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum LiveReg {
    Int(Slot),
    Float(FSlot),
}

// --- 新增 Display 实现 ---
impl fmt::Display for LiveReg {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LiveReg::Int(s) => write!(f, "{}", s),
            LiveReg::Float(fs) => write!(f, "{}", fs),
        }
    }
}

impl LiveReg {
    /// 检查寄存器是否是虚拟的（即槽号超出了物理寄存器的范围）。
    pub fn is_virtual(&self) -> bool {
        const NUM_PHYS_REGS: u32 = 64; // 32 int + 32 float
        match self {
            LiveReg::Int(s) => s.0 >= NUM_PHYS_REGS,
            LiveReg::Float(f) => f.0 >= NUM_PHYS_REGS,
        }
    }
}
impl From<Slot> for LiveReg {
    fn from(s: Slot) -> Self {
        LiveReg::Int(s)
    }
}

impl From<FSlot> for LiveReg {
    fn from(f: FSlot) -> Self {
        LiveReg::Float(f)
    }
}

/// 存储活跃性分析的结果。
#[derive(Debug, Clone, Default)]
pub struct LivenessAnalysis {
    /// 映射：基本块 -> 在块入口处活跃的寄存器集合。
    pub live_in: HashMap<VirtRvBlockLabel, HashSet<LiveReg>>,
    /// 映射：基本块 -> 在块出口处活跃的寄存器集合。
    pub live_out: HashMap<VirtRvBlockLabel, HashSet<LiveReg>>,
}

impl LivenessAnalysis {
    /// 对一个函数运行活跃性分析。
    pub fn compute(func: &VirtRvFunc) -> Self {
        let target = TargetInfo::new();

        // 1. 计算每个块的 use 和 def 集合
        let mut use_sets = HashMap::new();
        let mut def_sets = HashMap::new();
        for (label, block) in &func.blocks {
            let mut block_uses = HashSet::new();
            let mut block_defs = HashSet::new();

            // 遍历块内的所有指令
            for inst in &block.insts {
                let (inst_uses, inst_defs) = get_inst_use_def(inst, &target);
                for u in inst_uses {
                    // 一个 use 只有在它没有被当前块中更早的指令定义时，
                    // 才被认为是块的 use。
                    if !block_defs.contains(&u) {
                        block_uses.insert(u);
                    }
                }
                block_defs.extend(inst_defs);
            }

            // 处理终结符指令
            let (term_uses, term_defs) = get_term_use_def(&block.term);
            for u in term_uses {
                if !block_defs.contains(&u) {
                    block_uses.insert(u);
                }
            }
            block_defs.extend(term_defs);

            use_sets.insert(*label, block_uses);
            def_sets.insert(*label, block_defs);
        }

        // 2. 初始化 live_in 和 live_out 集合
        let mut analysis = LivenessAnalysis::default();
        for label in func.blocks.keys() {
            analysis.live_in.insert(*label, HashSet::new());
            analysis.live_out.insert(*label, HashSet::new());
        }

        // 3. 迭代数据流方程直到收敛
        let rpo = compute_rpo(func);
        let mut changed = true;
        while changed {
            changed = false;
            // 按逆后序遍历以加快收敛
            for label in rpo.iter().rev() {
                // live_out[b] = U_{s in succ(b)} live_in[s]
                let block = &func.blocks[label];
                let mut new_live_out = HashSet::new();
                for succ_label in get_successors(&block.term) {
                    let succ_live_in = &analysis.live_in[&succ_label];
                    new_live_out.extend(succ_live_in);
                }

                // live_in[b] = use[b] U (live_out[b] - def[b])
                let use_set = &use_sets[label];
                let def_set = &def_sets[label];
                let mut live_out_minus_def = new_live_out.clone();
                live_out_minus_def.retain(|r| !def_set.contains(r));

                let mut new_live_in = use_set.clone();
                new_live_in.extend(live_out_minus_def);

                // 检查 live_out 是否发生变化
                if analysis.live_out[label] != new_live_out {
                    analysis.live_out.insert(*label, new_live_out);
                    changed = true;
                }

                // 检查 live_in 是否发生变化 (优化)
                if analysis.live_in[label] != new_live_in {
                    analysis.live_in.insert(*label, new_live_in);
                    changed = true;
                }
            }
        }
        analysis
    }
}

/// 从一条虚拟指令中提取其使用和定义的寄存器。
///
/// # Returns
///
/// 一个元组 `(uses, defs)`。
pub fn get_inst_use_def(inst: &VirtRvInst, target: &TargetInfo) -> (Vec<LiveReg>, Vec<LiveReg>) {
    let mut uses = Vec::new();
    let mut defs = Vec::new();

    match inst {
        // R-Type: dest, src1, src2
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
            defs.push((*d).into());
            uses.push((*s1).into());
            uses.push((*s2).into());
        }
        // I-Type: dest, src, imm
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
            defs.push((*d).into());
            uses.push((*s).into());
        }
        // Unary: dest, src
        VirtRvInst::Seqz(d, s)
        | VirtRvInst::Snez(d, s)
        | VirtRvInst::SextW(d, s)
        | VirtRvInst::Neg(d, s)
        | VirtRvInst::Mv(d, s) => {
            defs.push((*d).into());
            uses.push((*s).into());
        }
        // Load: dest, base, offset
        VirtRvInst::Lw(d, base, _) | VirtRvInst::Ld(d, base, _) => {
            defs.push((*d).into());
            uses.push((*base).into());
        }
        // Store: src, base, offset
        VirtRvInst::Sw(src, base, _) | VirtRvInst::Sd(src, base, _) => {
            uses.push((*src).into());
            uses.push((*base).into());
        }
        // Float Load/Store
        VirtRvInst::Fld(d, base, _) => {
            defs.push((*d).into());
            uses.push((*base).into());
        }
        VirtRvInst::Fsd(s, base, _) => {
            uses.push((*s).into());
            uses.push((*base).into());
        }
        // Float R-Type
        VirtRvInst::FaddD(d, s1, s2)
        | VirtRvInst::FsubD(d, s1, s2)
        | VirtRvInst::FmulD(d, s1, s2)
        | VirtRvInst::FdivD(d, s1, s2) => {
            defs.push((*d).into());
            uses.push((*s1).into());
            uses.push((*s2).into());
        }
        // Float Compare
        VirtRvInst::FeqD(d, s1, s2) | VirtRvInst::FltD(d, s1, s2) | VirtRvInst::FleD(d, s1, s2) => {
            defs.push((*d).into());
            uses.push((*s1).into());
            uses.push((*s2).into());
        }
        // Float Unary/Convert
        VirtRvInst::FcvtDS(d, s) | VirtRvInst::FnegD(d, s) | VirtRvInst::FmvD(d, s) => {
            defs.push((*d).into());
            uses.push((*s).into());
        }
        VirtRvInst::FcvtDW(d, s) => {
            defs.push((*d).into());
            uses.push((*s).into());
        }
        VirtRvInst::FcvtWD(d, s) => {
            defs.push((*d).into());
            uses.push((*s).into());
        }
        VirtRvInst::FmvXW(d, s) => {
            defs.push((*d).into());
            uses.push((*s).into());
        }
        VirtRvInst::FmvWX(d, s) => {
            defs.push((*d).into());
            uses.push((*s).into());
        }
        // Load Immediate/Address
        VirtRvInst::Li(d, _) | VirtRvInst::La(d, _) | VirtRvInst::Lga(d, _) => {
            defs.push((*d).into());
        }
        // Call
        VirtRvInst::Call {
            dest, args, fargs, ..
        } => {
            // 修复 2: 使用 LiveReg::from() 帮助类型推断
            uses.extend(args.iter().map(|s| LiveReg::from(*s)));
            uses.extend(fargs.iter().map(|f| LiveReg::from(*f)));
            match dest {
                CallDest::Int(d) => defs.push((*d).into()),
                CallDest::Float(f) => defs.push((*f).into()),
                CallDest::None => {}
            }
            // 关键修复：移除错误的调用者保存寄存器定义。
            // 正确的处理方式是在干扰图中为跨调用点的活跃区间
            // 添加与调用者保存寄存器的干扰。
        }
        VirtRvInst::CallIndirect {
            dest,
            func_ptr,
            args,
            fargs,
        } => {
            uses.push((*func_ptr).into());
            // 修复 2: 使用 LiveReg::from() 帮助类型推断
            uses.extend(args.iter().map(|s| LiveReg::from(*s)));
            uses.extend(fargs.iter().map(|f| LiveReg::from(*f)));
            match dest {
                CallDest::Int(d) => defs.push((*d).into()),
                CallDest::Float(f) => defs.push((*f).into()),
                CallDest::None => {}
            }
            // 关键修复：同上
        }
        // StackAlloc
        VirtRvInst::StackAlloc { dest, .. } => {
            defs.push((*dest).into());
        }
    }
    (uses, defs)
}

/// 从一条终结符指令中提取其使用和定义的寄存器。
pub fn get_term_use_def(term: &VirtRvTerm) -> (Vec<LiveReg>, Vec<LiveReg>) {
    let mut uses = Vec::new();
    let defs = Vec::new(); // Terminators typically don't define registers

    match term {
        VirtRvTerm::J(_) | VirtRvTerm::Unreachable => {}
        VirtRvTerm::Branch { cond, .. } => {
            uses.push((*cond).into());
        }
        VirtRvTerm::Ret { int_val, float_val } => {
            if let Some(s) = int_val {
                uses.push((*s).into());
            }
            if let Some(f) = float_val {
                uses.push((*f).into());
            }
        }
        VirtRvTerm::TailCall { args, fargs, .. } => {
            // 修复 2: 使用 LiveReg::from() 帮助类型推断
            uses.extend(args.iter().map(|s| LiveReg::from(*s)));
            uses.extend(fargs.iter().map(|f| LiveReg::from(*f)));
        }
        VirtRvTerm::TailCallIndirect {
            func_ptr,
            args,
            fargs,
        } => {
            uses.push((*func_ptr).into());
            // 修复 2: 使用 LiveReg::from() 帮助类型推断
            uses.extend(args.iter().map(|s| LiveReg::from(*s)));
            uses.extend(fargs.iter().map(|f| LiveReg::from(*f)));
        }
    }
    (uses, defs)
}

// --- CFG Helpers ---

/// 从终结符指令获取后继块。
fn get_successors(term: &VirtRvTerm) -> Vec<VirtRvBlockLabel> {
    match term {
        VirtRvTerm::J(target) => vec![*target],
        VirtRvTerm::Branch {
            then_target,
            else_target,
            ..
        } => vec![*then_target, *else_target],
        VirtRvTerm::Ret { .. } | VirtRvTerm::Unreachable => vec![],
        VirtRvTerm::TailCall { .. } | VirtRvTerm::TailCallIndirect { .. } => vec![],
    }
}

/// 计算函数的逆后序遍历 (RPO)。
fn compute_rpo(func: &VirtRvFunc) -> Vec<VirtRvBlockLabel> {
    let mut visited = HashSet::new();
    let mut post_order = Vec::new();

    fn post_order_traverse(
        label: VirtRvBlockLabel,
        func: &VirtRvFunc,
        visited: &mut HashSet<VirtRvBlockLabel>,
        post_order: &mut Vec<VirtRvBlockLabel>,
    ) {
        visited.insert(label);
        let block = &func.blocks[&label];
        for succ in get_successors(&block.term) {
            if !visited.contains(&succ) {
                post_order_traverse(succ, func, visited, post_order);
            }
        }
        post_order.push(label);
    }

    if !func.blocks.is_empty() {
        post_order_traverse(func.entry_block, func, &mut visited, &mut post_order);
    }

    post_order.into_iter().rev().collect()
}
