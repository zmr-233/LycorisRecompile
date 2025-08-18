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
use std::collections::HashSet;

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
        self.clear();
        eprintln!("[loop] === 开始循环分析 - 函数: {} ===", func.name);

        // 阶段 1: 查找所有循环头
        self.find_loop_headers(func, cfg, domtree);
        eprintln!("[loop] 阶段 1: 发现循环头：{}", self.loops.len());

        // 阶段 2: 发现每个循环包含的块，确定每个块的最内层循环
        self.discover_loop_blocks(func, cfg, domtree);
        eprintln!("[loop] 阶段 2: 完成循环体块发现");

        // 阶段 3: 基于支配关系构建可靠的循环树
        self.build_loop_tree(domtree);
        eprintln!("[loop] 阶段 3: 完成循环树构建");

        // 阶段 4: 分配循环深度
        self.assign_loop_levels();
        eprintln!("[loop] 阶段 4: 完成循环深度分配");

        self.print_analysis_details();
        eprintln!("[loop] === 结束循环分析 - 函数: {} ===", func.name);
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
        self.innermost_loop(block)
            .filter(|&lp| self.loops.get(lp).is_some_and(|data| data.header == block))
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
        let mut loop_headers: Vec<Block> = domtree
            .cfg_postorder()
            .iter()
            .rev()
            .copied()
            .filter(|&block| Self::is_block_loop_header(block, cfg, domtree))
            .collect();

        // 按Block ID排序确保稳定的处理顺序
        loop_headers.sort_by_key(|block| block.index());

        for block in loop_headers {
            let loop_data = LoopData::new(block, None);
            let lp = self.loops.insert(loop_data);
            // 循环头本身也属于这个循环
            self.block_loop_map.insert(block, Some(lp));
            eprintln!("[loop]   发现循环头: {:?} at block {:?}", lp, block);
        }
    }

    /// **重写**: 发现每个循环包含的所有块，并正确填充 block_loop_map
    fn discover_loop_blocks(
        &mut self,
        _func: &Function,
        cfg: &ControlFlowGraph,
        domtree: &DominatorTree,
    ) {
        // 确保循环的处理顺序是从内向外，这有助于 block_loop_map 正确地映射到最内层循环
        let mut loops_sorted: Vec<Loop> = self.loops().collect();
        loops_sorted.sort_by_key(|lp| {
            let header = self.loops[*lp].header;
            // **修复**: 移除 std::cmp::Reverse。
            // 在后序遍历中，内层循环的节点会比外层循环的头节点先出现。
            // 直接按后序遍历的位置排序，即可实现从内到外的处理。
            domtree
                .cfg_postorder()
                .iter()
                .position(|&b| b == header)
                .unwrap_or(0)
        });

        let mut worklist: Vec<Block> = Vec::new();
        let mut loop_body: HashSet<Block> = HashSet::new();

        for lp in loops_sorted {
            let header = self.loops[lp].header;
            worklist.clear();
            loop_body.clear();

            eprintln!("[loop]   处理循环 {:?} (header {:?}) 的块发现", lp, header);

            // 初始化: 循环体包含循环头
            loop_body.insert(header);

            // 从所有回边的源节点(latch)开始反向遍历
            for pred in cfg.pred_iter(header) {
                if domtree.dominates(header, pred.block) {
                    eprintln!(
                        "[loop]     发现回边 (latch): {:?} -> {:?}",
                        pred.block, header
                    );
                    if loop_body.insert(pred.block) {
                        worklist.push(pred.block);
                    }
                }
            }

            // 执行完整的反向CFG遍历，找出所有属于该循环的块
            while let Some(node) = worklist.pop() {
                for pred in cfg.pred_iter(node) {
                    if loop_body.insert(pred.block) {
                        eprintln!("[loop]       反向遍历发现新块: {:?}", pred.block);
                        worklist.push(pred.block);
                    }
                }
            }
            eprintln!("[loop]     循环 {:?} 的完整块集合: {:?}", lp, loop_body);

            // 现在我们有了该循环的完整块集合，更新全局的 block_loop_map
            // 只为那些尚未被更内层循环声明的块进行更新
            for &block in &loop_body {
                if self
                    .block_loop_map
                    .get(block)
                    .and_then(|&opt| opt)
                    .is_none()
                {
                    eprintln!("[loop]       将块 {:?} 分配给最内层循环 {:?}", block, lp);
                    self.block_loop_map.insert(block, Some(lp));
                }
            }
        }
    }

    /// 基于支配树构建可靠的循环父子关系
    fn build_loop_tree(&mut self, domtree: &DominatorTree) {
        let mut loops_sorted: Vec<Loop> = self.loops().collect();
        loops_sorted.sort_by_key(|lp| self.loops[*lp].header.index());

        for lp in loops_sorted {
            let header = self.loops[lp].header;
            if let Some(idom) = domtree.idom(header) {
                if let Some(parent_loop) = self.innermost_loop(idom) {
                    if parent_loop != lp {
                        eprintln!(
                            "[loop]   设置循环 {:?} (header {:?}) 的父循环为 {:?} (idom {:?} in loop)",
                            lp, header, parent_loop, idom
                        );
                        self.loops[lp].parent = Some(parent_loop);
                    }
                } else {
                    eprintln!(
                        "[loop]   循环 {:?} (header {:?}) 的 idom {:?} 不在任何循环中，无父循环",
                        lp, header, idom
                    );
                }
            }
        }
    }

    /// 分配循环嵌套深度
    fn assign_loop_levels(&mut self) {
        let mut stack: Vec<Loop> = Vec::new();
        let loops: Vec<Loop> = self.loops().collect();

        for lp in loops {
            if self.loops.get(lp).is_some_and(|d| !d.level.is_invalid()) {
                continue;
            }

            stack.clear();
            stack.push(lp);

            while let Some(&current) = stack.last() {
                if let Some(parent) = self.loops.get(current).and_then(|d| d.parent) {
                    if self.loops.get(parent).is_some_and(|d| d.level.is_invalid()) {
                        stack.push(parent);
                        continue;
                    }
                }

                // 栈顶循环的父循环深度已计算（或无父循环），可以计算当前循环深度
                let popped = stack.pop().unwrap();
                let parent_level = self
                    .loops
                    .get(popped)
                    .and_then(|d| d.parent)
                    .and_then(|p| self.loops.get(p))
                    .map(|d| d.level)
                    .unwrap_or(LoopLevel::root());

                if let Some(data) = self.loops.get_mut(popped) {
                    data.level = parent_level.inc();
                }
            }
        }
    }

    /// 打印循环分析详情
    #[allow(dead_code)]
    fn print_analysis_details(&self) {
        eprintln!("[loop] --- 循环分析详情 ---");
        let mut loops_sorted: Vec<Loop> = self.loops().collect();
        loops_sorted.sort_by_key(|lp| self.loops[*lp].header.index());

        for lp in loops_sorted {
            if let Some(data) = self.loops.get(lp) {
                eprintln!(
                    "[loop]   循环 {:?}: Header={:?}, Parent={:?}, Depth={:?}",
                    lp,
                    data.header,
                    data.parent,
                    data.level.level()
                );
            }
        }
        eprintln!("[loop] --------------------");
    }
}

impl Default for LoopAnalysis {
    fn default() -> Self {
        Self::new()
    }
}
