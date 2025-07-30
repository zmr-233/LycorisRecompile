//! Cursor -- 用于插入和操作DFG
//!
//! 通过 FuncCursor 可以方便地在函数的任意位置插入、删除或替换指令。

use crate::prelude::*;
use crate::ssa::{
    ctx::CoreContext,
    dfg::DataFlowGraph,
    function::Function,
    inst_builder::{InstBuilder, InstBuilderBase},
    ir::{BlockNode, InstructionData, Type},
};

/// 游标的可能位置
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CursorPosition {
    /// 游标不指向任何位置，不能插入指令
    Nowhere,
    /// 游标指向一个现有指令
    /// 新指令将被插入在当前指令*之前*
    At(Inst),
    /// 游标在块的开头之前
    /// 不能插入指令，调用 next_inst() 将移动到块中的第一条指令
    Before(Block),
    /// 游标指向块的末尾之后
    /// 新指令将被追加到块的末尾
    After(Block),
}

/// 所有游标类型都实现的 Cursor trait，提供通用的导航操作
pub trait Cursor {
    /// 获取当前游标位置
    fn position(&self) -> CursorPosition;

    /// 设置当前位置
    fn set_position(&mut self, pos: CursorPosition);

    /// 获取当前位置对应的块（如果有的话）
    fn current_block(&self) -> Option<Block> {
        use CursorPosition::*;
        match self.position() {
            Nowhere => None,
            At(inst) => self.inst_block(inst),
            Before(block) | After(block) => Some(block),
        }
    }

    /// 获取当前位置对应的指令（如果有的话）
    fn current_inst(&self) -> Option<Inst> {
        use CursorPosition::*;
        match self.position() {
            At(inst) => Some(inst),
            _ => None,
        }
    }

    /// 获取指令所在的块
    fn inst_block(&self, inst: Inst) -> Option<Block>;

    /// 在特定位置重建游标
    fn at_position(mut self, pos: CursorPosition) -> Self
    where
        Self: Sized,
    {
        self.set_position(pos);
        self
    }

    /// 在指令处重建游标
    fn at_inst(mut self, inst: Inst) -> Self
    where
        Self: Sized,
    {
        self.goto_inst(inst);
        self
    }

    /// 在块的第一个插入点重建游标
    fn at_first_insertion_point(mut self, block: Block) -> Self
    where
        Self: Sized,
    {
        self.goto_first_insertion_point(block);
        self
    }

    /// 在块的第一条指令处重建游标
    fn at_first_inst(mut self, block: Block) -> Self
    where
        Self: Sized,
    {
        self.goto_first_inst(block);
        self
    }

    /// 在块的最后一条指令处重建游标
    fn at_last_inst(mut self, block: Block) -> Self
    where
        Self: Sized,
    {
        self.goto_last_inst(block);
        self
    }

    /// 在指令之后重建游标
    fn after_inst(mut self, inst: Inst) -> Self
    where
        Self: Sized,
    {
        self.goto_after_inst(inst);
        self
    }

    /// 在块的顶部重建游标
    fn at_top(mut self, block: Block) -> Self
    where
        Self: Sized,
    {
        self.goto_top(block);
        self
    }

    /// 在块的底部重建游标
    fn at_bottom(mut self, block: Block) -> Self
    where
        Self: Sized,
    {
        self.goto_bottom(block);
        self
    }

    /// 移动到特定指令之后的位置
    /// 新指令将被插入在 inst 之后
    fn goto_after_inst(&mut self, inst: Inst) {
        debug_assert!(self.inst_block(inst).is_some());

        // 获取当前指令在块中的位置
        let block = self.inst_block(inst).expect("指令必须属于某个块");
        let block_node = self.block_node(block);

        // 找到指令在块中的索引
        let inst_idx = block_node.insts.iter().position(|&i| i == inst);

        let new_pos = match inst_idx {
            Some(idx) if idx + 1 < block_node.insts.len() => {
                // 有下一条指令，定位到它
                CursorPosition::At(block_node.insts[idx + 1])
            }
            _ => {
                // 没有下一条指令，定位到块末尾
                CursorPosition::After(block)
            }
        };

        self.set_position(new_pos);
    }

