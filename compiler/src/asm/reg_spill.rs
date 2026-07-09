//! # 预先解耦合Spill/Reload
//!
//! 算法基于如下论文进行实现:
//!
//! Register Spilling and Live-Range Splitting for SSA-Form Programs
//! <https://link.springer.com/content/pdf/10.1007/978-3-642-00722-4.pdf>
//!
//! ## 核心思想
//!
//! 传统的寄存器分配器如图着色/线性扫描, 通常将溢出代码的生成与寄存器指派耦合在一起, 当分配启发式算法失败时，
//! 它们才被迫选择一个变量进行溢出, 这种方式存在几个问题:
//! - 决策局部化：溢出决策往往是局部的，可能会选择在循环内部重载一个变量，导致每次循环都产生昂贵的内存访问
//! - 粗粒度溢出：在极端情况下，可能会将一个变量的整个“活跃范围” (live-range) 全部溢出，即在每次定义后都 store，每次使用前都 load，非常低效
//! - 缺乏结构感知：未能充分利用程序的控制流结构（尤其是循环）来做出更全局、更优的溢出决策
//!
//! 因此应该解耦合寄存器分配, 分为溢出+分配两阶段进行:
//! 1. 溢出阶段：首先通过插入 spill/reload 代码，将程序的“最大寄存器压力”, 即为最大同时活跃变量的数量, 降低到物理寄存器数量 k 以下
//! 2. 分配阶段：一旦压力小于等于 k，就可以使用一个简单的线性时间算法完成无冲突的寄存器分配，且此过程不会再引入新的溢出
//!
//! ## 具体算法
//!
//! - W (Working Set): 当前存放在寄存器中的变量的集合
//! - S (Spilled Set): 当前存放在寄存器中(在W中), 并且已经被Spill过的变量的集合 (S必须始终是W的子集)
//!     ⚠️警告： 再次强调，S是用来存放 “在寄存器中，且在栈槽已经有一个 SlotKind::Spill 栈槽"
//!     S的语义**绝对不是*在栈上存在有效副本的变量集合, 因为如果仅仅是这个"是否溢出过"的目的，pst_slot_map: BTreeMap<Reg, SlotId> 会做得更好
//!     ⚠️必须维护 S ⊆ W 语义 ⚠️
//! - R (Reload Set): 表示为了执行insn需要从内存中Reload回寄存器的变量的集合
//! - m: 表示寄存器数量的上限
//! - k: 物理寄存器的总数
//! - v: 代表一个程序变量
//! - nextUse(insn, v): 一个函数，计算从指令 insn 开始，变量 v 下一次被使用需要经过多少条指令
//! - insn.uses: 指令 insn 使用的变量集合
//! - insn.defs: 指令 insn 定义的变量集合
//!
//! ### 算法 1：MIN 算法
//!
//! Min 算法最初用于操作系统页面替换，其策略是：当必须淘汰一个页面（或寄存器中的变量）时，选择那个下一次使用距离最远的页面进行淘汰
//! 直接将 Min 算法应用于每个基本块是行不通的，因为块与块之间相互影响, 因此定义全局的“下次使用距离”:
//! 这个nextUse是通过类似于活跃变量分析来进行, 只是得出一个准确的距离, 而且为了处理循环, 会给离开循环的边一个极大的权重,
//! 这使得循环内部的任何使用距离都小于循环外部的使用距离, 因此，在循环前做决策时，算法会优先保留在循环内使用的变量，从而避免将 reload 操作放在循环内部
//!     
//! limit：将寄存器集合 W 的大小减少到 m 以内
//! ```rust,no-run
//! def limit(W, S, insn, m):
//!   // 1. 排序: 根据“下次使用距离”对W中的变量进行排序, 距离为升序
//!   sort(W, insn)
//!   // 2. 淘汰: W[m:-1] 表示从第 m 个元素到末尾的所有"最远未来使用"的变量
//!   for v in W[m:-1]:
//!     // 3. 决策是否 spill:
//!     // - v not in S: 如果是第一次被淘汰, 就需要生成一条spill指令; 如果已被spill则无需生成
//!     // - nextUse(insn, v) != infinity: 检查变量 v 是否为"死变量", 如果未来永远不会使用, 则保存是毫无意义的
//!     if v not in S and nextUse(insn, v) != infinity:
//!       add a spill for v before insn
//!     // 4. 维持 S ⊆ W 这个不变式
//!     S = S \ {v}
//!   // 5. 其他已经被踢出寄存器
//!   W = W[0:m]
//! ```
//!
//! minAlgorithm: 按顺序处理一个基本块中的所有指令处理Spill/Reload过程
//! ```rust,no-run
//! def minAlgorithm(block, W, S):
//!   for insn in block.insnructions:
//!     // 步骤 A: 处理指令的操作数 uses
//!     // 1. 计算需重载的变量：找出指令需要使用、但当前不在寄存器集 W 中的变量
//!     R = insn.uses \ W
//!     // 2. 为每个需重载的变量腾出空间
//!     for use in R:
//!       W = W U {use} // 2a. 先假设已将变量use放入寄存器
//!       S = S U {use} // 2b. 因为是重载，说明内存必有其备份，故加入 S
//!       // 2c. 检查寄存器压力 -- 此时 W 的大小可能超过 k, 调用limit淘汰一个
//!       limit(W, S, insn, k)
//!     // 步骤 B: 处理指令的定义 (defs)
//!     // 3. 为指令结果预留空间：一条指令会定义 |insn.defs| 个新值
//!     //    注意：此时的 nextUse 是从 insn.next 开始计算
//!     //    因为 insn 本身的 use 已经处理完毕，不再影响未来的决策
//!     limit(W, S, insn.next, k - |insn.defs|)
//!     // 4. 将新定义的变量加入 W： 其定义的新变量现在位于寄存器中
//!     W = W U {insn.defs}
//!     // 步骤 C: 实际插入代码
//!     // 5. 插入重载指令：对于集合 R 中的所有变量，在指令 insn 前插入 Reload
//!     add reloads for vars in R
//!     in front of insn
//! ```
//!
//! ### 算法 2：W 的初始化
//!
//! 一个基本块开始时，寄存器里有哪些变量？这取决于它的所有前驱块执行结束时的状态, 要区分循环头/普通块
//! - 循环头: 为了将重载操作提升到循环外，循环头的 W_entry 不参考其前驱的状态, 而是优先考虑那些在循环内部被使用的变量
//!     将它们放入 W_entry, 这确保了如果一个变量在循环外被溢出了，它的 reload 指令会被放置在进入循环的边上，而不是循环体内部
//!     对于那些贯穿整个循环但未在其中使用的变量live-through, 算法会根据循环自身的寄存器压力进行启发式判断，
//!     只有在确信该变量能在循环中“幸存”而不会被再次溢出的情况下，才将其放入 W_entry
//! - 普通块: 在RPO序下, 对于一个块 B，其 W_entry 入口寄存器集的计算方式是根据是否候选来判断的
//!
//! initLoopHeader: 为循环头块确定初始 W
//! 其核心是不惜一切代价避免在循环内部进行重载, 因此决策完全基于循环自身的需求，而非前驱块的状态
//! ```rust,no-run
//! def initLoopHeader(block):
//!   entry = block.firstInstruction
//!   loop = loopOf(block)
//!   // 1. 识别所有在循环入口活跃的变量
//!   alive = block.phis U block.liveIn
//!   // 2. 将活跃变量分为两类：
//!   // - cand: 在循环内部被使用的变量 Candidates, 这些是首要保留在寄存器中的
//!   // - liveThrough: 贯穿循环但未在内部使用的变量 Live-Through
//!   cand = usedInLoop(loop, alive)
//!   liveThrough = alive \ cand
//!   // 3. 启发式决策：
//!   if |cand| < k:
//!     // 情况A：仅“循环内使用”的变量，数量小于寄存器总数 k
//!     //  此时还有空闲寄存器，可以容纳一些 liveThrough 变量
//!     // freeLoop 计算能容纳多少 liveThrough 变量而不在循环内引发溢出
//!     //  (k - loop.maxPressure): 循环内部最紧张(整个循环内的最大压力)时还剩余的寄存器槽位
//!     //  这些槽位可以给 liveThrough 变量
//!     freeLoop = k - loop.maxPressure
//!     sort(liveThrough, entry)
//!     add = liveThrough[0:freeLoop]
//!   else:
//!     // 情况二：“循环内使用”的变量太多，连循环内都放不下
//!     // 只能从 cand 中选择最重要的 k 个, liveThrough 变量完全不考虑
//!     sort(cand, entry)
//!     cand = cand[0:k]
//!     add = {}
//!   // 4. 返回最终的初始 W 集合
//!   return cand U add
//! ```
//!
//! initUsual: 普通块确定初始 W, 其决策依据是所有前驱块执行结束时的状态
//! ```rust,no-run
//! def initUsual(block):
//!   freq = map()  // 记录每个变量在多少个前驱的出口 W 中出现
//!   take = {}     // 存放“必定”在寄存器中的变量
//!   cand = {}     //  存放“可能”在寄存器中的变量(候选)
//!   // 1. 统计来自所有前驱的信息
//!   for pred in block.preds:
//!     // pred.Wend 是前驱块 pred 的出口 W 集合
//!     for var in pred.Wend:   
//!       freq[var] = freq[var] + 1
//!       cand = cand U {var}
//!       // 如果一个变量在所有前驱的出口 W 中都存在...
//!       if freq[var] == |block.preds|:
//!         cand = cand \ {var} // ...就从候选者中移除...
//!         take = take U {var} // ...并放入“必定”集合
//!   // 2. 排序候选者
//!   entry = block.firstInstruction
//!   // 对那些只在部分前驱中存在的变量，按下次使用距离排序
//!   sort(cand, entry)
//!   // 3. 组合最终结果
//!   // 返回所有“必定”在寄存器的变量，并用最优的候选者填满剩余的 k - |take| 个槽位
//!   return take U cand[0:k - |take|]
//! ```
//!
//! ### 算法三：S 的初始化 & 插入耦合代码
//!
//! 当对一个基本块 B 应用 MIN 算法时，需要在 B 的边界处插入耦合代码；
//! 例如，一个我们要求在 $W_B^{entry}$ 中的变量，可能并不在某个前驱 P 的 $W_P^{exit}$ 中
//! 在这种情况下，就必须在从 P 到 B 的路径上插入一个**Reload**
//! 此外，必须为集合 S 提供一个合理的初始化 $S_B^{entry}$，该集合记录了在 W 中哪些变量**已经被溢出 (spilled)**
//! S 的不变量是：在指令 I 处，$v \in S$ 当且仅当 v 在从 CFG (控制流图) 的根节点到 I 的所有路径上都被溢出了
//! 为了避免冗余的溢出，$S_B^{entry}$ 被设置为 $W_B^{entry}$ 中所有在 B 的某个前驱中已经被溢出的变量的集合
//!
//! $S_B^{entry} := \left[ \bigcup_{P \in \text{pred}(B)} S_P^{exit} \right] \cap W_B^{entry}$
//!
//! ### 算法四: initLoopHeader S 的初始化
//!
//! 当处理一个块 B（尤其是循环头）时，它的某个前驱 P 可能还没有被算法处理过
//! 这意味着无从知晓 $W_P^{exit}$ 和 $S_P^{exit}$ 的值，也就无法生成正确的耦合代码
//!
//! 解决方案是:
//! 1. 暂时忽略: 在处理 B 时，先不考虑未处理的前驱 P
//! 2. 稍后修补: 等到前驱 P 被处理完毕后(例如加一个查询自己是否是回边的发起者)再回过头来，在 P 和 B 之间的边上插入所需要的 spill 和 reload 代码
//!
//! ## Call-Aware Spilling 处理ABI
//!
//! 原始MIN算法存在一个关键缺陷：没有考虑函数调用的ABI约束。
//! 在Call点，caller-saved寄存器会被破坏，跨Call的活跃变量只能使用callee-saved寄存器
//! 因此当穿透Call活跃的变量一旦超过了 callee-saved 寄存器的数量，就会导致着色失败!
//!
//! ```rust,no-run
//! // 假设有20个跨Call的活跃变量，k=27（总寄存器数）
//! v1, v2, ..., v20 都活跃
//! result = call(a, b, c)  // Call点
//! 使用 v1, v2, ..., v20  // Call后仍需使用
//!
//! MIN算法：20 < 27，不溢出, 因为已经是"k-colorable"
//! IRC阶段：只有12个callee-saved可用，却会分配失败
//! ```
//! 解决方案
//! 在CallPseudo/RetCallPseudo点实施特殊的压力限制：
//! - 识别ABI绑定变量（参数/返回值，必须在指定caller-saved寄存器）
//! - 限制跨周期变量数量 ≤ CALLEE_SAVED_REGS_LEN
//! - 超出部分提前溢出，保证IRC阶段成功
//!
//! 备注:
//! 即使已经有 pst_slot_map 也不能完全删除 S 变量,
//! 它承载了 pst_slot_map 全局槽位分配表无法提供的一个至关重要的信息维度：栈上副本的validity
use itertools::Itertools;

