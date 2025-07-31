//! 干扰图的构建与表示。
//!
//! 干扰图是图着色寄存器分配算法的核心数据结构。
//! - **节点 (Nodes)**: 每个虚拟寄存器都是图中的一个节点。
//! - **边 (Edges)**: 如果两个虚拟寄存器 `u` 和 `v` 的活跃区间相交，
//!   那么它们之间就存在一条边，表示它们不能被分配到同一个物理寄存器。

use crate::{
    register_alloc::{
        live_interval::LiveIntervals,
        liveness::{LiveReg, LiveRegSet},
        target_info::{PhysicalReg, TargetInfo},
    },
    virtual_rv::ir::{FSlot, Slot, VirtRvFunc, VirtRvInst, VirtRvTerm},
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
    pub adjacent: LiveRegSet,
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
    /// 新增：标记此节点是否跨调用点活跃。
    pub live_across_call: bool,
}

impl Node {
    /// 创建一个具有默认值的新节点。
    // 修正：将函数设为 pub(super) 以便父模块可以访问
    pub(super) fn new(total_int_regs: usize, total_float_regs: usize) -> Self {
        Self {
            adjacent: LiveRegSet::new(total_int_regs, total_float_regs),
            degree: 0,
            move_list: HashSet::new(),
            alias: None,
            color: None,
            spill_cost: 0.0,
            live_across_call: false,
        }
    }
}

/// 表示单个函数的完整干扰图。
#[derive(Debug, Clone, Default)]
pub struct InterferenceGraph {
    // 优化：用 Vec 替换 HashMap 以实现 O(1) 访问。
    pub int_nodes: Vec<Node>,
    pub float_nodes: Vec<Node>,
    /// 函数中所有需要分配的虚拟寄存器的列表。
    pub registers: Vec<LiveReg>,
}

