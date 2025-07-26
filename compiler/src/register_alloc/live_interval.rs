//! 从活跃性分析结果构建活跃区间。
//!
//! 活跃区间 (Live Interval) 是一个虚拟寄存器保持活跃的程序点集合。
//! 它被表示为一组不相交的、有序的指令索引范围 [start, end)。
//! 这个数据结构是构建干扰图的基础。

use crate::{
    prelude::*,
    register_alloc::{
        liveness::{LiveReg, LiveRegSet, LivenessAnalysis, get_inst_use_def, get_term_use_def},
        target_info::TargetInfo,
    },
    virtual_rv::ir::{FSlot, Slot, VirtRvBlockLabel, VirtRvFunc},
};
use std::collections::HashMap;
use std::fmt;

/// 指令在函数内的唯一位置索引。
/// 我们给每个指令分配2个单位的索引，点 `i` 在指令前，点 `i+1` 在指令后。
pub type InstIndex = u32;

/// 表示一个连续的活跃范围 [start, end)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LiveRange {
    pub start: InstIndex,
    pub end: InstIndex, // Exclusive
}

impl LiveRange {
    /// 检查此范围是否与另一个范围重叠。
    pub fn overlaps(&self, other: &Self) -> bool {
        self.start < other.end && other.start < self.end
    }
}

/// 一个虚拟寄存器的完整活跃区间，可能由多个不相交的范围组成。
#[derive(Debug, Clone, Default)]
pub struct LiveInterval {
    pub ranges: Vec<LiveRange>,
}

impl LiveInterval {
    /// 检查此区间是否与另一个区间相交。
    /// 假设两个区间的范围都是经过规范化（排序且不相交）的。
    pub fn intersects(&self, other: &Self) -> bool {
        let mut i = 0;
        let mut j = 0;
        while i < self.ranges.len() && j < other.ranges.len() {
            if self.ranges[i].overlaps(&other.ranges[j]) {
                return true;
            }
            // 向前移动结束较早的那个区间的指针
            if self.ranges[i].end < other.ranges[j].end {
                i += 1;
            } else {
                j += 1;
            }
        }
        false
    }

    /// 内部使用：添加一个新范围。此时不进行合并。
    fn add_range_internal(&mut self, start: InstIndex, end: InstIndex) {
        if start < end {
            self.ranges.push(LiveRange { start, end });
        }
    }

    /// 规范化区间：排序并合并重叠/相邻的范围。
    fn normalize(&mut self) {
        if self.ranges.len() <= 1 {
            return;
        }

        // 按起始点排序
        self.ranges.sort_unstable_by_key(|r| r.start);

        let mut merged = Vec::with_capacity(self.ranges.len());
        let mut current = self.ranges[0];

        for &next in &self.ranges[1..] {
            // 如果当前范围和下一个范围重叠或相邻
            if current.end >= next.start {
                // 合并它们，扩展当前范围的结束点
                current.end = std::cmp::max(current.end, next.end);
            } else {
                // 否则，完成当前范围并开始一个新的
                merged.push(current);
                current = next;
            }
        }
        merged.push(current);

        self.ranges = merged;
    }
}

/// 存储一个函数中所有虚拟寄存器的活跃区间。
#[derive(Debug, Clone, Default)]
pub struct LiveIntervals {
    // 优化：将 HashMap 替换为两个 Vec，以实现 O(1) 访问。
    pub int_intervals: Vec<LiveInterval>,
    pub float_intervals: Vec<LiveInterval>,
    /// 用于调试：指令索引到其字符串表示的映射。
    pub inst_display_map: HashMap<InstIndex, String>,
    // 新增：存储指令编号结果，以便其他部分（如干扰图构建）可以重用。
    pub rpo: Vec<VirtRvBlockLabel>,
    pub block_boundaries: HashMap<VirtRvBlockLabel, (InstIndex, InstIndex)>,
}