use crate::{
    asm::{reg, stack::SlotId},
    prelude::Block,
};

use super::{
    inst::*, liveness::NextUseDistance, liveness::*, loop_analysis::*, prog::*, reg::*,
    reg_alloc::RegAllocEnv,
};
use std::collections::{BTreeMap, BTreeSet};

// ===================================================================
// 块状态定义
// ===================================================================

/// 存储每个块处理完成后的出口状态
#[derive(Debug, Clone, Default)]
struct BlockExitState {
    /// 出口时的整数寄存器工作集 (W)
    w_x: BTreeSet<Reg>,
    /// 出口时的整数溢出集 (栈上有副本的变量)
    s_x: BTreeSet<Reg>,
    /// 出口时的浮点寄存器工作集 (W)
    w_f: BTreeSet<Reg>,
    /// 出口时的浮点溢出集 (栈上有副本的变量)
    s_f: BTreeSet<Reg>,
}

// ===================================================================
// Spiller 状态机
// ===================================================================

/// 缓存的循环头入口状态
#[derive(Debug, Clone)]
struct LoopHeaderEntryState {
    w_x: BTreeSet<Reg>,
    w_f: BTreeSet<Reg>,
    s_x: BTreeSet<Reg>,
    s_f: BTreeSet<Reg>,
}

/// 溢出算法的核心执行器
struct Spiller<'a, 'b> {
    /// 环境引用
    env: &'a mut RegAllocEnv<'b>,

    /// 存储每个已处理块的出口状态，供后继块查询
    block_states: BTreeMap<VirtBlockId, BlockExitState>,

    /// 记录已经访问了哪些块
    visited: BTreeSet<VirtBlockId>,

    /// 缓存循环头的入口状态，确保一致性
    loop_header_states: BTreeMap<VirtBlockId, LoopHeaderEntryState>,

    /// 延迟插入
    events: BTreeSet<AllocEvent>,

    /// 生成阶段已调度过 Spill 事件的寄存器集合。
    /// ⚠️ 不能用 pst_slot_map 代替: 槽位在 apply_all_changes 阶段才分配，
    /// 生成阶段查询 pst_slot_map 永远只有栈传参，导致 reload 全部被丢弃
    spilled_regs: BTreeSet<Reg>,

    /// 活跃区间切分: (块, 指令位置) -> {原名 -> 新名}
    /// 应用时仅重写该指令的操作数。若 reload 复用原 vreg 名，
    /// 多段活跃区间会合并为一个干涉图节点，破坏 SSA 弦图性质，
    /// 导致压力≤k 也无法保证 k-colorable (这正是 92_register_alloc IRC 失败的原因)
    renames: BTreeMap<(VirtBlockId, usize), BTreeMap<Reg, Reg>>,

    /// 块尾恢复 move: 块 -> [(原名dst, 新名src)]
    /// reload 出的新名若活到块尾，需 move 回原名以维持块边界上的命名约定
    restore_moves: BTreeMap<VirtBlockId, Vec<(Reg, Reg)>>,

    /// 多次定义的寄存器(块参数由每个前驱用 mv 写入)
    /// 它们的栈副本有效性不能用"曾spill过"判断: 重定义会使旧副本失效
    multi_def_regs: BTreeSet<Reg>,

    /// 新vreg分配计数(从函数现有最大id+1开始)
    next_vx: usize,
    next_vf: usize,

    /// 物理寄存器数量限制
    k_x: usize,
    k_f: usize,
    /// 要限制跨周期变量到callee-saved数量
    k_call_x: usize,
    k_call_f: usize,

    /// 是否插入详细的Comment注释
    debug_show: bool,

    /// 是否实际插入
    insert_actual: bool,
}

/// 实际执行
pub fn run(env: &mut RegAllocEnv, insert_comments: bool) {
    let mut spiller = Spiller::new(env, insert_comments);
    // 不实际插入，生成所有事件
    spiller.run();
    // 执行所有更改
    spiller.apply_all_changes();
}

// ===================================================================
// Spiller 核心实现
// ===================================================================

impl<'a, 'b> Spiller<'a, 'b> {
    fn new(env: &'a mut RegAllocEnv<'b>, insert_comments: bool) -> Self {
        // 恢复正常k值，问题不在这里
        let k_x = XREGS_MAX_PRESSURE; // 25
        let k_f = FREGS_MAX_PRESSURE; // 20
        // Call-Aware Spilling处理
        let k_call_x = CALLEE_SAVED_XREGS_LEN.min(k_x); // 11
        let k_call_f = CALLEE_SAVED_FREGS_LEN.min(k_f); // 12

        // 收集多次定义的寄存器(块参数)和函数内最大vreg id
        let mut multi_def_regs: BTreeSet<Reg> = BTreeSet::new();
        let mut next_vx = 1usize;
        let mut next_vf = 1usize;
        for bd in env.vfunc.block_datas.values() {
            multi_def_regs.extend(bd.params.iter().cloned());
            for inst in &bd.insts {
                let (uses, defs) = inst.get_inst_use_def();
                for r in uses.into_iter().chain(defs) {
                    match r {
                        Reg::VX(id) => next_vx = next_vx.max(id.index() + 1),
                        Reg::VF(id) => next_vf = next_vf.max(id.index() + 1),
                        _ => {}
                    }
                }
            }
        }

        Self {
            env,
            block_states: BTreeMap::new(),
            visited: BTreeSet::new(),
            loop_header_states: BTreeMap::new(),
            events: BTreeSet::new(),
            spilled_regs: BTreeSet::new(),
            renames: BTreeMap::new(),
            restore_moves: BTreeMap::new(),
            multi_def_regs,
            next_vx,
            next_vf,
            k_x,
            k_f,
            k_call_x,
            k_call_f,
            debug_show: insert_comments,
            insert_actual: true,
        }
    }

    /// 生成所有Spill/Reload事件
    fn run(&mut self) {
        let rpo_order = self.env.vfunc.cfg.block_order().to_vec();
        // 按 RPO 顺序单遍处理所有块
        for &block_id in &rpo_order {
            self.process_block(block_id);
        }
    }

    /// 处理单个基本块
    fn process_block(&mut self, block_id: VirtBlockId) {
        if self.debug_show {
            let successors: Vec<_> = self.env.vfunc.cfg.successors(block_id).collect();
            let predecessors: Vec<_> = self.env.vfunc.cfg.predecessors(block_id).collect();
            eprintln!(
                "[Block {}] Pred: {:?} -> Succ: {:?}",
                block_id, &predecessors, &successors
            );
        }
        // 步骤 1: 初始化入口状态 (W_entry, S_entry)
        let (w_entry_x, w_entry_f) = self.initialize_w_entry(block_id);
        let (s_entry_x, s_entry_f) = self.initialize_s_entry(block_id, &w_entry_x, &w_entry_f);

        // 如果是循环头，缓存其入口状态
        let loop_analysis = self.env.loop_analysis.as_ref().unwrap();
        if loop_analysis.is_loop_header(block_id).is_some() {
            self.loop_header_states.insert(
                block_id,
                LoopHeaderEntryState {
                    w_x: w_entry_x.clone(),
                    w_f: w_entry_f.clone(),
                    s_x: s_entry_x.clone(),
                    s_f: s_entry_f.clone(),
                },
            );
        }

        self.generate_debug_comment(block_id, 0, &w_entry_x, &s_entry_x, &w_entry_f, &s_entry_f);
        // Part 2： 尝试为当前块插入coupling code
        self.partial_insert_coupling(block_id, &w_entry_x, &s_entry_x, &w_entry_f, &s_entry_f);

        // Part 3： 在块内应用 Min 算法
        let exit_state =
            self.apply_min_algorithm(block_id, w_entry_x, s_entry_x, w_entry_f, s_entry_f);

        // Part 4: 存储该块的出口状态，供后继使用
        self.block_states.insert(block_id, exit_state);

        // Part 5: 处理前驱尚未处理的问题
        self.after_handle_coupling(block_id);
    }
}

