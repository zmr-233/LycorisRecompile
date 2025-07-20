//! IR Rewriter for the Greedy Register Allocator.
//!
//! 此模块在新的分配器架构中扮演着至关重要的角色，负责所有对 Virtual RV IR 的修改。
//! 它的职责包括：
//! 1.  **应用最终分配**: 将分配成功的虚拟寄存器替换为物理寄存器。
//! 2.  **实现分割 (Splitting)**: 提供高级接口，允许分配器在分配失败时，
//!     不立即溢出整个活跃区间，而是选择一个合适的点将其分割成更小的部分。
//! 3.  **插入溢出代码**: 为分割也失败的虚拟寄存器插入完整的 Load/Store 指令链。

use super::{
    live_interval::{LiveInterval, LiveRange},
    liveness::{LiveReg, get_inst_use_def, get_term_use_def},
    target_info::{PhysicalReg, TargetInfo},
};
use crate::{
    regalloc_log, register_alloc::interference::get_move_regs, virtual_rv::ir::{self as vr, VirtRvBlockLabel, VirtRvFunc, VirtRvInst, VirtRvTerm}
};
use std::collections::{HashMap, HashSet, VecDeque};

// --- 类型别名，与 greedy.rs 保持一致 ---
pub type Allocation = HashMap<LiveReg, PhysicalReg>;

//==============================================================================
// 公共 API
//==============================================================================

