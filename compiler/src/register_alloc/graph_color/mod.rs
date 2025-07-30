//! 迭代式寄存器合并 (IRC) 图着色分配器的核心实现。
// ... (模块文档保持不变) ...

mod coalescing;
mod interference_graph;
pub mod rewriter;

use crate::compiler_log;
use crate::{
    register_alloc::{
        live_interval::LiveIntervals,
        liveness::{LiveReg, LiveRegSet},
        target_info::{PhysicalReg, TargetInfo},
    },
    virtual_rv::ir::{FSlot, Slot, VirtRvFunc},
};
use interference_graph::{InterferenceGraph, Move, Node};
use std::collections::{HashMap, HashSet};

pub use rewriter::Rewriter;

/// 为防止内部着色循环卡死而设置的最大迭代次数。
const MAX_IRC_MAIN_LOOP_ITERATIONS: u32 = 10000;

/// 分配器运行后的结果。
pub struct AllocatorResult {
    // 优化：使用 Vec 存储分配结果
    pub int_allocations: Vec<Option<PhysicalReg>>,
    pub float_allocations: Vec<Option<PhysicalReg>>,
    /// 需要溢出到栈上的虚拟寄存器集合。
    pub spills: HashSet<LiveReg>,
}

/// 图着色分配器的核心状态机。
pub struct Allocator<'a> {
    func: &'a VirtRvFunc,
    target: &'a TargetInfo,
    pub graph: InterferenceGraph,

    // --- 核心数据结构 ---
    select_stack: Vec<LiveReg>,
    precolored: HashSet<LiveReg>,

    // --- 节点工作列表 (已修改为 LiveRegSet) ---
    simplify_worklist: LiveRegSet,
    spill_worklist: LiveRegSet,
    freeze_worklist: LiveRegSet,

    // --- 移动指令工作列表 (保持不变) ---
    worklist_moves: HashSet<Move>,
    coalesced_moves: HashSet<Move>,
    constrained_moves: HashSet<Move>,
    frozen_moves: HashSet<Move>,
    active_moves: HashSet<Move>,
}

impl<'a> Allocator<'a> {
    /// 创建一个新的分配器实例。
    pub fn new(
        func: &'a VirtRvFunc,
        intervals: &'a LiveIntervals,
        target: &'a TargetInfo,
        precolored_map: HashMap<LiveReg, PhysicalReg>,
    ) -> Self {
        let graph = InterferenceGraph::build(func, intervals, target);
        let total_int_regs = func.slot_count as usize;
        let total_float_regs = func.fslot_count as usize;

        let mut allocator = Self {
            func,
            target,
            graph,
            select_stack: Vec::new(),
            precolored: HashSet::new(),
            simplify_worklist: LiveRegSet::new(total_int_regs, total_float_regs),
            spill_worklist: LiveRegSet::new(total_int_regs, total_float_regs),
            freeze_worklist: LiveRegSet::new(total_int_regs, total_float_regs),
            worklist_moves: HashSet::new(),
            coalesced_moves: HashSet::new(),
            constrained_moves: HashSet::new(),
            frozen_moves: HashSet::new(),
            active_moves: HashSet::new(),
        };

        // === 应用预着色约束 ===
        for (vreg, preg) in precolored_map {
            // 优化：直接使用 get_node_mut
            let node = allocator.graph.get_node_mut(vreg);
            node.color = Some(preg);
            node.degree = usize::MAX;
            allocator.precolored.insert(vreg);
        }

        allocator.build();
        allocator
    }

