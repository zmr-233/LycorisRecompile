//! Loop Analysis
//!
//! 核心算法基于DomTree：
//! 1. 循环头是支配其至少一个前驱的块
//! 2. 从回边的源块开始，逆向DFS找到所有循环体内的块
//! 3. 构建循环树，确定父子关系
//! 4. 计算每个循环的嵌套深度

use crate::prelude::*;
use crate::ssa::cfg::ControlFlowGraph;
use crate::ssa::domtree::DominatorTree;
use crate::ssa::function::Function;

/// 循环嵌套深度
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LoopLevel(u8);

impl LoopLevel {
    /// 无效的循环深度
    const INVALID: u8 = u8::MAX;

    /// 根级别（不在任何循环中）
    pub fn root() -> Self {
        Self(0)
    }

    /// 获取深度值
    pub fn level(self) -> usize {
        self.0 as usize
    }

    /// 无效深度
    pub fn invalid() -> Self {
        Self(Self::INVALID)
    }

    /// 是否为无效深度
    pub fn is_invalid(self) -> bool {
        self.0 == Self::INVALID
    }

    /// 增加一层深度
    pub fn inc(self) -> Self {
        if self.0 == (Self::INVALID - 1) {
            self // 防止溢出
        } else {
            Self(self.0 + 1)
        }
    }

    /// 从 usize 创建，带有上限检查
    pub fn clamped(level: usize) -> Self {
        let max_level = (Self::INVALID - 1) as usize;
        let clamped = level.min(max_level);
        Self(clamped as u8)
    }
}

impl Default for LoopLevel {
    fn default() -> Self {
        Self::invalid()
    }
}

/// 循环数据
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct LoopData {
    /// 循环头块
    header: Block,
    /// 父循环（在循环树中）
    parent: Option<Loop>,
    /// 循环嵌套深度
    level: LoopLevel,
}

impl LoopData {
    fn new(header: Block, parent: Option<Loop>) -> Self {
        Self {
            header,
            parent,
            level: LoopLevel::invalid(),
        }
    }
}

/// 循环分析
///
/// 分析后提供查询接口
#[derive(Debug)]
pub struct LoopAnalysis {
    /// 所有循环的数据
    loops: RefMap<Loop, LoopData>,
    /// 块到最内层循环的映射
    block_loop_map: RefSecMap<Block, Option<Loop>>,
    /// 是否有效
    valid: bool,
}

impl LoopAnalysis {
    pub fn new() -> Self {
        Self {
            loops: RefMap::new(),
            block_loop_map: RefSecMap::new(),
            valid: false,
        }
    }

    pub fn clear(&mut self) {
        self.loops.clear();
        self.block_loop_map.clear();
        self.valid = false;
    }

    /// 计算循环分析
    pub fn compute(&mut self, func: &Function, cfg: &ControlFlowGraph, domtree: &DominatorTree) {
        // 如果已经有效且为同一个函数，则不重新计算
        if self.valid {
            // eprintln!("DEBUG: 循环分析已有效，跳过重新计算 - 函数: {}", func.name);
            return;
        }

        self.clear();
        // eprintln!("DEBUG: 开始循环分析 - 函数: {}", func.name);
        // 查找所有循环头
        self.find_loop_headers(func, cfg, domtree);
        // eprintln!("DEBUG: 发现循环头：{}", self.loops.len());
        // 发现每个循环包含的块
        self.discover_loop_blocks(func, cfg, domtree);
        // eprintln!("DEBUG: 发现循环体：{}", self.block_loop_map.len());

        // 分配循环深度
        self.assign_loop_levels();

        // 打印循环分析详情
        // self.print_analysis_details();

        self.valid = true;
    }

    /// 检查分析是否有效
    pub fn is_valid(&self) -> bool {
        self.valid
    }

