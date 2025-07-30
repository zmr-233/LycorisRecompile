//! 活跃性分析 (Liveness Analysis) 的实现。
//!
//! 此模块计算在程序中每个点的活跃虚拟寄存器集合。
//! “活跃”意味着一个寄存器的当前值在未来可能会被读取。
//! 这是构建活跃区间和干扰图的基础。

use crate::{
    prelude::*,
    register_alloc::target_info::{PhysicalReg, TargetInfo},
    virtual_rv::ir::{CallDest, FSlot, Slot, VirtRvBlockLabel, VirtRvFunc, VirtRvInst, VirtRvTerm},
};
// 移除对 HashSet 的依赖，因为我们将用自己的实现替换它
use std::collections::{HashMap, VecDeque};
use std::fmt;

// --- 新增：一个简单的、基于 u64 的 BitSet 实现 ---
const BITS_PER_CHUNK: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SimpleBitSet {
    chunks: Vec<u64>,
}

impl SimpleBitSet {
    pub fn with_capacity(capacity: usize) -> Self {
        let num_chunks = (capacity + BITS_PER_CHUNK - 1) / BITS_PER_CHUNK;
        Self {
            chunks: vec![0; num_chunks],
        }
    }

    fn ensure_capacity(&mut self, index: usize) {
        let required_chunks = (index / BITS_PER_CHUNK) + 1;
        if required_chunks > self.chunks.len() {
            self.chunks.resize(required_chunks, 0);
        }
    }

    pub fn insert(&mut self, index: usize) {
        self.ensure_capacity(index);
        let chunk_index = index / BITS_PER_CHUNK;
        let bit_index = index % BITS_PER_CHUNK;
        self.chunks[chunk_index] |= 1 << bit_index;
    }

    pub fn set(&mut self, index: usize, value: bool) {
        if value {
            self.insert(index);
        } else {
            self.remove(index);
        }
    }

    pub fn remove(&mut self, index: usize) {
        let chunk_index = index / BITS_PER_CHUNK;
        if chunk_index < self.chunks.len() {
            let bit_index = index % BITS_PER_CHUNK;
            self.chunks[chunk_index] &= !(1 << bit_index);
        }
    }

    pub fn contains(&self, index: usize) -> bool {
        let chunk_index = index / BITS_PER_CHUNK;
        if chunk_index < self.chunks.len() {
            let bit_index = index % BITS_PER_CHUNK;
            (self.chunks[chunk_index] & (1 << bit_index)) != 0
        } else {
            false
        }
    }

    pub fn union_with(&mut self, other: &Self) {
        if self.chunks.len() < other.chunks.len() {
            self.chunks.resize(other.chunks.len(), 0);
        }
        for (i, &other_chunk) in other.chunks.iter().enumerate() {
            self.chunks[i] |= other_chunk;
        }
    }

    pub fn difference_with(&mut self, other: &Self) {
        let len = self.chunks.len().min(other.chunks.len());
        for i in 0..len {
            self.chunks[i] &= !other.chunks[i];
        }
    }

    pub fn clear(&mut self) {
        for chunk in &mut self.chunks {
            *chunk = 0;
        }
    }

    pub fn is_clear(&self) -> bool {
        self.chunks.iter().all(|&chunk| chunk == 0)
    }

    /// 高效地遍历所有设置为 1 的位。
    pub fn ones(&self) -> impl Iterator<Item = usize> + '_ {
        self.chunks
            .iter()
            .enumerate()
            // 修复 1: 修复闭包模式匹配问题。
            // 直接访问元组的第二个元素并解引用，避免复杂的模式匹配。
            .filter(|item| *item.1 != 0)
            .flat_map(|(chunk_index, &chunk_val)| {
                let mut chunk = chunk_val;
                let base = chunk_index * BITS_PER_CHUNK;
                std::iter::from_fn(move || {
                    if chunk == 0 {
                        None
                    } else {
                        let index = chunk.trailing_zeros() as usize;
                        chunk &= chunk - 1; // 清除最低位的 1
                        Some(base + index)
                    }
                })
            })
    }
}

// --- 新增：一个用于 LiveReg 的高性能 BitSet 实现---
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LiveRegSet {
    int_regs: SimpleBitSet,
    float_regs: SimpleBitSet,
}

impl LiveRegSet {
    pub fn new(total_int_regs: usize, total_float_regs: usize) -> Self {
        Self {
            int_regs: SimpleBitSet::with_capacity(total_int_regs),
            float_regs: SimpleBitSet::with_capacity(total_float_regs),
        }
    }

    pub fn insert(&mut self, reg: LiveReg) {
        match reg {
            LiveReg::Int(s) => self.int_regs.insert(s.0 as usize),
            LiveReg::Float(f) => self.float_regs.insert(f.0 as usize),
        }
    }

    pub fn remove(&mut self, reg: LiveReg) {
        match reg {
            LiveReg::Int(s) => self.int_regs.remove(s.0 as usize),
            LiveReg::Float(f) => self.float_regs.remove(f.0 as usize),
        }
    }

    pub fn contains(&self, reg: LiveReg) -> bool {
        match reg {
            LiveReg::Int(s) => self.int_regs.contains(s.0 as usize),
            LiveReg::Float(f) => self.float_regs.contains(f.0 as usize),
        }
    }

    pub fn union_with(&mut self, other: &Self) {
        self.int_regs.union_with(&other.int_regs);
        self.float_regs.union_with(&other.float_regs);
    }

    pub fn difference_with(&mut self, other: &Self) {
        self.int_regs.difference_with(&other.int_regs);
        self.float_regs.difference_with(&other.float_regs);
    }

