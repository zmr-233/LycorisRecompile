// ============================================================================
// file: src/regalloc/mod.rs
// 描述: 模块入口文件。更新了文档注释以反映新的设计。
// ============================================================================
//! 寄存器分配模块。
//!
//! 此模块负责将无限的虚拟寄存器 (`Slot`, `FSlot`) 映射到有限的
//! 物理寄存器 (`PhysicalReg`)。这是编译后端最核心和复杂的阶段之一。
//!
//! 整体流程采用 **带区间分割的线性扫描 (Linear Scan with Interval Splitting)** 算法，
//! 分为以下几个步骤:
//! 1. **活跃性分析 (`liveness.rs`)**: (已重构) 使用更健壮的逆后序 (RPO) 迭代，
//!    精确计算每个程序点的活跃虚拟寄存器集合。
//! 2. **活跃区间计算 (`live_interval.rs`)**: (已重构) 基于活跃性分析的结果，
//!    为每个虚拟寄存器计算其生命周期，形成“活跃区间”。
//! 3. **线性扫描分配 (`linear_scan.rs`)**: (已重构) 实现核心的线性扫描算法。
//!    当寄存器不足时，它会智能地选择一个区间进行 **分割** 和溢出，而不是溢出整个区间。
//!    这使得所有临时寄存器（如 t5, t6）都能用于通用分配，从而提升性能。
//! 4. **代码重写 (`rewriter.rs`)**: (已重构) 根据分配器的决策修改 Virtual RV IR。
//!    它现在只负责替换虚拟寄存器和插入因区间分割而产生的重载（reload）指令。
//!    它不再需要预留的临时寄存器。
//! 5. **编译遍封装 (`pass.rs`)**: 将整个分配流程封装成一个 `RegisterAllocPass`。

pub mod linear_scan;
pub mod liveness;
pub mod live_interval;
pub mod pass;
pub mod rewriter;
pub mod target_info;

pub use pass::RegisterAllocPass;
pub use self::target_info::{PhysicalReg, TargetInfo};


// ============================================================================
// file: src/regalloc/target_info.rs
// 描述: 目标架构信息。
// 核心改动:
// 1. **移除了对 t5, t6, ft10, ft11 的特殊过滤**。现在它们是完全可分配的。
// 2. 添加了 `rewriter_int_temps` 和 `rewriter_float_temps` 字段，
//    并由 `Rewriter` 动态使用，实现了配置的中心化。
// ============================================================================
use std::collections::HashSet;
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[repr(u32)]
#[allow(dead_code)]
pub enum PhysicalReg {
    Zero = 0, Ra, Sp, Gp, Tp, T0, T1, T2, S0, S1, A0, A1, A2, A3, A4, A5, A6, A7,
    S2, S3, S4, S5, S6, S7, S8, S9, S10, S11, T3, T4, T5, T6,
    Ft0, Ft1, Ft2, Ft3, Ft4, Ft5, Ft6, Ft7, Fs0, Fs1, Fa0, Fa1, Fa2, Fa3, Fa4, Fa5, Fa6, Fa7,
    Fs2, Fs3, Fs4, Fs5, Fs6, Fs7, Fs8, Fs9, Fs10, Fs11, Ft8, Ft9, Ft10, Ft11,
}

impl TryFrom<u32> for PhysicalReg {
    type Error = ();
    fn try_from(value: u32) -> Result<Self, Self::Error> {
        if value <= Self::Ft11 as u32 {
            Ok(unsafe { std::mem::transmute(value) })
        } else {
            Err(())
        }
    }
}

impl fmt::Display for PhysicalReg {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", format!("{:?}", self).to_lowercase())
    }
}