// ===================================================================
// 初始化 W / S
// ===================================================================
impl<'a, 'b> Spiller<'a, 'b> {
    /// W0: 初始化块的入口工作集
    fn initialize_w_entry(&self, block_id: VirtBlockId) -> (BTreeSet<Reg>, BTreeSet<Reg>) {
        let loop_analysis = self.env.loop_analysis.as_ref().unwrap();
        // 对没有前驱的入口块进行特殊处理
        if block_id == self.env.vfunc.cfg.entry() {
            let mut w_x = BTreeSet::new();
            let mut w_f = BTreeSet::new();

            for arg_pair in &self.env.vfunc.args {
                if let &ArgPair::RegArg { vreg, .. } = arg_pair {
                    if vreg.is_xreg() {
                        w_x.insert(vreg);
                    } else {
                        w_f.insert(vreg);
                    }
                }
            }
            return (w_x, w_f);
        }

        if let Some(loop_id) = loop_analysis.is_loop_header(block_id) {
            self.init_w_for_loop_header(block_id, loop_id)
        } else {
            self.init_w_for_usual_block(block_id)
        }
    }

    /// W1: 初始化普通块的工作集
    fn init_w_for_usual_block(&self, block_id: VirtBlockId) -> (BTreeSet<Reg>, BTreeSet<Reg>) {
        // 特殊处理入口块
        if block_id == self.env.vfunc.cfg.entry() {
            // 入口块：使用VirtFunc::args中的信息
            let mut w_x = BTreeSet::new();
            let mut w_f = BTreeSet::new();

            for arg_pair in &self.env.vfunc.args {
                match arg_pair {
                    &ArgPair::RegArg { vreg, .. } => {
                        // 寄存器传递的参数加入工作集
                        if vreg.is_xreg() {
                            w_x.insert(vreg);
                        } else {
                            w_f.insert(vreg);
                        }
                    }
                    ArgPair::StackArg { .. } => {
                        // StackArg 应该完全忽略，视而不见!!!
                        // 1. StackArg 只是一个信息标记，对寄存器分配没有任何意义
                        // 2. StackArg.vreg 的值已经在函数调用约定的栈位置上
                        // 3. 后续使用 vreg 时会从正确的栈位置加载（不是 spill slot）
                        // 4. StackArg 与 spill/reload 机制完全无关
                        // 5. 将 StackArg.vreg 加入工作集会导致错误的寄存器分配决策
                    }
                    ArgPair::None => {}
                }
            }
            return (w_x, w_f);
        }
        // 非入口块
        let liveness = self.env.liveness_analysis.as_ref().unwrap();
        let entry_next_use = &liveness.next_use[&block_id].entry_next_use;
        let mut freq: BTreeMap<Reg, usize> = BTreeMap::new();
        let mut take_x: BTreeSet<Reg> = BTreeSet::new();
        let mut take_f: BTreeSet<Reg> = BTreeSet::new();
        let mut cand_x: BTreeSet<Reg> = BTreeSet::new();
        let mut cand_f: BTreeSet<Reg> = BTreeSet::new();

        let preds = self.env.vfunc.cfg.predecessors(block_id);
        let preds_len = preds.try_len().unwrap_or(0);
        for pred in preds {
            if let Some(pred_state) = self.block_states.get(&pred) {
                for &reg in &pred_state.w_x {
                    *freq.entry(reg).or_insert(0) += 1;
                    cand_x.insert(reg);
                    // 如果一个变量在所有前驱的出口 W 中都存在
                    if freq[&reg] == preds_len {
                        cand_x.remove(&reg);
                        take_x.insert(reg);
                    }
                }
                for &reg in &pred_state.w_f {
                    *freq.entry(reg).or_insert(0) += 1;
                    cand_f.insert(reg);
                    if freq[&reg] == preds_len {
                        cand_f.remove(&reg);
                        take_f.insert(reg);
                    }
                }
            } else {
                unreachable!("出现了不是循环头却有未处理前的情况");
            }
        }

        // === 关键改进：使用 live_in 过滤候选集 ===
        // 只考虑在块入口处真正活跃的变量
        let liveness_info: &LivenessInfo = self.env.get_liveness_info(block_id);
        let live_in = &liveness_info.live_in;

        // 分离 live_in 中的 X 和 F 寄存器
        let live_in_x: BTreeSet<Reg> = live_in.iter().filter(|r| r.is_xreg()).cloned().collect();
        let live_in_f: BTreeSet<Reg> = live_in.iter().filter(|r| r.is_freg()).cloned().collect();

        // 过滤 take 和 cand 集合，只保留 live_in 中的变量
        take_x.retain(|reg| live_in_x.contains(reg));
        cand_x.retain(|reg| live_in_x.contains(reg));
        take_f.retain(|reg| live_in_f.contains(reg));
        cand_f.retain(|reg| live_in_f.contains(reg));

        // 仅在非空时打印简洁的调试信息
        if self.debug_show && (!take_x.is_empty() || !cand_x.is_empty()) {
            eprintln!(
                "[W Init] Block {}: take_x={}, cand_x={}",
                block_id,
                self.format_reg_set(&take_x),
                self.format_reg_set(&cand_x)
            );
        }

        // 整数的逻辑 ====================================
        let remaining_x = self.k_x.saturating_sub(take_x.len());
        let best_cand = self.sort_and_take(&cand_x, entry_next_use, remaining_x);
        let w_x: BTreeSet<Reg> = take_x.union(&best_cand).cloned().collect();

        // 浮点的逻辑====================================
        let remaining_f = self.k_f.saturating_sub(take_f.len());
        let best_cand = self.sort_and_take(&cand_f, entry_next_use, remaining_f);
        let w_f: BTreeSet<Reg> = take_f.union(&best_cand).cloned().collect();
        (w_x, w_f)
    }

    /// W2: 初始化循环头的工作集
    fn init_w_for_loop_header(
        &self,
        block_id: VirtBlockId,
        loop_id: crate::asm::loop_analysis::AsmLoopId,
    ) -> (BTreeSet<Reg>, BTreeSet<Reg>) {
        let liveness_info: &LivenessInfo = self.env.get_liveness_info(block_id);
        let nextuse_info: &NextUseInfo = self.env.get_nextuse_info(block_id);
        let loop_analysis: &AsmLoopAnalysis = self.env.get_loop_analysis();
        let block_data: &VirtBlockData = self.env.get_block_data(block_id);

        // phis: 记录循环入口 phi 节点的参数名, 可以直接从params中查询
        let phis: BTreeSet<Reg> = block_data.params.iter().cloned().collect();
        let live_in = &liveness_info.live_in;
        let alive = phis.union(live_in);
        let used_in_loop = loop_analysis
            .get_used_in_loop_vars(loop_id)
            .unwrap_or(&BTreeSet::new())
            .clone();
        let (cand, live_through): (BTreeSet<Reg>, BTreeSet<Reg>) = alive
            .into_iter()
            .partition(|reg| used_in_loop.contains(reg));
        let (cand_x, cand_f) = MInst::partition_regs(cand);
        let (live_through_x, live_through_f) = MInst::partition_regs(live_through);
        let (max_p_x, max_p_f) = loop_analysis
            .get_loop_max_pressure(loop_id)
            .unwrap_or((0, 0));
        let entry_next_use = &nextuse_info.entry_next_use;

        // 检查循环内是否有Call指令
        let loop_has_call = self.loop_contains_call(loop_id, loop_analysis);

        // 只在循环内有Call时使用保守限制
        let effective_k_x = if loop_has_call {
            self.k_call_x // 使用k_call=11
        } else {
            self.k_x // 使用正常的k=25
        };
        let effective_k_f = if loop_has_call {
            self.k_call_f // 使用k_call=12
        } else {
            self.k_f // 使用正常的k=20
        };

        // 如果循环内有Call，需要限制max_p以确保不超过callee-saved数量
        let effective_max_p_x = if loop_has_call {
            max_p_x.min(self.k_call_x)
        } else {
            max_p_x
        };
        let effective_max_p_f = if loop_has_call {
            max_p_f.min(self.k_call_f)
        } else {
            max_p_f
        };

        if self.debug_show && loop_has_call {
            eprintln!(
                "[Loop {:?}] 检测到Call指令，使用Call-Aware限制: k_x={}, k_f={}, max_p_x={}->{}, max_p_f={}->{}",
                loop_id,
                effective_k_x,
                effective_k_f,
                max_p_x,
                effective_max_p_x,
                max_p_f,
                effective_max_p_f
            );
        }

        // 整数情况 ---------------------------------
        let mut w_x = BTreeSet::new();
        if cand_x.len() < effective_k_x {
            // 情况A：仅"循环内使用"的变量，数量小于寄存器总数 k
            // 可以安全容纳的live-through数量 = k - max_pressure
            let free_loop_cnt = effective_k_x.saturating_sub(effective_max_p_x);
            if free_loop_cnt > 0 {
                // 只选择最重要的live-through变量
                let add = self.sort_and_take(&live_through_x, entry_next_use, free_loop_cnt);
                if self.debug_show {
                    eprintln!(
                        "[Loop {:?}] X: p={}/{}, cand={}, +live={}",
                        loop_id,
                        effective_max_p_x,
                        effective_k_x,
                        cand_x.len(),
                        add.len()
                    );
                }
                w_x.extend(cand_x);
                w_x.extend(add);
            } else {
                if self.debug_show {
                    eprintln!(
                        "[Loop {:?}] X: p={} >= k={}, no live-through",
                        loop_id, effective_max_p_x, effective_k_x
                    );
                }
                w_x.extend(cand_x);
            }
        } else {
            // 情况B："循环内使用"的变量太多，连循环内都放不下
            // 只能从 cand 中选择最重要的 k 个, liveThrough 变量完全不考虑
            let cand_filter = self.sort_and_take(&cand_x, entry_next_use, effective_k_x);
            w_x.extend(cand_filter);
        }

        // 浮点情况 ---------------------------------
        let mut w_f = BTreeSet::new();
        if cand_f.len() < effective_k_f {
            let free_loop_cnt = effective_k_f.saturating_sub(effective_max_p_f);
            if free_loop_cnt > 0 {
                let add = self.sort_and_take(&live_through_f, entry_next_use, free_loop_cnt);
                if self.debug_show {
                    eprintln!(
                        "[Loop {:?}] F: p={}/{}, cand={}, +live={}",
                        loop_id,
                        effective_max_p_f,
                        effective_k_f,
                        cand_f.len(),
                        add.len()
                    );
                }
                w_f.extend(cand_f);
                w_f.extend(add);
            } else {
                if self.debug_show {
                    eprintln!(
                        "[Loop {:?}] F: p={} >= k={}, no live-through",
                        loop_id, effective_max_p_f, effective_k_f
                    );
                }
                w_f.extend(cand_f);
            }
        } else {
            // 情况B："循环内使用"的变量太多，连循环内都放不下
            // 只能从 cand 中选择最重要的 k 个, liveThrough 变量完全不考虑
            let cand_filter = self.sort_and_take(&cand_f, entry_next_use, effective_k_f);
            w_f.extend(cand_filter);
        }

        (w_x, w_f)
    }

