//! 干扰图的构建与表示。
//!
//! 干扰图是图着色寄存器分配算法的核心数据结构。
//! - **节点 (Nodes)**: 每个虚拟寄存器都是图中的一个节点。
//! - **边 (Edges)**: 如果两个虚拟寄存器 `u` 和 `v` 的活跃区间相交，
//!   那么它们之间就存在一条边，表示它们不能被分配到同一个物理寄存器。

use crate::{
    register_alloc::{
        live_interval::LiveIntervals,
        liveness::LiveReg,
        target_info::{PhysicalReg, TargetInfo},
    },
    virtual_rv::ir::{FSlot, Slot, VirtRvFunc, VirtRvInst},
};
use std::collections::{HashMap, HashSet};

/// 代表一个与寄存器合并相关的移动指令。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Move {
    pub dest: LiveReg,
    pub src: LiveReg,
}

/// 与干扰图中每个节点（虚拟寄存器）相关联的数据。
#[derive(Debug, Clone)]
pub struct Node {
    /// 与此节点相邻（即互相干扰）的寄存器集合。
    pub adjacent: HashSet<LiveReg>,
    /// 节点的度（邻居的数量）。
    pub degree: usize,
    /// 与此寄存器相关的移动指令集合。
    pub move_list: HashSet<Move>,
    /// 此节点的别名，在合并时使用。如果为 `Some(reg)`，则表示此节点已被合并到 `reg` 中。
    pub alias: Option<LiveReg>,
    /// 分配给此节点的物理寄存器颜色。
    pub color: Option<PhysicalReg>,
    /// 溢出此寄存器的成本。使用 f32 以便后续计算 `cost/degree`。
    pub spill_cost: f32,
}

impl Node {
    /// 创建一个具有默认值的新节点。
    // 修正：将函数设为 pub(super) 以便父模块可以访问
    pub(super) fn new() -> Self {
        Self {
            adjacent: HashSet::new(),
            degree: 0,
            move_list: HashSet::new(),
            alias: None,
            color: None,
            spill_cost: 0.0,
        }
    }
}

/// 表示单个函数的完整干扰图。
#[derive(Debug, Clone, Default)]
pub struct InterferenceGraph {
    /// 将每个虚拟寄存器映射到其对应的节点数据。
    pub nodes: HashMap<LiveReg, Node>,
    /// 函数中所有需要分配的虚拟寄存器的列表。
    pub registers: Vec<LiveReg>,
}

