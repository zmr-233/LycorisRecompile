//! 包含图着色分配器中与寄存器合并 (Coalescing) 相关的逻辑。

use super::{Allocator, LiveReg, Move};
use crate::compiler_log;
use std::collections::HashSet;

impl<'a> Allocator<'a> {
    /// 处理 `worklist_moves` 中的一个移动指令，尝试进行合并。
    pub(super) fn coalesce(&mut self) {
        let stage = crate::pipeline::CompilerStage::VirtualAsmOpt;
        let mv = match self.worklist_moves.iter().next().copied() {
            Some(m) => m,
            None => return,
        };
        compiler_log!(trace, stage, "Coalesce: Trying move {:?}", mv);
        self.worklist_moves.remove(&mv);

        let u = self.get_alias(mv.dest);
        let v = self.get_alias(mv.src);
        compiler_log!(trace, stage, "    Aliases are u={:?}, v={:?}", u, v);

        // 约定：如果其中一个是预着色的，则让它成为 u
        let (u, v) = if self.is_precolored(v) {
            (v, u)
        } else {
            (u, v)
        };

        if u == v {
            compiler_log!(trace, stage, "    Result: Already coalesced.");
            self.coalesced_moves.insert(mv);
            self.add_to_worklist(u);
        } else if self.is_precolored(v) || self.graph.nodes[&u].adjacent.contains(&v) {
            compiler_log!(
                trace,
                stage,
                "    Result: Constrained (interfere or both precolored)."
            );
            self.constrained_moves.insert(mv);
            self.add_to_worklist(u);
            self.add_to_worklist(v);
        } else {
            // 关键修正：在尝试合并之前，必须确保两个节点都仍然是活跃的。
            // 一个节点可能已经被简化（移到了 select_stack 上），但与它相关的移动指令
            // 可能仍然存在于 worklist_moves 中。在这种情况下，合并是不可能的，
            // 并且该移动指令应被视为受约束的。
            let u_active = self.is_precolored(u) || self.is_active(u);
            // 在这个 else 块中 v 永远不会是预着色的，但为了代码的健壮性我们还是检查一下。
            let v_active = self.is_precolored(v) || self.is_active(v);

               if !u_active || !v_active {
                compiler_log!(
                    trace,
                    stage,
                    "    Result: Constrained (one node already simplified). u_active={}, v_active={}",
                    u_active,
                    v_active
                );
                self.constrained_moves.insert(mv);
                // 注意：这里我们不调用 add_to_worklist，因为不活跃的节点不应该被重新添加。
                // 修正：虽然不应该为不活跃的节点调用，但我们必须为仍然活跃的节点（u）
                // 重新评估其状态，因为它可能刚刚从移动相关变为非移动相关。
                if u_active {
                    self.add_to_worklist(u);
                }
                if v_active {
                    self.add_to_worklist(v);
                }
                return;
            }

            let can_coalesce = self.check_coalesce_heuristics(u, v);
            compiler_log!(
                trace,
                stage,
                "    Heuristics check result: {}",
                can_coalesce
            );
            if can_coalesce {
                compiler_log!(trace, stage, "    Result: OK to combine.");
                self.coalesced_moves.insert(mv);
                self.combine(u, v);
                self.add_to_worklist(u);
            } else {
                compiler_log!(
                    trace,
                    stage,
                    "    Result: Heuristics failed, adding to active_moves."
                );
                self.active_moves.insert(mv);
            }
        }
    }

    /// 检查两个节点是否可以合并。
    ///
    /// 它会根据节点是否预着色来选择合适的启发式策略。
    fn check_coalesce_heuristics(&self, u: LiveReg, v: LiveReg) -> bool {
        if self.is_precolored(u) {
            // George's Heuristic: 如果 u 是预着色的，检查 v 的所有邻居 t
            // 是否满足 ok(t, u)，即 t 要么不干扰 u，要么是低度的。
            self.graph.nodes[&v].adjacent.iter().all(|&t| self.ok(t, u))
        } else {
            // Briggs' Heuristic: 将 u 和 v 的邻居集合并，
            // 检查合并后新节点的“重要邻居”（度 >= K）数量是否小于 K。
            let k = self.get_k(u);
            let combined_adj: HashSet<_> = self.graph.nodes[&u]
                .adjacent
                .union(&self.graph.nodes[&v].adjacent)
                .copied()
                .collect();
            combined_adj
                .iter()
                .filter(|&&n| self.graph.nodes[&n].degree >= k)
                .count()
                < k
        }
    }

    /// George's Heuristic 的辅助函数。
    ///
    /// 检查 `ok(t, r)` 是否成立，其中 `r` 是预着色的。
    /// 条件是：t 的度小于 K，或者 t 本身是预着色的，或者 t 已经与 r 干扰。
    fn ok(&self, t: LiveReg, r: LiveReg) -> bool {
        let k = self.get_k(t);
        self.graph.nodes[&t].degree < k
            || self.is_precolored(t)
            || self.graph.nodes[&t].adjacent.contains(&r)
    }

    /// 将节点 `v` 合并到节点 `u` 中。`u` 成为新的代表节点。
    fn combine(&mut self, u: LiveReg, v: LiveReg) {
        let stage = crate::pipeline::CompilerStage::VirtualAsmOpt;
        compiler_log!(trace, stage, "Combine: Merging {:?} into {:?}", v, u);

        // 修正：节点 v 可能在任何工作列表中，而不仅仅是 freeze 或 spill。
        // 我们必须检查所有三个列表。
        if self.freeze_worklist.remove(&v) {
            compiler_log!(trace, stage, "    Removed {:?} from freeze_worklist.", v);
        } else if self.spill_worklist.remove(&v) {
            compiler_log!(trace, stage, "    Removed {:?} from spill_worklist.", v);
        } else {
            // 如果它不在这两个列表中，它必须在 simplify_worklist 中。
            let removed = self.simplify_worklist.remove(&v);
            // 这个断言现在是正确的：如果一个节点要被合并，它必须在某个工作列表中。
            debug_assert!(removed, "Node to be combined should be in a worklist");
            compiler_log!(trace, stage, "    Removed {:?} from simplify_worklist.", v);
        }

        // 将 v 的别名设置为 u
        self.graph.nodes.get_mut(&v).unwrap().alias = Some(u);

        // 将 v 的移动指令集合并到 u
        let v_moves = self.graph.nodes[&v].move_list.clone();
        self.graph
            .nodes
            .get_mut(&u)
            .unwrap()
            .move_list
            .extend(v_moves);

        // 关键修正：对 v 的邻居的唯一代表进行操作。
        let v_neighbor_reps: HashSet<_> = self.graph.nodes[&v]
            .adjacent
            .iter()
            .map(|neighbor| self.get_alias(*neighbor))
            .collect();

        // 为 v 的所有邻居启用移动指令，因为 v 的消失可能会使它们变得可合并
        self.enable_moves(&v_neighbor_reps.iter().copied().collect());

        // 将 v 的所有邻居 t 添加为 u 的邻居
        for t_rep in v_neighbor_reps {
            // 只处理仍在图中的节点。
            if self.is_active(t_rep) {
                self.add_edge(t_rep, u);
                self.decrement_degree(t_rep);
            }
        }

        // 如果 u 的度数因此从低度变为高度，则将其从冻结列表移动到溢出列表
        let k = self.get_k(u);
        if self.graph.nodes[&u].degree >= k && self.freeze_worklist.remove(&u) {
            self.spill_worklist.insert(u);
        }
    }
}