    /// 检查循环内是否包含Call指令
    fn loop_contains_call(&self, loop_id: AsmLoopId, loop_analysis: &AsmLoopAnalysis) -> bool {
        // 获取循环包含的所有块
        if let Some(loop_info) = loop_analysis.get_loop_info(loop_id) {
            for &block_id in &loop_info.blocks {
                let block_data = self.env.get_block_data(block_id);
                for inst in &block_data.insts {
                    if inst.is_pseudo_call_like() {
                        return true;
                    }
                }
            }
        }
        false
    }

    /// S: 初始化块的入口溢出集 S
    fn initialize_s_entry(
        &self,
        block_id: VirtBlockId,
        w_entry_x: &BTreeSet<Reg>,
        w_entry_f: &BTreeSet<Reg>,
    ) -> (BTreeSet<Reg>, BTreeSet<Reg>) {
        let mut union_s_x = BTreeSet::new();
        let mut union_s_f = BTreeSet::new();

        // 收集所有前驱的出口溢出集
        // ∪ pred.S_exit
        for pred in self.env.vfunc.cfg.predecessors(block_id) {
            if let Some(pred_state) = self.block_states.get(&pred) {
                union_s_x.extend(&pred_state.s_x);
                union_s_f.extend(&pred_state.s_f);
            }
        }

        // ⚠️必须维护 S ⊆ W 语义 ⚠️
        let s_entry_x = union_s_x.intersection(w_entry_x).cloned().collect();
        let s_entry_f = union_s_f.intersection(w_entry_f).cloned().collect();

        (s_entry_x, s_entry_f)
    }
}

