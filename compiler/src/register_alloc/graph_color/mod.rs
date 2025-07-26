//! 迭代式寄存器合并 (IRC) 图着色分配器的核心实现。
// ... (模块文档保持不变) ...

mod coalescing;
mod interference_graph;
pub mod rewriter;

use crate::compiler_log;
use crate::{
    register_alloc::{
        live_interval::LiveIntervals,
        liveness::LiveReg,
        target_info::{PhysicalReg, TargetInfo},
    },
    virtual_rv::ir::{FSlot, Slot, VirtRvFunc},
};
use interference_graph::{InterferenceGraph, Move, Node};
use std::collections::{HashMap, HashSet};

pub use rewriter::Rewriter;

/// 分配器运行后的结果。
pub struct AllocatorResult {
    /// 从虚拟寄存器到物理寄存器的最终映射。
    pub allocations: HashMap<LiveReg, PhysicalReg>,
    /// 需要溢出到栈上的虚拟寄存器集合。
    pub spills: HashSet<LiveReg>,
}

/// 图着色分配器的核心状态机。
pub struct Allocator<'a> {
    // 将这里的 &mut VirtRvFunc 改为 &VirtRvFunc
    func: &'a VirtRvFunc,
    target: &'a TargetInfo,
    // --- 关键修复：将 graph 字段设为 public ---
    // 这样，父模块 (graph_color_pass) 就可以访问它以获取调试信息。
    pub graph: InterferenceGraph,

    // --- 核心数据结构 ---
    /// 用于着色选择的栈。
    select_stack: Vec<LiveReg>,
    /// 预着色的寄存器（通常是物理寄存器本身）。
    precolored: HashSet<LiveReg>,

    // --- 节点工作列表 ---
    /// 低度、非移动相关的节点。
    simplify_worklist: HashSet<LiveReg>,
    /// 高度节点，潜在的溢出候选。
    spill_worklist: HashSet<LiveReg>,
    /// 低度、与移动相关的节点。
    freeze_worklist: HashSet<LiveReg>,

    // --- 移动指令工作列表 ---
    /// 尚未处理的移动指令。
    worklist_moves: HashSet<Move>,
    /// 已成功合并的移动指令。
    coalesced_moves: HashSet<Move>,
    /// 因冲突而无法合并的移动指令。
    constrained_moves: HashSet<Move>,
    /// 已被冻结的移动指令。
    frozen_moves: HashSet<Move>,
    /// 活跃的、但尚未准备好合并的移动指令。
    active_moves: HashSet<Move>,
}

impl<'a> Allocator<'a> {
    /// 创建一个新的分配器实例。
    pub fn new(
        // 同样，修改这里的函数签名
        func: &'a VirtRvFunc,
        intervals: &'a LiveIntervals,
        target: &'a TargetInfo,
        precolored_map: HashMap<LiveReg, PhysicalReg>, // 新增参数
    ) -> Self {
        // 现在这个调用是合法的，因为 func 是不可变借用
        let graph = InterferenceGraph::build(func, intervals, target);
        let mut allocator = Self {
            func,
            target,
            graph,
            select_stack: Vec::new(),
            precolored: HashSet::new(),
            simplify_worklist: HashSet::new(),
            spill_worklist: HashSet::new(),
            freeze_worklist: HashSet::new(),
            worklist_moves: HashSet::new(),
            coalesced_moves: HashSet::new(),
            constrained_moves: HashSet::new(),
            frozen_moves: HashSet::new(),
            active_moves: HashSet::new(),
        };

        // === 应用预着色约束 ===
        for (vreg, preg) in precolored_map {
            allocator.graph.nodes.entry(vreg).or_insert_with(Node::new);
            if let Some(node) = allocator.graph.nodes.get_mut(&vreg) {
                node.color = Some(preg);
                node.degree = usize::MAX;
                allocator.precolored.insert(vreg);
            }
        }

        allocator.build();
        allocator
    }

    /// 运行完整的图着色算法。
    pub fn run(&mut self) -> AllocatorResult {
        let stage = crate::pipeline::CompilerStage::VirtualAsmOpt; // For logging
        compiler_log!(
            trace,
            stage,
            "Starting IRC Allocator run for '{}'",
            self.func.name
        );
        // 主循环，交替执行简化、合并、冻结和溢出选择
        while !self.simplify_worklist.is_empty()
            || !self.worklist_moves.is_empty()
            || !self.freeze_worklist.is_empty()
            || !self.spill_worklist.is_empty()
        {
            compiler_log!(
                trace,
                stage,
                "Worklists: simplify={}, moves={}, freeze={}, spill={}",
                self.simplify_worklist.len(),
                self.worklist_moves.len(),
                self.freeze_worklist.len(),
                self.spill_worklist.len()
            );

            // 修正：移除 else-if，允许操作交错执行以避免活锁
            if !self.simplify_worklist.is_empty() {
                self.simplify();
            }
            if !self.worklist_moves.is_empty() {
                self.coalesce();
            }
            if !self.freeze_worklist.is_empty() {
                self.freeze();
            }
            if !self.spill_worklist.is_empty() {
                self.select_spill();
            }
        }
        compiler_log!(trace, stage, "Finished IRC main loop, assigning colors.");
        // 分配颜色并处理溢出
        self.assign_colors()
    }

