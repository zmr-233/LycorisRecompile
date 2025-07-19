//! 干扰图构建模块。
//!
//! 此模块根据活跃性分析的结果，构建一个干扰图。
//! 两个虚拟寄存器 `v1` 和 `v2` 互相干扰，当且仅当存在一个程序点，
//! 使得 `v1` 和 `v2` 同时处于活跃状态。
//!
//! 构建算法如下：
//! 1.  遍历每个基本块中的每条指令（从后向前）。
//! 2.  对于每条指令 `i`，维护一个在指令执行后活跃的寄存器集合 `live`。
//! 3.  对于一条指令 `def d, use {s1, s2, ...}`:
//!     - 在 `d` 和 `live` 集合中的所有寄存器之间添加干扰边。
//!     - 更新 `live` 集合: `live = (live - {d}) U {s1, s2, ...}`。
//! 4.  特殊处理 `Mv` 指令以支持合并：对于 `Mv d, s`，我们不立即在 `d` 和 `s` 之间
//!     添加干扰边，而是将 `(d, s)` 记录为可合并的候选。

use super::{
    liveness::{LiveReg, LiveSet, LivenessInfo, get_inst_use_def, get_term_use_def},
    target_info::{PhysicalReg, TargetInfo},
};
use crate::{
    regalloc_log,
    virtual_rv::ir::{self as vr, VirtRvFunc},
};
use std::collections::{HashMap, HashSet};

/// 干扰图。
///
/// 存储了虚拟寄存器之间的冲突关系。
#[derive(Debug, Default, Clone)]
pub struct InterferenceGraph {
    /// 邻接表表示的图。
    pub adj: HashMap<LiveReg, HashSet<LiveReg>>,
    /// 每个节点的度数。
    pub degrees: HashMap<LiveReg, usize>,
    /// 图中所有节点的集合。
    pub nodes: HashSet<LiveReg>,
}

/// 可合并的 `Mv` 指令对的集合。
pub type CoalesceMap = Vec<(LiveReg, LiveReg)>;

/// 构建干扰图和合并列表的主函数。
pub fn build(
    func: &VirtRvFunc,
    liveness: &LivenessInfo,
    target: &TargetInfo,
) -> (InterferenceGraph, CoalesceMap) {
    let mut builder = InterferenceGraphBuilder::new(func, liveness, target);
    builder.run()
}

impl InterferenceGraph {
    /// 向图中添加一条无向边。
    pub fn add_edge(&mut self, u: LiveReg, v: LiveReg) {
        if u != v {
            // 修复：确保节点在添加边时被加入到图中
            self.nodes.insert(u);
            self.nodes.insert(v);

            // 更新 u 的邻接表和度数
            if self.adj.entry(u).or_default().insert(v) {
                *self.degrees.entry(u).or_default() += 1;
            }
            // 更新 v 的邻接表和度数
            if self.adj.entry(v).or_default().insert(u) {
                *self.degrees.entry(v).or_default() += 1;
            }
        }
    }
}

/// 用于构建干扰图的内部工作结构体。
struct InterferenceGraphBuilder<'a> {
    func: &'a VirtRvFunc,
    liveness: &'a LivenessInfo,
    target: &'a TargetInfo,
    graph: InterferenceGraph,
    coalesce_map: CoalesceMap,
}

impl<'a> InterferenceGraphBuilder<'a> {
    fn new(func: &'a VirtRvFunc, liveness: &'a LivenessInfo, target: &'a TargetInfo) -> Self {
        Self {
            func,
            liveness,
            target,
            graph: InterferenceGraph::default(),
            coalesce_map: Vec::new(),
        }
    }

    /// 运行完整的图构建流程。
    fn run(&mut self) -> (InterferenceGraph, CoalesceMap) {
        regalloc_log!(info, "开始为函数 '{}' 构建干扰图", self.func.name);

        self.collect_all_vregs();
        self.precolor_interference();

        // --- 关键修复：删除这一行，这个方法已被证明是有害的 ---
        // self.add_call_return_interference();

        // 步骤 3: 遍历块和指令，根据活跃性信息添加干扰边。
        for (label, block) in &self.func.blocks {
            // 从块的出口处的活跃集开始
            let mut live = self.liveness.live_out[label].clone();

            // 首先处理终结符
            let (term_use, term_def) = get_term_use_def(&block.term, self.target);
            self.add_interference_for_inst(&mut live, &term_use, &term_def, None);

            // 逆序遍历块内的指令
            for inst in block.insts.iter().rev() {
                let (inst_use, inst_def) = get_inst_use_def(inst, self.target);
                self.add_interference_for_inst(&mut live, &inst_use, &inst_def, Some(inst));
            }
        }

        regalloc_log!(info, "函数 '{}' 的干扰图构建完成", self.func.name);
        (
            std::mem::take(&mut self.graph),
            std::mem::take(&mut self.coalesce_map),
        )
    }

    /// 步骤 1: 收集函数中所有使用到的虚拟寄存器，将它们作为节点加入图。
    fn collect_all_vregs(&mut self) {
        for block in self.func.blocks.values() {
            for inst in &block.insts {
                let (inst_use, inst_def) = get_inst_use_def(inst, self.target);
                self.graph.nodes.extend(inst_use);
                self.graph.nodes.extend(inst_def);
            }
            let (term_use, term_def) = get_term_use_def(&block.term, self.target);
            self.graph.nodes.extend(term_use);
            self.graph.nodes.extend(term_def);
        }
    }

