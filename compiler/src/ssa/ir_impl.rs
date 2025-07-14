//! SSA IR 方法实现
use super::ir::*;
use crate::prelude::*;

//==============================================================================
// 类型系统
//==============================================================================

impl TypePool {
    pub fn new() -> Self {
        let mut types: RefMap<TypeRef, TypeData> = RefMap::with_key();
        let unit_ty = types.insert(TypeData::Unit);
        let bool_ty = types.insert(TypeData::Bool);
        let int32_ty = types.insert(TypeData::Int32);
        let float32_ty = types.insert(TypeData::Float32);
        Self {
            types,
            unit_ty,
            bool_ty,
            int32_ty,
            float32_ty,
        }
    }

    pub fn unit_ty(&self) -> TypeRef {
        self.unit_ty
    }

    pub fn bool_ty(&self) -> TypeRef {
        self.bool_ty
    }

    pub fn int32_ty(&self) -> TypeRef {
        self.int32_ty
    }

    pub fn float32_ty(&self) -> TypeRef {
        self.float32_ty
    }

    // 注意: intern 最坏时间复杂度会达 O(n)
    pub fn arptr_ty(&mut self, elem: TypeRef, dims: Vec<Option<u32>>) -> TypeRef {
        self.types.intern(TypeData::ArrayPtr { elem, dims })
    }

    pub fn get_ty(&self, ty: TypeRef) -> &TypeData {
        &self.types[ty]
    }

    /// 获取类型字节大小
    pub fn size_ty(&self, ty: TypeRef) -> u32 {
        match self.get_ty(ty) {
            TypeData::Unit => 0,
            TypeData::Bool => 1,
            TypeData::Int32 => 4,
            TypeData::Float32 => 4,
            TypeData::ArrayPtr { .. } => 8,
        }
    }

    pub fn is_numeric(&self, ty: TypeRef) -> bool {
        matches!(self.get_ty(ty), TypeData::Int32 | TypeData::Float32)
    }

    pub fn is_int32(&self, ty: TypeRef) -> bool {
        matches!(self.get_ty(ty), TypeData::Int32)
    }

    pub fn is_float32(&self, ty: TypeRef) -> bool {
        matches!(self.get_ty(ty), TypeData::Float32)
    }
}

//==============================================================================
// 值系统
//==============================================================================

impl Default for ValuePool {
    fn default() -> Self {
        Self {
            constants: RefMap::with_key(),
        }
    }
}

impl Value {
    /// 判断是否为常量
    pub fn is_const(&self) -> bool {
        matches!(self, Value::Const(_))
    }

    /// 判断是否为指令结果
    pub fn is_inst(&self) -> bool {
        matches!(self, Value::Inst(_))
    }

    /// 获取指令引用 -- 如果是指令结果
    pub fn as_inst(&self) -> Option<InstructionRef> {
        match self {
            Value::Inst(inst) => Some(*inst),
            _ => None,
        }
    }
}

//==============================================================================
// 内存信息
//==============================================================================

impl ArrayDims {
    pub fn new(sizes: Vec<u32>) -> Self {
        let mut strides = vec![1; sizes.len()];

        // 计算步长 -- 行主序
        for i in (0..sizes.len() - 1).rev() {
            strides[i] = strides[i + 1] * sizes[i + 1];
        }

        Self { sizes, strides }
    }

    /// 计算线性索引
    pub fn linearize(&self, indices: &[u32]) -> u32 {
        assert_eq!(indices.len(), self.sizes.len());

        let mut offset = 0;
        for (i, &idx) in indices.iter().enumerate() {
            assert!(idx < self.sizes[i]);
            offset += idx * self.strides[i];
        }
        offset
    }

    /// 获取总元素数
    pub fn total_elems(&self) -> u32 {
        self.sizes.iter().product()
    }
}

//==============================================================================
// 操作集
//==============================================================================

impl Default for InstPool {
    fn default() -> Self {
        Self {
            insts: RefMap::with_key(),
            metadata: RefSecMap::new(),
        }
    }
}

//==============================================================================
// 指令集
//==============================================================================

impl InstPool {
    /// 创建新指令
    pub fn create_inst(
        &mut self,
        inst: Instruction,
        ty: TypeRef,
        span: Option<Span>,
    ) -> InstructionRef {
        let inst_ref = self.insts.insert(InstData { inst, ty, span });

        let metadata = InstMetadata::default(); // 设置默认元数据

        self.metadata.insert(inst_ref, metadata);
        inst_ref
    }

    /// 获取指令
    pub fn get_inst(&self, inst: InstructionRef) -> &InstData {
        &self.insts[inst]
    }

    /// 获取指令类型
    pub fn type_of(&self, inst: InstructionRef) -> TypeRef {
        self.insts[inst].ty
    }
}

impl Default for InstMetadata {
    fn default() -> Self {
        Self {}
    }
}

impl Instruction {
    /// 获取指令使用的值
    pub fn uses(&self) -> Vec<&Value> {
        match self {
            Instruction::Binary { lhs, rhs, .. } => vec![lhs, rhs],
            Instruction::Unary { val, .. } => vec![val],
            Instruction::Call { args, .. } => args.iter().collect(),
            Instruction::Cast { val, .. } => vec![val],
            Instruction::ArrayAlloc { mem, .. } => vec![mem],
            Instruction::ArrayGet { ptr, indices, .. } => {
                let mut uses = vec![ptr];
                uses.extend(indices.iter());
                uses
            }
            Instruction::ArrayPut {
                mem,
                ptr,
                indices,
                value,
                ..
            } => {
                let mut uses = vec![mem, ptr];
                uses.extend(indices.iter());
                uses.push(value);
                uses
            }
            Instruction::LoadGlobal { .. } => vec![],
        }
    }