impl InterferenceGraph {
    /// 从活跃区间和函数IR构建干扰图。
    pub fn build(func: &VirtRvFunc, intervals: &LiveIntervals, target: &TargetInfo) -> Self {
        let mut graph = Self::default();

        // 1. 为所有虚拟寄存器初始化节点。
        graph.registers = intervals.intervals.keys().copied().collect();
        for &reg in &graph.registers {
            graph.nodes.insert(reg, Node::new());
        }

        // 2. 构建干扰边。
        // 遍历所有寄存器对，如果它们的活跃区间相交，则添加一条边。
        for i in 0..graph.registers.len() {
            for j in (i + 1)..graph.registers.len() {
                let reg1 = graph.registers[i];
                let reg2 = graph.registers[j];

                // 完善：添加注释解释此检查的目的。
                // 只有同类型的寄存器才会竞争同一物理寄存器文件（整数 vs 浮点），
                // 因此只在它们之间检查干扰。
                let same_kind = matches!(
                    (reg1, reg2),
                    // 修正：修复 Live_Reg -> LiveReg 的拼写错误
                    (LiveReg::Int(_), LiveReg::Int(_)) | (LiveReg::Float(_), LiveReg::Float(_))
                );

                if same_kind {
                    let li1 = &intervals.intervals[&reg1];
                    let li2 = &intervals.intervals[&reg2];
                    if li1.intersects(li2) {
                        graph.add_edge(reg1, reg2);
                    }
                }
            }
        }

        // 3. 新增：为跨调用点的活跃区间添加与调用者保存寄存器的干扰。
        let caller_saved_general_pregs: Vec<_> = target
            .caller_saved_general
            .iter()
            .map(|&p| LiveReg::Int(Slot(p as u32)))
            .collect();
        let caller_saved_float_pregs: Vec<_> = target
            .caller_saved_float
            .iter()
            .map(|&p| LiveReg::Float(FSlot::from(p)))
            .collect();

        for &label in &intervals.rpo {
            let (block_start, _) = intervals.block_boundaries[&label];
            let block = &func.blocks[&label];
            let mut current_index = block_start;

            for inst in &block.insts {
                let inst_index = current_index;
                current_index += 2;

                if matches!(
                    inst,
                    VirtRvInst::Call { .. } | VirtRvInst::CallIndirect { .. }
                ) {
                    for (&reg, interval) in &intervals.intervals {
                        // 如果一个寄存器的活跃区间跨越了调用指令，它就与调用者保存寄存器冲突。
                        // 我们检查区间是否包含调用指令的整个范围 [inst_index, inst_index + 2)。
                        if interval
                            .ranges
                            .iter()
                            .any(|r| r.start <= inst_index && inst_index + 2 <= r.end)
                        {
                            let clobber_set = match reg {
                                LiveReg::Int(_) => &caller_saved_general_pregs,
                                LiveReg::Float(_) => &caller_saved_float_pregs,
                            };
                            for &preg in clobber_set {
                                graph.add_edge(reg, preg);
                            }
                        }
                    }
                }
            }
        }

        // 4. 填充移动列表。
        // 遍历所有指令，找到所有 `mv` 和 `fmv.s` 指令。
        for block in func.blocks.values() {
            for inst in &block.insts {
                if let VirtRvInst::Mv(dest, src) = inst {
                    let dest_reg = LiveReg::from(*dest);
                    let src_reg = LiveReg::from(*src);
                    let mv = Move {
                        dest: dest_reg,
                        src: src_reg,
                    };
                    if let Some(node) = graph.nodes.get_mut(&dest_reg) {
                        node.move_list.insert(mv);
                    }
                    if let Some(node) = graph.nodes.get_mut(&src_reg) {
                        node.move_list.insert(mv);
                    }
                } else if let VirtRvInst::FmvS(dest, src) = inst {
                    let dest_reg = LiveReg::from(*dest);
                    let src_reg = LiveReg::from(*src);
                    let mv = Move {
                        dest: dest_reg,
                        src: src_reg,
                    };
                    if let Some(node) = graph.nodes.get_mut(&dest_reg) {
                        node.move_list.insert(mv);
                    }
                    if let Some(node) = graph.nodes.get_mut(&src_reg) {
                        node.move_list.insert(mv);
                    }
                }
            }
        }

        // 4. 填充溢出成本。
        // 这些成本由之前的 SpillCostAnalysisPass 计算并存储在 VirtRvFunc 中。
        for (reg, node) in &mut graph.nodes {
            node.spill_cost = func.spill_costs.get_cost(*reg) as f32;
        }

        graph
    }

    /// 在图中添加一条无向干扰边。
    pub fn add_edge(&mut self, u: LiveReg, v: LiveReg) {
        // 确保不是自环，并且边不存在。
        if u != v && !self.nodes[&u].adjacent.contains(&v) {
            // --- 修复开始 ---
            // 在增加度数之前，检查节点是否是预着色的。
            // 预着色节点的度被设置为 usize::MAX，不应再增加。
            let node_u = self.nodes.get_mut(&u).unwrap();
            if node_u.degree < usize::MAX {
                node_u.degree += 1;
            }
            node_u.adjacent.insert(v);

            let node_v = self.nodes.get_mut(&v).unwrap();
            if node_v.degree < usize::MAX {
                node_v.degree += 1;
            }
            node_v.adjacent.insert(u);
            // --- 修复结束 ---
        }
    }
}