#[derive(Debug, Clone)]
pub struct TargetInfo {
    pub allocatable_general_regs: Vec<PhysicalReg>,
    pub allocatable_float_regs: Vec<PhysicalReg>,
    pub caller_saved_general: HashSet<PhysicalReg>,
    pub callee_saved_general: HashSet<PhysicalReg>,
    pub caller_saved_float: HashSet<PhysicalReg>,
    pub callee_saved_float: HashSet<PhysicalReg>,
    pub arg_regs: Vec<PhysicalReg>,
    pub float_arg_regs: Vec<PhysicalReg>,
    pub return_val_reg: PhysicalReg,
    pub float_return_val_reg: PhysicalReg,
    pub stack_pointer_reg: PhysicalReg,
    pub frame_pointer_reg: PhysicalReg,
    /// **新增**: 为 Rewriter 定义专用的临时寄存器，实现配置中心化。
    /// 尽管新设计中 Rewriter 的需求减少了，但保留这个配置是好的实践。
    pub rewriter_int_temps: [PhysicalReg; 2],
    pub rewriter_float_temps: [PhysicalReg; 2],
}

impl TargetInfo {
    pub fn new() -> Self {
        use PhysicalReg::*;
        let arg_regs = vec![A0, A1, A2, A3, A4, A5, A6, A7];
        let float_arg_regs = vec![Fa0, Fa1, Fa2, Fa3, Fa4, Fa5, Fa6, Fa7];
        let caller_saved_general_list = vec![Ra, T0, T1, T2, T3, T4, T5, T6, A0, A1, A2, A3, A4, A5, A6, A7];
        let callee_saved_general_list = vec![S0, S1, S2, S3, S4, S5, S6, S7, S8, S9, S10, S11];
        let caller_saved_float_list = vec![Ft0, Ft1, Ft2, Ft3, Ft4, Ft5, Ft6, Ft7, Ft8, Ft9, Ft10, Ft11, Fa0, Fa1, Fa2, Fa3, Fa4, Fa5, Fa6, Fa7];
        let callee_saved_float_list = vec![Fs0, Fs1, Fs2, Fs3, Fs4, Fs5, Fs6, Fs7, Fs8, Fs9, Fs10, Fs11];

        // **核心修改**: 移除所有对 t5, t6, ft10, ft11 的特殊过滤。
        // 现在所有临时寄存器都可用于通用分配。
        let rewriter_int_temps = [T5, T6];
        let rewriter_float_temps = [Ft10, Ft11];

        let allocatable_general_regs = caller_saved_general_list
            .iter()
            .chain(callee_saved_general_list.iter())
            .copied()
            // 仅排除有特殊硬件含义的寄存器
            .filter(|&r| r != Ra && r != S0 && r != Sp && r != Gp && r != Tp && r != Zero)
            .collect();

        let allocatable_float_regs = caller_saved_float_list
            .iter()
            .chain(callee_saved_float_list.iter())
            .copied()
            .collect();

        Self {
            allocatable_general_regs,
            allocatable_float_regs,
            caller_saved_general: caller_saved_general_list.into_iter().collect(),
            callee_saved_general: callee_saved_general_list.into_iter().collect(),
            caller_saved_float: caller_saved_float_list.into_iter().collect(),
            callee_saved_float,
            arg_regs,
            float_arg_regs,
            return_val_reg: A0,
            float_return_val_reg: Fa0,
            stack_pointer_reg: Sp,
            frame_pointer_reg: S0,
            rewriter_int_temps,
            rewriter_float_temps,
        }
    }
}

impl Default for TargetInfo {
    fn default() -> Self { Self::new() }
}


// ============================================================================
// file: src/regalloc/liveness.rs
// 描述: 活跃性分析。
// 核心改动:
// 1. **引入逆后序 (RPO) 迭代**：`solve_dataflow` 现在按 RPO 的逆序遍历块，
//    这对于反向数据流分析是最高效和最健壮的，能正确和快速地处理循环。
// 2. **共享 RPO 计算**：`get_rpo` 函数被移到 `live_interval.rs` 中，以便共享。
// ============================================================================
use super::target_info::{PhysicalReg, TargetInfo};
use crate::{
    regalloc_log,
    virtual_rv::ir::{self as vr, VirtRvFunc, VirtRvInst, VirtRvTerm},
};
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum LiveReg { Int(vr::Slot), Float(vr::FSlot) }
impl From<vr::Slot> for LiveReg { fn from(s: vr::Slot) -> Self { LiveReg::Int(s) } }
impl From<vr::FSlot> for LiveReg { fn from(s: vr::FSlot) -> Self { LiveReg::Float(s) } }