/// 将成功的寄存器分配方案应用到函数代码中。
///
/// 此函数会遍历整个函数，将虚拟寄存器替换为分配好的物理寄存器。
/// 它还会处理调用约定，确保 call 指令的返回值被正确移动。
pub fn apply_allocation(func: &mut vr::VirtRvFunc, allocation: &Allocation, target: &TargetInfo) {
    regalloc_log!(info, "应用最终寄存器分配方案到函数 '{}'", func.name);

    let mut final_map: HashMap<LiveReg, LiveReg> = HashMap::new();
    for (vreg, preg) in allocation {
        final_map.insert(*vreg, physical_to_livereg(*preg));
    }

    for block in func.blocks.values_mut() {
        let original_insts = std::mem::take(&mut block.insts);
        let mut new_insts = Vec::with_capacity(original_insts.len());

        // 1. 识别并分离出块尾的并行移动指令
        let mut tail_moves = Vec::new();
        let mut body_insts = Vec::new();
        let mut is_tail = true;
        for inst in original_insts.into_iter().rev() {
            if is_tail && is_move_inst(&inst) {
                tail_moves.push(inst);
            } else {
                is_tail = false;
                body_insts.push(inst);
            }
        }
        body_insts.reverse();
        tail_moves.reverse();

        // 2. 顺序重写主体指令
        for inst in body_insts {
            let mut rewritten_inst = inst.clone();
            rewritten_inst.remap_regs(&final_map);
            new_insts.push(rewritten_inst);

            // 处理调用返回值的移动（逻辑保持不变）
            if let vr::VirtRvInst::Call { dest, .. } = &inst {
                if let Some(vreg) = call_dest_to_livereg(*dest) {
                    if let Some(&preg_livereg) = final_map.get(&vreg) {
                        let return_livereg =
                            physical_to_livereg(get_return_reg_for_livereg(vreg, target));
                        if preg_livereg != return_livereg {
                            let mv_inst = create_move_inst(preg_livereg, return_livereg);
                            new_insts.push(mv_inst);
                        }
                    }
                }
            }
        }

        // 3. 使用并行复制算法重写尾部移动指令
        if !tail_moves.is_empty() {
            let parallel_moves = rewrite_parallel_moves(&tail_moves, &final_map, target);
            new_insts.extend(parallel_moves);
        }

        block.insts = new_insts;
        block.term.remap_regs(&final_map);
    }

    // 清空函数签名中的虚拟寄存器列表，因为它们已过时
    func.args.clear();
    func.fargs.clear();
}
/// 核心修复：实现并行复制算法。
///
/// # 参数
/// - `moves`: 一个块尾部的 `mv` 指令序列。
/// - `alloc_map`: 从虚拟寄存器到物理寄存器的映射。
/// - `target`: 目标架构信息，用于获取临时寄存器。
fn rewrite_parallel_moves(
    moves: &[vr::VirtRvInst],
    alloc_map: &HashMap<LiveReg, LiveReg>,
    target: &TargetInfo,
) -> Vec<vr::VirtRvInst> {
    let mut rewritten_moves = Vec::new();
    let mut copies: Vec<(LiveReg, LiveReg)> = Vec::new(); // (dest, src)
    let mut locs: HashMap<LiveReg, LiveReg> = HashMap::new(); // vreg -> current location (preg)
    let mut p_to_v: HashMap<LiveReg, LiveReg> = HashMap::new(); // preg -> vreg occupying it

    // 1. 初始化
    for inst in moves {
        if let Some((dest_v, src_v)) = get_move_regs(inst) {
            let dest_p = *alloc_map.get(&dest_v).unwrap_or(&dest_v);
            let src_p = *alloc_map.get(&src_v).unwrap_or(&src_v);

            if dest_p == src_p {
                continue; // 忽略 mv p, p
            }
            copies.push((dest_p, src_p));
            locs.insert(dest_p, dest_p);
            locs.insert(src_p, src_p);
            p_to_v.insert(dest_p, dest_p);
            p_to_v.insert(src_p, src_p);
        }
    }

    let mut ready = VecDeque::new();
    let mut pending: HashMap<LiveReg, LiveReg> = HashMap::new(); // src -> dest

    // 2. 填充初始的 ready 和 pending 队列
    for (dest, src) in copies {
        if locs[&src] == dest {
            // 这是一个交换，例如 a->b, b->a
            pending.insert(src, dest);
        } else {
            ready.push_back((dest, src));
        }
    }

    // 3. 处理无环依赖
    while let Some((dest, src)) = ready.pop_front() {
        rewritten_moves.push(create_move_inst(dest, locs[&src]));
        locs.insert(src, dest); // src 的值现在在 dest 中

        if let Some(new_dest) = pending.remove(&dest) {
            ready.push_back((new_dest, dest));
        }
    }

    // 4. 处理循环依赖
    while let Some((first_src, _)) = pending.clone().into_iter().next() {
    // 寻找一个安全的临时寄存器。
    // 它不能是当前所有并行移动涉及到的任何一个物理寄存器。
    let used_pregs: HashSet<LiveReg> = locs.values().copied().collect();
    let temp_reg = target
        .allocatable_general_regs // 或 allocatable_float_regs
        .iter()
        .map(|&p| physical_to_livereg(p))
        .find(|p| !used_pregs.contains(p))
        .expect("No free temporary register found for parallel move cycle breaking!");
        // 在生产级编译器中，这里应该处理找不到寄存器的情况，例如通过溢出。

    // 使用找到的安全临时寄存器打破循环
    let mut current_src = first_src;
    rewritten_moves.push(create_move_inst(temp_reg, locs[&current_src]));

    // 沿着环进行移动，直到回到起点
    loop {
        let current_dest = pending.remove(&current_src).unwrap();
        rewritten_moves.push(create_move_inst(locs[&current_src], locs[&current_dest]));
        locs.insert(current_src, locs[&current_dest]); // 更新位置信息

        if current_dest == first_src {
            break; // 环已处理完毕
        }
        current_src = current_dest;
    }

    // 将暂存在 temp 中的初始值移到最终位置
    rewritten_moves.push(create_move_inst(locs[&first_src], temp_reg));
}

    rewritten_moves
}

/// 辅助函数：检查指令是否是 move 指令。
fn is_move_inst(inst: &vr::VirtRvInst) -> bool {
    matches!(inst, vr::VirtRvInst::Mv(..) | vr::VirtRvInst::FmvD(..))
}
/// 根据溢出列表重写函数，为指定的虚拟寄存器插入加载和存储指令。
pub fn rewrite_for_spill(func: &mut vr::VirtRvFunc, spills: &Vec<LiveReg>, target: &TargetInfo) {
    if spills.is_empty() {
        return;
    }
    let mut rewriter = SpillRewriter::new(func, spills, target);
    rewriter.run();
}