    /// 步骤 2: 为所有预着色的物理寄存器之间添加干扰边。
    /// 这可以防止分配器将一个物理寄存器分配给另一个物理寄存器。
    fn precolor_interference(&mut self) {
        // 改进：使用 HashSet 去重，使逻辑更清晰健壮
        let mut all_physical_general = HashSet::new();
        all_physical_general.extend(self.target.allocatable_general_regs.iter());
        all_physical_general.extend(self.target.callee_saved_general.iter());
        all_physical_general.extend(self.target.caller_saved_general.iter());

        let mut all_physical_float = HashSet::new();
        all_physical_float.extend(self.target.allocatable_float_regs.iter());
        all_physical_float.extend(self.target.callee_saved_float.iter());
        all_physical_float.extend(self.target.caller_saved_float.iter());

        let general_regs: Vec<_> = all_physical_general
            .into_iter()
            .map(|&r| LiveReg::Int(vr::Slot(r as u32)))
            .collect();
        let float_regs: Vec<_> = all_physical_float
            .into_iter()
            .map(|&r| LiveReg::Float(vr::FSlot(r as u32)))
            .collect();

        for (i, &r1) in general_regs.iter().enumerate() {
            for &r2 in &general_regs[i + 1..] {
                self.graph.add_edge(r1, r2);
            }
        }
        for (i, &r1) in float_regs.iter().enumerate() {
            for &r2 in &float_regs[i + 1..] {
                self.graph.add_edge(r1, r2);
            }
        }
    }

    /// 步骤 3: 处理单条指令，添加干扰边并更新活跃集。
    fn add_interference_for_inst(
        &mut self,
        live: &mut LiveSet, // 注意：此处的 `live` 是指令执行后的 live-out 集合
        inst_use: &LiveSet,
        inst_def: &LiveSet,
        inst: Option<&vr::VirtRvInst>,
    ) {
        // --- 特殊处理 Mv 指令以支持合并 ---
        if let Some(vr::VirtRvInst::Mv(d, s)) = inst {
            let d_reg = LiveReg::Int(*d);
            let s_reg = LiveReg::Int(*s);

            // 对于 move 指令 `d <- s`，其目标 `d` 与 live-out 集合中的所有寄存器都发生干扰，
            // 但有一个关键例外：它不与源寄存器 `s` 干扰。
            // 这种无干扰关系使得 `d` 和 `s` 成为可合并 (coalesce) 的候选。
            //
            // 修复：在更新 live 集合 *之前*，根据当前的 live-out 集合添加干扰边。
            for &live_reg in live.iter() {
                if live_reg != s_reg {
                    self.graph.add_edge(d_reg, live_reg);
                }
            }
            self.coalesce_map.push((d_reg, s_reg));

            // 更新 live 集合，为处理上一条指令做准备
            // live_in = use U (live_out - def)
            live.retain(|r| !inst_def.contains(r));
            live.extend(inst_use);
            return;
        }
        // --- 浮点 Mv 的特殊处理，逻辑同上 ---
        if let Some(vr::VirtRvInst::FmvD(d, s)) = inst {
            let d_reg = LiveReg::Float(*d);
            let s_reg = LiveReg::Float(*s);

            for &live_reg in live.iter() {
                if live_reg != s_reg {
                    self.graph.add_edge(d_reg, live_reg);
                }
            }
            self.coalesce_map.push((d_reg, s_reg));

            live.retain(|r| !inst_def.contains(r));
            live.extend(inst_use);
            return;
        }

        // --- 对于所有其他指令 ---
        for &d in inst_def {
            for &l in live.iter() {
                // 关键修复：对于 call 指令，其返回值虚拟寄存器与其对应的物理返回寄存器是别名，
                // 在这条指令上，它们不应互相干扰。
                if let Some(vr::VirtRvInst::Call { dest, .. }) = inst {
                    if let Some(dest_vreg) = call_dest_to_livereg(*dest) {
                        let return_preg = get_return_reg_for_livereg(dest_vreg);
                        let return_livereg = physical_to_livereg(return_preg);

                        // 如果 d 是 call 的返回值虚拟寄存器，而 l 是物理返回寄存器，则跳过
                        if d == dest_vreg && l == return_livereg {
                            continue;
                        }
                        // 反之亦然
                        if l == dest_vreg && d == return_livereg {
                            continue;
                        }
                    }
                }
                self.graph.add_edge(d, l);
            }
        }

        // 更新 live 集合: live_in = use U (live_out - def)
        live.retain(|r| !inst_def.contains(r));
        live.extend(inst_use);
    }
}

// --- 在文件末尾添加 rewriter.rs 中也需要的辅助函数 ---
// (如果这些函数已经存在，请确保它们是正确的)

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

/// 辅助函数：将物理寄存器转换为 LiveReg 表示。
fn physical_to_livereg(preg: PhysicalReg) -> LiveReg {
    let preg_u32 = preg as u32;
    if preg_u32 <= PhysicalReg::T6 as u32 {
        LiveReg::Int(vr::Slot(preg_u32))
    } else {
        LiveReg::Float(vr::FSlot(preg_u32 - (PhysicalReg::Ft0 as u32)))
    }
}