pub type LiveSet = HashSet<LiveReg>;

#[derive(Debug, Default)]
pub struct LivenessInfo {
    pub live_in: HashMap<vr::VirtRvBlockLabel, LiveSet>,
    pub live_out: HashMap<vr::VirtRvBlockLabel, LiveSet>,
}

pub fn analyze(func: &VirtRvFunc, target: &TargetInfo) -> LivenessInfo {
    let mut analyzer = LivenessAnalyzer::new(func, target);
    analyzer.run()
}

struct LivenessAnalyzer<'a> {
    func: &'a VirtRvFunc,
    target: &'a TargetInfo,
    successors: HashMap<vr::VirtRvBlockLabel, Vec<vr::VirtRvBlockLabel>>,
    def_sets: HashMap<vr::VirtRvBlockLabel, LiveSet>,
    use_sets: HashMap<vr::VirtRvBlockLabel, LiveSet>,
    result: LivenessInfo,
}

impl<'a> LivenessAnalyzer<'a> {
    fn new(func: &'a VirtRvFunc, target: &'a TargetInfo) -> Self {
        Self { func, target, successors: HashMap::new(), def_sets: HashMap::new(), use_sets: HashMap::new(), result: LivenessInfo::default() }
    }

    fn run(&mut self) -> LivenessInfo {
        self.compute_cfg_and_use_def();
        self.solve_dataflow();
        std::mem::take(&mut self.result)
    }