    /// 移动到特定指令的位置
    /// 新指令将被插入在 inst 之前
    fn goto_inst(&mut self, inst: Inst) {
        debug_assert!(self.inst_block(inst).is_some());
        self.set_position(CursorPosition::At(inst));
    }

    /// 移动到块的第一个插入点
    fn goto_first_insertion_point(&mut self, block: Block) {
        let block_node = self.block_node(block);
        if let Some(&inst) = block_node.insts.first() {
            self.goto_inst(inst);
        } else {
            self.goto_bottom(block);
        }
    }

    /// 移动到块的第一条指令
    fn goto_first_inst(&mut self, block: Block) {
        let block_node = self.block_node(block);
        let inst = block_node.insts.first().expect("空块");
        self.goto_inst(*inst);
    }

    /// 移动到块的最后一条指令
    fn goto_last_inst(&mut self, block: Block) {
        let block_node = self.block_node(block);
        let inst = block_node.insts.last().expect("空块");
        self.goto_inst(*inst);
    }

    /// 移动到块的顶部
    fn goto_top(&mut self, block: Block) {
        self.set_position(CursorPosition::Before(block));
    }

    /// 移动到块的底部
    fn goto_bottom(&mut self, block: Block) {
        self.set_position(CursorPosition::After(block));
    }

    /// 获取块的辅助信息
    fn block_node(&self, block: Block) -> &BlockNode;

    /// 移动到布局中的下一个块并返回它
    ///
    /// - 如果游标没有指向任何位置，移动到第一个块
    /// - 如果没有更多块，游标指向 Nowhere 并返回 None
    fn next_block(&mut self) -> Option<Block> {
        let next = if let Some(block) = self.current_block() {
            self.block_node(block).next
        } else {
            // 尝试找到入口块
            self.entry_block()
        };

        self.set_position(match next {
            Some(block) => CursorPosition::Before(block),
            None => CursorPosition::Nowhere,
        });
        next
    }

    /// 移动到布局中的上一个块并返回它
    ///
    /// - 如果游标没有指向任何位置，移动到最后一个块
    /// - 如果没有更多块，游标指向 Nowhere 并返回 None
    fn prev_block(&mut self) -> Option<Block> {
        let prev = if let Some(block) = self.current_block() {
            self.block_node(block).prev
        } else {
            // 尝试找到最后一个块
            self.last_block()
        };

        self.set_position(match prev {
            Some(block) => CursorPosition::After(block),
            None => CursorPosition::Nowhere,
        });
        prev
    }

    /// 获取函数的入口块
    fn entry_block(&self) -> Option<Block>;

    /// 获取函数的最后一个块（布局顺序）
    fn last_block(&self) -> Option<Block>;

    /// 移动到同一块中的下一条指令并返回它
    fn next_inst(&mut self) -> Option<Inst> {
        use CursorPosition::*;

        match self.position() {
            Nowhere => None,
            Before(block) => {
                // 移动到块的第一条指令
                let block_node = self.block_node(block);
                if let Some(&inst) = block_node.insts.first() {
                    self.set_position(At(inst));
                    Some(inst)
                } else {
                    self.set_position(After(block));
                    None
                }
            }
            At(inst) => {
                // 找到当前指令的下一条
                let block = self.inst_block(inst)?;
                let block_node = self.block_node(block);
                let idx = block_node.insts.iter().position(|&i| i == inst)?;

                if idx + 1 < block_node.insts.len() {
                    let next = block_node.insts[idx + 1];
                    self.set_position(At(next));
                    Some(next)
                } else {
                    self.set_position(After(block));
                    None
                }
            }
            After(_) => None,
        }
    }

