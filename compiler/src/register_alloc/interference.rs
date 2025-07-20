//! 寄存器分配优化提示分析模块。
//!
//! 在基于活跃区间的新分配器架构中，此模块的职责已从构建完整的干扰图，
//! 转变为一个更轻量级的分析器。其主要任务是为分配器提供优化提示，
//! 以生成更高质量的代码。
//!
//! 此模块现在提供两种核心提示：
//! 1.  **寄存器合并 (Register Coalescing)**: 使用 Union-Find 数据结构识别
//!     所有通过 `Mv` 指令连接的 **虚拟寄存器**，将它们分组为“合并等价类”。
//!     这使得分配器能够尝试将整个等价类分配给同一个物理寄存器。
//! 2.  **物理寄存器提示 (Physical Register Hint)**: 当一个虚拟寄存器与一个
//!     **物理寄存器**之间存在 `Mv` 指令时，这构成一个强提示，表明该虚拟寄存器
//!     应优先被分配到那个物理寄存器。

use super::liveness::LiveReg;
use super::target_info::PhysicalReg;
use crate::virtual_rv::ir::{self as vr, VirtRvFunc};
use std::collections::HashMap;
use std::hash::Hash;

//==============================================================================
// 辅助函数
//
// 注意：这些函数具有通用性，未来可以考虑将它们移动到一个共享的
// `register_alloc::utils` 模块中。
//==============================================================================

/// 将一个 LiveReg 转换为它所代表的物理寄存器（如果它是预着色的）。
///
/// 预着色的 LiveReg 通常用于表示函数参数、返回值或已分配的物理寄存器。
/// 我们的约定是，索引小于 32 的 Slot/FSlot 代表物理寄存器。
fn livereg_to_physical(reg: LiveReg) -> Option<PhysicalReg> {
    let (index, is_float) = match reg {
        LiveReg::Int(vr::Slot(s)) => (s, false),
        LiveReg::Float(vr::FSlot(s)) => (s, true),
    };

    if index < 32 {
        let preg_val = if is_float {
            // 浮点物理寄存器在 PhysicalReg 枚举中的值是连续的，
            // 在整数寄存器之后。
            index + (PhysicalReg::Ft0 as u32)
        } else {
            index
        };
        // 使用 try_from 保证转换的安全性。
        PhysicalReg::try_from(preg_val).ok()
    } else {
        None
    }
}

/// 如果指令是 move 指令，则返回 (dest, src) 的 LiveReg 对。
pub fn get_move_regs(inst: &vr::VirtRvInst) -> Option<(LiveReg, LiveReg)> {
    match inst {
        vr::VirtRvInst::Mv(dest, src) => Some((LiveReg::Int(*dest), LiveReg::Int(*src))),
        vr::VirtRvInst::FmvD(dest, src) => Some((LiveReg::Float(*dest), LiveReg::Float(*src))),
        _ => None,
    }
}

//==============================================================================
// Union-Find (并查集)
//==============================================================================

/// 一个通用的 Union-Find 数据结构，用于跟踪等价类。
///
/// 它通过路径压缩和按秩合并（此处简化为简单合并）提供了高效的
/// `find` 和 `union` 操作，是处理合并等价类的理想选择。
#[derive(Debug, Clone)]
pub struct UnionFind<T: Eq + Hash + Clone + Copy> {
    parents: HashMap<T, T>,
}

impl<T: Eq + Hash + Clone + Copy> UnionFind<T> {
    pub fn new() -> Self {
        Self {
            parents: HashMap::new(),
        }
    }

    /// 查找包含 `item` 的集合的代表元。
    ///
    /// 此方法实现了路径压缩优化：在查找过程中，它会使路径上的每个节点
    /// 直接指向根节点，从而加速后续的查找。
    pub fn find(&mut self, item: T) -> T {
        let parent = *self.parents.entry(item).or_insert(item);
        if parent == item {
            item
        } else {
            let root = self.find(parent);
            self.parents.insert(item, root);
            root
        }
    }

    /// 合并包含 `item1` 和 `item2` 的两个集合。
    pub fn union(&mut self, item1: T, item2: T) {
        let root1 = self.find(item1);
        let root2 = self.find(item2);
        if root1 != root2 {
            // 将一个根指向另一个，合并两个集合
            self.parents.insert(root1, root2);
        }
    }
}

//==============================================================================
// 分配提示
//==============================================================================

/// 一个封装了所有分配优化提示的结构体。
#[derive(Debug, Clone)]
pub struct AllocationHints {
    /// 用于寄存器合并的等价类。
    pub coalesce_sets: UnionFind<LiveReg>,
    /// 从 vreg 到 preg 的直接物理寄存器分配提示。
    pub phys_hints: HashMap<LiveReg, PhysicalReg>,
}

/// 扫描整个函数，分析并构建所有可用的优化提示。
///
/// # 参数
/// - `func`: 要分析的 Virtual RV 函数。
///
/// # 返回
/// - `AllocationHints`: 一个包含了所有优化提示的结构体。
pub fn analyze_optimization_hints(func: &VirtRvFunc) -> AllocationHints {
    let mut coalesce_sets = UnionFind::new();
    let mut phys_hints = HashMap::new();

    // 遍历函数中的每一个基本块
    for block in func.blocks.values() {
        // 遍历块中的每一条指令
        for inst in &block.insts {
            if let Some((dest_reg, src_reg)) = get_move_regs(inst) {
                let dest_preg = livereg_to_physical(dest_reg);
                let src_preg = livereg_to_physical(src_reg);

                match (dest_preg, src_preg) {
                    // Case 1: vreg -> vreg. 这是一个合并提示。
                    (None, None) => {
                        coalesce_sets.union(dest_reg, src_reg);
                    }
                    // Case 2: vreg -> preg. 这是一个物理寄存器提示。
                    (None, Some(preg)) => {
                        phys_hints.insert(dest_reg, preg);
                    }
                    // Case 3: preg -> vreg. 同样是物理寄存器提示。
                    (Some(preg), None) => {
                        phys_hints.insert(src_reg, preg);
                    }
                    // Case 4: preg -> preg. 这是一个固定的移动，在分配中无需处理。
                    (Some(_), Some(_)) => {}
                }
            }
        }
    }

    AllocationHints {
        coalesce_sets,
        phys_hints,
    }
}