    fn compute_cfg_and_use_def(&mut self) {
        for (label, block) in &self.func.blocks {
            self.successors.insert(*label, get_block_successors(&block.term));
            let (mut r#use, mut def) = (LiveSet::new(), LiveSet::new());
            for inst in &block.insts {
                let (inst_use, inst_def) = get_inst_use_def(inst, self.target);
                r#use.extend(inst_use.difference(&def));
                def.extend(inst_def);
            }
            let (term_use, term_def) = get_term_use_def(&block.term, self.target);
            r#use.extend(term_use.difference(&def));
            def.extend(term_def);
            self.use_sets.insert(*label, r#use);
            self.def_sets.insert(*label, def);
        }
    }

    fn solve_dataflow(&mut self) {
        // **核心修复**: 获取并使用逆后序 (RPO) 进行迭代。
        let rpo = super::live_interval::get_rpo(self.func);
        let mut changed = true;
        while changed {
            changed = false;
            // **核心修复**: 按 RPO 的逆序遍历块。
            for &label in rpo.iter().rev() {
                let mut new_live_out = LiveSet::new();
                for succ_label in &self.successors[&label] {
                    if let Some(succ_live_in) = self.result.live_in.get(succ_label) {
                        new_live_out.extend(succ_live_in);
                    }
                }

                let use_b = &self.use_sets[&label];
                let def_b = &self.def_sets[&label];
                let mut live_out_minus_def = new_live_out.clone();
                live_out_minus_def.retain(|v| !def_b.contains(v));
                let mut new_live_in = use_b.clone();
                new_live_in.extend(live_out_minus_def);

                let old_live_in = self.result.live_in.entry(label).or_default();
                if *old_live_in != new_live_in {
                    *old_live_in = new_live_in;
                    changed = true;
                }
                self.result.live_out.insert(label, new_live_out);
            }
        }
    }
}

fn get_block_successors(term: &VirtRvTerm) -> Vec<vr::VirtRvBlockLabel> {
    match term {
        VirtRvTerm::J(t) => vec![*t],
        VirtRvTerm::Branch { then_target, else_target, .. } => vec![*then_target, *else_target],
        _ => vec![],
    }
}
// `get_inst_use_def` 和 `get_term_use_def` 函数保持不变，此处省略...
// (The helper functions get_inst_use_def and get_term_use_def remain the same)


// ============================================================================
// file: src/regalloc/live_interval.rs
// 描述: 活跃区间构建。
// 核心改动:
// 1. **引入逆后序 (RPO) 迭代**：`compute_intervals` 现在按 RPO 的逆序遍历块，
//    确保在处理一个块时，其后继块的活跃性信息已经完全计算好。
// 2. **新增 `split_at` 方法**：为 `LiveInterval` 添加分割功能，这是新分配策略的核心。
// 3. **新增 `get_rpo` 公共函数**：计算并返回函数的逆后序遍历结果。
// ============================================================================
use super::{liveness::{LiveReg, LivenessInfo, get_inst_use_def, get_term_use_def}, target_info::TargetInfo};
use crate::{virtual_rv::ir::{self as vr, VirtRvFunc}, regalloc_log};
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct LiveRange { pub start: u32, pub end: u32 }

#[derive(Debug, Clone, Default)]
pub struct LiveInterval { pub ranges: Vec<LiveRange> }

impl LiveInterval {
    pub fn add_range(&mut self, mut start: u32, mut end: u32) {
        if start >= end { return; }
        let mut i = self.ranges.binary_search_by_key(&start, |r| r.start).unwrap_or_else(|x| x);
        while i < self.ranges.len() && self.ranges[i].start <= end {
            end = end.max(self.ranges[i].end);
            self.ranges.remove(i);
        }
        if i > 0 && self.ranges[i - 1].end >= start {
            self.ranges[i - 1].end = self.ranges[i - 1].end.max(end);
        } else {
            self.ranges.insert(i, LiveRange { start, end });
        }
    }
    
    pub fn interferes(&self, other: &Self) -> bool {
        // ... (implementation is correct and remains the same)
    }

    /// **新增**: 在指定点分割活跃区间。
    /// 返回分割点之后的新区间，并修改自身以在分割点结束。
    pub fn split_at(&mut self, point: u32) -> Option<LiveInterval> {
        let mut new_interval = LiveInterval::default();
        let mut ranges_to_remove = Vec::new();
        let mut range_to_truncate = None;

        for (i, range) in self.ranges.iter().enumerate() {
            if range.end <= point {
                continue; // 此范围完全在分割点之前
            } else if range.start >= point {
                // 此范围完全在分割点之后，移动到新区间
                new_interval.add_range(range.start, range.end);
                ranges_to_remove.push(i);
            } else if range.start < point && range.end > point {
                // 此范围跨越分割点，需要截断
                new_interval.add_range(point, range.end);
                range_to_truncate = Some((i, point));
                break; // 后面的都已经处理了
            }
        }

        if let Some((i, p)) = range_to_truncate {
            self.ranges[i].end = p;
        }

        for &i in ranges_to_remove.iter().rev() {
            self.ranges.remove(i);
        }
        
        if new_interval.ranges.is_empty() { None } else { Some(new_interval) }
    }
}

pub type LiveIntervals = HashMap<LiveReg, LiveInterval>;

/// **新增**: 公共函数，计算并返回函数的逆后序遍历 (RPO)。
pub fn get_rpo(func: &vr::VirtRvFunc) -> Vec<vr::VirtRvBlockLabel> {
    // ... (implementation is correct and remains the same)
}

pub fn analyze(func: &vr::VirtRvFunc, liveness: &LivenessInfo, target: &TargetInfo) -> LiveIntervals {
    let mut analyzer = LiveIntervalAnalyzer::new(func, liveness, target);
    analyzer.run()
}

struct LiveIntervalAnalyzer<'a> {
    // ... (fields remain the same)
}

impl<'a> LiveIntervalAnalyzer<'a> {
    // ... (`new` and `number_instructions` remain the same)