    /// 初始化工作列表。
    fn build(&mut self) {
        // --- 关键修复：将帧指针和栈指针视为预着色、不可分配的寄存器 ---
        let special_pregs = [self.target.frame_pointer_reg, self.target.stack_pointer_reg];
        for &preg in &special_pregs {
            let live_reg = LiveReg::Int(Slot(preg as u32));
            self.precolored.insert(live_reg);
            // 确保这些特殊寄存器在图中存在节点
            if !self.graph.nodes.contains_key(&live_reg) {
                self.graph.nodes.insert(live_reg, Node::new());
            }
            let node = self.graph.nodes.get_mut(&live_reg).unwrap();
            node.color = Some(preg);
            node.degree = usize::MAX; // 无限度数，防止被简化或溢出
        }

        // 预着色节点代表物理寄存器
        for preg in self
            .target
            .allocatable_general_regs
            .iter()
            .chain(self.target.allocatable_float_regs.iter())
        {
            // 修正：使用 if/else 代替 match 范围模式
            let live_reg = if *preg <= PhysicalReg::T6 {
                LiveReg::Int(Slot(*preg as u32))
            } else {
                LiveReg::Float(FSlot::from(*preg))
            };

            self.precolored.insert(live_reg);
            // 确保预着色节点存在于图中
            if !self.graph.nodes.contains_key(&live_reg) {
                self.graph.nodes.insert(live_reg, Node::new());
            }
            let node = self.graph.nodes.get_mut(&live_reg).unwrap();
            node.color = Some(*preg);
            node.degree = usize::MAX;
        }

        // 将所有非预着色的虚拟寄存器放入初始工作列表
        for &reg in &self.graph.registers {
            if !self.is_precolored(reg) {
                let k = self.get_k(reg);
                let node = &self.graph.nodes[&reg];
                if node.degree >= k {
                    self.spill_worklist.insert(reg);
                } else if self.is_move_related(reg) {
                    self.freeze_worklist.insert(reg);
                } else {
                    self.simplify_worklist.insert(reg);
                }
            }
        }

        // 初始化移动指令工作列表
        for node in self.graph.nodes.values() {
            self.worklist_moves.extend(&node.move_list);
        }
    }

    /// 检查一个节点当前是否在任何工作列表中（即“活跃”）。
    fn is_active(&self, reg: LiveReg) -> bool {
        self.simplify_worklist.contains(&reg)
            || self.freeze_worklist.contains(&reg)
            || self.spill_worklist.contains(&reg)
    }

    /// 简化阶段：处理 `simplify_worklist` 中的节点。
    fn simplify(&mut self) {
        let stage = crate::pipeline::CompilerStage::VirtualAsmOpt;
        let n = *self.simplify_worklist.iter().next().unwrap();
        compiler_log!(
            trace,
            stage,
            "Simplify: Popping {:?} from simplify_worklist",
            n
        );
        self.simplify_worklist.remove(&n);
        self.select_stack.push(n);

        // 关键修正：只减少当前活跃的邻居代表的度数。
        // 1. 获取 n 的所有邻居。
        // 2. 找到每个邻居的当前代表（别名）。
        // 3. 对唯一的代表集合进行操作。
        let neighbor_reps: HashSet<_> = self.graph.nodes[&n]
            .adjacent
            .iter()
            .map(|neighbor| self.get_alias(*neighbor))
            .collect();

        for neighbor_rep in neighbor_reps {
            // 只处理仍在图中的节点（即在工作列表中的节点）。
            // 已经简化或合并的节点不应再被处理。
            if self.is_active(neighbor_rep) {
                self.decrement_degree(neighbor_rep);
            }
        }
    }

    /// 冻结阶段：处理 `freeze_worklist` 中的节点。
    fn freeze(&mut self) {
        let stage = crate::pipeline::CompilerStage::VirtualAsmOpt;
        let u = *self.freeze_worklist.iter().next().unwrap();
        compiler_log!(trace, stage, "Freeze: Popping {:?} from freeze_worklist", u);
        self.freeze_worklist.remove(&u);
        self.simplify_worklist.insert(u);
        self.freeze_moves(u);
    }