/// (第三阶段核心) 尝试分割一个全局的（跨基本块的）活跃区间。
///
/// 此函数实现了基于“最大空闲间隙”的启发式分割策略。它寻找活跃区间中
/// 两个 LiveRange 之间最大的指令索引差距，并在这个差距的中间点进行分割。
///
/// # 返回
/// - `bool`: 如果成功找到分割点并重写了 IR，则返回 `true`。否则返回 `false`。
pub fn try_split_global_interval(
    func: &mut vr::VirtRvFunc,
    reg_to_split: LiveReg,
    interval: &LiveInterval,
    target: &TargetInfo,
) -> bool {
    if interval.ranges.len() <= 1 {
        return false; // 无法分割单个或无范围的全局区间
    }

    // 1. 寻找最佳分割点：两个 LiveRange 之间最大的空隙
    let (split_point, best_gap) = interval
        .ranges
        .windows(2)
        .map(|ranges| {
            let gap_start = ranges[0].end;
            let gap_end = ranges[1].start;
            (gap_start, gap_end - gap_start)
        })
        .max_by_key(|&(_, gap)| gap)
        .unwrap_or((0, 0));

    if best_gap < 2 {
        // 间隙过小，无法安全地插入 load/store
        return false;
    }

    regalloc_log!(
        info,
        "为 {:?} 找到全局分割点: 在索引 {} 之后 (最大间隙 {} 处)",
        reg_to_split,
        split_point,
        best_gap
    );

    // 2. 执行分割
    let mut rewriter = GlobalSplitRewriter::new(func, reg_to_split, split_point, target);
    rewriter.run();
    true
}

/// (第三阶段核心) 尝试分割一个局部的（单基本块内）活跃区间。
///
/// 此函数在区间的第一个 `use` 点之前进行分割。这是一个简单而有效的策略。
///
/// # 返回
/// - `bool`: 如果成功找到分割点并重写了 IR，则返回 `true`。否则返回 `false`。
pub fn try_split_local_interval(
    func: &mut vr::VirtRvFunc,
    reg_to_split: LiveReg,
    interval: &LiveInterval,
    target: &TargetInfo,
) -> bool {
    if interval.ranges.len() != 1 {
        return false; // 局部区间应该只有一个范围
    }

    // 1. 寻找定义点和第一个使用点
    let mut def_pos = None;
    let mut first_use_pos = None;
    let mut split_block_label = None;

    'outer: for block in func.blocks.values() {
        for (idx, inst) in block.insts.iter().enumerate() {
            let (uses, defs) = get_inst_use_def(inst, target);
            if defs.contains(&reg_to_split) {
                def_pos = Some((block.label, idx));
            }
            if uses.contains(&reg_to_split) && first_use_pos.is_none() {
                first_use_pos = Some((block.label, idx));
                split_block_label = Some(block.label);
                break 'outer; // 找到第一个 use 就可以确定分割块
            }
        }
    }

    // 必须同时有 def 和 use 才能分割
    if let (Some((def_block, def_idx)), Some((use_block, use_idx))) = (def_pos, first_use_pos) {
        // 确保它们在同一个块内
        if def_block != use_block {
            return false;
        }
        regalloc_log!(
            info,
            "为 {:?} 找到局部分割点: 在块 {:?} 的第 {} 条指令后",
            reg_to_split,
            def_block,
            def_idx
        );

        // 2. 执行分割
        let mut rewriter =
            LocalSplitRewriter::new(func, reg_to_split, def_block, def_idx, use_idx, target);
        rewriter.run();
        true
    } else {
        false // 没有 use 点或 def 点，无法分割
    }
}

//==============================================================================
// 内部实现：溢出 (Spilling)
//==============================================================================

struct SpillRewriter<'a> {
    func: &'a mut vr::VirtRvFunc,
    spills: &'a [LiveReg],
    target: &'a TargetInfo,
    spill_map: HashMap<LiveReg, i32>, // reg -> stack_offset
}

impl<'a> SpillRewriter<'a> {
    fn new(func: &'a mut vr::VirtRvFunc, spills: &'a [LiveReg], target: &'a TargetInfo) -> Self {
        let mut spill_map = HashMap::new();
        for &reg in spills {
            let offset = func.layout.allocate_stack_slot(8, 8);
            spill_map.insert(reg, offset);
        }
        Self {
            func,
            spills,
            target,
            spill_map,
        }
    }