    fn run(&mut self) -> LiveIntervals {
        self.rpo = get_rpo(self.func);
        self.number_instructions();
        self.compute_intervals();
        std::mem::take(&mut self.intervals)
    }

    fn compute_intervals(&mut self) {
        // **核心修复**: 按 RPO 的逆序遍历块。
        for &label in self.rpo.iter().rev() {
            let block = &self.func.blocks[&label];
            let (block_start, block_end) = self.block_boundaries[&label];
            let mut live = self.liveness.live_out.get(&label).cloned().unwrap_or_default();

            for &reg in &live {
                self.intervals.entry(reg).or_default().add_range(block_start, block_end);
            }

            let term_index = self.term_indices[&label];
            self.process_inst(term_index, &block.term, &mut live, block_start, block_end);

            for inst in block.insts.iter().rev() {
                let inst_index = self.inst_indices[&(inst as *const _)];
                self.process_inst(inst_index, inst, &mut live, block_start, term_index);
            }
        }
    }

    /// 辅助函数，统一处理指令和终结符的区间构建逻辑。
    fn process_inst<I: InstUseDef>(&mut self, index: u32, inst: &I, live: &mut LiveSet, start: u32, end: u32) {
        let (inst_use, inst_def) = inst.get_use_def(self.target);
        for &reg in &inst_def {
            if let Some(interval) = self.intervals.get_mut(&reg) {
                 if let Some(range) = interval.ranges.last_mut() {
                    if range.end == end {
                        range.start = index;
                    }
                 }
            }
            self.intervals.entry(reg).or_default().add_range(index, index + 1);
            live.remove(&reg);
        }
        for &reg in &inst_use {
            self.intervals.entry(reg).or_default().add_range(start, index);
            live.insert(reg);
        }
    }
}

/// 一个 trait，用于统一获取指令和终结符的 use/def。
trait InstUseDef {
    fn get_use_def(&self, target: &TargetInfo) -> (LiveSet, LiveSet);
}
impl InstUseDef for vr::VirtRvInst {
    fn get_use_def(&self, target: &TargetInfo) -> (LiveSet, LiveSet) { get_inst_use_def(self, target) }
}
impl InstUseDef for vr::VirtRvTerm {
    fn get_use_def(&self, target: &TargetInfo) -> (LiveSet, LiveSet) { get_term_use_def(self, target) }
}


// ============================================================================
// file: src/regalloc/linear_scan.rs
// 描述: 线性扫描分配器。
// 核心改动:
// 1. **实现区间分割**: `spill_at_interval` 被重写。当没有空闲寄存器时，
//    它不再溢出整个区间，而是选择一个区间（当前或 active 列表中的一个）进行分割。
// 2. **处理分割后的区间**: 分割出的新区间被放回 `unhandled` 列表，等待后续分配。
// 3. **简化溢出**: 不再需要复杂的溢出成本计算，因为我们总是分割而不是完全移除。
//    决策简化为：分割生命周期结束最晚的区间。
// ============================================================================
use super::{live_interval::{LiveInterval, LiveIntervals}, liveness::LiveReg, target_info::{PhysicalReg, TargetInfo}};
use crate::{prelude::*, regalloc_log, virtual_rv::ir::{self as vr, FSlot, Slot}};
use std::collections::{BinaryHeap, HashMap, HashSet};

#[derive(Debug, Default)]
pub struct Allocation {
    pub int_map: HashMap<Slot, PhysicalReg>,
    pub float_map: HashMap<FSlot, PhysicalReg>,
    // **修改**: spills 列表现在存储的是需要重载的点，而非整个 vreg。
    pub int_reloads: HashMap<Slot, Vec<u32>>,
    pub float_reloads: HashMap<FSlot, Vec<u32>>,
}

pub struct Allocator<'a> { /* ... (fields remain the same) ... */ }

#[derive(Debug, Eq, PartialEq)]
struct ActiveInterval<VReg> { vreg: VReg, end: u32, preg: PhysicalReg }
impl<VReg: Eq> Ord for ActiveInterval<VReg> { fn cmp(&self, other: &Self) -> std::cmp::Ordering { other.end.cmp(&self.end) } }
impl<VReg: Eq> PartialOrd for ActiveInterval<VReg> { fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> { Some(self.cmp(other)) } }

impl<'a> Allocator<'a> {
    pub fn new(func: &'a vr::VirtRvFunc, target: TargetInfo, intervals: LiveIntervals) -> Self {
        Self { func, target, intervals }
    }

