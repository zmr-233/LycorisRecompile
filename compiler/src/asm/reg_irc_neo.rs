//! Iterated Register Coalescing, IRC 图着色寄存器分配
//!
//! 算法基于 Appel & George 的 Iterated Register Coalescing 实现:
//! <https://www.cs.princeton.edu/~appel/papers/regalloc.pdf>
//!
//! 设计特点:
//! - 通用IRC结构: 使用泛型IRC<R: IRCNode>同时处理XReg和FReg, 实现高效算法复用
//! - 相当于线性分配的图着色： 改进后的IRC现在不处理Spill逻辑，100%单遍扫描即可分配成功
//!
//! 核心流程：
//! 1. Build: 构建干扰图
//! 2. Simplify: 移除低度节点
//! 3. Coalesce: 合并移动相关的节点
//! 4. Freeze: 冻结低度移动相关节点
//! 5. Spill: 溢出高度节点（在我们的两阶段设计中不应该发生）
//! 6. Select: 为节点分配颜色

use super::{inst::*, reg::*, reg_alloc::*};
use crate::asm::stack::{SlotId, SlotKind, StackLayout};
use crate::prelude::*;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Debug;
use std::hash::Hash;

// ===================================================================
// 泛型约束
// ===================================================================

/// 可以作为IRC节点的类型约束
pub trait IRCNode: Copy + Clone + Eq + Hash + Debug + Ord {
    /// 判断是否为物理寄存器（预着色）
    fn is_physical(&self) -> bool;

    /// 判断是否为虚拟寄存器
    fn is_virtual(&self) -> bool;

    /// 转换为通用Reg类型（用于与外部接口交互）
    fn to_reg(&self) -> Reg;

    /// 从通用Reg类型转换回来
    fn try_from_reg(reg: Reg) -> Option<Self>;
}

// 为XReg实现IRCNode trait
impl IRCNode for XReg {
    fn is_physical(&self) -> bool {
        self.inner().is_physical()
    }

    fn is_virtual(&self) -> bool {
        self.inner().is_virtual()
    }

    fn to_reg(&self) -> Reg {
        *self.inner()
    }

    fn try_from_reg(reg: Reg) -> Option<Self> {
        XReg::try_from(reg).ok()
    }
}

// 为FReg实现IRCNode trait
impl IRCNode for FReg {
    fn is_physical(&self) -> bool {
        self.inner().is_physical()
    }

    fn is_virtual(&self) -> bool {
        self.inner().is_virtual()
    }

    fn to_reg(&self) -> Reg {
        *self.inner()
    }

    fn try_from_reg(reg: Reg) -> Option<Self> {
        FReg::try_from(reg).ok()
    }
}

// ===================================================================
// IRC 主结构
// ===================================================================

/// IRC 图着色寄存器分配器
pub struct IRC<R: IRCNode> {
    /// K值：可用物理寄存器的数量
    k: usize,

    // === 节点工作列表 ===
    /// 预着色节点（物理寄存器）
    precolored: BTreeSet<R>,
    /// 初始节点（所有虚拟寄存器）
    initial: BTreeSet<R>,
    /// 低度非移动相关节点
    simplify_worklist: BTreeSet<R>,
    /// 低度移动相关节点
    freeze_worklist: BTreeSet<R>,
    /// 高度节点
    spill_worklist: BTreeSet<R>,
    /// 本轮被溢出的节点（在我们的设计中不应该发生）
    spilled_nodes: BTreeSet<R>,
    /// 已合并的节点
    coalesced_nodes: BTreeSet<R>,
    /// 已着色的节点
    colored_nodes: BTreeSet<R>,
    /// 简化栈（按顺序存储被移除的节点）
    select_stack: Vec<R>,

