//! 基于图着色的最优寄存器分配器。
//!
//! 此模块实现了一个混合算法，结合了图简化、贪心着色和分支限界法，
//! 以在合理的时间内为复杂的函数找到最优或接近最优的寄存器分配方案。
//!
//! 算法流程:
//! 1.  **图简化 (Simplify)**: 识别所有度数小于 K (可用颜色数) 的节点。
//!     将这些节点从图中移除，并推入一个栈 (simplify_stack)。这个过程会
//!     降低它们邻居的度数，可能会使更多节点变得可简化。
//! 2.  **贪心着色 (Greedy Initial Bound)**: 对图中剩余的“困难”节点运行
//!     一个快速的贪心着色算法，得到一个可行的解和一个初始的溢出成本上界。
//! 3.  **分支限界 (Branch and Bound)**: 使用上一步得到的成本作为边界，
//!     对困难节点运行最优搜索。此阶段使用回溯来避免昂贵的状态克隆。
//! 4.  **选择 (Select)**: 分支限界找到最优解后，从简化栈中弹出节点，
//!     并为它们贪心地分配颜色（此步骤保证成功）。

use super::{
    interference::InterferenceGraph,
    liveness::LiveReg,
    target_info::{PhysicalReg, TargetInfo},
};
use crate::{regalloc_log, virtual_rv::ir as vr};
use std::collections::{HashMap, HashSet, VecDeque};

pub type Allocation = HashMap<LiveReg, PhysicalReg>;
pub type SpillSet = HashSet<LiveReg>;

pub fn colorize(
    graph: &InterferenceGraph,
    spill_costs: &vr::SpillCosts,
    target: &TargetInfo,
) -> (Allocation, SpillSet) {
    let mut solver = BranchAndBoundColoring::new(graph, spill_costs, target);
    solver.run()
}

struct BranchAndBoundColoring<'a> {
    // --- 输入 ---
    graph: &'a InterferenceGraph,
    spill_costs: &'a vr::SpillCosts,
    target: &'a TargetInfo,

    // --- 算法状态 ---
    nodes_to_color: Vec<LiveReg>, // 简化后剩下的“困难”节点
    simplify_stack: Vec<LiveReg>, // 被简化的节点
    degrees: HashMap<LiveReg, usize>, // 可变的度数，用于简化过程

    // --- 最优解状态 ---
    min_spill_cost: u32,
    best_allocation: Allocation,
}

impl<'a> BranchAndBoundColoring<'a> {
    fn new(
        graph: &'a InterferenceGraph,
        spill_costs: &'a vr::SpillCosts,
        target: &'a TargetInfo,
    ) -> Self {
        let all_nodes: Vec<_> = graph
            .nodes
            .iter()
            .copied()
            .filter(|n| !is_precolored(*n))
            .collect();

        Self {
            graph,
            spill_costs,
            target,
            nodes_to_color: all_nodes,
            simplify_stack: Vec::new(),
            degrees: graph.degrees.clone(),
            min_spill_cost: u32::MAX,
            best_allocation: Allocation::new(),
        }
    }

    fn run(&mut self) -> (Allocation, SpillSet) {
        regalloc_log!(info, "开始分支限界图着色...");

        let mut initial_allocation = Allocation::new();
        for &node in &self.graph.nodes {
            if is_precolored(node) {
                initial_allocation.insert(node, livereg_to_preg(node).unwrap());
            }
        }

        // 1. 图简化
        self.simplify();

        // --- 新增：打印调试信息 ---
        self.print_coloring_input_info();

        // 2. 对剩余的困难节点运行贪心算法以获得初始边界
        let (greedy_alloc, greedy_cost) = self.greedy_color(&initial_allocation);
        self.best_allocation = greedy_alloc;
        self.min_spill_cost = greedy_cost;
        regalloc_log!(
            info,
            "简化后有 {} 个困难节点。贪心算法初步结果: 溢出成本 = {}",
            self.nodes_to_color.len(),
            greedy_cost
        );

        // 3. 对困难节点运行带回溯的分支限界算法
        if !self.nodes_to_color.is_empty() {
            // 关键修复：从只包含预着色寄存器的 `initial_allocation` 开始搜索，
            // 而不是从贪心算法的完整结果克隆开始。
            // 贪心算法的结果仅用于设置 self.min_spill_cost 边界。
            self.solve(0, &mut initial_allocation, 0);
        }

        // 4. 为被简化的节点分配颜色
        self.select();

        // 5. 计算最终的溢出集合
        let mut spills = SpillSet::new();
        for &node in self.graph.nodes.iter().filter(|n| !is_precolored(**n)) {
            if !self.best_allocation.contains_key(&node) {
                spills.insert(node);
            }
        }

        regalloc_log!(
            info,
            "分支限界图着色完成，最小溢出成本: {}, 溢出节点数: {}",
            self.min_spill_cost,
            spills.len()
        );

        (self.best_allocation.clone(), spills)
    }