    /// 判断指令是否有副作用
    pub fn is_side_effect(&self) -> bool {
        matches!(
            self,
            Instruction::Call { .. }
                | Instruction::ArrayAlloc { .. }
                | Instruction::ArrayPut { .. }
        )
    }
}

//==============================================================================
// 核心模块结构
//==============================================================================

impl BasicBlock {
    pub fn new() -> Self {
        Self {
            params: Vec::new(),
            insts: Vec::new(),
            terminator: Terminator::Unreachable,
            span: None,
        }
    }

    /// 添加块参数
    pub fn add_param(&mut self, ty: TypeRef) -> u32 {
        let idx = self.params.len() as u32;
        self.params.push(ty);
        idx
    }

    pub fn push_inst(&mut self, inst: InstructionRef) {
        self.insts.push(inst);
    }

    pub fn set_terminator(&mut self, term: Terminator) {
        self.terminator = term;
    }
}

impl Function {
    pub fn new(name: String, signature: FunctionSignature) -> Self {
        let mut blocks = RefMap::with_key();
        let entry = blocks.insert(BasicBlock::new());

        Self {
            name,
            signature,
            blocks,
            insts: InstPool::default(),
            values: ValuePool {
                constants: RefMap::with_key(),
            },
            array_mems: RefMap::with_key(),
            entry,
            span: None,
        }
    }

    /// 创建新基本块
    pub fn create_block(&mut self) -> BasicBlockRef {
        self.blocks.insert(BasicBlock::new())
    }

    /// 获取函数参数值
    pub fn param(&self, idx: u32) -> Value {
        assert!((idx as usize) < self.signature.params.len());
        Value::FnParam(idx)
    }

    /// 获取函数参数类型
    pub fn param_type(&self, idx: u32) -> TypeRef {
        self.signature.params[idx as usize]
    }
}

impl Module {
    pub fn new(name: String) -> Self {
        Self {
            name,
            globals: RefMap::<GlobalRef, Global>::with_key(),
            functions: RefMap::<FunctionRef, Function>::with_key(),
            types: TypePool::new(),
            entry: None,
        }
    }

    /// 设置入口函数
    pub fn set_entry(&mut self, func: FunctionRef) -> Result<(), String> {
        if self.functions[func].name != "main" {
            return Err("Entry function must be named 'main'".to_string());
        }
        self.entry = Some(func);
        Ok(())
    }
}

//==============================================================================
// IR Builder
//==============================================================================

/// 指令构建器（用于简化IR构建）
pub struct InstBuilder<'a> {
    pub func: &'a mut Function,
    pub block: BasicBlockRef,
}

impl<'a> InstBuilder<'a> {
    /// 创建二元运算
    pub fn binary(&mut self, op: BinaryOp, lhs: Value, rhs: Value, ty: TypeRef) -> Value {
        let inst = Instruction::Binary { op, lhs, rhs };
        let inst_ref = self.func.insts.create_inst(inst, ty, None);
        self.func.blocks[self.block].push_inst(inst_ref);
        Value::Inst(inst_ref)
    }

    /// 创建数组分配
    pub fn array_alloc(
        &mut self,
        array_type: ArrayDesc,
        mem: Value,
        init: ArrayInit,
        result_ty: TypeRef,
    ) -> Value {
        let inst = Instruction::ArrayAlloc {
            desc: array_type,
            mem,
            init,
        };
        let inst_ref = self.func.insts.create_inst(inst, result_ty, None);
        self.func.blocks[self.block].push_inst(inst_ref);
        Value::Inst(inst_ref)
    }

    /// 创建数组读取
    pub fn array_get(&mut self, ptr: Value, indices: Vec<Value>, elem_ty: TypeRef) -> Value {
        let inst = Instruction::ArrayGet { ptr, indices };
        let inst_ref = self.func.insts.create_inst(inst, elem_ty, None);
        self.func.blocks[self.block].push_inst(inst_ref);
        Value::Inst(inst_ref)
    }

    /// 创建数组更新
    pub fn array_put(
        &mut self,
        mem: Value,
        ptr: Value,
        indices: Vec<Value>,
        value: Value,
        result_ty: TypeRef,
    ) -> Value {
        let inst = Instruction::ArrayPut {
            mem,
            ptr,
            indices,
            value,
        };
        let inst_ref = self.func.insts.create_inst(inst, result_ty, None);
        self.func.blocks[self.block].push_inst(inst_ref);
        Value::Inst(inst_ref)
    }

    /// 设置跳转
    pub fn jump(&mut self, target: BasicBlockRef, args: Vec<Value>) {
        self.func.blocks[self.block].set_terminator(Terminator::Jump { target, args });
    }

    /// 设置条件分支
    pub fn branch(
        &mut self,
        cond: Value,
        then_target: BasicBlockRef,
        then_args: Vec<Value>,
        else_target: BasicBlockRef,
        else_args: Vec<Value>,
    ) {
        self.func.blocks[self.block].set_terminator(Terminator::Branch {
            cond,
            then_target,
            then_args,
            else_target,
            else_args,
        });
    }

    /// 设置返回
    pub fn ret(&mut self, value: Option<Value>) {
        self.func.blocks[self.block].set_terminator(Terminator::Return { value });
    }
}