    /// 移动到同一块中的上一条指令并返回它
    fn prev_inst(&mut self) -> Option<Inst> {
        use CursorPosition::*;

        match self.position() {
            Nowhere | Before(_) => None,
            After(block) => {
                // 移动到块的最后一条指令
                let block_node = self.block_node(block);
                if let Some(&inst) = block_node.insts.last() {
                    self.set_position(At(inst));
                    Some(inst)
                } else {
                    self.set_position(Before(block));
                    None
                }
            }
            At(inst) => {
                // 找到当前指令的上一条
                let block = self.inst_block(inst)?;
                let block_node = self.block_node(block);
                let idx = block_node.insts.iter().position(|&i| i == inst)?;

                if idx > 0 {
                    let prev = block_node.insts[idx - 1];
                    self.set_position(At(prev));
                    Some(prev)
                } else {
                    self.set_position(Before(block));
                    None
                }
            }
        }
    }
}

/// 函数游标
///
/// FuncCursor 持有对整个函数和核心上下文的可变引用，同时保持位置信息。
/// 这个游标用于在合法化之前操作指令。
pub struct FuncCursor<'a> {
    pos: CursorPosition,
    /// 引用的函数
    pub func: &'a mut Function,
    /// 核心上下文（用于类型推导）
    pub ctx: &'a mut CoreContext,
}

impl<'a> FuncCursor<'a> {
    /// 创建一个新的 FuncCursor，初始不指向任何位置
    pub fn new(func: &'a mut Function, ctx: &'a mut CoreContext) -> Self {
        Self {
            pos: CursorPosition::Nowhere,
            func,
            ctx,
        }
    }

    /// 移除整个块及其所有指令
    ///
    /// 该方法会：
    /// 1. 移除块中的所有指令
    /// 2. 更新布局链接
    /// 3. 从函数中移除块
    ///
    /// 游标会移动到下一个块（如果有的话）
    pub fn remove_block(&mut self) -> Option<Block> {
        let block = self.current_block()?;

        // 移动游标到下一个位置
        self.next_block();

        // 移除块中的所有指令
        if let Some(block_node) = self.func.block_nodes.get(block) {
            let insts_to_remove: Vec<_> = block_node.insts.clone();
            for inst in insts_to_remove {
                self.func.dfg.insts.remove(inst);
                self.func.inst_nodes.remove(inst);
            }
        }

        // 更新布局链接
        if let Some(block_node) = self.func.block_nodes.get(block) {
            let prev = block_node.prev;
            let next = block_node.next;

            if let Some(prev_block) = prev {
                if let Some(prev_node) = self.func.block_nodes.get_mut(prev_block) {
                    prev_node.next = next;
                }
            }

            if let Some(next_block) = next {
                if let Some(next_node) = self.func.block_nodes.get_mut(next_block) {
                    next_node.prev = prev;
                }
            }
        }

        // 从函数中移除块
        self.func.dfg.blocks.remove(block);
        self.func.block_nodes.remove(block);

        Some(block)
    }

    /// 移除当前块中的所有指令
    ///
    /// 块本身不会被移除，只是清空其中的指令
    pub fn clear_block(&mut self) -> bool {
        let block = match self.current_block() {
            Some(b) => b,
            None => return false,
        };

        if let Some(block_node) = self.func.block_nodes.get_mut(block) {
            let insts_to_remove: Vec<_> = block_node.insts.clone();

            // 移除所有指令
            for inst in insts_to_remove {
                self.func.dfg.insts.remove(inst);
                self.func.inst_nodes.remove(inst);
            }

            // 清空指令列表
            block_node.insts.clear();
            block_node.is_terminated = false;

            // 移动游标到块末尾
            self.pos = CursorPosition::After(block);

            true
        } else {
            false
        }
    }

    /// 创建一个插入指令的构建器
    pub fn ins(&mut self) -> InsertBuilder<'a, &mut FuncCursor<'a>> {
        InsertBuilder::new(self)
    }

    /// 获取数据流图的不可变引用
    pub fn dfg(&self) -> &DataFlowGraph {
        &self.func.dfg
    }

    /// 获取数据流图的可变引用
    pub fn dfg_mut(&mut self) -> &mut DataFlowGraph {
        &mut self.func.dfg
    }

    /// 获取当前位置对应的块中的第一条指令
    pub fn first_inst(&self) -> Option<Inst> {
        let block = self.current_block()?;
        self.func.block_nodes.get(block)?.insts.first().copied()
    }