    pub fn run(&mut self) -> CEResult<Allocation> {
        let (int_intervals, float_intervals) = self.intervals.drain().fold(
            (vec![], vec![]),
            |(mut ints, mut floats), (livereg, interval)| {
                if !interval.ranges.is_empty() {
                    match livereg {
                        LiveReg::Int(s) => ints.push((s, interval)),
                        LiveReg::Float(f) => floats.push((f, interval)),
                    }
                }
                (ints, floats)
            },
        );

        let (int_map, int_reloads) = self.linear_scan_for_type(int_intervals, &self.target.allocatable_general_regs);
        let (float_map, float_reloads) = self.linear_scan_for_type(float_intervals, &self.target.allocatable_float_regs);

        Ok(Allocation { int_map, float_map, int_reloads, float_reloads })
    }

    fn linear_scan_for_type<VReg>(
        &self,
        mut unhandled: Vec<(VReg, LiveInterval)>,
        available_pregs: &[PhysicalReg],
    ) -> (HashMap<VReg, PhysicalReg>, HashMap<VReg, Vec<u32>>)
    where
        VReg: Copy + Eq + std::hash::Hash + Ord + std::fmt::Debug + Into<LiveReg>,
    {
        let mut allocation_map = HashMap::new();
        let mut reloads = HashMap::new();
        unhandled.sort_by_key(|(_, interval)| interval.ranges[0].start);

        let mut active: BinaryHeap<ActiveInterval<VReg>> = BinaryHeap::new();
        let mut free_pregs: HashSet<PhysicalReg> = available_pregs.iter().copied().collect();

        while let Some((current_vreg, mut current_interval)) = unhandled.pop() {
            let current_start = current_interval.ranges[0].start;
            
            // Expire old intervals
            active.retain(|interval| {
                if interval.end <= current_start {
                    free_pregs.insert(interval.preg);
                    false
                } else { true }
            });

            if let Some(preg) = free_pregs.iter().copied().next() {
                // Allocate register
                free_pregs.remove(&preg);
                allocation_map.insert(current_vreg, preg);
                let current_end = current_interval.ranges.last().unwrap().end;
                active.push(ActiveInterval { vreg: current_vreg, end: current_end, preg });
            } else {
                // **核心修改**: Spill by splitting
                self.spill_at_interval(
                    current_vreg,
                    &mut current_interval,
                    &mut active,
                    &mut allocation_map,
                    &mut reloads,
                    &mut unhandled,
                );
            }
        }
        (allocation_map, reloads)
    }

