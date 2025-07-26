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
        // 优化：使用 get_node
        } else if self.is_precolored(v) || self.graph.get_node(u).adjacent.contains(v) {
            compiler_log!(
                trace,
                stage,
                "    Result: Constrained (interfere or both precolored)."
            );
            self.constrained_moves.insert(mv);
            self.add_to_worklist(u);
            self.add_to_worklist(v);
        } else {
            let u_active = self.is_precolored(u) || self.is_active(u);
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

    // /// 检查两个节点是否可以合并。
    // ///
    // /// 它会根据节点是否预着色来选择合适的启发式策略。
    // fn check_coalesce_heuristics(&self, u: LiveReg, v: LiveReg) -> bool {
    //     if self.is_precolored(u) {
    //         // George's Heuristic: 如果 u 是预着色的，检查 v 的所有邻居 t
    //         // 是否满足 ok(t, u)，即 t 要么不干扰 u，要么是低度的。
    //         // 优化：使用 get_node
    //         self.graph.get_node(v).adjacent.iter().all(|t| self.ok(t, u))
    //     } else {
    //         // Briggs' Heuristic: 将 u 和 v 的邻居集合并，
    //         // 检查合并后新节点的“重要邻居”（度 >= K）数量是否小于 K。
    //         let k = self.get_k(u);
    //         // 优化：使用 get_node
    //         let mut combined_adj = self.graph.get_node(u).adjacent.clone();
    //         combined_adj.union_with(&self.graph.get_node(v).adjacent);

    //         combined_adj
    //             .iter()
    //             .filter(|&n| self.graph.get_node(n).degree >= self.get_k(n))
    //             .count()
    //             < k
    //     }
    // }
    /// 检查两个节点是否可以合并。
    ///
    /// 它会根据节点是否预着色来选择合适的启发式策略。
    fn check_coalesce_heuristics(&self, u: LiveReg, v: LiveReg) -> bool {
        if self.is_precolored(u) {
            // George's Heuristic: 如果 u 是预着色的，检查 v 的所有邻居 t
            // 是否满足 ok(t, u)，即 t 要么不干扰 u，要么是低度的。
            // 优化：使用 get_node
            self.graph
                .get_node(v)
                .adjacent
                .iter()
                .all(|t| self.ok(t, u))
        } else {
            let k = self.get_k(u); // u 和 v 的 k 值相同
            let u_adj = &self.graph.get_node(u).adjacent;
            let v_adj = &self.graph.get_node(v).adjacent;

            // 策略1A：激进策略 (v -> u)
            let v_ok = v_adj
                .iter()
                .all(|t| self.graph.get_node(t).degree < k || u_adj.contains(t));
            if v_ok {
                return true;
            }

            // 策略1B：激进策略 (u -> v)
            let u_ok = u_adj
                .iter()
                .all(|t| self.graph.get_node(t).degree < k || v_adj.contains(t));
            if u_ok {
                return true;
            }

            // 策略2：Briggs' Heuristic (作为后备)
            let mut combined_adj = u_adj.clone();
            combined_adj.union_with(v_adj);

            combined_adj
                .iter()
                .filter(|&n| self.graph.get_node(n).degree >= self.get_k(n))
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
        // 优化：使用 get_node
        self.graph.get_node(t).degree < k
            || self.is_precolored(t)
            || self.graph.get_node(t).adjacent.contains(r)
    }

    /// 将节点 `v` 合并到节点 `u` 中。`u` 成为新的代表节点。
    fn combine(&mut self, u: LiveReg, v: LiveReg) {
        let stage = crate::pipeline::CompilerStage::VirtualAsmOpt;
        compiler_log!(trace, stage, "Combine: Merging {:?} into {:?}", v, u);

        if self.freeze_worklist.contains(v) {
            self.freeze_worklist.remove(v);
            compiler_log!(trace, stage, "    Removed {:?} from freeze_worklist.", v);
        } else if self.spill_worklist.contains(v) {
            self.spill_worklist.remove(v);
            compiler_log!(trace, stage, "    Removed {:?} from spill_worklist.", v);
        } else {
            let removed = self.simplify_worklist.contains(v);
            self.simplify_worklist.remove(v);
            debug_assert!(removed, "Node to be combined should be in a worklist");
            compiler_log!(trace, stage, "    Removed {:?} from simplify_worklist.", v);
        }

        // 优化：使用 get_node_mut
        self.graph.get_node_mut(v).alias = Some(u);

        // 优化：使用 get_node 和 get_node_mut
        let v_moves = self.graph.get_node(v).move_list.clone();
        self.graph.get_node_mut(u).move_list.extend(v_moves);

        // 优化：使用 get_node
        let v_neighbor_reps: HashSet<_> = self
            .graph
            .get_node(v)
            .adjacent
            .iter()
            .map(|neighbor| self.get_alias(neighbor))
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
        // 优化：使用 get_node
        if self.graph.get_node(u).degree >= k && self.freeze_worklist.contains(u) {
            self.freeze_worklist.remove(u);
            self.spill_worklist.insert(u);
        }
    }
}