    /// 获取当前位置对应的块中的最后一条指令
    pub fn last_inst(&self) -> Option<Inst> {
        let block = self.current_block()?;
        self.func.block_nodes.get(block)?.insts.last().copied()
    }

    /// 判断当前块是否为空
    pub fn is_block_empty(&self) -> bool {
        if let Some(block) = self.current_block() {
            if let Some(node) = self.func.block_nodes.get(block) {
                return node.insts.is_empty();
            }
        }
        true
    }

    /// 判断块是否可达（需要外部传入支配树）
    pub fn is_block_reachable(
        &self,
        block: Block,
        domtree: &crate::ssa::domtree::DominatorTree,
    ) -> bool {
        domtree.is_reachable(block)
    }

    /// 在当前位置插入指令
    ///
    /// 根据当前游标位置决定插入位置：
    /// - At(inst): 在该指令之前插入
    /// - After(block): 追加到块末尾
    /// - 其他位置: 不插入（调试模式下会panic）
    pub fn insert_inst(&mut self, inst: Inst) {
        use CursorPosition::*;

        match self.pos {
            At(at_inst) => {
                // 在指定指令之前插入
                let block = self.inst_block(at_inst).expect("指令必须属于某个块");
                let block_node = self.func.block_nodes.get_mut(block).expect("块必须存在");
                let inst_node = self.func.inst_nodes.get_or_insert_default(inst);
                inst_node.block = block;

                // 找到插入位置
                let idx = block_node
                    .insts
                    .iter()
                    .position(|&i| i == at_inst)
                    .expect("指令必须在块中");
                block_node.insts.insert(idx, inst);

                // 检查是否是终结指令
                if let Some(inst_data) = self.func.dfg.insts.get(inst) {
                    if inst_data.is_terminator() {
                        block_node.is_terminated = true;
                    }
                }
            }
            After(block) => {
                // 追加到块末尾
                let block_node = self.func.block_nodes.get_mut(block).expect("块必须存在");
                let inst_node = self.func.inst_nodes.get_or_insert_default(inst);
                inst_node.block = block;
                block_node.insts.push(inst);

                // 检查是否是终结指令
                if let Some(inst_data) = self.func.dfg.insts.get(inst) {
                    if inst_data.is_terminator() {
                        block_node.is_terminated = true;
                    }
                }
            }
            _ => {
                debug_assert!(false, "不能在位置 {:?} 插入指令", self.pos);
            }
        }
    }

    /// 移除当前位置的指令
    ///
    /// 仅当游标位于 At(inst) 位置时才能移除指令。
    /// 移除后游标会移动到下一条指令（如果有的话），否则移动到 After(block)。
    pub fn remove_inst(&mut self) -> Option<Inst> {
        use CursorPosition::*;

        match self.pos {
            At(inst) => {
                let block = self.inst_block(inst)?;
                let block_node = self.func.block_nodes.get_mut(block)?;

                // 找到指令位置
                let idx = block_node.insts.iter().position(|&i| i == inst)?;

                // 移除指令
                block_node.insts.remove(idx);

                // 更新游标位置
                if idx < block_node.insts.len() {
                    // 移动到下一条指令
                    self.pos = At(block_node.insts[idx]);
                } else {
                    // 移动到块末尾
                    self.pos = After(block);
                }

                // 从指令节点映射中移除
                self.func.inst_nodes.remove(inst);

                // TODO: 还需要从 dfg.insts 中移除指令数据
                self.func.dfg.insts.remove(inst);

                Some(inst)
            }
            _ => None,
        }
    }

    /// 替换当前位置的指令
    ///
    /// 创建一个替换构建器，可以用新指令替换当前指令。
    /// 仅当游标位于 At(inst) 位置时才能替换指令。
    pub fn replace(&mut self) -> Option<CursorReplaceBuilder<'a, '_>> {
        match self.pos {
            CursorPosition::At(inst) => Some(CursorReplaceBuilder::new(self, inst)),
            _ => None,
        }
    }
}