    fn run(&mut self) {
        let spills_set: HashSet<_> = self.spills.iter().copied().collect();

        // 修复：在循环外分离借用 self.func 的不同字段。
        // 这是安全的，因为 slot_count, fslot_count, 和 blocks 是互不相干的字段。
        let slot_count = &mut self.func.slot_count;
        let fslot_count = &mut self.func.fslot_count;

        for block in self.func.blocks.values_mut() {
            let original_insts = std::mem::take(&mut block.insts);
            let mut new_insts = Vec::with_capacity(original_insts.len() * 2);

            for mut inst in original_insts {
                let (uses, defs) = get_inst_use_def(&inst, self.target);
                let mut remap = HashMap::new();

                // 在每个 use 之前插入 load
                for u in uses {
                    if spills_set.contains(&u) {
                        let offset = self.spill_map[&u];
                        // 现在调用修改后的 new_temp_for，传入计数器的可变引用。
                        let temp_reg = new_temp_for(slot_count, fslot_count, u);
                        new_insts.push(create_load_inst(temp_reg, offset, self.target));
                        remap.insert(u, temp_reg);
                    }
                }

                inst.remap_regs(&remap);
                new_insts.push(inst);

                // 在每个 def 之后插入 store
                for d in defs {
                    if spills_set.contains(&d) {
                        let offset = self.spill_map[&d];
                        // 关键修复：
                        // 检查定义的寄存器 `d` 是否因为也是一个 `use` 而被重映射。
                        // 如果是，我们必须存储新的临时寄存器中的值。
                        // 否则，我们存储原始定义寄存器的值。
                        let reg_to_store = remap.get(&d).copied().unwrap_or(d);
                        new_insts.push(create_store_inst(reg_to_store, offset, self.target));
                    }
                }
            }
            block.insts = new_insts;
        }
    }
}

//==============================================================================
// 内部实现：全局分割
//==============================================================================

struct GlobalSplitRewriter<'a> {
    func: &'a mut vr::VirtRvFunc,
    reg_to_split: LiveReg,
    split_point: u32, // 逻辑分割点（指令索引）
    target: &'a TargetInfo,
    stack_offset: i32,
    part2_reg: LiveReg, // 分割后第二部分的寄存器
}

impl<'a> GlobalSplitRewriter<'a> {
    fn new(
        func: &'a mut vr::VirtRvFunc,
        reg_to_split: LiveReg,
        split_point: u32,
        target: &'a TargetInfo,
    ) -> Self {
        let stack_offset = func.layout.allocate_stack_slot(8, 8);
        // 修复：调用修改后的 new_temp_for
        let part2_reg = new_temp_for(&mut func.slot_count, &mut func.fslot_count, reg_to_split);
        Self {
            func,
            reg_to_split,
            split_point,
            target,
            stack_offset,
            part2_reg,
        }
    }

    fn run(&mut self) {
        let mut remap = HashMap::new();
        remap.insert(self.reg_to_split, self.part2_reg);

        let mut inst_idx_counter = 0;
        // 为了确定性，最好按逆后序遍历块
        let block_order = super::live_interval::get_rpo(self.func);

        for label in block_order {
            let block = self.func.blocks.get_mut(&label).unwrap();
            let original_insts = std::mem::take(&mut block.insts);
            let mut new_insts = Vec::with_capacity(original_insts.len() * 2);

            // 确保每个块只插入一次加载
            let mut load_inserted_in_block = false;

            for mut inst in original_insts {
                let current_inst_point = inst_idx_counter;
                inst_idx_counter += 2;

                let (uses, defs) = get_inst_use_def(&inst, self.target);

                // --- 核心修复：重写逻辑 ---

                // 检查指令是否在分割点之后
                if current_inst_point > self.split_point {
                    // 在分割点之后，所有对原寄存器的使用都需要加载新值，
                    // 并且所有对原寄存器的定义/使用都应重映射到新寄存器。

                    // 1. 在块内第一次使用前插入加载指令
                    if uses.contains(&self.reg_to_split) && !load_inserted_in_block {
                        new_insts.push(create_load_inst(
                            self.part2_reg,
                            self.stack_offset,
                            self.target,
                        ));
                        load_inserted_in_block = true;
                    }

                    // 2. 重映射指令中的所有寄存器
                    inst.remap_regs(&remap);
                }

                new_insts.push(inst.clone());

                // 检查指令是否在分割点之前（或恰好在分割点上）
                if current_inst_point <= self.split_point {
                    // 在分割点之前，所有对原寄存器的定义都需要存储到栈上。
                    if defs.contains(&self.reg_to_split) {
                        new_insts.push(create_store_inst(
                            self.reg_to_split,
                            self.stack_offset,
                            self.target,
                        ));
                    }
                }
            }
            block.insts = new_insts;
        }
    }
}