impl LiveIntervals {
    /// 从活跃性分析结果计算所有虚拟寄存器的活跃区间。
    pub fn compute(func: &VirtRvFunc, liveness: &LivenessAnalysis) -> Self {
        let mut result = Self::default();
        let target = TargetInfo::new();

        // 1. 对函数中的所有指令进行编号
        let (rpo, block_boundaries) = Self::number_instructions(func, &mut result.inst_display_map);
        // 存储结果
        result.rpo = rpo;
        result.block_boundaries = block_boundaries;

        // 优化：初始化为 Vec 而不是 HashMap。
        let mut int_intervals = vec![LiveInterval::default(); func.slot_count as usize];
        let mut float_intervals = vec![LiveInterval::default(); func.fslot_count as usize];

        // 2. 使用健壮的反向扫描算法构建区间
        for &label in &result.rpo {
            let (_block_start, block_end) = result.block_boundaries[&label];
            let block = &func.blocks[&label];

            // 从块出口处的活跃寄存器集合开始
            let mut live = liveness.live_out.get(&label).cloned().unwrap_or_default();

            // `pos` 代表一个时间点的“结束”，即指令之后
            let mut pos = block_end;

            // 处理终结符
            let term_pos = pos - 2;
            let (term_uses, term_defs) = get_term_use_def(&block.term);

            // 任何当前活跃的寄存器，其活跃区间都覆盖了从终结符到块尾的范围
            for reg in live.iter() {
                // 优化：直接索引访问
                match reg {
                    LiveReg::Int(s) => {
                        int_intervals[s.0 as usize].add_range_internal(term_pos, pos)
                    }
                    LiveReg::Float(f) => {
                        float_intervals[f.0 as usize].add_range_internal(term_pos, pos)
                    }
                }
            }

            // 根据终结符的 use/def 更新活跃集
            for &def in &term_defs {
                live.remove(def);
            }
            for &r_use in &term_uses {
                live.insert(r_use);
            }
            pos = term_pos;

            // 反向遍历块内的指令
            for inst in block.insts.iter().rev() {
                let inst_pos = pos - 2;
                let (inst_uses, inst_defs) = get_inst_use_def(inst, &target);

                // 对于此指令定义的每个寄存器，其活跃区间从这里开始。
                for &def in &inst_defs {
                    // 优化：直接索引访问
                    match def {
                        LiveReg::Int(s) => {
                            int_intervals[s.0 as usize].add_range_internal(inst_pos, pos)
                        }
                        LiveReg::Float(f) => {
                            float_intervals[f.0 as usize].add_range_internal(inst_pos, pos)
                        }
                    }
                }

                // 根据指令的 use/def 更新活跃集
                // live-in = (live-out - defs) U uses
                for &def in &inst_defs {
                    live.remove(def);
                }
                for &r_use in &inst_uses {
                    live.insert(r_use);
                }

                // 对于所有 live-in 的寄存器，它们的区间也必须覆盖此指令。
                for reg in live.iter() {
                    // 优化：直接索引访问
                    match reg {
                        LiveReg::Int(s) => {
                            int_intervals[s.0 as usize].add_range_internal(inst_pos, pos)
                        }
                        LiveReg::Float(f) => {
                            float_intervals[f.0 as usize].add_range_internal(inst_pos, pos)
                        }
                    }
                }

                pos = inst_pos;
            }
        }

        // 3. 规范化所有区间，合并我们创建的许多小范围
        for interval in int_intervals.iter_mut().chain(float_intervals.iter_mut()) {
            interval.normalize();
        }

        result.int_intervals = int_intervals;
        result.float_intervals = float_intervals;
        result
    }

    /// 辅助函数：为函数中的所有指令分配唯一的、线性的索引。
    pub fn number_instructions(
        func: &VirtRvFunc,
        inst_map: &mut HashMap<InstIndex, String>,
    ) -> (
        Vec<VirtRvBlockLabel>,
        HashMap<VirtRvBlockLabel, (InstIndex, InstIndex)>,
    ) {
        let mut block_boundaries = HashMap::new();
        let rpo = compute_rpo(func);
        let mut current_index: InstIndex = 0;

        for &label in &rpo {
            let block_start = current_index;
            let block = &func.blocks[&label];
            for inst in &block.insts {
                inst_map.insert(current_index, format!("{}", inst));
                current_index += 2;
            }
            inst_map.insert(current_index, format!("{}", block.term));
            current_index += 2;
            block_boundaries.insert(label, (block_start, current_index));
        }
        (rpo, block_boundaries)
    }
}

// 辅助函数：计算RPO，因为我们需要它来编号
fn compute_rpo(func: &VirtRvFunc) -> Vec<VirtRvBlockLabel> {
    // 修复 3: 将此函数的实现与 liveness.rs 中的版本同步，使用 SimpleBitSet。
    use crate::register_alloc::liveness::SimpleBitSet;
    use crate::virtual_rv::ir::VirtRvTerm;

    fn get_successors(term: &VirtRvTerm) -> Vec<VirtRvBlockLabel> {
        match term {
            VirtRvTerm::J(target) => vec![*target],
            VirtRvTerm::Branch {
                then_target,
                else_target,
                ..
            } => vec![*then_target, *else_target],
            VirtRvTerm::Ret { .. }
            | VirtRvTerm::Unreachable
            | VirtRvTerm::TailCall { .. }
            | VirtRvTerm::TailCallIndirect { .. } => vec![],
        }
    }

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

// 为 LiveInterval 添加 Display 实现，方便调试
impl fmt::Display for LiveInterval {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let ranges_str: Vec<String> = self
            .ranges
            .iter()
            .map(|r| format!("[{}, {})", r.start, r.end))
            .collect();
        write!(f, "{}", ranges_str.join(", "))
    }
}