    // === 移动指令集合 ===
    /// 已合并的移动
    coalesced_moves: BTreeSet<(R, R)>,
    /// 受约束的移动（源和目标冲突）
    constrained_moves: BTreeSet<(R, R)>,
    /// 冻结的移动（不再考虑合并）
    frozen_moves: BTreeSet<(R, R)>,
    /// 待处理的移动
    worklist_moves: BTreeSet<(R, R)>,
    /// 活跃的移动
    active_moves: BTreeSet<(R, R)>,

    // === 图信息 ===
    /// 邻接集合（用于快速判断边是否存在）
    adj_set: BTreeSet<(R, R)>,
    /// 邻接表（每个节点的邻居列表）
    adj_list: BTreeMap<R, BTreeSet<R>>,
    /// 节点的度
    degree: BTreeMap<R, usize>,
    /// 节点关联的移动指令
    move_list: BTreeMap<R, BTreeSet<(R, R)>>,
    /// 合并后的别名映射
    alias: BTreeMap<R, R>,

    // === 最终结果 ===
    /// 颜色映射：虚拟寄存器 -> 物理寄存器
    pub color_map: BTreeMap<R, R>,
}

impl<R: IRCNode> IRC<R> {
    /// 创建新的IRC实例
    pub fn new(precolored_regs: &[R]) -> Self {
        let precolored_set: BTreeSet<R> = precolored_regs.iter().cloned().collect();
        let k = precolored_set.len();

        // 预着色节点的颜色是它们自身
        let mut color_map = BTreeMap::new();
        for &preg in &precolored_set {
            color_map.insert(preg, preg);
        }

        Self {
            k,
            precolored: precolored_set,
            initial: BTreeSet::new(),
            simplify_worklist: BTreeSet::new(),
            freeze_worklist: BTreeSet::new(),
            spill_worklist: BTreeSet::new(),
            spilled_nodes: BTreeSet::new(),
            coalesced_nodes: BTreeSet::new(),
            colored_nodes: BTreeSet::new(),
            select_stack: Vec::new(),
            coalesced_moves: BTreeSet::new(),
            constrained_moves: BTreeSet::new(),
            frozen_moves: BTreeSet::new(),
            worklist_moves: BTreeSet::new(),
            active_moves: BTreeSet::new(),
            adj_set: BTreeSet::new(),
            adj_list: BTreeMap::new(),
            degree: BTreeMap::new(),
            move_list: BTreeMap::new(),
            alias: BTreeMap::new(),
            color_map,
        }
    }
}

// ===================================================================
// RegAllocEnv -- IRC 图着色集成
// ===================================================================

impl RegAllocEnv<'_> {
    /// 执行IRC图着色寄存器分配
    pub fn run_irc_neo(&mut self) -> CEResult<()> {
        // 1. 初始化两个独立的IRC环境
        let mut irc_x = IRC::<XReg>::new(&PRECOLORED_XREGS);
        let mut irc_f = IRC::<FReg>::new(&PRECOLORED_FREGS);

        Ok(())
    }

    /// 构建干扰图
    fn build_interference_graphs_neo(
        &mut self,
        irc_x: &mut IRC<XReg>,
        irc_f: &mut IRC<FReg>,
    ) -> CEResult<()> {
        // RPO序
        for &block_id in self.vfunc.cfg.block_order() {
            let liveness_info = self.get_liveness_info(block_id);
            let mut live = liveness_info.live_out.clone();
            let block_data = self.get_block_data(block_id);
            // 倒序遍历指令
            for inst in block_data.insts.iter().rev() {
                if inst.is_comment() {
                    continue;
                }
                let (raw_uses, raw_defs) = inst.get_inst_use_def();

                if let Some((rd, rs)) = inst.as_move() {
                    live = live.difference(&raw_uses).cloned().collect();
                }

                // let (uses_x, uses_f) = MInst::partition_regs(raw_uses);
                // let (defs_x, defs_f) = MInst::partition_regs(raw_defs);
            }

            // 对于入口块的特殊处理
            if block_id == self.vfunc.cfg.entry() {}
        }
        Ok(())
    }
}