// ===================================================================
// 核心算法
// ===================================================================
impl<'a, 'b> Spiller<'a, 'b> {
    /// 核心 Min Algorithm
    fn apply_min_algorithm(
        &mut self,
        block_id: VirtBlockId,
        mut w_x: BTreeSet<Reg>,
        mut s_x: BTreeSet<Reg>,
        mut w_f: BTreeSet<Reg>,
        mut s_f: BTreeSet<Reg>,
    ) -> BlockExitState {
        // let liveness_info: &LivenessInfo = self.env.get_liveness_info(block_id);
        // let pressure_info: &RegisterPressure = self.env.get_pressure_info(block_id);
        let nextuse_info: &NextUseInfo = self.env.get_nextuse_info(block_id);
        // let loop_analysis: &AsmLoopAnalysis = self.env.get_loop_analysis();
        let block_data: VirtBlockData = self.env.get_block_data(block_id).clone();
        // 根据 NestUse 来消除 W 和 S 的冗余
        self.eliminate_infinite(&mut w_x, &nextuse_info.entry_next_use);
        self.eliminate_infinite(&mut s_x, &nextuse_info.entry_next_use);
        self.eliminate_infinite(&mut w_f, &nextuse_info.entry_next_use);
        self.eliminate_infinite(&mut s_f, &nextuse_info.entry_next_use);
        // 精确计算下次使用距离
        let (all_before_next_use, all_after_next_use) =
            self.build_inst_next_use(&block_data, nextuse_info);

        // 活跃区间切分状态: 原名 -> 当前生效的新名 (块内有效)
        // reload 装入新vreg后，后续 uses 都改用新名，直到该值被逐出/重定义/块结束
        let mut active_rename: BTreeMap<Reg, Reg> = BTreeMap::new();

        // 正向分析
        for (i, inst) in block_data.insts.iter().enumerate() {
            if inst.is_comment() || inst.is_unconditional_jump() {
                continue;
            }
            let before_next_use = &all_before_next_use[i];
            let after_next_use = &all_after_next_use[i];
            let (raw_uses, raw_defs) = inst.get_inst_use_def();
            let (uses_x, uses_f) = MInst::partition_regs(raw_uses);
            let (defs_x, defs_f) = MInst::partition_regs(raw_defs);

            // 在处理指令前生成详细的调试注释
            if self.debug_show {
                self.generate_inst_debug_comment(
                    block_id,
                    i,
                    inst,
                    before_next_use,
                    after_next_use,
                    &w_x,
                    &s_x,
                    &w_f,
                    &s_f,
                );
            }
            // 检查当前块是否在包含Call的循环内
            let loop_analysis = self.env.get_loop_analysis();
            let in_loop_with_call = if let Some(loop_id) = loop_analysis.innermost_loop(block_id) {
                self.loop_contains_call(loop_id, loop_analysis)
            } else {
                false
            };

            // 如果当前指令是Call，或者在包含Call的循环内，使用保守的k值
            let (k_x, k_f) = if inst.is_pseudo_call_like() || in_loop_with_call {
                if self.debug_show && in_loop_with_call && !inst.is_pseudo_call_like() {
                    eprintln!(
                        "[Block {}] 在包含Call的循环内，使用Call-Aware限制: k_x={}, k_f={}",
                        block_id, self.k_call_x, self.k_call_f
                    );
                }
                (self.k_call_x, self.k_call_f)
            } else {
                (self.k_x, self.k_f)
            };

            // 对于Call指令，需要更激进的预溢出策略
            // Call会破坏所有caller-saved寄存器，且定义返回值
            // 因此需要在处理uses之前就降低工作集大小
            if inst.is_pseudo_call_like() {
                // 预先为Call的返回值预留空间
                // Call可能定义多个返回值，需要更激进地溢出
                let call_limit_x = k_x.saturating_sub(defs_x.len().max(1)); // 至少预留1个
                let call_limit_f = k_f.saturating_sub(defs_f.len().max(1));

                // 在处理uses之前就限制工作集大小
                let pre_spills_x =
                    self.apply_limit(&mut w_x, &mut s_x, before_next_use, call_limit_x);
                let pre_spills_f =
                    self.apply_limit(&mut w_f, &mut s_f, before_next_use, call_limit_f);

                if self.debug_show && !pre_spills_x.is_empty() {
                    self.generate_state_change_comment(
                        block_id,
                        i,
                        "Pre-spill X for Call",
                        &pre_spills_x,
                        &format!("Call预溢出，限制={}", call_limit_x),
                    );
                }
                if self.debug_show && !pre_spills_f.is_empty() {
                    self.generate_state_change_comment(
                        block_id,
                        i,
                        "Pre-spill F for Call",
                        &pre_spills_f,
                        &format!("Call预溢出，限制={}", call_limit_f),
                    );
                }

                self.generate_apply_min_spills(block_id, &pre_spills_x, i);
                self.generate_apply_min_spills(block_id, &pre_spills_f, i);
            }

            // XREGS 处理 ----------------------------------------------
            // 步骤 A: 处理 uses
            // 1. 计算需重载的变量
            let need_reload_x: BTreeSet<Reg> = uses_x
                .iter()
                .filter(|r| !w_x.contains(r))
                .cloned()
                .collect();

            // 分离可以reload的和不能reload的
            let mut reload_x = BTreeSet::new();
            let mut missing_x = BTreeSet::new();
            for reg in need_reload_x {
                if self.has_stack_copy(reg) {
                    reload_x.insert(reg);
                } else {
                    missing_x.insert(reg);
                    eprintln!(
                        "⚠️ [SPILL] 严重错误: 寄存器 {} 需要但没有栈副本，这违反了MIN算法假设",
                        reg
                    );
                }
            }

            // 2. 将可以reload的加入W/S
            for &reg in &reload_x {
                w_x.insert(reg);
                s_x.insert(reg);
            }

            // === 活跃区间切分: 每次 reload 装入全新vreg ===
            let mut reload_into_x: BTreeMap<Reg, Reg> = BTreeMap::new();
            for &reg in &reload_x {
                let fresh = self.alloc_fresh_like(reg);
                active_rename.insert(reg, fresh);
                reload_into_x.insert(reg, fresh);
            }
            // 重写本指令对已切分值的 uses (新名生效期间所有使用都走新名)
            for u in &uses_x {
                if let Some(&fresh) = active_rename.get(u) {
                    if defs_x.contains(u) {
                        eprintln!(
                            "⚠️ [SPILL] 指令同时use/def被切分的寄存器 {}, 跳过重命名(危险)",
                            u
                        );
                    } else {
                        self.renames
                            .entry((block_id, i))
                            .or_default()
                            .insert(*u, fresh);
                    }
                }
            }

            // 3. 对于没有槽的寄存器，这是算法失败的标志
            // 不应该简单地加入W，因为这会破坏k限制
            // 正确的做法是在更早的地方确保所有需要的值都有槽
            if !missing_x.is_empty() {
                eprintln!(
                    "⚠️ [SPILL] FATAL: {} 个寄存器需要但没有spill槽: {:?}",
                    missing_x.len(),
                    missing_x
                );
                // 暂时跳过这些寄存器，避免破坏k限制
                // TODO: 需要在更早的阶段解决这个问题
            }

            // 生成 Reload 操作的调试注释
            if self.debug_show && !reload_x.is_empty() {
                self.generate_state_change_comment(
                    block_id,
                    i,
                    "Reload X",
                    &reload_x,
                    "不在W中的uses，需要从栈加载",
                );
            }
            // 2. 把 uses 留在寄存器中所为此付出代价
            // ⚠️此时已经强制断言每一个操作数都在寄存器中
            let mut spills_x = self.apply_limit(&mut w_x, &mut s_x, before_next_use, k_x);

            // 生成 Spill 操作的调试注释（uses阶段）
            if self.debug_show && !spills_x.is_empty() {
                self.generate_state_change_comment(
                    block_id,
                    i,
                    "Spill X (uses)",
                    &spills_x,
                    &format!("超出k_x={}限制，按next-use距离选择溢出", k_x),
                );
            }

            // 步骤 B: 处理 defs
            // 3. 把 uses 留在寄存器中所为此付出代价
            let limit_for_defs = k_x.saturating_sub(defs_x.len());
            let spills_for_defs_x =
                self.apply_limit(&mut w_x, &mut s_x, after_next_use, limit_for_defs);

            // 生成 Spill 操作的调试注释（defs阶段）
            if self.debug_show && !spills_for_defs_x.is_empty() {
                self.generate_state_change_comment(
                    block_id,
                    i,
                    "Spill X (defs)",
                    &spills_for_defs_x,
                    &format!("为defs预留空间，限制={}", limit_for_defs),
                );
            }
            spills_x.extend(spills_for_defs_x);

            // 4. 将defs加入w_I
            // ⚠️顺序不能颠倒: 否则defs的下次使用距离可能很远，就把defs给逐出去，导致在inst前面插入Spill def的荒唐代码
            for &reg in &defs_x {
                w_x.insert(reg);
                // B5: 重定义使旧栈副本失效(块参数由每个前驱写入，是多次定义寄存器)
                // 否则后续逐出会因"在S中"跳过spill，reload到陈旧值
                s_x.remove(&reg);
                // 重定义后该值改用规范名，旧的切分名失效
                active_rename.remove(&reg);
            }

            // 生成 Defs 加入工作集的调试注释
            if self.debug_show && !defs_x.is_empty() {
                self.generate_state_change_comment(
                    block_id,
                    i,
                    "Add Defs X",
                    &defs_x,
                    "指令定义的寄存器加入工作集",
                );
            }

            // FREGS 处理 ----------------------------------------------
            // 步骤 A: 处理 uses
            // 1. 计算需重载的变量
            let need_reload_f: BTreeSet<Reg> = uses_f
                .iter()
                .filter(|r| !w_f.contains(r))
                .cloned()
                .collect();

            // 分离可以reload的和不能reload的
            let mut reload_f = BTreeSet::new();
            let mut missing_f = BTreeSet::new();
            for reg in need_reload_f {
                if self.has_stack_copy(reg) {
                    reload_f.insert(reg);
                } else {
                    missing_f.insert(reg);
                    eprintln!(
                        "⚠️ [SPILL] 严重错误: 浮点寄存器 {} 需要但没有栈副本，这违反了MIN算法假设",
                        reg
                    );
                }
            }

            // 2. 将可以reload的加入W/S
            for &reg in &reload_f {
                w_f.insert(reg);
                s_f.insert(reg);
            }

            // === 活跃区间切分: 每次 reload 装入全新vreg ===
            let mut reload_into_f: BTreeMap<Reg, Reg> = BTreeMap::new();
            for &reg in &reload_f {
                let fresh = self.alloc_fresh_like(reg);
                active_rename.insert(reg, fresh);
                reload_into_f.insert(reg, fresh);
            }
            // 重写本指令对已切分值的 uses
            for u in &uses_f {
                if let Some(&fresh) = active_rename.get(u) {
                    if defs_f.contains(u) {
                        eprintln!(
                            "⚠️ [SPILL] 指令同时use/def被切分的寄存器 {}, 跳过重命名(危险)",
                            u
                        );
                    } else {
                        self.renames
                            .entry((block_id, i))
                            .or_default()
                            .insert(*u, fresh);
                    }
                }
            }

            // 3. 对于没有槽的寄存器，这是算法失败的标志
            // 不应该简单地加入W，因为这会破坏k限制
            // 正确的做法是在更早的地方确保所有需要的值都有槽
            if !missing_f.is_empty() {
                eprintln!(
                    "⚠️ [SPILL] FATAL: {} 个浮点寄存器需要但没有spill槽: {:?}",
                    missing_f.len(),
                    missing_f
                );
                // 暂时跳过这些寄存器，避免破坏k限制
                // TODO: 需要在更早的阶段解决这个问题
            }

            // 生成 Reload 操作的调试注释
            // if self.debug_show && !reload_f.is_empty() {
            //     self.generate_state_change_comment(
            //         block_id,
            //         i,
            //         "Reload F",
            //         &reload_f,
            //         "不在W中的uses，需要从栈加载",
            //     );
            // }
            // 2. 把 uses 留在寄存器中所为此付出代价
            // ⚠️此时已经强制断言每一个操作数都在寄存器中
            let mut spills_f: BTreeSet<Reg> =
                self.apply_limit(&mut w_f, &mut s_f, before_next_use, k_f);

            // 生成 Spill 操作的调试注释（uses阶段）
            // if self.debug_show && !spills_f.is_empty() {
            //     self.generate_state_change_comment(
            //         block_id,
            //         i,
            //         "Spill F (uses)",
            //         &spills_f,
            //         &format!("超出k_f={}限制，按next-use距离选择溢出", k_f),
            //     );
            // }

            // 步骤 B: 处理 defs
            // 3. 先为defs腾出空间(在加入defs之前limit!)
            // ⚠️顺序不能颠倒(与X段一致): 若先加defs再limit，defs的下次使用距离可能很远，
            // 会把刚定义的值逐出去，在inst前面插入Spill def的荒唐代码(定义前store=垃圾值)，
            // 且W模型丢失活跃值，导致F压力超标(39_fp_params曾因此F压力=33>32)
            let limit_for_defs = k_f.saturating_sub(defs_f.len());
            let spills_for_defs_f =
                self.apply_limit(&mut w_f, &mut s_f, after_next_use, limit_for_defs);

            // 4. 将defs加入 w_f
            for &reg in &defs_f {
                w_f.insert(reg);
                // B5: 重定义使旧栈副本失效
                s_f.remove(&reg);
                active_rename.remove(&reg);
            }

            // 生成 Spill 操作的调试注释（defs阶段）
            // if self.debug_show && !spills_for_defs_f.is_empty() {
            //     self.generate_state_change_comment(
            //         block_id,
            //         i,
            //         "Spill F (defs)",
            //         &spills_for_defs_f,
            //         &format!("为defs预留空间，限制={}", limit_for_defs),
            //     );
            // }
            spills_f.extend(spills_for_defs_f);

            // // 生成后状态的调试注释
            // if self.debug_show {
            //     self.events.insert(AllocEvent::make_comment(
            //         format!(
            //             "└─ After: W_X={}, S_X={}, W_F={}, S_F={}",
            //             self.format_reg_set(&w_x),
            //             self.format_reg_set(&s_x),
            //             self.format_reg_set(&w_f),
            //             self.format_reg_set(&s_f)
            //         ),
            //         block_id,
            //         i,
            //     ));
            // }

            self.generate_apply_min_spills(block_id, &spills_x, i);
            self.generate_apply_min_spills(block_id, &spills_f, i);
            self.generate_apply_min_reload(block_id, &reload_x, i, &reload_into_x);
            self.generate_apply_min_reload(block_id, &reload_f, i, &reload_into_f);
        }

        // === 关键修复：使用 live_out 过滤工作集 ===
        // 问题：死亡的变量没有被及时清理，像"僵尸"一样污染后继块
        // 解决：只保留在块出口处真正活跃的变量
        let liveness_info: &LivenessInfo = self.env.get_liveness_info(block_id);
        let live_out = &liveness_info.live_out;

        // 过滤前记录调试信息
        // if self.debug_show && (!w_x.is_empty() || !w_f.is_empty()) {
        //     eprintln!(
        //         "[Exit] Block {} before: W_X={}, W_F={}",
        //         block_id,
        //         self.format_reg_set(&w_x),
        //         self.format_reg_set(&w_f)
        //     );
        // }

        // 分离 live_out 中的 X 和 F 寄存器
        let live_out_x: BTreeSet<Reg> = live_out.iter().filter(|r| r.is_xreg()).cloned().collect();
        let live_out_f: BTreeSet<Reg> = live_out.iter().filter(|r| r.is_freg()).cloned().collect();

        // === 块尾兜底：确保所有活跃出口值都有栈副本 ===
        // 后继块的 W_entry 可能不会保留这些值(被边界丢弃)，而边耦合代码
        // 不会为"被丢弃且无副本"的值补 spill，因此在此处兜底。
        // ⚠️ 必须插入到终结指令之前: insts.len() 位置在 j/branch 之后，是永不执行的死代码
        let spill_pos = self.env.get_block_data(block_id).find_terminator_pos();
        for &reg in &live_out_x {
            if w_x.contains(&reg) && !s_x.contains(&reg) {
                // 多次定义寄存器(块参数)的旧副本可能已失效，必须重新spill;
                // 单次定义寄存器若已有副本(首个spill必在定义块内,支配后续)，标记S即可
                if !self.has_stack_copy(reg) || self.multi_def_regs.contains(&reg) {
                    // 生成spill事件
                    self.generate_apply_min_spills(block_id, &BTreeSet::from([reg]), spill_pos);
                }
                s_x.insert(reg);
            }
        }
        for &reg in &live_out_f {
            if w_f.contains(&reg) && !s_f.contains(&reg) {
                if !self.has_stack_copy(reg) || self.multi_def_regs.contains(&reg) {
                    self.generate_apply_min_spills(block_id, &BTreeSet::from([reg]), spill_pos);
                }
                s_f.insert(reg);
            }
        }

        // 只保留在出口处仍然活跃的变量
        w_x.retain(|reg| live_out_x.contains(reg));
        s_x.retain(|reg| live_out_x.contains(reg)); // S 必须是 W 的子集

        w_f.retain(|reg| live_out_f.contains(reg));
        s_f.retain(|reg| live_out_f.contains(reg)); // S 必须是 W 的子集

        // === 块尾恢复move: 被切分的值若活到块尾，move回规范名 ===
        // 块边界上的 W/S 约定全部使用规范名(原名)，后继块/耦合代码依赖这一点
        for (&orig, &fresh) in active_rename.iter() {
            let still_in_w = if orig.is_xreg() {
                w_x.contains(&orig)
            } else {
                w_f.contains(&orig)
            };
            if still_in_w {
                self.restore_moves
                    .entry(block_id)
                    .or_default()
                    .push((orig, fresh));
            }
        }

        // 过滤后记录调试信息
        // if self.debug_show && (!w_x.is_empty() || !w_f.is_empty()) {
        //     eprintln!(
        //         "[Exit] Block {} after: W_X={}, W_F={}",
        //         block_id,
        //         self.format_reg_set(&w_x),
        //         self.format_reg_set(&w_f)
        //     );
        // }

        // 提交更改
        BlockExitState { w_x, s_x, w_f, s_f }
    }

    /// 执行: 为k付出代价！
    fn apply_limit(
        &mut self,
        w: &mut BTreeSet<Reg>,
        s: &mut BTreeSet<Reg>,
        next_use: &BTreeMap<Reg, NextUseDistance>,
        k: usize,
    ) -> BTreeSet<Reg> {
        // 1. 按照 next-use 距离排序，得到一个有序的淘汰候选列表
        let w_list = self.sort_by_next_use(w, next_use);
        // 2. 准备一个集合来存储需要生成的 spill 指令对应的寄存器
        let mut spills_to_generate: BTreeSet<Reg> = BTreeSet::new();
        // 3. 遍历所有需要被淘汰的变量
        for evict in w_list.iter().skip(k) {
            // - 变量不在 S 中 (没有副本)
            // - 下次使用距离为无限大
            if s.contains(evict) == false
                && next_use.get(evict).unwrap_or(&NextUseDistance::Infinite)
                    != &NextUseDistance::Infinite
            {
                spills_to_generate.insert(*evict);
            }
            w.remove(evict); // 因为这个Spill的作用是降低寄存器压力，因此要扔出w
            s.remove(evict); // 因为 S ⊆ W 因此也要扔出 S
        }
        spills_to_generate
    }
}

// ===================================================================
// 耦合代码
// ===================================================================