impl InterferenceGraph {
    /// 从活跃区间和函数IR构建干扰图。
    pub fn build(func: &VirtRvFunc, intervals: &LiveIntervals, target: &TargetInfo) -> Self {
        let mut graph = Self::default();
        let total_int_regs = func.slot_count as usize;
        let total_float_regs = func.fslot_count as usize;

        // 1. 为所有虚拟寄存器初始化节点。
        graph.int_nodes = (0..total_int_regs)
            .map(|_| Node::new(total_int_regs, total_float_regs))
            .collect();
        graph.float_nodes = (0..total_float_regs)
            .map(|_| Node::new(total_int_regs, total_float_regs))
            .collect();
        graph.registers = (0..total_int_regs)
            .map(|i| LiveReg::Int(Slot(i as u32)))
            .chain((0..total_float_regs).map(|i| LiveReg::Float(FSlot(i as u32))))
            .collect();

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
                    let li1 = match reg1 {
                        LiveReg::Int(s) => &intervals.int_intervals[s.0 as usize],
                        LiveReg::Float(f) => &intervals.float_intervals[f.0 as usize],
                    };
                    let li2 = match reg2 {
                        LiveReg::Int(s) => &intervals.int_intervals[s.0 as usize],
                        LiveReg::Float(f) => &intervals.float_intervals[f.0 as usize],
                    };
                    if li1.intersects(li2) {
                        graph.add_edge(reg1, reg2);
                    }
                }
            }
        }

        // 3. 新增：为跨调用点的活跃区间添加与调用者保存寄存器的干扰，并设置标志。
        let caller_saved_general_pregs: Vec<_> = target
            .caller_saved_general
            .iter()
            .map(|&p| LiveReg::Int(Slot(p as u32)))
            .collect();
        let caller_saved_float_pregs: Vec<_> = target
            .caller_saved_float
            .iter()
            .map(|&p| {
                // 物理寄存器编号 (e.g., Ft0=32) 减去浮点寄存器起始编号，得到相对索引 (0-31)。
                // 这是 interference_graph 所期望的。
                LiveReg::Float(p.into())
            })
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
                    // 优化：分别迭代整数和浮点区间
                    for (i, interval) in intervals.int_intervals.iter().enumerate() {
                        if interval
                            .ranges
                            .iter()
                            .any(|r| r.start <= inst_index && inst_index + 2 <= r.end)
                        {
                            let vreg = LiveReg::Int(Slot(i as u32));
                            graph.get_node_mut(vreg).live_across_call = true;
                            for &preg in &caller_saved_general_pregs {
                                graph.add_edge(vreg, preg);
                            }
                        }
                    }
                    for (i, interval) in intervals.float_intervals.iter().enumerate() {
                        if interval
                            .ranges
                            .iter()
                            .any(|r| r.start <= inst_index && inst_index + 2 <= r.end)
                        {
                            let vreg = LiveReg::Float(FSlot(i as u32));
                            graph.get_node_mut(vreg).live_across_call = true;
                            for &preg in &caller_saved_float_pregs {
                                graph.add_edge(vreg, preg);
                            }
                        }
                    }
                }
            }

            // 关键修复：同样处理终结符中的调用
            if matches!(
                &block.term,
                crate::virtual_rv::ir::VirtRvTerm::TailCall { .. }
                    | crate::virtual_rv::ir::VirtRvTerm::TailCallIndirect { .. }
            ) {
                let term_index = intervals.block_boundaries[&label].1 - 2;
                for (i, interval) in intervals.int_intervals.iter().enumerate() {
                    if interval
                        .ranges
                        .iter()
                        .any(|r| r.start <= term_index && term_index < r.end)
                    {
                        let vreg = LiveReg::Int(Slot(i as u32));
                        graph.get_node_mut(vreg).live_across_call = true;
                        for &preg in &caller_saved_general_pregs {
                            graph.add_edge(vreg, preg);
                        }
                    }
                }
                for (i, interval) in intervals.float_intervals.iter().enumerate() {
                    if interval
                        .ranges
                        .iter()
                        .any(|r| r.start <= term_index && term_index < r.end)
                    {
                        let vreg = LiveReg::Float(FSlot(i as u32));
                        graph.get_node_mut(vreg).live_across_call = true;
                        for &preg in &caller_saved_float_pregs {
                            graph.add_edge(vreg, preg);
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
                    graph.get_node_mut(dest_reg).move_list.insert(mv);
                    graph.get_node_mut(src_reg).move_list.insert(mv);
                } else if let VirtRvInst::FmvS(dest, src) = inst {
                    let dest_reg = LiveReg::from(*dest);
                    let src_reg = LiveReg::from(*src);
                    let mv = Move {
                        dest: dest_reg,
                        src: src_reg,
                    };
                    graph.get_node_mut(dest_reg).move_list.insert(mv);
                    graph.get_node_mut(src_reg).move_list.insert(mv);
                }
            }
        }

        // 4. 填充溢出成本。
        // 这些成本由之前的 SpillCostAnalysisPass 计算并存储在 VirtRvFunc 中。
        for (i, node) in &mut graph.int_nodes.iter_mut().enumerate() {
            node.spill_cost = func.spill_costs.get_cost(LiveReg::Int(Slot(i as u32))) as f32;
        }
        for (i, node) in &mut graph.float_nodes.iter_mut().enumerate() {
            node.spill_cost = func.spill_costs.get_cost(LiveReg::Float(FSlot(i as u32))) as f32;
        }

        graph
    }

    /// 在图中添加一条无向干扰边。
    pub fn add_edge(&mut self, u: LiveReg, v: LiveReg) {
        // 确保不是自环，并且边不存在。
        if u != v && !self.get_node(u).adjacent.contains(v) {
            // --- 修复开始 ---
            // 在增加度数之前，检查节点是否是预着色的。
            // 预着色节点的度被设置为 usize::MAX，不应再增加。
            let node_u = self.get_node_mut(u);
            if node_u.degree < usize::MAX {
                node_u.degree += 1;
            }
            node_u.adjacent.insert(v);

            let node_v = self.get_node_mut(v);
            if node_v.degree < usize::MAX {
                node_v.degree += 1;
            }
            node_v.adjacent.insert(u);
            // --- 修复结束 ---
        }
    }

    // 新增：用于访问节点的辅助函数
    pub fn get_node(&self, reg: LiveReg) -> &Node {
        match reg {
            LiveReg::Int(s) => &self.int_nodes[s.0 as usize],
            LiveReg::Float(f) => &self.float_nodes[f.0 as usize],
        }
    }

    pub fn get_node_mut(&mut self, reg: LiveReg) -> &mut Node {
        match reg {
            LiveReg::Int(s) => &mut self.int_nodes[s.0 as usize],
            LiveReg::Float(f) => &mut self.float_nodes[f.0 as usize],
        }
    }
}