fn create_load_inst(dest: LiveReg, offset: i32, target: &TargetInfo) -> vr::VirtRvInst {
    let fp = vr::Slot(target.frame_pointer_reg as u32);
    match dest {
        LiveReg::Int(s) => vr::VirtRvInst::Ld(s, fp, offset),
        LiveReg::Float(fs) => vr::VirtRvInst::Fld(fs, fp, offset),
    }
}

fn create_store_inst(src: LiveReg, offset: i32, target: &TargetInfo) -> vr::VirtRvInst {
    let fp = vr::Slot(target.frame_pointer_reg as u32);
    match src {
        LiveReg::Int(s) => vr::VirtRvInst::Sd(s, fp, offset),
        LiveReg::Float(fs) => vr::VirtRvInst::Fsd(fs, fp, offset),
    }
}
//==============================================================================
// 内部实现：局部分割
//==============================================================================

struct LocalSplitRewriter<'a> {
    func: &'a mut vr::VirtRvFunc,
    reg_to_split: LiveReg,
    block_label: vr::VirtRvBlockLabel,
    def_idx: usize,
    use_idx: usize,
    target: &'a TargetInfo,
}

impl<'a> LocalSplitRewriter<'a> {
    fn new(
        func: &'a mut vr::VirtRvFunc,
        reg_to_split: LiveReg,
        block_label: vr::VirtRvBlockLabel,
        def_idx: usize,
        use_idx: usize,
        target: &'a TargetInfo,
    ) -> Self {
        Self {
            func,
            reg_to_split,
            block_label,
            def_idx,
            use_idx,
            target,
        }
    }

    // 关键修复：为 LocalSplitRewriter 提供正确的 run 方法实现。
    fn run(&mut self) {
        // 1. 为分割点分配一个栈槽。
        let stack_offset = self.func.layout.allocate_stack_slot(8, 8);

        // 2. 为分割后的第二部分创建一个新的临时虚拟寄存器。
        let part2_reg = new_temp_for(
            &mut self.func.slot_count,
            &mut self.func.fslot_count,
            self.reg_to_split,
        );

        let block = self.func.blocks.get_mut(&self.block_label).unwrap();

        // 3. 在定义指令之后插入一个 store 指令。
        let store_inst = create_store_inst(self.reg_to_split, stack_offset, self.target);
        // def_idx 是定义指令的索引，我们在它后面插入。
        block.insts.insert(self.def_idx + 1, store_inst);

        // 4. 在第一个使用指令之前插入一个 load 指令。
        // 由于我们插入了 store，use_idx 可能需要调整。
        let effective_use_idx = if self.use_idx > self.def_idx {
            self.use_idx + 1 // 考虑已插入的 store
        } else {
            self.use_idx
        };
        let load_inst = create_load_inst(part2_reg, stack_offset, self.target);
        block.insts.insert(effective_use_idx, load_inst);

        // 5. 重映射从第一个 use 开始的所有后续使用。
        // 我们需要重映射原始的 use 指令（现在位于 effective_use_idx + 1）
        // 以及块中所有后续的指令。
        let mut remap = HashMap::new();
        remap.insert(self.reg_to_split, part2_reg);

        // 从 use 指令开始（它在 load 之后）重映射
        for inst in &mut block.insts[effective_use_idx + 1..] {
            inst.remap_regs(&remap);
        }
    }
}