impl<'a, 'b> Spiller<'a, 'b> {
    /// Part 2： 部分插入coupling code -- 只有被访问过的才插入
    fn partial_insert_coupling(
        &mut self,
        block_id: VirtBlockId,
        w_entry_x: &BTreeSet<Reg>,
        s_entry_x: &BTreeSet<Reg>,
        w_entry_f: &BTreeSet<Reg>,
        s_entry_f: &BTreeSet<Reg>,
    ) {
        if self.visited.contains(&block_id) {
            panic!("严重错误，居然重复处理了自身{}", block_id);
        }
        let predecessors: Vec<_> = self.env.vfunc.cfg.predecessors(block_id).collect();
        // 只有已经被处理过的前驱才可以插入coupling code
        for pred_id in predecessors {
            if !self.visited.contains(&pred_id) {
                continue;
            }
            self.insert_coupling_code(
                pred_id, block_id, w_entry_x, s_entry_x, w_entry_f, s_entry_f, false,
            );
        }
        // 标记自身被visited
        self.visited.insert(block_id);
    }

    // Part 5: 后处理插入块 -- 搜索自己的后驱是否有循环头
    // 理念: 所有后继仅因为自身状态不同而去前驱插入，应该由后继负责插入
    fn after_handle_coupling(&mut self, block_id: VirtBlockId) {
        let successors: Vec<_> = self.env.vfunc.cfg.successors(block_id).collect();
        for succ_id in successors {
            let loop_analysis: &AsmLoopAnalysis = self.env.get_loop_analysis();
            if !loop_analysis.is_back_edge(block_id, succ_id) {
                // 不是循环回边，而是pre-header, 选择继续
                continue;
            }

            assert!(
                self.visited.contains(&succ_id),
                "不可能回边的循环头反而是后处理的"
            );
            // 如果后继块是循环头， 且自身是回边， 就后处理生成coupling code
            if let Some(_) = loop_analysis.is_loop_header(succ_id) {
                // 使用缓存的循环头入口状态，确保一致性
                if let Some(cached_state) = self.loop_header_states.get(&succ_id).cloned() {
                    // 为循环头插入coupling code
                    self.insert_coupling_code(
                        block_id,
                        succ_id,
                        &cached_state.w_x,
                        &cached_state.s_x,
                        &cached_state.w_f,
                        &cached_state.s_f,
                        true, // 标记为后处理
                    );
                } else {
                    // 如果没有缓存（理论上不应该发生），警告并使用重新计算的状态
                    eprintln!("⚠️ [SPILL] 警告: 循环头 {} 没有缓存状态，重新计算", succ_id);
                    let (header_w_entry_x, header_w_entry_f) = self.initialize_w_entry(succ_id);
                    let (header_s_entry_x, header_s_entry_f) =
                        self.initialize_s_entry(succ_id, &header_w_entry_x, &header_w_entry_f);

                    // 为循环头插入coupling code
                    self.insert_coupling_code(
                        block_id,
                        succ_id,
                        &header_w_entry_x,
                        &header_s_entry_x,
                        &header_w_entry_f,
                        &header_s_entry_f,
                        true, // 标记为后处理
                    );
                }
            }
        }
    }

    /// 仅为单条边生成耦合代码
    fn insert_coupling_code(
        &mut self,
        pred_id: VirtBlockId,
        succ_id: VirtBlockId,
        w_entry_x: &BTreeSet<Reg>,
        s_entry_x: &BTreeSet<Reg>,
        w_entry_f: &BTreeSet<Reg>,
        s_entry_f: &BTreeSet<Reg>,
        is_after_handle: bool, // 是否是后处理
    ) {
        let pred_state = self.block_states.get(&pred_id).expect("前驱状态未初始化");

        // 前驱块末尾的reload指令
        // 需要reload的寄存器必须已有栈副本(本轮已生成spill事件或持久槽)
        let need_reload_x: Vec<_> = w_entry_x
            .difference(&pred_state.w_x)
            .filter(|r| self.has_stack_copy(**r))
            .cloned()
            .collect();
        let need_reload_f: Vec<_> = w_entry_f
            .difference(&pred_state.w_f)
            .filter(|r| self.has_stack_copy(**r))
            .cloned()
            .collect();

        // 不变量校验：W_entry 中需要 reload 的寄存器必须已有栈副本
        // (块尾兜底保证了所有活跃出口值都有副本，此处不应触发)
        for r in w_entry_x
            .difference(&pred_state.w_x)
            .chain(w_entry_f.difference(&pred_state.w_f))
        {
            if !self.has_stack_copy(*r) {
                eprintln!(
                    "⚠️ [SPILL] 不变量违规: {} 在边 {}->{} 上需要reload但无栈副本，该值将丢失",
                    r, pred_id, succ_id
                );
            }
        }

        //前驱块末尾的spill指令
        let need_spill_x: Vec<_> = s_entry_x
            .iter()
            .filter(|r| !pred_state.s_x.contains(r)) // difference
            .filter(|r| pred_state.w_x.contains(r)) // intersection
            .cloned()
            .collect();

        // 对于浮点寄存器 f，逻辑相同
        let need_spill_f: Vec<_> = s_entry_f
            .iter()
            .filter(|r| !pred_state.s_f.contains(r))
            .filter(|r| pred_state.w_f.contains(r))
            .cloned()
            .collect();

        // 耦合spill同样会产生栈副本，记录之
        self.spilled_regs
            .extend(need_spill_x.iter().chain(need_spill_f.iter()).cloned());

        let mut coupling_insts: BTreeSet<AllocEvent> = BTreeSet::new();
        // 生成 spill 指令 - 使用 chain 和 fold 的函数式风格
        coupling_insts =
            need_spill_x
                .into_iter()
                .chain(need_spill_f)
                .fold(coupling_insts, |mut insts, reg| {
                    if is_after_handle {
                        insts.insert(AllocEvent::SpillEvent {
                            reg,
                            kind: AllocKind::CouplingLoop {
                                cur_bb: succ_id,
                                insert_bb: pred_id,
                            },
                            // 是循环头作为后继，往pred_id中插入
                        });
                    } else {
                        insts.insert(AllocEvent::SpillEvent {
                            reg,
                            kind: AllocKind::CouplingBasic {
                                cur_bb: succ_id,
                                insert_bb: pred_id,
                            },
                        });
                    }
                    insts
                });
        coupling_insts = need_reload_x.into_iter().chain(need_reload_f).fold(
            coupling_insts,
            |mut insts, reg| {
                if is_after_handle {
                    insts.insert(AllocEvent::ReloadEvent {
                        reg,
                        into: None, // 耦合reload装回规范名，块边界命名约定不变
                        kind: AllocKind::CouplingLoop {
                            cur_bb: succ_id,
                            insert_bb: pred_id,
                        },
                    });
                } else {
                    insts.insert(AllocEvent::ReloadEvent {
                        reg,
                        into: None,
                        kind: AllocKind::CouplingBasic {
                            cur_bb: succ_id,
                            insert_bb: pred_id,
                        },
                    });
                }
                insts
            },
        );
        self.events.extend(coupling_insts.into_iter());
    }
}
// ===================================================================
// 事件系统
// ===================================================================
impl<'a, 'b> Spiller<'a, 'b> {
    /// 生成spill事件
    fn generate_apply_min_spills(
        &mut self,
        block_id: VirtBlockId,
        spills: &BTreeSet<Reg>,
        pos: usize,
    ) {
        for &reg in spills {
            self.spilled_regs.insert(reg);
            self.events.insert(AllocEvent::SpillEvent {
                reg,
                kind: AllocKind::ApplyMin { bb: block_id, pos },
            });
        }
    }
    /// 生成reload事件 (into_map: 原名 -> 切分后的新名)
    fn generate_apply_min_reload(
        &mut self,
        block_id: VirtBlockId,
        reload: &BTreeSet<Reg>,
        pos: usize,
        into_map: &BTreeMap<Reg, Reg>,
    ) {
        for &reg in reload {
            self.events.insert(AllocEvent::ReloadEvent {
                reg,
                into: into_map.get(&reg).copied(),
                kind: AllocKind::ApplyMin { bb: block_id, pos },
            });
        }
    }

    fn generate_debug_comment(
        &mut self,
        block_id: VirtBlockId,
        pos: usize,
        w_x: &BTreeSet<Reg>,
        s_x: &BTreeSet<Reg>,
        w_f: &BTreeSet<Reg>,
        s_f: &BTreeSet<Reg>,
    ) {
        // self.events.extend(vec![
        //     AllocEvent::make_comment(show_btree_set("W_X".to_string(), w_x), block_id, pos),
        //     AllocEvent::make_comment(show_btree_set("S_X".to_string(), s_x), block_id, pos),
        //     AllocEvent::make_comment(show_btree_set("W_F".to_string(), w_f), block_id, pos),
        //     AllocEvent::make_comment(show_btree_set("S_F".to_string(), s_f), block_id, pos),
        // ]);
    }

    /// 生成指令级的详细调试注释
    fn generate_inst_debug_comment(
        &mut self,
        block_id: VirtBlockId,
        inst_idx: usize,
        inst: &MInst,
        before_next_use: &BTreeMap<Reg, NextUseDistance>,
        after_next_use: &BTreeMap<Reg, NextUseDistance>,
        w_x: &BTreeSet<Reg>,
        s_x: &BTreeSet<Reg>,
        w_f: &BTreeSet<Reg>,
        s_f: &BTreeSet<Reg>,
    ) {
        // let mut comments = Vec::new();

        // // 生成分隔线
        // comments.push(AllocEvent::make_comment(
        //     format!(
        //         "════════════════ Inst[{}]: {} ════════════════",
        //         inst_idx, inst
        //     ),
        //     block_id,
        //     inst_idx,
        // ));

        // // 显示 before_next_use
        // comments.push(AllocEvent::make_comment(
        //     self.format_next_use_map("Before NextUse", before_next_use),
        //     block_id,
        //     inst_idx,
        // ));

        // // 显示 after_next_use
        // comments.push(AllocEvent::make_comment(
        //     self.format_next_use_map("After NextUse", after_next_use),
        //     block_id,
        //     inst_idx,
        // ));

        // // 显示活跃变量（从 before_next_use 推导）
        // let live_vars = self.extract_live_vars(before_next_use);
        // comments.push(AllocEvent::make_comment(
        //     self.format_live_vars(&live_vars),
        //     block_id,
        //     inst_idx,
        // ));

        // // 显示工作集和栈集
        // comments.push(AllocEvent::make_comment(
        //     format!(
        //         "┌─ W_X: {} ──── S_X: {}",
        //         self.format_reg_set(w_x),
        //         self.format_reg_set(s_x)
        //     ),
        //     block_id,
        //     inst_idx,
        // ));

        // comments.push(AllocEvent::make_comment(
        //     format!(
        //         "└─ W_F: {} ──── S_F: {}",
        //         self.format_reg_set(w_f),
        //         self.format_reg_set(s_f)
        //     ),
        //     block_id,
        //     inst_idx,
        // ));

        // self.events.extend(comments);
    }