impl<'a> Cursor for FuncCursor<'a> {
    fn position(&self) -> CursorPosition {
        self.pos
    }

    fn set_position(&mut self, pos: CursorPosition) {
        self.pos = pos;
    }

    fn inst_block(&self, inst: Inst) -> Option<Block> {
        self.func.inst_nodes.get(inst).map(|node| node.block)
    }

    fn block_node(&self, block: Block) -> &BlockNode {
        self.func.block_nodes.get(block).expect("块必须存在")
    }

    fn entry_block(&self) -> Option<Block> {
        if self.func.dfg.blocks.get(self.func.entry).is_some() {
            Some(self.func.entry)
        } else {
            None
        }
    }

    fn last_block(&self) -> Option<Block> {
        // 从入口块开始遍历找到最后一个块
        let mut current = self.entry_block()?;
        while let Some(next) = self.block_node(current).next {
            current = next;
        }
        Some(current)
    }
}

/// 基础 trait，用于指令插入器
///
/// 这是指令构建器实现的替代基础 trait
/// 指令插入器可以通过包装在 InsertBuilder 中来适配为指令构建器
///
/// 重要：这个 trait 提供了对 Function 和 CoreContext 的访问，
/// 以解决类型推导时的借用问题。通过依赖注入的方式，
/// 让构建器能够访问所有必要的上下文信息
pub trait InstInserterBase<'f> {
    /// 获取核心上下文的不可变引用
    fn core_context(&self) -> &CoreContext;

    /// 获取核心上下文的可变引用  
    fn core_context_mut(&mut self) -> &mut CoreContext;

    /// 获取函数的不可变引用
    fn function(&self) -> &Function;

    /// 获取函数的可变引用
    fn function_mut(&mut self) -> &mut Function;

    /// 获取数据流图的不可变引用
    fn data_flow_graph(&self) -> &DataFlowGraph {
        &self.function().dfg
    }

    /// 获取数据流图的可变引用
    fn data_flow_graph_mut(&mut self) -> &mut DataFlowGraph {
        &mut self.function_mut().dfg
    }

    /// 插入一个已构建的指令
    fn insert_built_inst(&mut self, inst: Inst);

    /// 推导指令结果类型
    ///
    /// 这个方法解决了借用问题：通过在 trait 中定义，
    /// 允许实现者同时访问 Function 和 CoreContext
    fn infer_inst_result_types(&mut self, inst: Inst) -> Vec<Type> {
        // 创建临时指针来避免借用冲突
        let func_ptr = self.function() as *const Function;
        let ctx_ptr = self.core_context_mut() as *mut CoreContext;

        // 安全地调用类型推导
        unsafe { (*func_ptr).infer_inst_result_types(inst, &mut *ctx_ptr) }
    }
}

/// 实现 FuncCursor 的 InstInserterBase
impl<'a> InstInserterBase<'a> for &mut FuncCursor<'a> {
    fn core_context(&self) -> &CoreContext {
        self.ctx
    }

    fn core_context_mut(&mut self) -> &mut CoreContext {
        self.ctx
    }

    fn function(&self) -> &Function {
        self.func
    }

    fn function_mut(&mut self) -> &mut Function {
        self.func
    }

    fn insert_built_inst(&mut self, inst: Inst) {
        self.insert_inst(inst);
    }
}

/// 在当前位置插入指令的构建器
///
/// InsertBuilder 是 InstInserterBase 的包装器，将其转换为指令构建器。
pub struct InsertBuilder<'f, IIB: InstInserterBase<'f>> {
    inserter: IIB,
    _marker: std::marker::PhantomData<&'f ()>,
}

impl<'f, IIB: InstInserterBase<'f>> InsertBuilder<'f, IIB> {
    /// 创建一个新的构建器
    pub fn new(inserter: IIB) -> Self {
        Self {
            inserter,
            _marker: std::marker::PhantomData,
        }
    }
}

impl<'f, IIB: InstInserterBase<'f>> InstBuilderBase<'f> for InsertBuilder<'f, IIB> {
    fn data_flow_graph(&self) -> &DataFlowGraph {
        self.inserter.data_flow_graph()
    }

