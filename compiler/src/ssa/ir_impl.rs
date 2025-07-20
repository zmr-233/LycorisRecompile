//! SSA IR 方法实现
use super::ir::*;
use crate::prelude::*;
use core::panic;
use std::collections::HashSet;

//==============================================================================
// 类型系统 -- 无
//==============================================================================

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
    pub fn as_inst(&self) -> Option<InstructionRef> {
        match self {
            Value::Inst { inst } => Some(*inst),
            _ => None,
        }
    }

    pub fn unit_val() -> Value {
        Value::Const {
            c: ConstValue::Unit,
        }
    }

    pub fn bool_val(val: bool) -> Value {
        Value::Const {
            c: ConstValue::Bool { val },
        }
    }

    pub fn int32_val(val: i32) -> Value {
        Value::Const {
            c: ConstValue::Int32 { val },
        }
    }

    pub fn float32_val(val: f32) -> Value {
        Value::Const {
            c: ConstValue::Float32 { val },
        }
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
// 内存信息
//==============================================================================

impl ArrayDims {
    pub fn new(sizes: Vec<u32>) -> Self {
        let mut strides = vec![1; sizes.len()];

        // 计算步长 -- 行主序
        if sizes.len() > 1 {
            for i in (0..sizes.len() - 1).rev() {
                strides[i] = strides[i + 1] * sizes[i + 1];
            }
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

// InstPool 实现已移至 RefMapPool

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
        Self {
            name,
            signature,
            entry: BasicBlockRef::default(), // 临时值，稍后会设置
            span: None,
            is_external: false,
        }
    }

    /// 创建外部函数（没有函数体）
    pub fn new_external(name: String, signature: FunctionSignature) -> Self {
        Self {
            name,
            signature,
            entry: BasicBlockRef::default(), // 没有入口块
            span: None,
            is_external: true,
        }
    }

    // 基本块操作已移至RefMapPool

    /// 获取函数参数值
    pub fn param(&self, func_ref: FunctionRef, idx: u32) -> Value {
        assert!((idx as usize) < self.signature.params.len());
        Value::FnParam {
            func: func_ref,
            idx,
        }
    }

    /// 获取函数参数类型
    pub fn param_type(&self, idx: u32) -> TypeRef {
        self.signature.params[idx as usize]
    }

    /// 判断是否为外部函数
    pub fn is_external(&self) -> bool {
        self.is_external
    }

    // 块和指令操作已移至RefMapPool
}

impl Module {
    pub fn new(name: String) -> Self {
        let mut ref_pool = RefMapPool::new();

        // 初始化常用类型
        let unit_t = ref_pool.types.intern(&TypeData::Unit);
        let bool_t = ref_pool.types.intern(&TypeData::Bool);
        let int32_t = ref_pool.types.intern(&TypeData::Int32);
        let float32_t = ref_pool.types.intern(&TypeData::Float32);

        Self {
            name,
            ref_pool,
            unit_t,
            bool_t,
            int32_t,
            float32_t,
            entry: None,
            used_external_functions: HashSet::new(),
        }
    }

    /// 设置入口函数
    pub fn set_entry(&mut self, func: FunctionRef) -> Result<(), String> {
        if self.ref_pool.functions[func].name != "main" {
            return Err("Entry function must be named 'main'".to_string());
        }
        self.entry = Some(func);
        Ok(())
    }

    // === 类型管理方法 ===

    /// 获取常用类型
    pub fn unit_ty(&self) -> TypeRef {
        self.unit_t
    }

    pub fn bool_ty(&self) -> TypeRef {
        self.bool_t
    }

    pub fn int32_ty(&self) -> TypeRef {
        self.int32_t
    }

    pub fn float32_ty(&self) -> TypeRef {
        self.float32_t
    }

    /// 创建数组指针类型
    pub fn arptr_ty(&mut self, elem: TypeRef, dims: U32OptVec) -> TypeRef {
        let dims = self.ref_pool.type_dims.intern(&dims);
        self.ref_pool
            .types
            .intern(&TypeData::ArrayPtr { elem, dims })
    }

    /// 获取类型数据
    pub fn get_ty(&self, ty: TypeRef) -> &TypeData {
        &self.ref_pool.types[ty]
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

    pub fn get_dims(&self, dims_ref: U32OptVecRef) -> &U32OptVec {
        &self.ref_pool.type_dims[dims_ref]
    }

    pub fn get_dims_mut(&mut self, dims_ref: U32OptVecRef) -> &mut U32OptVec {
        &mut self.ref_pool.type_dims[dims_ref]
    }

    /// 验证模块中不存在占位符 -- 发现占位符说明SSA构造有严重问题
    pub fn validate_no_placeholders(&self) -> Result<(), String> {
        for (_func_ref, func) in &self.ref_pool.functions {
            // 跳过外部函数
            if func.is_external {
                continue;
            }

            for (block_ref, block) in &self.ref_pool.basic_blocks {
                // 检查终结指令中的值
                match &block.terminator {
                    Terminator::Jump { args, .. } => {
                        for arg in &self.ref_pool.value_vecs[*args] {
                            if let Value::Placeholder { id } = arg {
                                return Err(format!(
                                    "Found placeholder @placeholder.{} in jump args of block {} in function '{}'",
                                    id, block_ref, func.name
                                ));
                            }
                        }
                    }
                    Terminator::Branch {
                        cond,
                        then_args,
                        else_args,
                        ..
                    } => {
                        if let Value::Placeholder { id } = cond {
                            return Err(format!(
                                "Found placeholder @placeholder.{} in branch condition of block {} in function '{}'",
                                id, block_ref, func.name
                            ));
                        }
                        for arg in &self.ref_pool.value_vecs[*then_args] {
                            if let Value::Placeholder { id } = arg {
                                return Err(format!(
                                    "Found placeholder @placeholder.{} in branch then args of block {} in function '{}'",
                                    id, block_ref, func.name
                                ));
                            }
                        }
                        for arg in &self.ref_pool.value_vecs[*else_args] {
                            if let Value::Placeholder { id } = arg {
                                return Err(format!(
                                    "Found placeholder @placeholder.{} in branch else args of block {} in function '{}'",
                                    id, block_ref, func.name
                                ));
                            }
                        }
                    }
                    Terminator::Return { value: Some(val) } => {
                        if let Value::Placeholder { id } = val {
                            return Err(format!(
                                "Found placeholder @placeholder.{} in return value of block {} in function '{}'",
                                id, block_ref, func.name
                            ));
                        }
                    }
                    _ => {}
                }

                // 检查普通指令中的值
                for inst_ref in &block.insts {
                    if let Some(inst_data) = self.ref_pool.instructions.get(*inst_ref) {
                        self.validate_instruction_values(
                            &inst_data.inst,
                            *inst_ref,
                            func.name.as_str(),
                        )?;
                    }
                }
            }
        }
        Ok(())
    }

    /// 验证指令中的值不包含占位符
    fn validate_instruction_values(
        &self,
        inst: &Instruction,
        inst_ref: InstructionRef,
        func_name: &str,
    ) -> Result<(), String> {
        let check_value = |val: &Value| -> Result<(), String> {
            if let Value::Placeholder { id } = val {
                return Err(format!(
                    "Found placeholder @placeholder.{} in instruction %inst.{} in function '{}'",
                    id, inst_ref, func_name
                ));
            }
            Ok(())
        };

        match inst {
            Instruction::Binary { lhs, rhs, .. } => {
                check_value(lhs)?;
                check_value(rhs)?;
            }
            Instruction::Unary { val, .. } => {
                check_value(val)?;
            }
            Instruction::Call { args, .. } => {
                for arg in &self.ref_pool.value_vecs[*args] {
                    check_value(arg)?;
                }
            }
            Instruction::Cast { val, .. } => {
                check_value(val)?;
            }
            Instruction::GlobalGet { mem, global } => {
                check_value(mem)?;
                check_value(global)?;
            }
            Instruction::GlobalSet { mem, global, value } => {
                check_value(mem)?;
                check_value(global)?;
                check_value(value)?;
            }
            Instruction::ArrayAlloc { mem, init, .. } => {
                check_value(mem)?;
                if let ArrayInit::List { vals } = init {
                    for val in &self.ref_pool.value_vecs[*vals] {
                        check_value(val)?;
                    }
                }
            }
            Instruction::ArrayGet { mem, ptr, indices } => {
                check_value(mem)?;
                check_value(ptr)?;
                for idx in &self.ref_pool.value_vecs[*indices] {
                    check_value(idx)?;
                }
            }
            Instruction::ArrayPut {
                mem,
                ptr,
                indices,
                value,
            } => {
                check_value(mem)?;
                check_value(ptr)?;
                for idx in &self.ref_pool.value_vecs[*indices] {
                    check_value(idx)?;
                }
                check_value(value)?;
            }
        }
        Ok(())
    }

    /// 完成模块的最终化
    /// 进行最终的验证和优化准备
    pub fn finalize(&mut self) -> Result<(), String> {
        // 1. 确保有入口函数
        if self.entry.is_none() {
            // 尝试自动查找main函数
            for (func_ref, func) in &self.ref_pool.functions {
                if func.name == "main" {
                    self.entry = Some(func_ref);
                    break;
                }
            }
            if self.entry.is_none() {
                return Err("No entry function (main) found".to_string());
            }
        }

        // 2. 验证所有函数的SSA性质
        for (_, _func) in &self.ref_pool.functions {
            // 确保所有基本块都有终结指令
            for (_block_ref, block) in &self.ref_pool.basic_blocks {
                match &block.terminator {
                    Terminator::Unreachable => {
                        // Unreachable块是允许的
                    }
                    Terminator::Jump { .. }
                    | Terminator::Branch { .. }
                    | Terminator::Return { .. } => {
                        // 正常的终结指令
                    }
                }
            }
        }

        // 3. 验证 @placeholder 占位符残留
        // 最终的SSA IR中不应该有任何占位符残留
        // 注意: 不可达块中的 @placeholder 通过死代码消除解决

        // 严格placeholder检查 -- 直接panic
        self.validate_no_placeholders()?;

        // 警告模式 -- 只WARN但允许输出
        // if let Err(e) = self.validate_no_placeholders() {
        //     log::warn!(
        //         "SSA contains placeholders (this indicates potential bugs): {}",
        //         e
        //     );
        //     // 继续执行，生成带placeholder的SSA以便调试
        // }

        Ok(())
    }

    // === 类型推断和分析方法 ===

    /// 查找或创建数组类型 - 只读版本，优先查找现有类型
    pub fn get_array_type(&self, elem: TypeRef, dims: U32OptVecRef) -> TypeRef {
        let array_type = TypeData::ArrayPtr { elem, dims };
        // 尝试查找现有的类型
        self.ref_pool
            .types
            .find(&array_type)
            .unwrap_or_else(|| panic!("Array type not found: elem={}, dims={}", elem, dims))
    }

    /// 获取值的类型数据 - 内部辅助方法
    pub fn get_value_type_data(&self, value: &Value) -> TypeData {
        match value {
            Value::Const { c } => match c {
                ConstValue::Unit => TypeData::Unit,
                ConstValue::Bool { .. } => TypeData::Bool,
                ConstValue::Int32 { .. } => TypeData::Int32,
                ConstValue::Float32 { .. } => TypeData::Float32,
            },
            Value::Inst { inst } => {
                let inst_data = self
                    .ref_pool
                    .instructions
                    .get(*inst)
                    .unwrap_or_else(|| panic!("Instruction reference not found: {}", inst));
                self.ref_pool.types[inst_data.ty]
            }
            Value::FnParam { func, idx } => {
                // 从函数签名获取参数类型
                let function = self
                    .ref_pool
                    .functions
                    .get(*func)
                    .unwrap_or_else(|| panic!("Function reference not found: {}", func));
                let param_type = function
                    .signature
                    .params
                    .get(*idx as usize)
                    .unwrap_or_else(|| panic!("Function parameter index {} out of bounds", idx));
                self.ref_pool.types[*param_type]
            }
            Value::BlockParam { block, idx } => {
                // 从基本块获取参数类型
                let bb = self
                    .ref_pool
                    .basic_blocks
                    .get(*block)
                    .unwrap_or_else(|| panic!("Basic block reference not found: {}", block));
                let param_type = bb
                    .params
                    .get(*idx as usize)
                    .unwrap_or_else(|| panic!("Block parameter index {} out of bounds", idx));
                self.ref_pool.types[*param_type]
            }
            Value::ArrayMem { func: _, mem } => {
                // 从数组内存获取类型
                let array_mem = self
                    .ref_pool
                    .array_mems
                    .get(*mem)
                    .unwrap_or_else(|| panic!("Array memory reference not found: {}", mem));
                // 使用数组内存中的实际维度信息
                // 将ArrayDims转换为U32OptVec格式
                let dims_vec: Vec<Option<u32>> = array_mem
                    .dims
                    .sizes
                    .iter()
                    .map(|&size| Some(size))
                    .collect();
                let dims_ref = self
                    .ref_pool
                    .type_dims
                    .find(&dims_vec)
                    .unwrap_or_else(|| panic!("Array dimension reference not found"));
                TypeData::ArrayPtr {
                    elem: array_mem.base_type,
                    dims: dims_ref,
                }
            }
            Value::GlobalSymbol { sym } => {
                let global = self
                    .ref_pool
                    .globals
                    .get(*sym)
                    .unwrap_or_else(|| panic!("Global symbol reference not found: {}", sym));
                self.ref_pool.types[global.ty]
            }
            Value::GlobalMem { mem } => {
                // 从全局数组内存获取类型
                let array_mem =
                    self.ref_pool.array_mems.get(*mem).unwrap_or_else(|| {
                        panic!("Global array memory reference not found: {}", mem)
                    });
                // 使用数组内存中的实际维度信息
                let dims_vec: Vec<Option<u32>> = array_mem
                    .dims
                    .sizes
                    .iter()
                    .map(|&size| Some(size))
                    .collect();
                let dims_ref = self
                    .ref_pool
                    .type_dims
                    .find(&dims_vec)
                    .unwrap_or_else(|| panic!("Global array dimension reference not found"));
                TypeData::ArrayPtr {
                    elem: array_mem.base_type,
                    dims: dims_ref,
                }
            }
            Value::Placeholder { id } => {
                panic!(
                    "Placeholder values should not exist after PSSA->SSA conversion: placeholder.{}",
                    id
                );
            }
        }
    }
}

//==============================================================================
// RefMapPool 实现
//==============================================================================

impl Default for RefMapPool {
    fn default() -> Self {
        Self {
            types: RefMap::with_key(),
            type_dims: RefMap::with_key(),
            value_vecs: RefMap::with_key(),
            global_init_vecs: RefMap::with_key(),
            u32_vecs: RefMap::with_key(),
            instructions: RefMap::with_key(),
            inst_metadata: RefSecMap::new(),
            basic_blocks: RefMap::with_key(),
            functions: RefMap::with_key(),
            globals: RefMap::with_key(),
            array_mems: RefMap::with_key(),
            ssa_construction_info_map: RefSecMap::new(),
        }
    }
}

impl RefMapPool {
    pub fn new() -> Self {
        Self::default()
    }

    // === ValueVec统一管理接口 ===

    /// 统一的ValueVec插入 - 使用intern避免重复
    pub fn intern_values(&mut self, values: ValueVec) -> ValueVecRef {
        self.value_vecs.intern(&values)
    }

    /// 获取ValueVec
    pub fn get_values(&self, vref: ValueVecRef) -> &ValueVec {
        &self.value_vecs[vref]
    }

    // === 语义化访问方法（保持清晰的语义） ===

    /// 函数调用参数
    pub fn get_call_args(&self, vref: ValueVecRef) -> &ValueVec {
        self.get_values(vref)
    }

    /// 数组索引
    pub fn get_array_indices(&self, vref: ValueVecRef) -> &ValueVec {
        self.get_values(vref)
    }

    /// 跳转参数  
    pub fn get_jump_args(&self, vref: ValueVecRef) -> &ValueVec {
        self.get_values(vref)
    }

    /// 分支参数
    pub fn get_branch_args(&self, vref: ValueVecRef) -> &ValueVec {
        self.get_values(vref)
    }

    // === 快捷访问方法 ===

    /// 创建指令
    pub fn create_inst(
        &mut self,
        inst: Instruction,
        ty: TypeRef,
        span: Option<Span>,
    ) -> InstructionRef {
        let inst_data = InstData { inst, ty, span };
        let inst_ref = self.instructions.intern(&inst_data);
        // 为这个指令引用添加元数据（如果不存在）
        if !self.inst_metadata.contains_key(inst_ref) {
            let metadata = InstMetadata::default();
            self.inst_metadata.insert(inst_ref, metadata);
        }
        inst_ref
    }

    /// 获取指令
    pub fn get_inst(&self, inst: InstructionRef) -> &InstData {
        &self.instructions[inst]
    }

    /// 创建基本块
    pub fn create_block(&mut self) -> BasicBlockRef {
        let new_block = BasicBlock::new();
        self.basic_blocks.insert(new_block) // 使用insert()创建唯一的基本块
    }

    /// 获取基本块
    pub fn get_block(&self, block: BasicBlockRef) -> &BasicBlock {
        &self.basic_blocks[block]
    }

    /// 获取基本块（可变引用）
    pub fn get_block_mut(&mut self, block: BasicBlockRef) -> &mut BasicBlock {
        &mut self.basic_blocks[block]
    }

    /// 获取指令类型
    pub fn type_of(&self, inst: InstructionRef) -> TypeRef {
        self.instructions[inst].ty
    }

    /// 获取指令使用的值
    pub fn uses(&self, inst: InstructionRef) -> Vec<&Value> {
        let inst_data = self.get_inst(inst);
        match &inst_data.inst {
            Instruction::Binary { lhs, rhs, .. } => vec![lhs, rhs],
            Instruction::Unary { val, .. } => vec![val],
            Instruction::Call { args, .. } => self.value_vecs[*args].iter().collect(),
            Instruction::Cast { val, .. } => vec![val],
            Instruction::GlobalGet { mem, global } => vec![mem, global],
            Instruction::GlobalSet { mem, global, value } => vec![mem, global, value],
            Instruction::ArrayAlloc { mem, .. } => vec![mem],
            Instruction::ArrayGet {
                mem, ptr, indices, ..
            } => {
                let mut uses = vec![mem, ptr];
                uses.extend(self.value_vecs[*indices].iter());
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
                uses.extend(self.value_vecs[*indices].iter());
                uses.push(value);
                uses
            }
        }
    }

    /// 判断指令是否有副作用
    pub fn is_side_effect(&self, inst: InstructionRef) -> bool {
        matches!(
            self.get_inst(inst).inst,
            Instruction::Call { .. }
                | Instruction::ArrayAlloc { .. }
                | Instruction::ArrayPut { .. }
        )
    }

    // === SSA Construction Info 管理方法 ===

    /// 获取函数的SSA构造信息
    pub fn get_ssa_construction_info(&self, func_ref: FunctionRef) -> Option<&SSAConstructionInfo> {
        self.ssa_construction_info_map.get(func_ref)
    }

    /// 获取函数的SSA构造信息（可变引用）
    pub fn get_ssa_construction_info_mut(
        &mut self,
        func_ref: FunctionRef,
    ) -> Option<&mut SSAConstructionInfo> {
        self.ssa_construction_info_map.get_mut(func_ref)
    }

    /// 设置函数的SSA构造信息
    pub fn set_ssa_construction_info(&mut self, func_ref: FunctionRef, info: SSAConstructionInfo) {
        self.ssa_construction_info_map.insert(func_ref, info);
    }

    /// 移除函数的SSA构造信息
    pub fn remove_ssa_construction_info(
        &mut self,
        func_ref: FunctionRef,
    ) -> Option<SSAConstructionInfo> {
        self.ssa_construction_info_map.remove(func_ref)
    }

    /// 检查函数是否有SSA构造信息
    pub fn has_ssa_construction_info(&self, func_ref: FunctionRef) -> bool {
        self.ssa_construction_info_map.contains_key(func_ref)
    }
}