    pub fn clear(&mut self) {
        self.int_regs.clear();
        self.float_regs.clear();
    }

    pub fn iter(&self) -> impl Iterator<Item = LiveReg> + '_ {
        let int_iter = self.int_regs.ones().map(|i| LiveReg::Int(Slot(i as u32)));
        let float_iter = self
            .float_regs
            .ones()
            .map(|i| LiveReg::Float(FSlot(i as u32)));
        int_iter.chain(float_iter)
    }

    pub fn is_empty(&self) -> bool {
        self.int_regs.is_clear() && self.float_regs.is_clear()
    }
}
// --- 新增结束 ---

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
        // 修复：虚拟寄存器的槽号从32开始，因为物理寄存器占用了0-31。
        // RISC-V 有32个整数寄存器和32个浮点寄存器。
        // 任何一种类型的槽号大于等于32都代表一个虚拟寄存器。
        const NUM_PHYS_REGS_PER_FILE: u32 = 32;
        match self {
            LiveReg::Int(s) => s.0 >= NUM_PHYS_REGS_PER_FILE,
            LiveReg::Float(f) => f.0 >= NUM_PHYS_REGS_PER_FILE,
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
    pub live_in: HashMap<VirtRvBlockLabel, LiveRegSet>,
    /// 映射：基本块 -> 在块出口处活跃的寄存器集合。
    pub live_out: HashMap<VirtRvBlockLabel, LiveRegSet>,
}

impl LivenessAnalysis {
    /// 对一个函数运行活跃性分析。
    pub fn compute(func: &VirtRvFunc) -> Self {
        let target = TargetInfo::new();
        let total_int_regs = func.slot_count as usize;
        let total_float_regs = func.fslot_count as usize;

        // 1. 计算每个块的 use 和 def 集合
        let mut use_sets = HashMap::new();
        let mut def_sets = HashMap::new();
        for (label, block) in &func.blocks {
            let mut block_uses = LiveRegSet::new(total_int_regs, total_float_regs);
            let mut block_defs = LiveRegSet::new(total_int_regs, total_float_regs);

            // 遍历块内的所有指令
            for inst in &block.insts {
                let (inst_uses, inst_defs) = get_inst_use_def(inst, &target);
                for u in inst_uses {
                    if !block_defs.contains(u) {
                        block_uses.insert(u);
                    }
                }
                for d in inst_defs {
                    block_defs.insert(d);
                }
            }

            // 处理终结符指令
            let (term_uses, term_defs) = get_term_use_def(&block.term);
            for u in term_uses {
                if !block_defs.contains(u) {
                    block_uses.insert(u);
                }
            }
            for d in term_defs {
                block_defs.insert(d);
            }

            use_sets.insert(*label, block_uses);
            def_sets.insert(*label, block_defs);
        }

        // 2. 初始化 live_in 和 live_out 集合
        let mut analysis = LivenessAnalysis::default();
        for label in func.blocks.keys() {
            analysis
                .live_in
                .insert(*label, LiveRegSet::new(total_int_regs, total_float_regs));
            analysis
                .live_out
                .insert(*label, LiveRegSet::new(total_int_regs, total_float_regs));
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
                let mut new_live_out = LiveRegSet::new(total_int_regs, total_float_regs);
                for succ_label in get_successors(&block.term) {
                    let succ_live_in = &analysis.live_in[&succ_label];
                    new_live_out.union_with(succ_live_in);
                }

                // live_in[b] = use[b] U (live_out[b] - def[b])
                let use_set = &use_sets[label];
                let def_set = &def_sets[label];
                let mut live_out_minus_def = new_live_out.clone();
                live_out_minus_def.difference_with(def_set);

                let mut new_live_in = use_set.clone();
                new_live_in.union_with(&live_out_minus_def);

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
        VirtRvInst::Flw(d, base, _) => {
            defs.push((*d).into());
            uses.push((*base).into());
        }
        VirtRvInst::Fsw(s, base, _) => {
            uses.push((*s).into());
            uses.push((*base).into());
        }
        // Float R-Type
        VirtRvInst::FaddS(d, s1, s2)
        | VirtRvInst::FsubS(d, s1, s2)
        | VirtRvInst::FmulS(d, s1, s2)
        | VirtRvInst::FdivS(d, s1, s2) => {
            defs.push((*d).into());
            uses.push((*s1).into());
            uses.push((*s2).into());
        }
        // Float Compare
        VirtRvInst::FeqS(d, s1, s2) | VirtRvInst::FltS(d, s1, s2) | VirtRvInst::FleS(d, s1, s2) => {
            defs.push((*d).into());
            uses.push((*s1).into());
            uses.push((*s2).into());
        }
        // Float Unary/Convert
        VirtRvInst::FnegS(d, s) | VirtRvInst::FmvS(d, s) => {
            defs.push((*d).into());
            uses.push((*s).into());
        }
        VirtRvInst::FcvtSW(d, s) => {
            defs.push((*d).into());
            uses.push((*s).into());
        }
        VirtRvInst::FcvtWS(d, s, _) => {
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
    // 修复 2: 使用 SimpleBitSet 代替 HashSet
    let mut visited = SimpleBitSet::default();
    let mut post_order = Vec::new();

    fn post_order_traverse(
        label: VirtRvBlockLabel,
        func: &VirtRvFunc,
        visited: &mut SimpleBitSet,
        post_order: &mut Vec<VirtRvBlockLabel>,
    ) {
        visited.insert(label.0 as usize);
        let block = &func.blocks[&label];
        for succ in get_successors(&block.term) {
            if !visited.contains(succ.0 as usize) {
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
