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
    pub fn as_inst(&self) -> Option<(InstructionRef, u32)> {
        match self {
            Value::Inst { inst, idx, .. } => Some((*inst, *idx)),
            _ => None,
        }
    }

    /// 获取值的类型
    pub fn ty(&self) -> TypeRef {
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
    pub fn unit_val(ty: TypeRef) -> Value {
        Value::Const {
            ty,
            c: ConstValue::Unit,
        }
    }

    pub fn bool_val(ty: TypeRef, val: bool) -> Value {
        Value::Const {
            ty,
            c: ConstValue::Bool { val },
        }
    }

    pub fn int32_val(ty: TypeRef, val: i32) -> Value {
        Value::Const {
            ty,
            c: ConstValue::Int32 { val },
        }
    }

    pub fn float32_val(ty: TypeRef, val: f32) -> Value {
        Value::Const {
            ty,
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

impl ArrayMem {
    /// 创建新的数组内存实例
    pub fn new(source: ArraySource, elem_type: TypeRef, version: u32, is_const: bool) -> Self {
        Self {
            source,
            elem_type,
            version,
            is_const,
        }
    }

    /// 递归查找原始维度 -- 需要Module上下文和访问已访问集合
    pub fn find_original_dims(
        &self,
        module: &Module,
        visited: &mut HashSet<ArrayMemRef>,
        mem_ref: ArrayMemRef,
    ) -> Result<Vec<u32>, String> {
        if visited.contains(&mem_ref) {
            return Err("Circular array slice chain detected".to_string());
        }
        visited.insert(mem_ref);

        match &self.source {
            ArraySource::Instruction { inst } => {
                let inst_data = &module.ref_pool.instructions[*inst];
                match &inst_data {
                    Instruction::ArrayAlloc { dims, .. } => {
                        let dims_vec = &module.ref_pool.type_dims[*dims];
                        Ok(dims_vec.iter().map(|d| d.unwrap_or(0)).collect())
                    }
                    Instruction::ArraySlice { ptr, .. } => {
                        // 需要递归查找ptr的原始维度
                        match ptr {
                            Value::Inst { ty, .. } => {
                                if let TypeData::ArrayPtr { mem, .. } = &module.ref_pool.types[*ty]
                                {
                                    let parent_mem = &module.ref_pool.array_mems[*mem];
                                    parent_mem.find_original_dims(module, visited, *mem)
                                } else {
                                    Err("ArraySlice ptr is not ArrayPtr type".to_string())
                                }
                            }
                            Value::GlobalSymbol { ty, .. } => {
                                if let TypeData::ArrayPtr { mem, .. } = &module.ref_pool.types[*ty]
                                {
                                    let parent_mem = &module.ref_pool.array_mems[*mem];
                                    parent_mem.find_original_dims(module, visited, *mem)
                                } else {
                                    Err("Global ArraySlice ptr is not ArrayPtr type".to_string())
                                }
                            }
                            _ => Err("ArraySlice ptr must be Inst or GlobalSymbol".to_string()),
                        }
                    }
                    _ => Err("ArrayMem source points to non-array instruction".to_string()),
                }
            }
            ArraySource::FnParam { func, idx } => {
                let func_data = &module.ref_pool.functions[*func];
                let param_ty = func_data.signature.params[*idx as usize];
                if let TypeData::ArrayPtr { dims, .. } = &module.ref_pool.types[param_ty] {
                    let dims_vec = &module.ref_pool.type_dims[*dims];
                    Ok(dims_vec.iter().map(|d| d.unwrap_or(0)).collect())
                } else {
                    Err("Function parameter is not ArrayPtr type".to_string())
                }
            }
            ArraySource::BlockParam { block, idx } => {
                let block_data = &module.ref_pool.basic_blocks[*block];
                let param_ty = block_data.params[*idx as usize];
                if let TypeData::ArrayPtr { dims, .. } = &module.ref_pool.types[param_ty] {
                    let dims_vec = &module.ref_pool.type_dims[*dims];
                    Ok(dims_vec.iter().map(|d| d.unwrap_or(0)).collect())
                } else {
                    Err("Block parameter is not ArrayPtr type".to_string())
                }
            }
            ArraySource::Global { symbol } => {
                let global_data = &module.ref_pool.globals[*symbol];
                if let TypeData::ArrayPtr { dims, .. } = &module.ref_pool.types[global_data.ty] {
                    let dims_vec = &module.ref_pool.type_dims[*dims];
                    Ok(dims_vec.iter().map(|d| d.unwrap_or(0)).collect())
                } else {
                    Err("Global symbol is not ArrayPtr type".to_string())
                }
            }
        }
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
        let ty = self.signature.params[idx as usize];
        Value::FnParam {
            ty,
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
            used_extfuncs: HashSet::new(),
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

    /// 创建数组指针类型 - 需要创建新的ArrayMem实例
    pub fn arptr_ty(
        &mut self,
        elem: TypeRef,
        dims: U32OptVec,
        source: ArraySource,
        version: u32,
        is_const: bool,
    ) -> TypeRef {
        let dims_ref = self.ref_pool.type_dims.intern(&dims);
        // 创建新的ArrayMem实例 - 使用insert而不是intern确保唯一性
        let array_mem = ArrayMem::new(source, elem, version, is_const);
        let mem_ref = self.ref_pool.array_mems.insert(array_mem);

        let array_type = TypeData::ArrayPtr {
            elem,
            dims: dims_ref,
            mem: mem_ref,
        };
        self.ref_pool.types.intern(&array_type)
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
                            if let Value::Placeholder { id, .. } = arg {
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
                        if let Value::Placeholder { id, .. } = cond {
                            return Err(format!(
                                "Found placeholder @placeholder.{} in branch condition of block {} in function '{}'",
                                id, block_ref, func.name
                            ));
                        }
                        for arg in &self.ref_pool.value_vecs[*then_args] {
                            if let Value::Placeholder { id, .. } = arg {
                                return Err(format!(
                                    "Found placeholder @placeholder.{} in branch then args of block {} in function '{}'",
                                    id, block_ref, func.name
                                ));
                            }
                        }
                        for arg in &self.ref_pool.value_vecs[*else_args] {
                            if let Value::Placeholder { id, .. } = arg {
                                return Err(format!(
                                    "Found placeholder @placeholder.{} in branch else args of block {} in function '{}'",
                                    id, block_ref, func.name
                                ));
                            }
                        }
                    }
                    Terminator::Return { returns } => {
                        for val in &self.ref_pool.value_vecs[*returns] {
                            if let Value::Placeholder { id, .. } = val {
                                return Err(format!(
                                    "Found placeholder @placeholder.{} in return values of block {} in function '{}'",
                                    id, block_ref, func.name
                                ));
                            }
                        }
                    }
                    _ => {}
                }

                // 检查普通指令中的值
                for inst_ref in &block.insts {
                    if let Some(inst) = self.ref_pool.instructions.get(*inst_ref) {
                        self.validate_instruction_values(inst, *inst_ref, func.name.as_str())?;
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
            if let Value::Placeholder { id, .. } = val {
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
            Instruction::GlobalScalarGet { global } => {
                check_value(global)?;
            }
            Instruction::GlobalScalarSet { global, value } => {
                check_value(global)?;
                check_value(value)?;
            }
            Instruction::ArrayAlloc { init, .. } => {
                if let ArrayInit::List { vals } = init {
                    for val in &self.ref_pool.value_vecs[*vals] {
                        check_value(val)?;
                    }
                }
            }
            Instruction::ArrayGet { ptr, indices, .. } => {
                check_value(ptr)?;
                for idx in &self.ref_pool.value_vecs[*indices] {
                    check_value(idx)?;
                }
            }
            Instruction::ArrayPut {
                ptr,
                indices,
                value,
                ..
            } => {
                check_value(ptr)?;
                for idx in &self.ref_pool.value_vecs[*indices] {
                    check_value(idx)?;
                }
                check_value(value)?;
            }
            Instruction::ArraySlice { ptr, .. } => {
                check_value(ptr)?;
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

    /// 查找数组类型 - 只读版本，要求类型已存在
    pub fn get_array_type(&self, elem: TypeRef, dims: U32OptVecRef, mem: ArrayMemRef) -> TypeRef {
        let array_type = TypeData::ArrayPtr { elem, dims, mem };
        // 尝试查找现有的类型
        self.ref_pool.types.find(&array_type).unwrap_or_else(|| {
            panic!(
                "Array type not found: elem={}, dims={}, mem={}",
                elem, dims, mem
            )
        })
    }

    /// 获取值的类型数据 - 内部辅助方法
    pub fn get_value_type_data(&self, value: &Value) -> TypeData {
        // 在新设计中，所有Value都携带ty字段，所以直接使用
        let ty = value.ty();
        self.ref_pool.types[ty]
    }

    /// 获取值的类型引用 - 便捷方法
    pub fn get_value_type(&self, value: &Value) -> TypeRef {
        value.ty()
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
            array_mems: RefMap::with_key(),
            value_vecs: RefMap::with_key(),
            instructions: RefMap::with_key(),
            instruction_info: RefSecMap::new(),
            basic_blocks: RefMap::with_key(),
            functions: RefMap::with_key(),
            globals: RefMap::with_key(),
            ssa_construct_info: RefSecMap::new(),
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
    pub fn create_inst(&mut self, inst: Instruction, span: Option<Span>) -> InstructionRef {
        let inst_ref = self.instructions.intern(&inst);
        // 为这个指令引用添加元数据
        let info = InstructionInfo { span };
        self.instruction_info.insert(inst_ref, info);
        inst_ref
    }

    /// 获取指令
    pub fn get_inst(&self, inst: InstructionRef) -> &Instruction {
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

    /// 获取指令元信息
    pub fn get_inst_info(&self, inst: InstructionRef) -> Option<&InstructionInfo> {
        self.instruction_info.get(inst)
    }

    /// 推断指令的结果类型 - 根据指令语义和操作数类型
    pub fn infer_inst_result_type(&self, inst: InstructionRef, module: &Module) -> TypeRef {
        let instruction = self.get_inst(inst);
        match instruction {
            Instruction::Binary { op, lhs, rhs } => {
                match op {
                    // 比较运算返回bool
                    Op::Eq | Op::Ne | Op::Lt | Op::Le | Op::Gt | Op::Ge => module.bool_t,
                    // 逻辑运算返回bool
                    Op::And | Op::Or => module.bool_t,
                    // 算术运算返回操作数类型
                    _ => lhs.ty(),
                }
            }
            Instruction::Unary { op, val } => {
                match op {
                    UnaryOp::Not => module.bool_t, // 逻辑非返回bool
                    _ => val.ty(),                 // 其他一元运算返回操作数类型
                }
            }
            Instruction::Cast { to, .. } => *to,
            Instruction::Call { func, .. } => {
                let func_data = &module.ref_pool.functions[*func];
                // 对于多返回值函数，这里返回第一个返回值类型
                // 实际使用时应该通过Value::Inst{idx}来区分
                if func_data.signature.returns.is_empty() {
                    module.unit_t
                } else {
                    func_data.signature.returns[0]
                }
            }
            Instruction::GlobalScalarGet { global } => global.ty(),
            Instruction::GlobalScalarSet { .. } => module.unit_t, // 赋值操作返回unit
            Instruction::ArrayAlloc { elem, dims, .. } => {
                // 创建ArrayPtr类型
                let dims_vec = &module.ref_pool.type_dims[*dims];
                // 为ArrayAlloc创建新的ArrayMem
                let array_mem = ArrayMem::new(
                    ArraySource::Instruction { inst },
                    *elem,
                    0,     // 初始版本号
                    false, // 默认不是常量
                );
                let mem_ref = module
                    .ref_pool
                    .array_mems
                    .find(&array_mem)
                    .unwrap_or_else(|| panic!("ArrayMem not found for ArrayAlloc instruction"));

                let array_type = TypeData::ArrayPtr {
                    elem: *elem,
                    dims: *dims,
                    mem: mem_ref,
                };
                module
                    .ref_pool
                    .types
                    .find(&array_type)
                    .unwrap_or_else(|| panic!("ArrayPtr type not found"))
            }
            Instruction::ArrayGet { ptr, .. } => {
                // ArrayGet返回元素类型
                if let TypeData::ArrayPtr { elem, .. } = &module.ref_pool.types[ptr.ty()] {
                    *elem
                } else {
                    panic!("ArrayGet ptr is not ArrayPtr type")
                }
            }
            Instruction::ArrayPut { ptr, .. } => {
                // ArrayPut返回新的数组指针，类型和原来相同但版本号不同
                ptr.ty()
            }
            Instruction::ArraySlice { ptr, sdims } => {
                // ArraySlice返回新的ArrayPtr类型
                if let TypeData::ArrayPtr {
                    elem,
                    dims: _,
                    mem: _,
                } = &module.ref_pool.types[ptr.ty()]
                {
                    // 计算切片后的dims
                    let original_dims = &module.ref_pool.type_dims[*sdims];
                    let sliced_dims: Vec<Option<u32>> = original_dims
                        .iter()
                        .filter(|&&d| d.is_none()) // 只保留None维度
                        .copied()
                        .collect();
                    let sliced_dims_ref = module
                        .ref_pool
                        .type_dims
                        .find(&sliced_dims)
                        .unwrap_or_else(|| panic!("Sliced dims not found"));

                    // 创建新的ArrayMem for slice
                    let slice_mem = ArrayMem::new(
                        ArraySource::Instruction { inst },
                        *elem,
                        0, // 版本号
                        false,
                    );
                    let slice_mem_ref = module
                        .ref_pool
                        .array_mems
                        .find(&slice_mem)
                        .unwrap_or_else(|| panic!("Slice ArrayMem not found"));

                    let slice_type = TypeData::ArrayPtr {
                        elem: *elem,
                        dims: sliced_dims_ref,
                        mem: slice_mem_ref,
                    };
                    module
                        .ref_pool
                        .types
                        .find(&slice_type)
                        .unwrap_or_else(|| panic!("Slice ArrayPtr type not found"))
                } else {
                    panic!("ArraySlice ptr is not ArrayPtr type")
                }
            }
        }
    }

    /// 获取指令使用的值
    pub fn uses(&self, inst: InstructionRef) -> Vec<&Value> {
        let instruction = self.get_inst(inst);
        match instruction {
            Instruction::Binary { lhs, rhs, .. } => vec![lhs, rhs],
            Instruction::Unary { val, .. } => vec![val],
            Instruction::Call { args, .. } => self.value_vecs[*args].iter().collect(),
            Instruction::Cast { val, .. } => vec![val],
            Instruction::GlobalScalarGet { global } => vec![global],
            Instruction::GlobalScalarSet { global, value } => vec![global, value],
            Instruction::ArrayAlloc { .. } => vec![], // ArrayAlloc不使用其他值
            Instruction::ArrayGet { ptr, indices, .. } => {
                let mut uses = vec![ptr];
                uses.extend(self.value_vecs[*indices].iter());
                uses
            }
            Instruction::ArrayPut {
                ptr,
                indices,
                value,
                ..
            } => {
                let mut uses = vec![ptr];
                uses.extend(self.value_vecs[*indices].iter());
                uses.push(value);
                uses
            }
            Instruction::ArraySlice { ptr, .. } => vec![ptr],
        }
    }

    /// 判断指令是否有副作用
    pub fn is_side_effect(&self, inst: InstructionRef) -> bool {
        matches!(
            self.get_inst(inst),
            Instruction::Call { .. }
                | Instruction::ArrayAlloc { .. }
                | Instruction::ArrayPut { .. }
                | Instruction::GlobalScalarSet { .. }
        )
    }

    // === SSA Construction Info 管理方法 ===

    /// 获取函数的SSA构造信息
    pub fn get_ssa_construct_info(&self, func_ref: FunctionRef) -> Option<&SSAConstructInfo> {
        self.ssa_construct_info.get(func_ref)
    }

    /// 获取函数的SSA构造信息（可变引用）
    pub fn get_ssa_construct_info_mut(
        &mut self,
        func_ref: FunctionRef,
    ) -> Option<&mut SSAConstructInfo> {
        self.ssa_construct_info.get_mut(func_ref)
    }

    /// 设置函数的SSA构造信息
    pub fn set_ssa_construct_info(&mut self, func_ref: FunctionRef, info: SSAConstructInfo) {
        self.ssa_construct_info.insert(func_ref, info);
    }

    /// 移除函数的SSA构造信息
    pub fn remove_ssa_construct_info(&mut self, func_ref: FunctionRef) -> Option<SSAConstructInfo> {
        self.ssa_construct_info.remove(func_ref)
    }

    /// 检查函数是否有SSA构造信息
    pub fn has_ssa_construct_info(&self, func_ref: FunctionRef) -> bool {
        self.ssa_construct_info.contains_key(func_ref)
    }
}