    /// 关键优化: 图简化
    fn simplify(&mut self) {
        let k_int = self.target.allocatable_general_regs.len();
        let k_float = self.target.allocatable_float_regs.len();
        let mut worklist = VecDeque::new();

        for &node in &self.nodes_to_color {
            let k = if matches!(node, LiveReg::Int(_)) { k_int } else { k_float };
            if self.degrees.get(&node).copied().unwrap_or(0) < k {
                worklist.push_back(node);
            }
        }

        let mut simplified_nodes = HashSet::new();
        while let Some(node) = worklist.pop_front() {
            if simplified_nodes.contains(&node) {
                continue;
            }

            simplified_nodes.insert(node);
            self.simplify_stack.push(node);

            if let Some(neighbors) = self.graph.adj.get(&node) {
                for &neighbor in neighbors {
                    if is_precolored(neighbor) {
                        continue;
                    }

                    let degree = self.degrees.entry(neighbor).or_insert(0);
                    *degree -= 1;

                    let k = if matches!(neighbor, LiveReg::Int(_)) { k_int } else { k_float };
                    if *degree < k {
                        worklist.push_back(neighbor);
                    }
                }
            }
        }

        // 更新 nodes_to_color 为排好序的困难节点
        self.nodes_to_color.retain(|n| !simplified_nodes.contains(n));
        self.nodes_to_color.sort_by_cached_key(|&n| {
            let cost = get_spill_cost(n, self.spill_costs);
            let degree = self.degrees.get(&n).copied().unwrap_or(1).max(1);
            (std::cmp::Reverse(cost / degree as u32), n)
        });
    }

    /// 新增：打印着色算法输入信息的调试函数
        fn print_coloring_input_info(&self) {
        regalloc_log!(info, "--- BEGIN COLORING_GRAPH_DATA ---");
        regalloc_log!(
            info,
            "K_INT {}",
            self.target.allocatable_general_regs.len()
        );
        regalloc_log!(
            info,
            "K_FLOAT {}",
            self.target.allocatable_float_regs.len()
        );
        regalloc_log!(info, "NUM_NODES {}", self.nodes_to_color.len());
        regalloc_log!(info, "# NODE_ID TYPE COST DEGREE NEIGHBORS...");

        // 辅助函数，用于将 LiveReg 格式化为唯一的字符串 ID
        let format_livereg_id = |reg: LiveReg| -> String {
            match reg {
                LiveReg::Int(s) => format!("i{}", s.0),
                LiveReg::Float(f) => format!("f{}", f.0),
            }
        };

        for &node in &self.nodes_to_color {
            let node_id = format_livereg_id(node);
            let node_type = if matches!(node, LiveReg::Int(_)) { "INT" } else { "FLOAT" };
            let cost = get_spill_cost(node, self.spill_costs);
            // 使用原始图的度数，因为它更能反映节点的冲突程度
            let degree = self.graph.degrees.get(&node).copied().unwrap_or(0);

            let neighbors_str = if let Some(neighbors) = self.graph.adj.get(&node) {
                let mut sorted_neighbor_ids: Vec<_> = neighbors
                    .iter()
                    .map(|&n| format_livereg_id(n))
                    .collect();
                // 对邻居进行排序以确保输出是确定性的
                sorted_neighbor_ids.sort();
                sorted_neighbor_ids.join(" ")
            } else {
                String::new()
            };

            regalloc_log!(
                info,
                "{} {} {} {} {}",
                node_id,
                node_type,
                cost,
                degree,
                neighbors_str.trim()
            );
        }
        regalloc_log!(info, "--- END COLORING_GRAPH_DATA ---");
    }