    /// 运行完整的图着色算法。
    pub fn run(&mut self) -> AllocatorResult {
        let stage = crate::pipeline::CompilerStage::VirtualAsmOpt;
        compiler_log!(
            trace,
            stage,
            "Starting Optimistic IRC Allocator run for '{}'",
            self.func.name
        );
        // 主循环逻辑保持不变
        let mut main_loop_iter = 0;
        let mut timed_out = false;
        while !self.simplify_worklist.is_empty()
            || !self.worklist_moves.is_empty()
            || !self.freeze_worklist.is_empty()
            || !self.spill_worklist.is_empty()
        {
            if main_loop_iter > MAX_IRC_MAIN_LOOP_ITERATIONS {
                compiler_log!(
                    warn,
                    stage,
                    "IRC main loop for '{}' exceeded {} iterations. Switching to simplified fallback allocator.",
                    self.func.name,
                    MAX_IRC_MAIN_LOOP_ITERATIONS
                );
                timed_out = true;
                break;
            }
            main_loop_iter += 1;

            if !self.simplify_worklist.is_empty() {
                self.simplify();
            } else if !self.worklist_moves.is_empty() {
                self.coalesce();
            } else if !self.freeze_worklist.is_empty() {
                self.freeze();
            } else if !self.spill_worklist.is_empty() {
                self.select_spill();
            }
        }

        if timed_out {
            // --- 快速收敛的后备策略 ---
            // 放弃合并，只进行简化和溢出。
            // 1. 将所有仍在 freeze_worklist 中的节点移到 spill_worklist，因为我们不再处理移动指令。
            for reg in self.freeze_worklist.iter() {
                self.spill_worklist.insert(reg);
            }
            self.freeze_worklist.clear(); // 清空 freeze_worklist

            // 2. 运行一个只包含 simplify 和 select_spill 的简化循环。
            // 这个循环保证会终止，因为它在每一步都从图中移除一个节点。
            while !self.simplify_worklist.is_empty() || !self.spill_worklist.is_empty() {
                if !self.simplify_worklist.is_empty() {
                    self.simplify();
                } else {
                    self.select_spill();
                }
            }
        }

        // 关键修复 2：将这段逻辑移出 `if timed_out` 块。
        // 无论主循环是正常完成还是超时，我们都需要将所有仍在工作列表中的
        // 节点（理论上此时应该只有 simplify_worklist 中有，因为 freeze 和 spill
        // 列表中的节点最终都会被简化）移动到 select_stack 中。
        // 注意：在正常完成的情况下，所有工作列表都应为空，select_stack 已经
        // 在 simplify/select_spill 中被填充。此代码块主要作为
        // 超时路径和未来潜在错误的健壮性保障。
        for reg in self.simplify_worklist.iter() {
            self.select_stack.push(reg);
        }
        for reg in self.freeze_worklist.iter() {
            self.select_stack.push(reg);
        }
        for reg in self.spill_worklist.iter() {
            self.select_stack.push(reg);
        }

        compiler_log!(trace, stage, "Finished IRC main loop, assigning colors.");
        self.assign_colors()
    }

    /// 初始化工作列表。
    fn build(&mut self) {
        let special_pregs = [self.target.frame_pointer_reg, self.target.stack_pointer_reg];
        for &preg in &special_pregs {
            let live_reg = LiveReg::Int(Slot(preg as u32));
            self.precolored.insert(live_reg);
            // 优化：直接使用 get_node_mut
            let node = self.graph.get_node_mut(live_reg);
            node.color = Some(preg);
            node.degree = usize::MAX;
        }

        // 关键修复 1：移除这个错误的循环。
        // 这个循环错误地将所有可分配的物理寄存器当作预着色节点加入图中，
        // 即使它们在当前函数中并未被使用。这导致 `is_precolored` 对所有节点
        // 返回 true，从而阻止了任何节点被加入工作列表，使分配器主循环失效。
        // 正确的预着色（针对函数参数、返回值等）已经由传入的 `precolored_map` 处理。
        /*
        for preg in self
            .target
            .allocatable_general_regs
            .iter()
            .chain(self.target.allocatable_float_regs.iter())
        {
            let live_reg = if *preg <= PhysicalReg::T6 {
                LiveReg::Int(Slot(*preg as u32))
            } else {
                LiveReg::Float(FSlot::from(*preg))
            };

            self.precolored.insert(live_reg);
            // 优化：直接使用 get_node_mut
            let node = self.graph.get_node_mut(live_reg);
            node.color = Some(*preg);
            node.degree = usize::MAX;
        }
        */

        for &reg in &self.graph.registers {
            if !self.is_precolored(reg) {
                let node = self.graph.get_node(reg);

                // --- 优化：为跨调用点活跃的节点使用更严格的 K 值 ---
                // 对于跨调用点活跃的节点，它们只能被分配到被调用者保存的寄存器中，
                // 因此它们的“可用颜色数” K 更小。
                let k = if node.live_across_call {
                    match reg {
                        LiveReg::Int(_) => self.target.callee_saved_general.len(),
                        LiveReg::Float(_) => self.target.callee_saved_float.len(),
                    }
                } else {
                    self.get_k(reg) // 使用完整的可分配寄存器数量
                };

                if node.degree >= k {
                    self.spill_worklist.insert(reg);
                } else if self.is_move_related(reg) {
                    self.freeze_worklist.insert(reg);
                } else {
                    self.simplify_worklist.insert(reg);
                }
            }
        }

        // 优化：迭代 Vec 而不是 HashMap
        for i in 0..self.graph.int_nodes.len() {
            self.worklist_moves
                .extend(&self.graph.int_nodes[i].move_list);
        }
        for i in 0..self.graph.float_nodes.len() {
            self.worklist_moves
                .extend(&self.graph.float_nodes[i].move_list);
        }
    }