    /// 格式化 NextUse 映射
    fn format_next_use_map(
        &self,
        label: &str,
        next_use: &BTreeMap<Reg, NextUseDistance>,
    ) -> String {
        if next_use.is_empty() {
            return format!("{}: ∅", label);
        }

        let mut entries: Vec<_> = next_use.iter().collect();
        entries.sort_by_key(|(_, dist)| match dist {
            NextUseDistance::Immediate => 0,
            NextUseDistance::Distance(d) => *d as usize,
            NextUseDistance::Infinite => usize::MAX,
        });

        let formatted: Vec<String> = entries
            .iter()
            .map(|(reg, dist)| match dist {
                NextUseDistance::Immediate => format!("{}: 0", reg),
                NextUseDistance::Distance(d) => format!("{}: {}", reg, d),
                NextUseDistance::Infinite => format!("{}: ∞", reg),
            })
            .collect();

        format!("{}: [{}]", label, formatted.join(", "))
    }

    /// 从 NextUse 信息中提取活跃变量
    fn extract_live_vars(&self, next_use: &BTreeMap<Reg, NextUseDistance>) -> BTreeSet<Reg> {
        next_use
            .iter()
            .filter(|(_, dist)| !matches!(dist, NextUseDistance::Infinite))
            .map(|(reg, _)| *reg)
            .collect()
    }

    /// 格式化活跃变量集合
    fn format_live_vars(&self, live_vars: &BTreeSet<Reg>) -> String {
        if live_vars.is_empty() {
            return "Live Vars: ∅".to_string();
        }

        let x_regs: Vec<String> = live_vars
            .iter()
            .filter(|r| r.is_xreg())
            .map(|r| r.to_string())
            .collect();

        let f_regs: Vec<String> = live_vars
            .iter()
            .filter(|r| r.is_freg())
            .map(|r| r.to_string())
            .collect();

        let mut parts = Vec::new();
        if !x_regs.is_empty() {
            parts.push(format!("X[{}]", x_regs.join(", ")));
        }
        if !f_regs.is_empty() {
            parts.push(format!("F[{}]", f_regs.join(", ")));
        }

        format!("Live Vars: {}", parts.join(" "))
    }

    /// 格式化寄存器集合（紧凑格式）
    fn format_reg_set(&self, regs: &BTreeSet<Reg>) -> String {
        if regs.is_empty() {
            return "∅".to_string();
        }

        let reg_strs: Vec<String> = regs.iter().map(|r| r.to_string()).collect();
        format!("{{{}}}", reg_strs.join(", "))
    }

    /// 生成状态变化的调试注释
    fn generate_state_change_comment(
        &mut self,
        block_id: VirtBlockId,
        inst_idx: usize,
        action: &str,
        regs: &BTreeSet<Reg>,
        reason: &str,
    ) {
        // if regs.is_empty() {
        //     return;
        // }

        // let reg_list = self.format_reg_set(regs);
        // let comment = format!("  ➜ {}: {} ({})", action, reg_list, reason);
        // self.events
        //     .insert(AllocEvent::make_comment(comment, block_id, inst_idx));
    }

    /// 应用所有更改
    fn apply_all_changes(&mut self) {
        let (spills_es, others): (BTreeSet<AllocEvent>, BTreeSet<AllocEvent>) =
            self.events.iter().cloned().partition(|e| e.is_spill());
        let (reload_es, others): (BTreeSet<AllocEvent>, BTreeSet<AllocEvent>) =
            others.into_iter().partition(|e| e.is_reload());
        let mut spills_min_map: BTreeMap<VirtBlockId, BTreeMap<usize, Vec<MInst>>> =
            BTreeMap::new();
        let mut reload_min_map: BTreeMap<VirtBlockId, BTreeMap<usize, Vec<MInst>>> =
            BTreeMap::new();
        let mut other_map: BTreeMap<VirtBlockId, BTreeMap<usize, Vec<MInst>>> = BTreeMap::new();
        let mut spills_couple_map: BTreeMap<VirtBlockId, Vec<MInst>> = BTreeMap::new();
        let mut reload_couple_map: BTreeMap<VirtBlockId, Vec<MInst>> = BTreeMap::new();
        for spill in spills_es.into_iter() {
            let block_id = spill.get_insert_block();
            let pos = spill.get_insert_pos();
            let insts = spill.build_insts(self.env);
            if spill.is_couple() {
                spills_couple_map.entry(block_id).or_default().extend(insts);
            } else {
                let pos = pos.expect("MIN APPLY 必定有 pos");
                spills_min_map
                    .entry(block_id)
                    .or_default()
                    .entry(pos)
                    .or_default()
                    .extend(insts);
            };
        }
        for reload in reload_es.into_iter() {
            let block_id = reload.get_insert_block();
            let pos = reload.get_insert_pos();
            let insts = reload.build_insts(self.env);
            if reload.is_couple() {
                reload_couple_map.entry(block_id).or_default().extend(insts);
            } else {
                let pos = pos.expect("MIN APPLY 必定有 pos");
                reload_min_map
                    .entry(block_id)
                    .or_default()
                    .entry(pos)
                    .or_default()
                    .extend(insts);
            };
        }
        for other in others.into_iter() {
            let block_id = other.get_insert_block();
            let pos = other.get_insert_pos();
            let insts = other.build_insts(self.env);
            if other.is_comment() {
                let pos = pos.expect("COMMENT 必定有 pos");
                other_map
                    .entry(block_id)
                    .or_default()
                    .entry(pos)
                    .or_default()
                    .extend(insts);
            }
        }
        let rpo_order = self.env.vfunc.cfg.block_order().to_vec();
        let renames = std::mem::take(&mut self.renames);
        let mut restore_moves = std::mem::take(&mut self.restore_moves);
        for &block_id in &rpo_order {
            let couple_spills = spills_couple_map.remove(&block_id).unwrap_or_default();
            let couple_reload = reload_couple_map.remove(&block_id).unwrap_or_default();
            let min_spills = spills_min_map.remove(&block_id).unwrap_or_default();
            let min_reload = reload_min_map.remove(&block_id).unwrap_or_default();
            let others = other_map.remove(&block_id).unwrap_or_default();
            let moves = restore_moves.remove(&block_id).unwrap_or_default();
            self.apply_block_changes(
                block_id,
                couple_spills,
                couple_reload,
                min_spills,
                min_reload,
                others,
                &renames,
                moves,
            );
        }
    }

    /// 应用更改 -- 从中心化的Spill收集中提取
    #[allow(clippy::too_many_arguments)]
    fn apply_block_changes(
        &mut self,
        block_id: VirtBlockId,
        couple_spills: Vec<MInst>,
        couple_reload: Vec<MInst>,
        mut min_spills: BTreeMap<usize, Vec<MInst>>,
        mut min_reload: BTreeMap<usize, Vec<MInst>>,
        mut others: BTreeMap<usize, Vec<MInst>>,
        renames: &BTreeMap<(VirtBlockId, usize), BTreeMap<Reg, Reg>>,
        restore_moves: Vec<(Reg, Reg)>,
    ) {
        /// 操作数重命名器: 仅映射切分表中的寄存器
        struct UseRenamer<'m>(&'m BTreeMap<Reg, Reg>);
        impl RegMapper for UseRenamer<'_> {
            fn map_reg(&mut self, reg: Reg) -> Reg {
                self.0.get(&reg).copied().unwrap_or(reg)
            }
        }

        // 第一部分: 来自APPLY MIN的插入
        let block_data = self.env.get_block_data_mut(block_id);
        let original_insts = std::mem::take(&mut block_data.insts);
        let term_pos = original_insts
            .iter()
            .position(|inst| inst.is_terminator())
            .unwrap_or(original_insts.len());
        let mut new_insts = Vec::new();
        for i in 0..=original_insts.len() {
            if let Some(other) = others.remove(&i) {
                new_insts.extend(other);
            }
            if let Some(spills) = min_spills.remove(&i) {
                new_insts.extend(spills);
            };
            if let Some(reload) = min_reload.remove(&i) {
                new_insts.extend(reload);
            };
            // 块尾恢复move: 终结指令之前，把切分出的新名move回规范名
            if i == term_pos {
                for &(dst, src) in &restore_moves {
                    let mv = if dst.is_xreg() {
                        MInst::Mv {
                            rd: dst.try_into().unwrap(),
                            rs: src.try_into().unwrap(),
                        }
                    } else {
                        MInst::FmvD {
                            fd: dst.try_into().unwrap(),
                            fs: src.try_into().unwrap(),
                        }
                    };
                    new_insts.push(mv);
                }
            }
            if i < original_insts.len() {
                let mut inst = original_insts[i].clone();
                // 应用活跃区间切分的操作数重命名
                if let Some(rename_map) = renames.get(&(block_id, i)) {
                    inst.map_regs(&mut UseRenamer(rename_map));
                }
                new_insts.push(inst);
            }
        }
        block_data.insts = new_insts;
        // 第二部分: 来自COUPLE的耦合代码
        // 不能复用循环，要重新查找
        block_data.extend_insts_before_first_term(
            couple_spills.into_iter().chain(couple_reload.into_iter()),
        );
    }
}

// ===================================================================
// 辅助方法
// ==================================================================p
impl<'a, 'b> Spiller<'a, 'b> {
    /// 判断寄存器在当前生成进度下是否已有(或将有)栈上副本:
    /// 1. 本轮已为其生成过 Spill 事件 (apply 阶段必然分配槽位并落地 store)
    /// 2. 已有持久化槽位 (如 IncomingArg 栈传参)
    ///
    /// 由于事件按 RPO+指令序生成，某寄存器的首个 Spill 事件必然位于其
    /// 定义块内(逐出点或块尾兜底)，支配其后所有活跃点，因此该判断是可靠的
    fn has_stack_copy(&self, reg: Reg) -> bool {
        self.spilled_regs.contains(&reg) || self.env.check_has_persistent_spilled(reg)
    }

    /// 分配一个与 like 同类型(X/F)的全新虚拟寄存器, 用于 reload 时切分活跃区间
    fn alloc_fresh_like(&mut self, like: Reg) -> Reg {
        if like.is_xreg() {
            let id = self.next_vx;
            self.next_vx += 1;
            Reg::VX(VXId::new(id))
        } else {
            let id = self.next_vf;
            self.next_vf += 1;
            Reg::VF(VFId::new(id))
        }
    }