    /// 贪心着色，用于设置初始边界
    fn greedy_color(&self, initial_allocation: &Allocation) -> (Allocation, u32) {
        let mut allocation = initial_allocation.clone();
        let mut spill_cost = 0;

        for &node in &self.nodes_to_color {
            let available_colors = self.get_available_colors(node, &allocation);
            if let Some(color) = available_colors.first() {
                allocation.insert(node, *color);
            } else {
                spill_cost += get_spill_cost(node, self.spill_costs);
            }
        }
        (allocation, spill_cost)
    }

    /// 关键优化: 使用回溯的核心递归求解函数
    fn solve(&mut self, node_idx: usize, current_allocation: &mut Allocation, current_cost: u32) {
        if current_cost >= self.min_spill_cost {
            return;
        }

        if node_idx == self.nodes_to_color.len() {
            self.min_spill_cost = current_cost;
            self.best_allocation = current_allocation.clone();
            regalloc_log!(trace, "找到新解，成本: {}", current_cost);
            return;
        }

        let node = self.nodes_to_color[node_idx];

        // 分支 1: 尝试为节点着色
        let available_colors = self.get_available_colors(node, current_allocation);
        for color in available_colors {
            current_allocation.insert(node, color);
            self.solve(node_idx + 1, current_allocation, current_cost);
            current_allocation.remove(&node); // 回溯
        }

        // 分支 2: 决定溢出该节点
        let spill_cost = get_spill_cost(node, self.spill_costs);
        self.solve(
            node_idx + 1,
            current_allocation,
            current_cost + spill_cost,
        );
    }

    /// 关键优化: 为简化的节点分配颜色
    fn select(&mut self) {
        while let Some(node) = self.simplify_stack.pop() {
            let available_colors = self.get_available_colors(node, &self.best_allocation);
            // 这一步保证成功，因为简化过程确保了至少有一个可用颜色
            if let Some(color) = available_colors.first() {
                self.best_allocation.insert(node, *color);
            } else {
                // 理论上不应发生
                panic!("图简化后无法为节点 {:?} 分配颜色", node);
            }
        }
    }

    fn get_available_colors(
        &self,
        node: LiveReg,
        current_allocation: &Allocation,
    ) -> Vec<PhysicalReg> {
        let all_colors = match node {
            LiveReg::Int(_) => &self.target.allocatable_general_regs,
            LiveReg::Float(_) => &self.target.allocatable_float_regs,
        };

        let mut used_colors = HashSet::new();
        if let Some(neighbors) = self.graph.adj.get(&node) {
            for neighbor in neighbors {
                if let Some(color) = current_allocation.get(neighbor) {
                    used_colors.insert(*color);
                }
            }
        }

        all_colors
            .iter()
            .filter(|&c| !used_colors.contains(c))
            .copied()
            .collect()
    }
}

// --- 辅助函数 ---

fn is_precolored(reg: LiveReg) -> bool {
    match reg {
        LiveReg::Int(vr::Slot(s)) => (s as usize) < 32,
        LiveReg::Float(vr::FSlot(s)) => (s as usize) < 32,
    }
}

fn livereg_to_preg(reg: LiveReg) -> Result<PhysicalReg, ()> {
    match reg {
        LiveReg::Int(vr::Slot(s)) => PhysicalReg::try_from(s),
        LiveReg::Float(vr::FSlot(s)) => {
            let preg_val = s + (PhysicalReg::Ft0 as u32);
            PhysicalReg::try_from(preg_val)
        }
    }
}

fn get_spill_cost(reg: LiveReg, costs: &vr::SpillCosts) -> u32 {
    let cost = match reg {
        LiveReg::Int(s) => costs.int_costs.get(&s).copied(),
        LiveReg::Float(fs) => costs.float_costs.get(&fs).copied(),
    };
    cost.unwrap_or(1).max(1)
}