    fn data_flow_graph_mut(&mut self) -> &mut DataFlowGraph {
        self.inserter.data_flow_graph_mut()
    }

    fn build(mut self, data: InstructionData) -> (Inst, &'f mut DataFlowGraph) {
        // 创建指令
        let inst = self.inserter.data_flow_graph_mut().make_inst(data);

        // 推导类型并创建结果
        // 现在可以调用完整的类型推导，因为 InstInserterBase 提供了必要的访问方法
        let types = self.inserter.infer_inst_result_types(inst);

        // 创建指令结果
        self.inserter
            .data_flow_graph_mut()
            .make_inst_results(inst, types);

        // 插入指令
        self.inserter.insert_built_inst(inst);

        // 返回指令和数据流图
        // 这里使用了不安全的生命周期扩展，但在我们的使用场景中是安全的
        let dfg = self.inserter.data_flow_graph_mut();
        let dfg_ptr = dfg as *mut DataFlowGraph;
        (inst, unsafe { &mut *dfg_ptr })
    }
}

/// 替换现有指令的构建器
///
/// 插入的指令将具有与旧指令相同的 Inst 编号。
pub struct ReplaceBuilder<'f, 'c, IIB: InstInserterBase<'f>> {
    cursor: &'c mut IIB,
    inst: Inst,
    _marker: std::marker::PhantomData<&'f ()>,
}

impl<'f, 'c, IIB: InstInserterBase<'f>> ReplaceBuilder<'f, 'c, IIB> {
    /// 创建一个将覆盖 inst 的 ReplaceBuilder
    pub fn new(cursor: &'c mut IIB, inst: Inst) -> Self {
        Self {
            cursor,
            inst,
            _marker: std::marker::PhantomData,
        }
    }
}

impl<'f, 'c, IIB: InstInserterBase<'f>> InstBuilderBase<'f> for ReplaceBuilder<'f, 'c, IIB> {
    fn data_flow_graph(&self) -> &DataFlowGraph {
        self.cursor.data_flow_graph()
    }

    fn data_flow_graph_mut(&mut self) -> &mut DataFlowGraph {
        self.cursor.data_flow_graph_mut()
    }

    fn build(mut self, data: InstructionData) -> (Inst, &'f mut DataFlowGraph) {
        // 替换指令数据
        self.cursor
            .data_flow_graph_mut()
            .replace_inst(self.inst, data);

        // 如果旧指令有结果值，我们假设新指令产生相同数量和类型的结果
        // TODO: 可能需要重新推导类型，但目前保持原有结果

        // 返回指令和数据流图
        let dfg = self.cursor.data_flow_graph_mut();
        let dfg_ptr = dfg as *mut DataFlowGraph;
        (self.inst, unsafe { &mut *dfg_ptr })
    }
}

/// InsertBuilder 自动获得所有 InstBuilder 方法
impl<'f, IIB: InstInserterBase<'f>> InstBuilder<'f> for InsertBuilder<'f, IIB> {}

/// ReplaceBuilder 自动获得所有 InstBuilder 方法
impl<'f, 'c, IIB: InstInserterBase<'f>> InstBuilder<'f> for ReplaceBuilder<'f, 'c, IIB> {}

/// 专门用于 FuncCursor 的替换构建器
pub struct CursorReplaceBuilder<'a, 'c> {
    cursor: &'c mut FuncCursor<'a>,
    inst: Inst,
}

impl<'a, 'c> CursorReplaceBuilder<'a, 'c> {
    pub fn new(cursor: &'c mut FuncCursor<'a>, inst: Inst) -> Self {
        Self { cursor, inst }
    }
}