    /// 检查一个节点当前是否在任何工作列表中（即“活跃”）。
    fn is_active(&self, reg: LiveReg) -> bool {
        self.simplify_worklist.contains(reg)
            || self.freeze_worklist.contains(reg)
            || self.spill_worklist.contains(reg)
    }

    /// 简化阶段：处理 `simplify_worklist` 中的节点。
    fn simplify(&mut self) {
        let stage = crate::pipeline::CompilerStage::VirtualAsmOpt;
        let n = self.simplify_worklist.iter().next().unwrap();
        compiler_log!(
            trace,
            stage,
            "Simplify: Popping {:?} from simplify_worklist",
            n
        );
        self.simplify_worklist.remove(n);
        self.select_stack.push(n);

        // 优化：使用 get_node
        let neighbor_reps: HashSet<_> = self
            .graph
            .get_node(n)
            .adjacent
            .iter()
            .map(|neighbor| self.get_alias(neighbor))
            .collect();

        for neighbor_rep in neighbor_reps {
            if self.is_active(neighbor_rep) {
                self.decrement_degree(neighbor_rep);
            }
        }
    }

    /// 冻结阶段：处理 `freeze_worklist` 中的节点。
    fn freeze(&mut self) {
        let stage = crate::pipeline::CompilerStage::VirtualAsmOpt;
        let u = self.freeze_worklist.iter().next().unwrap();
        compiler_log!(trace, stage, "Freeze: Popping {:?} from freeze_worklist", u);
        self.freeze_worklist.remove(u);
        self.simplify_worklist.insert(u);
        self.freeze_moves(u);
    }