    /// 获取所有循环
    pub fn loops(&self) -> impl Iterator<Item = Loop> + '_ {
        self.loops.iter().map(|(lp, _)| lp)
    }

    /// 获取循环头块
    pub fn loop_header(&self, lp: Loop) -> Option<Block> {
        self.loops.get(lp).map(|data| data.header)
    }

    /// 获取循环的父循环
    pub fn loop_parent(&self, lp: Loop) -> Option<Loop> {
        self.loops.get(lp).and_then(|data| data.parent)
    }

    /// 获取块所在的最内层循环
    pub fn innermost_loop(&self, block: Block) -> Option<Loop> {
        self.block_loop_map.get(block).and_then(|&lp| lp)
    }

    /// 检查块是否是循环头
    pub fn is_loop_header(&self, block: Block) -> Option<Loop> {
        self.innermost_loop(block).filter(|&lp| {
            self.loops
                .get(lp)
                .map_or(false, |data| data.header == block)
        })
    }

    /// 检查块是否在指定循环中
    pub fn is_in_loop(&self, block: Block, lp: Loop) -> bool {
        match self.innermost_loop(block) {
            None => false,
            Some(block_loop) => self.is_child_loop(block_loop, lp),
        }
    }

    /// 检查一个循环是否是另一个循环的子循环（或相同）
    pub fn is_child_loop(&self, child: Loop, parent: Loop) -> bool {
        let mut current = Some(child);
        while let Some(lp) = current {
            if lp == parent {
                return true;
            }
            current = self.loop_parent(lp);
        }
        false
    }

    /// 获取块的循环嵌套深度
    pub fn loop_level(&self, block: Block) -> LoopLevel {
        self.innermost_loop(block)
            .and_then(|lp| self.loops.get(lp))
            .map(|data| data.level)
            .unwrap_or(LoopLevel::root())
    }

    /// 获取循环的嵌套深度
    pub fn loop_level_of_loop(&self, lp: Loop) -> LoopLevel {
        self.loops
            .get(lp)
            .map(|data| data.level)
            .unwrap_or(LoopLevel::invalid())
    }

    /// 检查一个块是否是循环头（内部辅助函数）
    /// 循环头的特征是它支配至少一个前驱
    fn is_block_loop_header(block: Block, cfg: &ControlFlowGraph, domtree: &DominatorTree) -> bool {
        // 检查是否有任何前驱被该块支配（即存在回边）
        cfg.pred_iter(block)
            .any(|pred| domtree.dominates(block, pred.block))
    }

    /// 查找所有循环头
    fn find_loop_headers(
        &mut self,
        _func: &Function,
        cfg: &ControlFlowGraph,
        domtree: &DominatorTree,
    ) {
        // 收集所有循环头块并按Block ID排序以确保确定性
        let mut loop_headers: Vec<Block> = domtree
            .cfg_postorder()
            .iter()
            .rev()
            .copied()
            .filter(|&block| Self::is_block_loop_header(block, cfg, domtree))
            .collect();

        // 按Block ID排序确保稳定的处理顺序
        loop_headers.sort_by_key(|block| block.index());

        // 为每个循环头创建LoopData，使用确定性的方法
        // 避免使用intern，因为LoopData会在后续阶段被修改
        for block in loop_headers {
            let loop_data = LoopData::new(block, None);
            let lp = self.loops.insert(loop_data);
            self.block_loop_map.insert(block, Some(lp));
        }
    }

    /// 发现每个循环包含的块
    fn discover_loop_blocks(
        &mut self,
        _func: &Function,
        cfg: &ControlFlowGraph,
        domtree: &DominatorTree,
    ) {
        let mut stack: Vec<Block> = Vec::new();

        // 收集所有循环（需要复制以避免借用冲突）
        let loops: Vec<Loop> = self.loops().collect();

        // 反向处理每个循环（对应伪后序遍历）
        for lp in loops.into_iter().rev() {
            let header = match self.loops.get(lp) {
                Some(data) => data.header,
                None => continue,
            };

            // 将所有被循环头支配的前驱加入栈（这些是回边）
            stack.clear();
            stack.extend(
                cfg.pred_iter(header)
                    .filter(|pred| domtree.dominates(header, pred.block))
                    .map(|pred| pred.block),
            );

            // DFS遍历循环体
            while let Some(node) = stack.pop() {
                let continue_dfs = match self.block_loop_map.get(node).and_then(|&opt| opt) {
                    None => {
                        // 未访问过的节点，标记为当前循环的一部分
                        self.block_loop_map.insert(node, Some(lp));
                        true
                    }
                    Some(node_loop) => {
                        // 节点已属于某个循环，检查是否需要更新循环树
                        let mut current_loop = node_loop;
                        let mut found_lp = false;

                        // 沿着循环树向上查找
                        loop {
                            if current_loop == lp {
                                found_lp = true;
                                break;
                            }
                            match self.loops.get(current_loop).and_then(|data| data.parent) {
                                Some(parent) => current_loop = parent,
                                None => break,
                            }
                        }

                        if !found_lp && current_loop != lp {
                            // node_loop 是 lp 的内层循环
                            if let Some(loop_data) = self.loops.get_mut(current_loop) {
                                loop_data.parent = Some(lp);
                            }
                            // 继续从内层循环的头开始遍历
                            self.loops
                                .get(current_loop)
                                .map(|data| data.header)
                                .is_some()
                        } else {
                            // 已经处理过
                            false
                        }
                    }
                };

                // 继续DFS：将前驱加入栈
                if continue_dfs {
                    stack.extend(cfg.pred_iter(node).map(|pred| pred.block));
                }
            }
        }
    }

    /// 分配循环嵌套深度
    fn assign_loop_levels(&mut self) {
        let mut stack: Vec<Loop> = Vec::new();

        // 收集所有循环
        let loops: Vec<Loop> = self.loops().collect();

        for lp in loops {
            // 跳过已分配深度的循环
            if let Some(data) = self.loops.get(lp) {
                if !data.level.is_invalid() {
                    continue;
                }
            }

            stack.clear();
            stack.push(lp);
            let mut iteration_count = 0;
            let max_iterations = 1000; // 防止无限循环

            // 使用栈计算深度，避免递归
            while let Some(&current) = stack.last() {
                iteration_count += 1;

                if iteration_count > max_iterations {
                    // eprintln!("ERROR: LoopAnalysis - 检测到无限循环! 当前栈: {:?}", stack);
                    break;
                }

                let parent_opt = self.loops.get(current).and_then(|data| data.parent);

                match parent_opt {
                    Some(parent) => {
                        // 检查是否会形成循环依赖
                        if stack.contains(&parent) {
                            // eprintln!(
                            //     "WARNING: LoopAnalysis - 检测到循环依赖! 父循环 {:?} 已在栈中，将其设为顶层循环",
                            //     parent
                            // );
                            // 检测到循环依赖，设置为顶层循环
                            if let Some(data) = self.loops.get_mut(current) {
                                data.level = LoopLevel::root().inc();
                            }
                            stack.pop();
                            continue;
                        }

                        // 检查父循环是否已有深度
                        let parent_level = self.loops.get(parent).map(|data| data.level);

                        if let Some(level) = parent_level {
                            if !level.is_invalid() {
                                // 父循环已有深度，设置当前循环深度
                                if let Some(data) = self.loops.get_mut(current) {
                                    data.level = level.inc();
                                }
                                stack.pop();
                            } else {
                                // 父循环还没有深度，先处理父循环
                                stack.push(parent);
                            }
                        } else {
                            // 父循环不存在，将当前循环设为顶层循环
                            if let Some(data) = self.loops.get_mut(current) {
                                data.level = LoopLevel::root().inc();
                            }
                            stack.pop();
                        }
                    }
                    None => {
                        // 没有父循环，这是顶层循环
                        if let Some(data) = self.loops.get_mut(current) {
                            data.level = LoopLevel::root().inc();
                        }
                        stack.pop();
                    }
                }
            }
        }
    }

    /// 打印循环分析详情
    #[allow(dead_code)]
    fn print_analysis_details(&self) {
        // eprintln!("=== 循环分析详情 ===");
        for (lp, data) in self.loops.iter() {
            eprintln!("循环 {:?}:", lp);
            eprintln!("  - 循环头: {:?}", data.header);
            eprintln!("  - 父循环: {:?}", data.parent);
            eprintln!("  - 深度: {:?}", data.level);
        }
        // eprintln!("块到循环映射:");
        for (block, lp) in self.block_loop_map.iter() {
            eprintln!("  块 {:?} -> 循环 {:?}", block, lp);
        }
        eprintln!("===================");
    }
}

impl Default for LoopAnalysis {
    fn default() -> Self {
        Self::new()
    }
}
