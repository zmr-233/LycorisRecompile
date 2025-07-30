//! SSA 函数定义
use super::builder::BuilderContext;
use super::dfg::*;
use super::ir::*;
use crate::parser::ast;
use crate::prelude::*;

/// 外部函数
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtFuncData {
    pub name: String,
    pub signature: FuncSignature,
}

impl ExtFuncData {
    pub fn declare_extfunc(func_decl: &ast::FuncDecl, ctx: &mut BuilderContext) {
        let signature = FuncSignature::make_signature(func_decl, ctx);
        let extfunc = Self {
            name: func_decl.name.clone(),
            signature,
        };
        let extname = ctx.name_ref(func_decl.name.clone());
        ctx.ext_funcs.insert(extname, extfunc);
    }
}

/// 函数签名
/// Call: 是潜在的状态修改操作, 消费其ptr参数对应的所有 MemToken, 并(在保守情况下)为它们各自产生一个新的 MemToken 作为返回值
///         函数调用带有约定: 所有传入的指针必须紧随其后传入内存令牌，形成: ret_val, token1', token2', ..., tokenX' = Call @func(..., ptr1, token1, ptr2, token2, ...., ptrX, tokenX)
///         而且在细化的内存分析中, Call 可能还会返回全局变量的内存令牌
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct FuncSignature {
    /// 参数类型 -- 传入指针严格按照参数布局: ptr1, token1, ptr2, token2, ..., ptrN, tokenN 内存令牌紧随ptr
    pub params: Vec<Type>,
    /// 返回值 -- 允许有多个返回值, 使用 Value::Inst{InstRef -> Call, ids: N } 来表示第N个返回值
    /// 返回值会出现内存令牌，代表 ret_val, token1', token2', ..., tokenX' 内存的使用
    pub returns: Vec<Type>,

    /// 参数名/返回值名 -- 需要用 xx_token 且与returns一一对应
    pub param_names: Vec<Option<NameRef>>,
    pub return_names: Vec<Option<NameRef>>,

    /// 原始参数和返回值名
    pub param_origins: Vec<Type>,
    pub return_origins: Option<Type>,

    /// 调用规范
    pub call_conv: CallConv,
}

impl FuncSignature {
    pub fn new() -> Self {
        Self {
            params: Vec::new(),
            returns: Vec::new(),
            param_names: Vec::new(),
            return_names: Vec::new(),
            param_origins: Vec::new(),
            return_origins: None,
            call_conv: CallConv::C,
        }
    }

    /// 制作函数签名
    pub fn make_signature(func_decl: &ast::FuncDecl, ctx: &mut BuilderContext) -> Self {
        use super::ast_to_ssa;
        let mut sig = FuncSignature::new();
        if func_decl.return_type != ast::BaseType::Void {
            let ty = ast_to_ssa::convert_base_type(func_decl.return_type);
            sig.returns.push(ty);
            sig.return_names.push(None); // origins是用来处理ptr参数的token
            sig.return_origins = Some(ty);
        }
        for param in &func_decl.params {
            let ty = ast_to_ssa::convert_type(&param.ty, ctx).unwrap();
            sig.params.push(ty);
            sig.param_names.push(Some(ctx.name_ref(param.name.clone())));
            sig.param_origins.push(ty);

            // 数组参数需要额外的内存令牌
            if !param.ty.dimensions.is_empty() {
                sig.params.push(Type::MemToken);
                sig.returns.push(Type::MemToken);
                let token_ref = ctx.make_token_ref(param.name.clone());
                sig.param_names.push(Some(token_ref));
                sig.return_names.push(Some(token_ref));
            }
        }
        sig
    }
}

/// 函数定义
#[derive(Debug, Clone)]
pub struct Function {
    /// 函数名
    pub name: String,
    /// 函数签名
    pub signature: FuncSignature,
    /// 入口块
    pub entry: Block,
    /// 数据流图
    pub dfg: DataFlowGraph,
    /// 指令辅助信息
    pub inst_nodes: RefSecMap<Inst, InstNode>,
    /// 块辅助信息
    pub block_nodes: RefSecMap<Block, BlockNode>,
}

impl Function {
    pub fn new() -> Self {
        Self {
            name: String::new(),
            signature: FuncSignature::new(),
            entry: Block::default(),
            dfg: DataFlowGraph::new(),
            inst_nodes: RefSecMap::new(),
            block_nodes: RefSecMap::new(),
        }
    }

    pub fn inst_block(&self, inst: Inst) -> Block {
        self.inst_nodes[inst].block
    }

