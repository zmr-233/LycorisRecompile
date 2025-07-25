//! SSA IR 方法实现
use super::ir::*;
use crate::prelude::*;
use std::collections::HashSet;

//==============================================================================
// 值系统
//==============================================================================

impl Value {
    /// 判断是否为常量
    pub fn is_const(&self) -> bool {
        matches!(self, Value::Const { .. })
    }

    /// 判断是否为指令结果
    pub fn is_inst(&self) -> bool {
        matches!(self, Value::Inst { .. })
    }

    /// 获取指令引用 -- 如果是指令结果
    pub fn as_inst(&self) -> Option<(Inst, u32)> {
        match self {
            Value::Inst { inst, idx, .. } => Some((*inst, *idx)),
            _ => None,
        }
    }

    /// 获取值的类型
    pub fn ty(&self) -> Type {
        match self {
            Value::Const { ty, .. } => *ty,
            Value::Inst { ty, .. } => *ty,
            Value::FnParam { ty, .. } => *ty,
            Value::BlockParam { ty, .. } => *ty,
            Value::GlobalSymbol { ty, .. } => *ty,
            Value::Placeholder { ty, .. } => *ty,
        }
    }

    /// 创建常量值的便捷方法
    pub fn unit_val(ty: Type) -> Value {
        Value::Const {
            ty,
            c: ConstValue::Unit,
        }
    }

    pub fn bool_val(ty: Type, val: bool) -> Value {
        Value::Const {
            ty,
            c: ConstValue::Bool { val },
        }
    }

    pub fn int32_val(ty: Type, val: i32) -> Value {
        Value::Const {
            ty,
            c: ConstValue::Int32 { val },
        }
    }

    pub fn float32_val(ty: Type, val: f32) -> Value {
        Value::Const {
            ty,
            c: ConstValue::Float32 { val },
        }
    }

    pub fn fnp_val(ty: Type, func: Func, idx: u32) -> Value {
        Value::FnParam { ty, func, idx }
    }

    pub fn bbp_val(ty: Type, block: Block, idx: u32) -> Value {
        Value::BlockParam { ty, block, idx }
    }

    /// 创建占位符值
    pub fn placeholder(ty: Type, id: i32) -> Value {
        Value::Placeholder { ty, id }
    }
}

impl ConstValue {
    const EPSILON: f32 = 1e-6;

    fn float_eq(a: f32, b: f32) -> bool {
        (a - b).abs() < Self::EPSILON
    }

    pub fn is_zero(&self) -> bool {
        match self {
            ConstValue::Unit => true,
            ConstValue::Bool { val } => !val,
            ConstValue::Int32 { val } => *val == 0,
            ConstValue::Float32 { val } => val.abs() < Self::EPSILON,
        }
    }
}

impl PartialEq for ConstValue {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (ConstValue::Unit, ConstValue::Unit) => true,
            (ConstValue::Bool { val: a }, ConstValue::Bool { val: b }) => a == b,
            (ConstValue::Int32 { val: a }, ConstValue::Int32 { val: b }) => a == b,
            (ConstValue::Float32 { val: a }, ConstValue::Float32 { val: b }) => {
                Self::float_eq(*a, *b)
            }
            _ => false,
        }
    }
}

impl Eq for ConstValue {}

impl std::hash::Hash for ConstValue {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        match self {
            ConstValue::Unit => {
                0u8.hash(state);
            }
            ConstValue::Bool { val: b } => {
                1u8.hash(state);
                b.hash(state);
            }
            ConstValue::Int32 { val: i } => {
                2u8.hash(state);
                i.hash(state);
            }
            ConstValue::Float32 { val: f } => {
                3u8.hash(state);
                // 浮点数的hash需要特殊处理，因为NaN != NaN
                if f.is_nan() {
                    // 所有NaN都映射到同一个hash值
                    0u32.hash(state);
                } else {
                    // 使用位表示进行hash，避免-0.0和+0.0的问题
                    f.to_bits().hash(state);
                }
            }
        }
    }
}