//==============================================================================
// 辅助函数和 Trait
//==============================================================================

/// 为给定的寄存器创建一个新的同类型临时虚拟寄存器。
/// 修复：修改函数签名，只借用需要的计数器，而不是整个函数。
fn new_temp_for(slot_count: &mut u32, fslot_count: &mut u32, reg: LiveReg) -> LiveReg {
    match reg {
        LiveReg::Int(_) => {
            let slot = vr::Slot(*slot_count);
            *slot_count += 1;
            LiveReg::Int(slot)
        }
        LiveReg::Float(_) => {
            let fslot = vr::FSlot(*fslot_count);
            *fslot_count += 1;
            LiveReg::Float(fslot)
        }
    }
}

/// 一个帮助在 IR 节点中替换寄存器的 trait。
trait RemapRegs {
    fn remap_regs(&mut self, map: &HashMap<LiveReg, LiveReg>);
}

impl RemapRegs for vr::VirtRvInst {
    fn remap_regs(&mut self, map: &HashMap<LiveReg, LiveReg>) {
        let mut remap_s = |s: &mut vr::Slot| {
            if let Some(&LiveReg::Int(new_s)) = map.get(&LiveReg::Int(*s)) {
                *s = new_s;
            }
        };
        let mut remap_f = |fs: &mut vr::FSlot| {
            if let Some(&LiveReg::Float(new_fs)) = map.get(&LiveReg::Float(*fs)) {
                *fs = new_fs;
            }
        };
        let mut remap_dest = |dest: &mut vr::CallDest| match dest {
            vr::CallDest::Int(s) => remap_s(s),
            vr::CallDest::Float(fs) => remap_f(fs),
            vr::CallDest::None => {}
        };

        use vr::VirtRvInst::*;
        match self {
            Add(d, s1, s2)
            | Sub(d, s1, s2)
            | Mul(d, s1, s2)
            | Div(d, s1, s2)
            | Divu(d, s1, s2)
            | Rem(d, s1, s2)
            | Remu(d, s1, s2)
            | Addw(d, s1, s2)
            | Subw(d, s1, s2)
            | Mulw(d, s1, s2)
            | Divw(d, s1, s2)
            | Remw(d, s1, s2)
            | And(d, s1, s2)
            | Or(d, s1, s2)
            | Xor(d, s1, s2)
            | Sll(d, s1, s2)
            | Srl(d, s1, s2)
            | Sra(d, s1, s2)
            | Sllw(d, s1, s2)
            | Srlw(d, s1, s2)
            | Sraw(d, s1, s2)
            | Slt(d, s1, s2)
            | Sltu(d, s1, s2) => {
                remap_s(d);
                remap_s(s1);
                remap_s(s2);
            }
            Addi(d, s, _)
            | Addiw(d, s, _)
            | Xori(d, s, _)
            | Slti(d, s, _)
            | Sltiu(d, s, _)
            | Slli(d, s, _)
            | Srli(d, s, _)
            | Srai(d, s, _)
            | Slliw(d, s, _)
            | Srliw(d, s, _)
            | Sraiw(d, s, _) => {
                remap_s(d);
                remap_s(s);
            }
            Seqz(d, s) | Snez(d, s) | SextW(d, s) | Neg(d, s) | Mv(d, s) => {
                remap_s(d);
                remap_s(s);
            }
            Lw(d, base, _) | Ld(d, base, _) => {
                remap_s(d);
                remap_s(base);
            }
            Sw(src, base, _) | Sd(src, base, _) => {
                remap_s(src);
                remap_s(base);
            }
            Fld(d, base, _) => {
                remap_f(d);
                remap_s(base);
            }
            Fsd(src, base, _) => {
                remap_f(src);
                remap_s(base);
            }
            FaddD(d, s1, s2) | FsubD(d, s1, s2) | FmulD(d, s1, s2) | FdivD(d, s1, s2) => {
                remap_f(d);
                remap_f(s1);
                remap_f(s2);
            }
            FeqD(d, s1, s2) | FltD(d, s1, s2) | FleD(d, s1, s2) => {
                remap_s(d);
                remap_f(s1);
                remap_f(s2);
            }
            FcvtDS(d, s) => {
                remap_f(d);
                remap_f(s);
            }
            FcvtDW(d, s) => {
                remap_f(d);
                remap_s(s);
            }
            FcvtWD(d, s) => {
                remap_s(d);
                remap_f(s);
            }
            FnegD(d, s) | FmvD(d, s) => {
                remap_f(d);
                remap_f(s);
            }
            FmvXW(d, s) => {
                remap_f(d);
                remap_s(s);
            }
            FmvWX(d, s) => {
                remap_s(d);
                remap_f(s);
            }
            Li(d, _) | La(d, _) | Lga(d, _) => {
                remap_s(d);
            }
            Call {
                dest, args, fargs, ..
            } => {
                remap_dest(dest);
                args.iter_mut().for_each(|s| remap_s(s));
                fargs.iter_mut().for_each(|fs| remap_f(fs));
            }
            CallIndirect {
                dest,
                func_ptr,
                args,
                fargs,
            } => {
                remap_dest(dest);
                remap_s(func_ptr);
                args.iter_mut().for_each(|s| remap_s(s));
                fargs.iter_mut().for_each(|fs| remap_f(fs));
            }
            StackAlloc { dest, .. } => {
                remap_s(dest);
            }
        }
    }
}