    /// 溢出选择阶段：处理 `spill_worklist` 中的节点。
    fn select_spill(&mut self) {
        let stage = crate::pipeline::CompilerStage::VirtualAsmOpt;
        // 使用 `cost / degree` 作为启发式规则选择溢出节点
        let &n = self
            .spill_worklist
            .iter()
            .min_by(|&&a, &&b| {
                // 使用 max(1.0) 避免除以零
                let cost_a =
                    self.graph.nodes[&a].spill_cost / (self.graph.nodes[&a].degree as f32).max(1.0);
                let cost_b =
                    self.graph.nodes[&b].spill_cost / (self.graph.nodes[&b].degree as f32).max(1.0);
                cost_a
                    .partial_cmp(&cost_b)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .unwrap();

        // --- 增强日志：记录选择的 metric ---
        let node = &self.graph.nodes[&n];
        let spill_metric = node.spill_cost / (node.degree as f32).max(1.0);
        compiler_log!(
            trace,
            stage,
            "Spill: Selecting {:?} from spill_worklist (cost/degree = {:.2})",
            n,
            spill_metric
        );

        self.spill_worklist.remove(&n);
        self.simplify_worklist.insert(n);
        self.freeze_moves(n);
    }

    /// 颜色分配阶段：为 `select_stack` 中的节点分配颜色。
    fn assign_colors(&mut self) -> AllocatorResult {
        let mut allocations = HashMap::new();
        let mut spills = HashSet::new();

        // 为所有预着色节点预填充分配结果
        for &preg in &self.precolored {
            allocations.insert(preg, self.graph.nodes[&preg].color.unwrap());
        }

        while let Some(n) = self.select_stack.pop() {
            let k = self.get_k(n);
            let allocatable_regs = self.get_allocatable_regs(n);
            let mut ok_colors: HashSet<_> = allocatable_regs.iter().copied().collect();

            // --- 增强日志：记录邻居占用的颜色 ---
            let mut neighbor_colors = HashMap::new();
            for &neighbor in &self.graph.nodes[&n].adjacent {
                let neighbor_alias = self.get_alias(neighbor);
                if self.is_precolored(neighbor_alias) || allocations.contains_key(&neighbor_alias) {
                    if let Some(color) = allocations.get(&neighbor_alias) {
                        ok_colors.remove(color);
                        neighbor_colors.insert(*color, neighbor_alias);
                    }
                }
            }

            if ok_colors.is_empty() {
                // 没有可用颜色，必须溢出
                spills.insert(n);
                // --- 增强日志：详细说明着色失败的原因 ---
                let stage = crate::pipeline::CompilerStage::VirtualAsmOpt;
                compiler_log!(
                    warn,
                    stage,
                    "AssignColors: No color for {:?}, spilling. K={}. Neighbors={}",
                    n,
                    k,
                    self.graph.nodes[&n].degree
                );
                let mut sorted_neighbor_colors: Vec<_> = neighbor_colors.into_iter().collect();
                sorted_neighbor_colors.sort_by_key(|(color, _)| *color);
                for (color, reg) in sorted_neighbor_colors {
                    compiler_log!(
                        warn,
                        stage,
                        "  - Color {:?} taken by neighbor {:?}",
                        color,
                        reg
                    );
                }
            } else {
                // 选择一个颜色进行分配
                let color = *ok_colors.iter().next().unwrap();
                allocations.insert(n, color);
            }
        }

        // 处理合并的节点，将它们的颜色设置为其别名的颜色
        for (reg, node) in &self.graph.nodes {
            if let Some(alias) = node.alias {
                if let Some(&color) = allocations.get(&self.get_alias(alias)) {
                    allocations.insert(*reg, color);
                }
            }
        }

        AllocatorResult {
            allocations,
            spills,
        }
    }

    // --- 辅助函数 ---

    /// **关键实现**: 减少一个节点的度数，并处理因此可能产生的状态变化。
    pub(super) fn decrement_degree(&mut self, m: LiveReg) {
        if self.is_precolored(m) {
            return;
        }
        let stage = crate::pipeline::CompilerStage::VirtualAsmOpt;
        let k = self.get_k(m);
        let node = self.graph.nodes.get_mut(&m).unwrap();
        if node.degree == 0 {
            // 理想情况下这不应该发生。记录一个警告可以帮助追踪更深层次的逻辑问题。
            compiler_log!(
                warn,
                stage,
                "DecrementDegree called on node {:?} with degree 0. Graph might be inconsistent.",
                m
            );
            return;
        }
        let old_degree = node.degree;
        node.degree -= 1;
        compiler_log!(
            trace,
            stage,
            "DecrementDegree: {:?} from {} to {}",
            m,
            old_degree,
            node.degree
        );

        // 如果度数从 K 降到 K-1，则此节点及其邻居相关的移动指令可能变得可合并。
        if old_degree == k {
            compiler_log!(
                trace,
                stage,
                "    {:?} became low-degree, enabling moves.",
                m
            );
            let mut neighbors_plus_self = node.adjacent.clone();
            neighbors_plus_self.insert(m);
            self.enable_moves(&neighbors_plus_self.into_iter().collect());

            // **最终修正：确保只在节点确实在溢出列表中的情况下才移动它。**
            // 这可以防止因其他工作列表中的节点度数降低而导致的状态损坏。
            if self.spill_worklist.remove(&m) {
                compiler_log!(trace, stage, "    Moved {:?} from spill_worklist.", m);
                if self.is_move_related(m) {
                    self.freeze_worklist.insert(m);
                } else {
                    // 注意：这里我们直接插入，因为我们知道它刚从 spill_worklist 中移除，
                    // 不可能在 freeze_worklist 中。
                    self.simplify_worklist.insert(m);
                }
            }
        }
    }

    /// 启用与给定节点集相关的移动指令。
    pub(super) fn enable_moves(&mut self, nodes: &Vec<LiveReg>) {
        for &n in nodes {
            for &mv in &self.node_moves(n) {
                if self.active_moves.remove(&mv) {
                    self.worklist_moves.insert(mv);
                }
            }
        }
    }

    /// **关键修正 1: 创建一个健壮的辅助函数来处理工作列表移动**
    /// 将一个节点移动到 `simplify_worklist`，确保它已从其他列表中移除。
    fn move_to_simplify_worklist(&mut self, reg: LiveReg) {
        if self.freeze_worklist.remove(&reg) | self.spill_worklist.remove(&reg) {
            // 如果节点是从 freeze 或 spill 列表移动过来的，记录日志
            let stage = crate::pipeline::CompilerStage::VirtualAsmOpt;
            compiler_log!(trace, stage, "    Moved {:?} to simplify_worklist.", reg);
        }
        self.simplify_worklist.insert(reg);
    }

    /// 冻结与一个节点相关的所有移动指令。
    fn freeze_moves(&mut self, u: LiveReg) {
        for &mv in &self.node_moves(u) {
            let v = if self.get_alias(mv.dest) == self.get_alias(u) {
                self.get_alias(mv.src)
            } else {
                self.get_alias(mv.dest)
            };
            if self.active_moves.remove(&mv) {
                self.frozen_moves.insert(mv);
                // 如果 v 是低度的且非移动相关，则可以简化
                if !self.is_move_related(v) && self.graph.nodes[&v].degree < self.get_k(v) {
                    // **关键修正 2: 使用新的健壮函数**
                    self.move_to_simplify_worklist(v);
                }
            }
        }
    }

    fn add_to_worklist(&mut self, u: LiveReg) {
        if !self.is_precolored(u)
            && !self.is_move_related(u)
            && self.graph.nodes[&u].degree < self.get_k(u)
        {
            // **关键修正 3: 使用新的健壮函数**
            self.move_to_simplify_worklist(u);
        }
    }

    fn add_edge(&mut self, u: LiveReg, v: LiveReg) {
        self.graph.add_edge(u, v);
    }

    fn get_alias(&self, mut n: LiveReg) -> LiveReg {
        while let Some(alias) = self.graph.nodes[&n].alias {
            n = alias;
        }
        n
    }

    fn is_precolored(&self, reg: LiveReg) -> bool {
        self.precolored.contains(&reg)
    }

    fn is_move_related(&self, reg: LiveReg) -> bool {
        !self.node_moves(reg).is_empty()
    }

    fn node_moves(&self, reg: LiveReg) -> HashSet<Move> {
        let reg_alias = self.get_alias(reg);
        self.worklist_moves
            .union(&self.active_moves)
            .copied()
            .filter(|mv| {
                self.get_alias(mv.dest) == reg_alias || self.get_alias(mv.src) == reg_alias
            })
            .collect()
    }
    fn get_k(&self, reg: LiveReg) -> usize {
        match reg {
            LiveReg::Int(_) => self.target.allocatable_general_regs.len(),
            LiveReg::Float(_) => self.target.allocatable_float_regs.len(),
        }
    }

    fn get_allocatable_regs(&self, reg: LiveReg) -> &[PhysicalReg] {
        match reg {
            LiveReg::Int(_) => &self.target.allocatable_general_regs,
            LiveReg::Float(_) => &self.target.allocatable_float_regs,
        }
    }
}