    /// 根据 next-use 距离排序并取前 n 个
    fn sort_and_take(
        &self,
        regs: &BTreeSet<Reg>,
        next_use: &BTreeMap<Reg, NextUseDistance>,
        n: usize,
    ) -> BTreeSet<Reg> {
        let mut sorted: Vec<_> = regs.iter().cloned().collect();
        sorted.sort_by_key(|r| {
            next_use
                .get(r)
                .cloned()
                .unwrap_or(NextUseDistance::Infinite)
        });
        sorted.into_iter().take(n).collect()
    }

    /// 按 next-use 距离排序
    fn sort_by_next_use(
        &self,
        w: &BTreeSet<Reg>,
        next_use: &BTreeMap<Reg, NextUseDistance>,
    ) -> Vec<Reg> {
        // 2. 非protected变量按next-use距离排序
        let mut w_list: Vec<_> = w.iter().cloned().collect();
        w_list.sort_by_key(|r| {
            next_use
                .get(r)
                .cloned()
                .unwrap_or(NextUseDistance::Infinite)
        });
        w_list
    }

    /// 构建每条指令处的 next-use 信息
    /// 返回每个指令位置处的next-use信息（包括执行前和执行后的状态）
    fn build_inst_next_use(
        &self,
        block: &VirtBlockData,
        block_next_use: &NextUseInfo,
    ) -> (
        Vec<BTreeMap<Reg, NextUseDistance>>,
        Vec<BTreeMap<Reg, NextUseDistance>>,
    ) {
        let mut before_inst_next_uses = Vec::with_capacity(block.insts.len());
        let mut after_inst_next_uses = Vec::with_capacity(block.insts.len());

        // 从块的出口状态开始逆向推导
        let mut current_next_use = block_next_use.exit_next_use.clone();

        for inst in block.insts.iter().rev() {
            // 1. 当前状态就是指令执行后的状态
            let next_use_after_inst = current_next_use.clone();

            // 2. 基于当前状态，计算指令执行前的状态
            let mut next_use_before_inst = current_next_use; // a. 直接移动所有权

            // b. 所有距离增加1 (除了伪指令)
            if !inst.is_comment() && !inst.is_unconditional_jump() {
                for dist in next_use_before_inst.values_mut() {
                    *dist = dist.increment();
                }
            }

            // c. 应用指令的use/def效果
            let (uses, defs) = inst.get_inst_use_def();
            for def in defs {
                // 在这条指令之前，def的变量是不存在的，所以next-use信息无效
                next_use_before_inst.remove(&def);
            }
            for use_reg in uses {
                // 在这条指令之前，use的变量即将被使用
                next_use_before_inst.insert(use_reg, NextUseDistance::Immediate);
            }

            // 3. 存储计算出的 before 和 after 状态
            before_inst_next_uses.push(next_use_before_inst.clone());
            after_inst_next_uses.push(next_use_after_inst);

            // 4. 更新当前状态，为下一条指令(前一条)做准备
            current_next_use = next_use_before_inst;
        }

        // 5. 因为是逆向收集的，需要反转回来
        before_inst_next_uses.reverse();
        after_inst_next_uses.reverse();

        (before_inst_next_uses, after_inst_next_uses)
    }

    /// 消除无限使用距离的reg
    fn eliminate_infinite(
        &self,
        regs: &mut BTreeSet<Reg>,
        next_use: &BTreeMap<Reg, NextUseDistance>,
    ) {
        regs.retain(|r| {
            next_use
                .get(r)
                .cloned()
                .unwrap_or(NextUseDistance::Infinite)
                != NextUseDistance::Infinite
        });
    }
}

pub fn show_btree_set(name: String, reg_sets: &BTreeSet<Reg>) -> String {
    let regs: Vec<String> = reg_sets.iter().map(|r| format!("{}", r)).collect();
    format!("{name}: {{{}}}", regs.join(", "))
}

#[derive(Debug, Copy, Clone, Ord, PartialOrd, Eq, PartialEq, Hash)]
enum AllocKind {
    ApplyMin {
        bb: VirtBlockId,
        pos: usize,
    },
    CouplingLoop {
        cur_bb: VirtBlockId,
        insert_bb: VirtBlockId,
    },
    CouplingBasic {
        cur_bb: VirtBlockId,
        insert_bb: VirtBlockId,
    },
    Comment {
        bb: VirtBlockId,
        pos: usize,
    },
}

impl AllocKind {
    pub fn get_insert_block(&self) -> VirtBlockId {
        match self {
            AllocKind::ApplyMin { bb: block_id, .. } => *block_id,
            AllocKind::CouplingLoop { insert_bb: to, .. } => *to,
            AllocKind::CouplingBasic { insert_bb: to, .. } => *to,
            AllocKind::Comment { bb: block_id, .. } => *block_id,
        }
    }

    pub fn is_couple(&self) -> bool {
        matches!(
            self,
            AllocKind::CouplingLoop { .. } | AllocKind::CouplingBasic { .. }
        )
    }

    pub fn get_insert_pos(&self) -> Option<usize> {
        match self {
            AllocKind::ApplyMin { pos, .. } => Some(*pos),
            AllocKind::Comment { pos, .. } => Some(*pos),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Ord, PartialOrd, Eq, PartialEq, Hash)]
enum AllocEvent {
    SpillEvent {
        reg: Reg,
        kind: AllocKind,
    },
    ReloadEvent {
        /// 原名: 用于查找/分配栈槽
        reg: Reg,
        /// 装入的目标寄存器: Some(新名)用于活跃区间切分; None表示装回原名(耦合代码)
        into: Option<Reg>,
        kind: AllocKind,
    },
    Comment {
        label: String,
        kind: AllocKind,
    },
}

impl AllocEvent {
    pub fn make_comment(label: String, bb: VirtBlockId, pos: usize) -> Self {
        Self::Comment {
            label,
            kind: AllocKind::Comment { bb, pos },
        }
    }
    pub fn is_spill(&self) -> bool {
        matches!(self, AllocEvent::SpillEvent { .. })
    }

    #[allow(dead_code)]
    pub fn is_reload(&self) -> bool {
        matches!(self, AllocEvent::ReloadEvent { .. })
    }

    pub fn is_comment(&self) -> bool {
        matches!(self, AllocEvent::Comment { .. })
    }

    pub fn is_couple(&self) -> bool {
        self.get_kind().is_couple()
    }

    pub fn get_reg(&self) -> Option<Reg> {
        match self {
            AllocEvent::SpillEvent { reg, .. } => Some(*reg),
            AllocEvent::ReloadEvent { reg, .. } => Some(*reg),
            _ => None,
        }
    }

    pub fn get_kind(&self) -> AllocKind {
        match self {
            AllocEvent::SpillEvent { kind, .. } => *kind,
            AllocEvent::ReloadEvent { kind, .. } => *kind,
            AllocEvent::Comment { kind, .. } => *kind,
        }
    }

    pub fn get_insert_pos(&self) -> Option<usize> {
        self.get_kind().get_insert_pos()
    }

    pub fn get_insert_block(&self) -> VirtBlockId {
        self.get_kind().get_insert_block()
    }

    pub fn build_insts(&self, env: &mut RegAllocEnv) -> Vec<MInst> {
        let mut insts = Vec::new();
        if let Some(reg) = self.get_reg() {
            let (slot, kind, is_spilled) = env.ensure_spill_slot_check(reg);
            let alloc_kind = self.get_kind();

            if self.is_spill() {
                if env.debug_comments {
                    insts.push(match alloc_kind {
                        AllocKind::ApplyMin { bb: block_id, pos } => MInst::Comment {
                            label: format!(
                                "SPILL-APPLY-MIN (bb:{block_id}:{pos}) spill {reg} -> slot#{slot}-{kind}"
                            ),
                        },
                        AllocKind::CouplingLoop { cur_bb, insert_bb } => MInst::Comment {
                            label: format!(
                                "SPILL-COUPLE-LOOP (cur_bb:{cur_bb},insert_bb:{insert_bb}) spill {reg} -> slot#{slot}-{kind}"
                            ),
                        },
                        AllocKind::CouplingBasic { cur_bb, insert_bb } => MInst::Comment {
                            label: format!(
                                "SPILL-COUPLE-BASIC (cur_bb:{cur_bb},insert_bb:{insert_bb}) spill {reg} -> slot#{slot}-{kind}"
                            ),
                        },
                        _ => panic!("不支持的Spill Kind"),
                    });
                }
                // 所有spill事件都必须落地为store:
                // SSA下同值多次store幂等; 若只保留首个，剩下的那个store
                // 不一定支配所有reload点，会导致部分路径reload到垃圾值
                if is_spilled && env.debug_comments {
                    eprintln!(
                        "[INFO] {}: Redundant spill store {} -> slot#{}-{} (保留以保证支配性)",
                        env.vfunc.func_name, reg, slot, kind
                    );
                }
                insts.push(MInst::Spill { reg, slot, kind });
            } else {
                if env.debug_comments {
                    insts.push(match alloc_kind {
                    AllocKind::ApplyMin { bb: block_id, pos } => MInst::Comment {
                        label: format!(
                            "RELOAD-APPLY-MIN (bb:{block_id}:{pos}) reload slot#{slot}-{kind} -> {reg}"
                        ),
                    },
                    AllocKind::CouplingLoop { cur_bb, insert_bb } => MInst::Comment {
                        label: format!(
                            "RELOAD-COUPLE-LOOP (cur_bb:{cur_bb},insert_bb:{insert_bb}) reload slot#{slot}-{kind} -> {reg}"
                        ),
                    },
                    AllocKind::CouplingBasic { cur_bb, insert_bb } => MInst::Comment {
                        label: format!(
                            "RELOAD-COUPLE-BASIC (cur_bb:{cur_bb},insert_bb:{insert_bb}) reload slot#{slot}-{kind} -> {reg}"
                        ),
                    },
                    _ => panic!("不支持的Alloc Kind"),
                });
                }

                // 活跃区间切分: reload 装入新名 (None则装回原名)
                let dst = match self {
                    AllocEvent::ReloadEvent {
                        into: Some(fresh), ..
                    } => *fresh,
                    _ => reg,
                };
                if !is_spilled {
                    eprintln!(
                        "⚠️ [ERROR] {}: Reload without spill {} <- slot#{}-{}",
                        env.vfunc.func_name, reg, slot, kind
                    );
                    insts.push(MInst::Reload {
                        reg: dst,
                        slot: SlotId::invalid(),
                        kind,
                    });
                } else {
                    insts.push(MInst::Reload { reg: dst, slot, kind });
                }
            }
        } else {
            match self {
                AllocEvent::Comment { label, .. } => insts.push(MInst::Comment {
                    label: label.clone(),
                }),
                _ => panic!("不支持的类型"),
            }
        }

        insts
    }
}