impl RemapRegs for vr::VirtRvTerm {
    fn remap_regs(&mut self, map: &HashMap<LiveReg, LiveReg>) {
        let mut remap_s = |s: &mut vr::Slot| {
            if let Some(&LiveReg::Int(new_s)) = map.get(&LiveReg::Int(*s)) {
                *s = new_s;
            }
        };
        let mut remap_f = |fs: &mut vr::FSlot| {
            if let Some(&LiveReg::Float(new_fs)) = map.get(&LiveReg::Float(*fs)) {
                *fs = new_fs;
            }
        };

        use vr::VirtRvTerm::*;
        match self {
            J(_) | Unreachable => {}
            Branch { cond, .. } => {
                remap_s(cond);
            }
            Ret { int_val, float_val } => {
                if let Some(s) = int_val {
                    remap_s(s);
                }
                if let Some(fs) = float_val {
                    remap_f(fs);
                }
            }
            TailCall { args, fargs, .. } => {
                args.iter_mut().for_each(|s| remap_s(s));
                fargs.iter_mut().for_each(|fs| remap_f(fs));
            }
            TailCallIndirect {
                func_ptr,
                args,
                fargs,
            } => {
                remap_s(func_ptr);
                args.iter_mut().for_each(|s| remap_s(s));
                fargs.iter_mut().for_each(|fs| remap_f(fs));
            }
        }
    }
}

fn physical_to_livereg(preg: PhysicalReg) -> LiveReg {
    let preg_u32 = preg as u32;
    if preg_u32 <= PhysicalReg::T6 as u32 {
        LiveReg::Int(vr::Slot(preg_u32))
    } else {
        LiveReg::Float(vr::FSlot(preg_u32 - (PhysicalReg::Ft0 as u32)))
    }
}

fn call_dest_to_livereg(dest: vr::CallDest) -> Option<LiveReg> {
    match dest {
        vr::CallDest::Int(s) => Some(LiveReg::Int(s)),
        vr::CallDest::Float(f) => Some(LiveReg::Float(f)),
        vr::CallDest::None => None,
    }
}

fn get_return_reg_for_livereg(reg: LiveReg, target: &TargetInfo) -> PhysicalReg {
    match reg {
        LiveReg::Int(_) => target.return_val_reg,
        LiveReg::Float(_) => target.float_return_val_reg,
    }
}

fn create_move_inst(dest: LiveReg, src: LiveReg) -> vr::VirtRvInst {
    match (dest, src) {
        (LiveReg::Int(d), LiveReg::Int(s)) => vr::VirtRvInst::Mv(d, s),
        (LiveReg::Float(d), LiveReg::Float(s)) => vr::VirtRvInst::FmvD(d, s),
        _ => panic!("Mismatched types for move instruction"),
    }
}