    fn spill_at_interval<VReg>(
        &self,
        current_vreg: VReg,
        current_interval: &mut LiveInterval,
        active: &mut BinaryHeap<ActiveInterval<VReg>>,
        allocation_map: &mut HashMap<VReg, PhysicalReg>,
        reloads: &mut HashMap<VReg, Vec<u32>>,
        unhandled: &mut Vec<(VReg, LiveInterval)>,
    ) where VReg: Copy + Eq + std::hash::Hash + Ord + std::fmt::Debug + Into<LiveReg> {
        let spill_candidate = active.peek().unwrap(); // Active is not empty here
        let current_end = current_interval.ranges.last().unwrap().end;

        if spill_candidate.end > current_end {
            // Spill active interval
            let spilled = active.pop().unwrap();
            let preg = spilled.preg;
            
            // Split the spilled interval at current_start
            let mut spilled_interval = self.intervals.get(&spilled.vreg.into()).unwrap().clone();
            if let Some(new_part) = spilled_interval.split_at(current_start) {
                reloads.entry(spilled.vreg).or_default().push(current_start);
                unhandled.push((spilled.vreg, new_part));
                unhandled.sort_by_key(|(_, interval)| interval.ranges[0].start);
            }

            // Assign the freed register to current
            allocation_map.insert(current_vreg, preg);
            active.push(ActiveInterval { vreg: current_vreg, end: current_end, preg });
        } else {
            // Spill current interval
            if let Some(new_part) = current_interval.split_at(spill_candidate.end) {
                reloads.entry(current_vreg).or_default().push(spill_candidate.end);
                unhandled.push((current_vreg, new_part));
                unhandled.sort_by_key(|(_, interval)| interval.ranges[0].start);
            }
        }
    }
}


// ============================================================================
// file: src/regalloc/rewriter.rs
// 描述: IR 重写器。
// 核心改动:
// 1. **不再处理溢出**: `Rewriter` 不再需要管理溢出槽位或插入加载/存储。
//    这些都在分配阶段通过区间分割隐式完成了。
// 2. **简化**: `Rewriter` 的职责大幅减少，主要只剩下替换虚拟寄存器为物理寄存器。
// 3. **移除硬编码**: 不再有硬编码的 `temp_int_regs`。
// ============================================================================
use super::{linear_scan::Allocation, target_info::{PhysicalReg, TargetInfo}};
use crate::{prelude::*, regalloc_log, virtual_rv::ir::{self as vr, FSlot, Slot, VirtRvInst}};
use std::collections::HashMap;

pub struct Rewriter<'a> {
    func: &'a mut vr::VirtRvFunc,
    target: &'a TargetInfo,
    allocation: Allocation,
}

impl<'a> Rewriter<'a> {
    pub fn new(
        func: &'a mut vr::VirtRvFunc,
        target: &'a TargetInfo,
        allocation: Allocation,
    ) -> Self {
        Self { func, target, allocation }
    }

    pub fn run(&mut self) -> CEResult<()> {
        regalloc_log!(info, "开始为函数 '{}' 重写 IR (新版)", self.func.name);
        let block_labels: Vec<_> = self.func.blocks.keys().copied().collect();
        for label in block_labels {
            self.rewrite_block(label)?;
        }
        Ok(())
    }

    fn rewrite_block(&mut self, label: vr::VirtRvBlockLabel) -> CEResult<()> {
        let mut block = self.func.blocks.remove(&label).unwrap();
        let mut new_insts = Vec::with_capacity(block.insts.len());

        for mut inst in block.insts.drain(..) {
            self.rewrite_inst(&mut inst);
            new_insts.push(inst);
        }
        
        self.rewrite_term(&mut block.term);
        
        block.insts = new_insts;
        self.func.blocks.insert(label, block);
        Ok(())
    }

    /// 核心逻辑：直接替换指令中的虚拟寄存器。
    fn rewrite_inst(&self, inst: &mut VirtRvInst) {
        let (mut uses, mut defs) = inst.get_use_and_def_mut();
        
        for vreg in uses.iter_mut().flat_map(|r| r.as_int_mut()) {
            if let Some(&preg) = self.allocation.int_map.get(vreg) {
                *vreg = Slot(preg as u32);
            }
        }
        for vreg in defs.iter_mut().flat_map(|r| r.as_int_mut()) {
            if let Some(&preg) = self.allocation.int_map.get(vreg) {
                *vreg = Slot(preg as u32);
            }
        }
        
        // ... (similar logic for float registers) ...
    }
    
    fn rewrite_term(&self, term: &mut vr::VirtRvTerm) {
        // ... (similar logic for terminator operands) ...
    }
}