    /// 推导指令结果类型
    pub fn infer_inst_result_types(&self, inst: Inst, ctx: &mut BuilderContext) -> Vec<Type> {
        if let Some(inst_data) = self.dfg.insts.get(inst) {
            match inst_data {
                InstructionData::Binary { op, lhs, .. } => {
                    use super::ir::BinOp;
                    match op {
                        // 比较运算总是返回Bool类型
                        BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                            vec![Type::Bool]
                        }
                        // 逻辑运算返回Bool类型
                        BinOp::And | BinOp::Or => vec![Type::Bool],
                        // 算术运算结果类型与操作数相同
                        _ => vec![self.dfg.value_type(*lhs)],
                    }
                }
                InstructionData::Unary { val, .. } => {
                    // 一元运算结果类型与操作数相同
                    vec![self.dfg.value_type(*val)]
                }
                InstructionData::Call { func, .. } => {
                    // 函数调用返回函数签名中的返回类型
                    if let Some(ext_func) = ctx.ext_funcs.get(*func) {
                        // 外部函数调用
                        ext_func.signature.returns.clone()
                    } else {
                        // 内部函数调用或未知函数
                        // 在单函数转换模式下，只能处理当前函数和外部函数
                        // 对于其他情况，返回空向量（可能需要在调用方进行修正）
                        vec![]
                    }
                }
                InstructionData::ReturnCall { func, .. } => {
                    // 尾调用返回被调用函数的返回类型
                    if let Some(ext_func) = ctx.ext_funcs.get(*func) {
                        ext_func.signature.returns.clone()
                    } else {
                        // 调试信息：记录哪个函数没有找到
                        let func_name = &ctx.names[*func];
                        eprintln!(
                            "Warning: ReturnCall function '{}' not found in ext_funcs during type inference",
                            func_name
                        );
                        vec![]
                    }
                }
                InstructionData::Cast { to, .. } => {
                    // 类型转换返回目标类型
                    vec![*to]
                }
                InstructionData::ArrayAlloc { elem, dims, .. } => {
                    // 数组分配返回指针和令牌
                    vec![
                        Type::ArrayPtr {
                            elem: ArrayElemType::from_type(*elem).unwrap(),
                            dims: *dims,
                        },
                        Type::MemToken,
                    ]
                }
                InstructionData::ArrayGet { ptr, .. } => {
                    // 数组读取返回元素类型
                    if let Some(elem_type) = self.dfg.value_type(*ptr).elem_type() {
                        vec![elem_type]
                    } else {
                        vec![self.dfg.value_type(*ptr)] // 非数组类型，直接返回
                    }
                }
                InstructionData::ArrayPut { .. } => {
                    vec![Type::MemToken] // 数组写入返回新的令牌
                }
                InstructionData::ArraySlice { ptr, sdims } => {
                    if let Type::ArrayPtr { elem, dims } = self.dfg.value_type(*ptr) {
                        // 数组切片返回新的数组指针
                        // 计算切片后的维度：如果原始是 N 维，sdims 长度为 M，则结果是 (N-M) 维
                        let sdims_vec = self.dfg.valuevec(*sdims);
                        let sdims_count = sdims_vec.len();

                        // 获取原始维度数据
                        if let Some(original_dims) = ctx.type_dims.get(dims) {
                            // 跳过前 sdims_count 个维度
                            let new_dims_vec: Vec<Option<u32>> =
                                original_dims.iter().skip(sdims_count).cloned().collect();

                            // 创建新的维度
                            let new_dims = ctx.make_u32optvec(new_dims_vec);

                            vec![Type::ArrayPtr {
                                elem,
                                dims: new_dims,
                            }]
                        } else {
                            // 无法获取原始维度，返回原始类型
                            vec![Type::ArrayPtr { elem, dims }]
                        }
                    } else {
                        panic!("Expected ArrayPtr type for array slice");
                    }
                }
                InstructionData::GlobalScalarGet { global, .. } => {
                    // 全局标量读取返回其类型
                    if let Some(elem_type) = self.dfg.value_type(*global).elem_type() {
                        vec![elem_type]
                    } else {
                        vec![self.dfg.value_type(*global)]
                    }
                }
                InstructionData::GlobalScalarSet { .. } => {
                    vec![Type::MemToken] // 全局标量写入返回新的令牌
                }
                _ => {
                    // 其他指令不返回值
                    vec![]
                }
            }
        } else {
            vec![]
        }
    }

    /// 获取块的后继迭代器
    pub fn successors(&self, block: Block) -> impl Iterator<Item = Block> + '_ {
        // 获取块的最后一条指令
        let last_inst = self
            .block_nodes
            .get(block)
            .and_then(|node| node.insts.last().copied());

        // 创建一个收集所有后继的向量
        let mut successors = Vec::new();

        if let Some(inst) = last_inst {
            if let Some(inst_data) = self.dfg.insts.get(inst) {
                use crate::ssa::ir::InstructionData;
                match inst_data {
                    InstructionData::Jump { target } => {
                        successors.push(target.block);
                    }
                    InstructionData::Brif { targets, .. } => {
                        successors.push(targets[0].block);
                        successors.push(targets[1].block);
                    }
                    InstructionData::BranchTable { table, .. } => {
                        if let Some(table_data) = self.dfg.jump_tables.get(*table) {
                            for entry in &table_data.table {
                                successors.push(entry.block);
                            }
                        }
                    }
                    _ => {}
                }
            }
        }

        successors.into_iter()
    }
}