    /// 溢出选择阶段：处理 `spill_worklist` 中的节点。
    fn select_spill(&mut self) {
        let stage = crate::pipeline::CompilerStage::VirtualAsmOpt;
        // 优化：使用 get_node
        let n = self
            .spill_worklist
            .iter()
            .min_by(|&a, &b| {
                let node_a = self.graph.get_node(a);
                let cost_a = node_a.spill_cost / (node_a.degree as f32).max(1.0);
                let node_b = self.graph.get_node(b);
                let cost_b = node_b.spill_cost / (node_b.degree as f32).max(1.0);
                cost_a
                    .partial_cmp(&cost_b)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .unwrap();

        let node = self.graph.get_node(n);
        let spill_metric = node.spill_cost / (node.degree as f32).max(1.0);
        compiler_log!(
            trace,
            stage,
            "SelectSpill (Optimistic): Selecting {:?} from spill_worklist (cost/degree = {:.2})",
            n,
            spill_metric
        );

        self.spill_worklist.remove(n);
        self.select_stack.push(n);
        self.freeze_moves(n);
    }

    /// 颜色分配阶段：为 `select_stack` 中的节点分配颜色。
    fn assign_colors(&mut self) -> AllocatorResult {
        // 优化：使用 Vec 作为分配结果
        let mut int_allocations = vec![None; self.graph.int_nodes.len()];
        let mut float_allocations = vec![None; self.graph.float_nodes.len()];
        let mut spills = HashSet::new();

        for &preg_reg in &self.precolored {
            let color = self.graph.get_node(preg_reg).color.unwrap();
            match preg_reg {
                LiveReg::Int(s) => int_allocations[s.0 as usize] = Some(color),
                LiveReg::Float(f) => float_allocations[f.0 as usize] = Some(color),
            }
        }

             while let Some(n) = self.select_stack.pop() {
            let k = self.get_k(n);

            // --- 关键修复：根据 live_across_call 标志直接限制颜色池 ---
            let node = self.graph.get_node(n);
            let mut ok_colors: HashSet<PhysicalReg> = if node.live_across_call {
                // 如果此虚拟寄存器跨调用点活跃，它只能被分配到被调用者保存的寄存器中。
                let reg_pool = match n {
                    LiveReg::Int(_) => &self.target.callee_saved_general,
                    LiveReg::Float(_) => &self.target.callee_saved_float,
                };
                reg_pool.iter().copied().collect()
            } else {
                // 否则，可以使用所有可分配的寄存器。
                self.get_allocatable_regs(n).iter().copied().collect()
            };
            // --- 修复结束 ---

            let mut neighbor_colors = HashMap::new();
            // 优化：使用 get_node
            for neighbor in self.graph.get_node(n).adjacent.iter() {
                let neighbor_alias = self.get_alias(neighbor);
                // 优化：直接从 Vec 中获取颜色
                let color = match neighbor_alias {
                    LiveReg::Int(s) => int_allocations[s.0 as usize],
                    LiveReg::Float(f) => float_allocations[f.0 as usize],
                };
                if let Some(color) = color {
                    ok_colors.remove(&color);
                    neighbor_colors.insert(color, neighbor_alias);
                }
            }

            if ok_colors.is_empty() {
                spills.insert(n);
                let stage = crate::pipeline::CompilerStage::VirtualAsmOpt;
                compiler_log!(
                    warn,
                    stage,
                    "AssignColors: No color for {:?}, spilling. K={}. Neighbors={}",
                    n,
                    k,
                    self.graph.get_node(n).degree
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
                // --- 优化：带偏向的颜色选择 ---
                let mut color_found = false;
                // 检查 n 是否有未能合并的移动指令
                for mv in self
                    .coalesced_moves
                    .iter()
                    .chain(self.constrained_moves.iter())
                {
                    let other = if self.get_alias(mv.dest) == n {
                        self.get_alias(mv.src)
                    } else if self.get_alias(mv.src) == n {
                        self.get_alias(mv.dest)
                    } else {
                        continue; // 此移动指令与 n 无关
                    };

                    // 获取 'other' 的颜色
                    let other_color = match other {
                        LiveReg::Int(s) => int_allocations[s.0 as usize],
                        LiveReg::Float(f) => float_allocations[f.0 as usize],
                    };

                    // 如果 'other' 已着色，并且该颜色在 n 的可选颜色列表中
                    if let Some(c) = other_color {
                        if ok_colors.contains(&c) {
                            // 找到了最佳颜色！
                            match n {
                                LiveReg::Int(s) => int_allocations[s.0 as usize] = Some(c),
                                LiveReg::Float(f) => float_allocations[f.0 as usize] = Some(c),
                            }
                            color_found = true;
                            break; // 停止搜索
                        }
                    }
                }

                // 如果没有找到偏向的颜色，则使用新的、有偏好的选择策略
                if !color_found {
                    let mut chosen_color: Option<PhysicalReg> = None;

                    // 1. 优先选择调用者保存的寄存器
                    for &color in ok_colors.iter() {
                        if self.target.caller_saved_general.contains(&color)
                            || self.target.caller_saved_float.contains(&color)
                        {
                            chosen_color = Some(color);
                            break;
                        }
                    }

                    // 2. 如果没有可用的调用者保存寄存器，再选择任意一个可用的颜色
                    //    (这必然是一个被调用者保存的寄存器)
                    if chosen_color.is_none() {
                        chosen_color = ok_colors.iter().next().copied();
                    }

                    // 3. 分配选择的颜色
                    //    `chosen_color` 此时必然是 Some, 因为 `ok_colors` 非空
                    let color = chosen_color.unwrap();
                    match n {
                        LiveReg::Int(s) => int_allocations[s.0 as usize] = Some(color),
                        LiveReg::Float(f) => float_allocations[f.0 as usize] = Some(color),
                    }
                }
            }
        }

        // 处理合并的节点，将它们的颜色设置为其别名的颜色
        for (i, node) in self.graph.int_nodes.iter().enumerate() {
            if let Some(alias) = node.alias {
                let alias_color = match self.get_alias(alias) {
                    LiveReg::Int(s) => int_allocations[s.0 as usize],
                    LiveReg::Float(f) => float_allocations[f.0 as usize],
                };
                if let Some(color) = alias_color {
                    int_allocations[i] = Some(color);
                }
            }
        }
        for (i, node) in self.graph.float_nodes.iter().enumerate() {
            if let Some(alias) = node.alias {
                let alias_color = match self.get_alias(alias) {
                    LiveReg::Int(s) => int_allocations[s.0 as usize],
                    LiveReg::Float(f) => float_allocations[f.0 as usize],
                };
                if let Some(color) = alias_color {
                    float_allocations[i] = Some(color);
                }
            }
        }

        // --- 新增：最终安全检查，强制溢出任何未着色的寄存器 ---
        // 这是一个健壮性措施，用于捕获任何可能在主算法中被遗漏的节点。
        // 理论上，所有非预着色、非合并的寄存器都应该已经被着色或标记为溢出。
        let stage = crate::pipeline::CompilerStage::VirtualAsmOpt;
        for (i, node) in self.graph.int_nodes.iter().enumerate() {
            let reg = LiveReg::Int(Slot(i as u32));
            // 检查条件：
            // 1. 尚未分配颜色 (int_allocations[i].is_none())
            // 2. 不是一个被合并到其他节点的节点 (node.alias.is_none())
            // 3. 不是一个预着色节点 (!self.is_precolored(reg))
            if int_allocations[i].is_none() && node.alias.is_none() && !self.is_precolored(reg) {
                compiler_log!(
                    warn,
                    stage,
                    "Force spilling uncolored integer register {:?} that was missed by the allocator.",
                    reg
                );
                spills.insert(reg);
            }
        }
        for (i, node) in self.graph.float_nodes.iter().enumerate() {
            let reg = LiveReg::Float(FSlot(i as u32));
            // 同样检查浮点寄存器
            if float_allocations[i].is_none() && node.alias.is_none() && !self.is_precolored(reg) {
                compiler_log!(
                    warn,
                    stage,
                    "Force spilling uncolored float register {:?} that was missed by the allocator.",
                    reg
                );
                spills.insert(reg);
            }
        }

        AllocatorResult {
            int_allocations,
            float_allocations,
            spills,
        }
    }

    // --- 辅助函数 ---

    pub(super) fn decrement_degree(&mut self, m: LiveReg) {
        if self.is_precolored(m) {
            return;
        }
        let stage = crate::pipeline::CompilerStage::VirtualAsmOpt;
        let k = self.get_k(m);
        // 优化：使用 get_node_mut
        let node = self.graph.get_node_mut(m);
        if node.degree == 0 {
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

        if old_degree == k {
            compiler_log!(
                trace,
                stage,
                "    {:?} became low-degree, enabling moves.",
                m
            );
            let mut neighbors_plus_self = node.adjacent.clone();
            neighbors_plus_self.insert(m);
            self.enable_moves(&neighbors_plus_self.iter().collect());

            if self.spill_worklist.contains(m) {
                self.spill_worklist.remove(m);
                compiler_log!(trace, stage, "    Moved {:?} from spill_worklist.", m);
                if self.is_move_related(m) {
                    self.freeze_worklist.insert(m);
                } else {
                    self.simplify_worklist.insert(m);
                }
            }
        }
    }

    pub(super) fn enable_moves(&mut self, nodes: &Vec<LiveReg>) {
        for &n in nodes {
            for &mv in &self.node_moves(n) {
                if self.active_moves.remove(&mv) {
                    self.worklist_moves.insert(mv);
                }
            }
        }
    }

    fn move_to_simplify_worklist(&mut self, reg: LiveReg) {
        let mut moved = false;
        if self.freeze_worklist.contains(reg) {
            self.freeze_worklist.remove(reg);
            moved = true;
        }
        if self.spill_worklist.contains(reg) {
            self.spill_worklist.remove(reg);
            moved = true;
        }

        if moved {
            let stage = crate::pipeline::CompilerStage::VirtualAsmOpt;
            compiler_log!(trace, stage, "    Moved {:?} to simplify_worklist.", reg);
        }
        self.simplify_worklist.insert(reg);
    }

    fn freeze_moves(&mut self, u: LiveReg) {
        for &mv in &self.node_moves(u) {
            let v = if self.get_alias(mv.dest) == self.get_alias(u) {
                self.get_alias(mv.src)
            } else {
                self.get_alias(mv.dest)
            };
            if self.active_moves.remove(&mv) {
                self.frozen_moves.insert(mv);
                // 优化：使用 get_node
                if !self.is_move_related(v) && self.graph.get_node(v).degree < self.get_k(v) {
                    self.move_to_simplify_worklist(v);
                }
            }
        }
    }

    fn add_to_worklist(&mut self, u: LiveReg) {
        // 优化：使用 get_node
        if !self.is_precolored(u)
            && !self.is_move_related(u)
            && self.graph.get_node(u).degree < self.get_k(u)
        {
            self.move_to_simplify_worklist(u);
        }
    }

    fn add_edge(&mut self, u: LiveReg, v: LiveReg) {
        self.graph.add_edge(u, v);
    }

    fn get_alias(&self, mut n: LiveReg) -> LiveReg {
        // 优化：使用 get_node
        while let Some(alias) = self.graph.get_node(n).alias {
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