impl<'a, 'c> InstBuilderBase<'a> for CursorReplaceBuilder<'a, 'c> {
    fn data_flow_graph(&self) -> &DataFlowGraph {
        &self.cursor.func.dfg
    }

    fn data_flow_graph_mut(&mut self) -> &mut DataFlowGraph {
        &mut self.cursor.func.dfg
    }

    fn build(mut self, data: InstructionData) -> (Inst, &'a mut DataFlowGraph) {
        // 替换指令数据
        self.cursor.func.dfg.replace_inst(self.inst, data);

        // 返回指令和数据流图
        let dfg = &mut self.cursor.func.dfg;
        let dfg_ptr = dfg as *mut DataFlowGraph;
        (self.inst, unsafe { &mut *dfg_ptr })
    }
}

/// CursorReplaceBuilder 自动获得所有 InstBuilder 方法
impl<'a, 'c> InstBuilder<'a> for CursorReplaceBuilder<'a, 'c> {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ssa::{ctx::CoreContext, function::Function, ir::Type};

    #[test]
    fn test_cursor_movement() {
        let mut func = Function::new();
        let mut ctx = CoreContext::new();

        // 创建一个基本块和指令
        let block = func.dfg.make_block();
        let val = func.dfg.append_block_param(block, Type::Int32);

        // 创建一条指令
        let inst_data = InstructionData::Unary {
            op: crate::ssa::ir::UnaryOp::Not,
            val,
        };
        let inst = func.dfg.make_inst(inst_data);
        func.dfg.make_inst_results(inst, vec![Type::Bool]);

        // 设置指令所在的块
        let inst_node = func.inst_nodes.get_or_insert_default(inst);
        inst_node.block = block;
        let block_node = func.block_nodes.get_or_insert_default(block);
        block_node.insts.push(inst);

        // 创建游标并移动到指令
        let mut cursor = FuncCursor::new(&mut func, &mut ctx);
        cursor.goto_inst(inst);
        assert_eq!(cursor.position(), CursorPosition::At(inst));
        assert_eq!(cursor.current_inst(), Some(inst));
        assert_eq!(cursor.current_block(), Some(block));
    }

    #[test]
    fn test_cursor_insert_and_replace() {
        let mut func = Function::new();
        let mut ctx = CoreContext::new();

        // 创建一个基本块和参数
        let block = func.dfg.make_block();
        let param1 = func.dfg.append_block_param(block, Type::Int32);
        let param2 = func.dfg.append_block_param(block, Type::Int32);

        // 创建一条原始指令 加法
        let original_inst_data = InstructionData::Binary {
            op: crate::ssa::ir::BinOp::IAdd,
            lhs: param1,
            rhs: param2,
        };
        let original_inst = func.dfg.make_inst(original_inst_data);
        func.dfg.make_inst_results(original_inst, vec![Type::Int32]);

        // 设置指令所在的块
        let inst_node = func.inst_nodes.get_or_insert_default(original_inst);
        inst_node.block = block;
        let block_node = func.block_nodes.get_or_insert_default(block);
        block_node.insts.push(original_inst);

        // 验证基本使用方式
        {
            // let mut pos = FuncCursor::new(func, ctx).at_inst(inst);
            let mut pos = FuncCursor::new(&mut func, &mut ctx).at_inst(original_inst);

            // 使用会创建实际指令的方法，而不是 iconst (常量不创建指令)
            // 创建一个一元运算指令
            let _new_inst = pos.ins().ineg(param1);

            // 验证新指令被插入到正确位置
            let block_node = func.block_nodes.get(block).unwrap();
            assert_eq!(block_node.insts.len(), 2);
            // 新指令被插入到原指令之前
            assert_eq!(block_node.insts[1], original_inst); // 原指令在后面
        }

        // 测试替换功能
        {
            // pos.func.dfg.replace(inst).isub(lhs, rhs);
            let _result_val = func.dfg.replace(original_inst).isub(param1, param2);
            // 替换操作不会改变指令ID，只是改变指令数据

            // 验证指令数据已被替换
            let inst_data = func.dfg.insts.get(original_inst).unwrap();
            match inst_data {
                InstructionData::Binary { op, lhs, rhs } => {
                    assert!(matches!(op, crate::ssa::ir::BinOp::ISub));
                    assert_eq!(*lhs, param1);
                    assert_eq!(*rhs, param2);
                }
                _ => panic!("期望二元运算指令"),
            }
        }
    }
}