//==============================================================================
// 核心模块结构
//==============================================================================

impl BlockNode {
    pub fn add_param(&mut self, ty: Type) -> u32 {
        let idx = self.params.len() as u32;
        self.params.push(ty);
        idx
    }
}

impl FuncNode {
    /// 创建外部函数（没有函数体）
    pub fn new_external(name: String, signature: FunctionSignature) -> Self {
        Self {
            name,
            signature,
            entry: Block::default(), // 没有入口块
            span: None,
            is_external: true,
            reads: HashSet::new(),
            writes: HashSet::new(),
            modified_params: HashSet::new(),
            next_index: 0,
        }
    }
}

impl Module {
    /// 创建新的模块
    pub fn new(name: String) -> Self {
        let mut pool = RefMapPool {
            types: RefMap::new(),
            type_dims: RefMap::new(),
            value_vecs: RefMap::new(),
            insts: RefMap::new(),
            inst_nodes: RefSecMap::new(),
            blocks: RefMap::new(),
            functions: RefMap::new(),
            globals: RefMap::new(),
        };

        // 创建基础类型
        let unit_t = pool.types.insert(TypeNode::Unit);
        let bool_t = pool.types.insert(TypeNode::Bool);
        let int32_t = pool.types.insert(TypeNode::Int32);
        let float32_t = pool.types.insert(TypeNode::Float32);
        let mem_token_t = pool.types.insert(TypeNode::MemToken);

        Self {
            name,
            pool,
            unit_t,
            bool_t,
            int32_t,
            float32_t,
            mem_token_t,
            entry: None,
            used_extfuncs: HashSet::new(),
        }
    }

    /// 获取类型
    pub fn get_ty(&self, ty: Type) -> &TypeNode {
        &self.pool.types[ty]
    }

    pub fn get_block(&self, block: Block) -> &BlockNode {
        &self.pool.blocks[block]
    }

    pub fn get_mut_block(&mut self, block: Block) -> &mut BlockNode {
        &mut self.pool.blocks[block]
    }
    //==============================================================================
    // 类型系统 -- 无
    //==============================================================================

    pub fn unit_ty(&self) -> Type {
        self.unit_t
    }

    pub fn bool_ty(&self) -> Type {
        self.bool_t
    }

    pub fn int32_ty(&self) -> Type {
        self.int32_t
    }

    pub fn float32_ty(&self) -> Type {
        self.float32_t
    }

    pub fn token_ty(&self) -> Type {
        self.mem_token_t
    }

    /// 创建数组指针类型
    pub fn arptr_ty(&mut self, elem: Type, dims: U32OptVec) -> Type {
        let array_type = TypeNode::ArrayPtr { elem, dims };
        self.pool.types.intern(&array_type)
    }

    pub fn inst_block(&self, inst: Inst) -> Block {
        self.pool.inst_nodes[inst].block
    }

    pub fn block_params(&self, block: Block) -> &[Type] {
        self.pool.blocks[block].params.as_slice()
    }

    pub fn append_block_param(&mut self, block: Block, ty: Type) -> ValueToken {
        let tyd = self.get_ty(ty);
        match *tyd {
            TypeNode::ArrayPtr { .. } => {
                let token_ty = self.token_ty();
                let bb = self.get_mut_block(block);
                let (idx0, idx1) = (bb.add_param(ty), bb.add_param(token_ty));
                (
                    Value::bbp_val(ty, block, idx0),
                    Some(Value::bbp_val(token_ty, block, idx1)),
                )
            }
            _ => {
                let bb = self.get_mut_block(block);
                let idx = bb.add_param(ty);
                (Value::bbp_val(ty, block, idx), None)
            }
        }
    }

    /// 移除块参数
    /// 返回是否成功移除
    pub fn remove_block_param(&mut self, block: Block, idx: u32) -> bool {
        let bb = self.get_mut_block(block);
        let idx = idx as usize;
        if idx < bb.params.len() {
            bb.params.remove(idx);
            true
        } else {
            false
        }
    }
}
