use super::ir::*;
use crate::prelude::*;
use std::collections::HashMap;
use std::hash::{Hash, Hasher}; // 1. 添加这个导入

impl SSAContext {
    pub fn new() -> Self {
        let mut types = RefMap::with_key(); // 修正：使用 with_key() 来创建具有特定键类型(TypeRef)的 RefMap
        let unit_ty = types.insert(TypeData::Unit);
        let bool_ty = types.insert(TypeData::Bool);
        let int32_ty = types.insert(TypeData::Int32);
        let uint32_ty = types.insert(TypeData::UInt32);
        let f32_ty = types.insert(TypeData::Float32);

        Self {
            types,
            functions: RefMap::with_key(),
            blocks: RefMap::with_key(), // 初始化全局块存储
            globals: RefMap::with_key(),
            mem_regions: RefMap::with_key(),
            pointer_cache: HashMap::new(),
            block_owner: HashMap::new(), // 初始化新的 block_owner 映射
            unit_ty,
            bool_ty,
            int32_ty,
            uint32_ty,
            f32_ty,
        }
    }

    /// 获取或创建一个指向给定类型的指针类型。
    pub fn get_pointer_type(&mut self, pointee: TypeRef) -> TypeRef {
        // 默认为栈地址空间
        let space = AddressSpace::Stack;
        if let Some(ptr_ty) = self.pointer_cache.get(&(pointee, space.clone())) {
            return *ptr_ty;
        }

        let ptr_type_data = TypeData::Ptr {
            pointee,
            space: space.clone(),
        };
        let ptr_ty_ref = self.types.insert(ptr_type_data);
        self.pointer_cache.insert((pointee, space), ptr_ty_ref);
        ptr_ty_ref
    }

    /// 从指针类型获取其指向的类型。
    pub fn get_pointee_type(&self, ptr_ty: TypeRef) -> CEResult<TypeRef> {
        match &self.types[ptr_ty] {
            TypeData::Ptr { pointee, .. } => Ok(*pointee),
            _ => Err(CompilerError::ssa_gen_error(format!(
                "类型 {:?} 不是指针类型",
                self.types[ptr_ty]
            ))),
        }
    }

    /// 获取一个类型的（对齐后）大小。
    /// 这是一个简化的实现，假设32位架构。
    pub fn get_type_size(&self, ty: TypeRef) -> u32 {
        match &self.types[ty] {
            TypeData::Unit => 0,
            TypeData::Bool => 1,
            TypeData::Int32 | TypeData::UInt32 => 4,
            TypeData::Float32 => 4,
            TypeData::Ptr { .. } => 4, // 32-bit pointers
            TypeData::Aggregate(agg) => match agg.kind {
                AggKind::Array(ArrayLen::Const(len)) => {
                    let elem_ty = agg.fields[0];
                    len * self.get_type_size(elem_ty)
                }
                _ => unimplemented!("无法计算动态数组或元组的大小"),
            },
            _ => unimplemented!("无法计算类型 {:?} 的大小", self.types[ty]),
        }
    }

    /// 格式化输出 SSA IR
    pub fn format(&self) -> String {
        let mut output = String::new();

        // 输出类型定义
        output.push_str("=== Types ===\n");
        for (type_ref, type_data) in &self.types {
            output.push_str(&format!("{:?}: {:?}\n", type_ref, type_data));
        }

        // 输出全局变量
        output.push_str("\n=== Globals ===\n");
        for (symbol_ref, symbol) in &self.globals {
            output.push_str(&format!(
                "global {:?} @{} = {:?}\n",
                symbol_ref, symbol.name, symbol.data
            ));
        }

        // 输出函数定义
        output.push_str("\n=== Functions ===\n");
        for (fn_ref, function) in &self.functions {
            output.push_str(&format!("fn {} ({:?}) {{\n", function.name, fn_ref));

            // FIX: 遍历函数拥有的块列表，然后从全局上下文中查找块数据
            for &block_ref in &function.block_list {
                if let Some(block) = self.blocks.get(block_ref) {
                    if let Some(basic_block) = block.as_basic() {
                        output.push_str(&format!("  {:?}:\n", block_ref));

                        // 输出指令
                        for &inst_ref in &basic_block.inst {
                            if let Some(instruction) = function.instructions.get(inst_ref) {
                                output
                                    .push_str(&format!("    {:?}: {:?}\n", inst_ref, instruction));
                            }
                        }

                        // 输出终止指令
                        if let Some(term) = &basic_block.term {
                            output.push_str(&format!("    term: {:?}\n", term));
                        }
                    }
                }
            }

            output.push_str("}\n\n");
        }

        output
    }

    pub fn find_block_func(&self, block_ref: BlockRef) -> Option<&Function> {
        self.block_owner
            .get(&block_ref)
            .map(|fn_ref| &self.functions[*fn_ref])
    }
}

impl Function {
    /// 创建一个新的函数
    pub fn new(name: String, ty: TypeRef) -> Self {
        Self {
            id: FnRef::default(), // 临时值，稍后会被正确设置
            name,
            ty,
            free_vars: Vec::new(),
            entry: BlockRef::default(), // 临时值
            block_list: Vec::new(),     // FIX: 初始化为 Vec
            instructions: RefMap::with_key(),
            //array_init_info: HashMap::new(), // 新增：初始化
            spill_costs: RefSecMap::new(),
            memory_layout: MemoryLayout {
                // 添加这个字段
                stack_size: 0,
                max_align: 1,
            },
            alloc_meta: RefSecMap::new(),
            // === Memory SSA 相关字段 ===
            memory_inst_meta: RefSecMap::new(),
            memory_block_meta: RefSecMap::new(),
            memory_tokens: RefMap::with_key(),
            alias_sets: HashMap::new(),
        }
    }
}

// 为 Values 提供公共的构造函数
impl Values {
    pub fn new() -> Self {
        Self(Vec::new())
    }
}

impl From<Vec<Value>> for Values {
    fn from(vals: Vec<Value>) -> Self {
        Self(vals)
    }
}

impl TypeData {
    /// 检查类型是否为任意整数类型。
    pub fn is_integer(&self) -> bool {
        matches!(self, TypeData::Int32 | TypeData::UInt32)
    }

    /// 检查类型是否为任意浮点数类型。
    pub fn is_float(&self) -> bool {
        matches!(self, TypeData::Float32)
    }

    /// 如果此类型是函数类型，则返回其参数和返回类型的引用。
    pub fn as_function(&self) -> Option<(&Vec<TypeRef>, &TypeRef)> {
        if let TypeData::Function { params, ret, .. } = self {
            Some((params, ret))
        } else {
            None
        }
    }

    /// 检查类型是否为 Unit 类型。
    pub fn is_unit(&self) -> bool {
        matches!(self, TypeData::Unit)
    }

    /// 检查类型是否为聚合类型（数组或元组）。
    pub fn is_aggregate(&self) -> bool {
        matches!(self, TypeData::Aggregate(_))
    }

    /// 如果是聚合类型，则返回其不可变引用。
    pub fn as_aggregate(&self) -> Option<&AggType> {
        if let TypeData::Aggregate(agg) = self {
            Some(agg)
        } else {
            None
        }
    }
    /// 检查类型是否为指针类型。
    pub fn is_ptr(&self) -> bool {
        matches!(self, TypeData::Ptr { .. })
    }
}

impl Block {
    /// 如果是基本块，则返回其不可变引用。
    pub fn as_basic(&self) -> Option<&BasicBlock> {
        if let Block::BasicBlock(bb) = self {
            Some(bb)
        } else {
            None
        }
    }

    /// 如果是基本块，则返回其可变引用。
    pub fn as_basic_mut(&mut self) -> Option<&mut BasicBlock> {
        if let Block::BasicBlock(bb) = self {
            Some(bb)
        } else {
            None
        }
    }
}

impl Instruction {
    /// 获取指令产生的值的类型。
    /// 对于不产生值的指令（如 Store），返回 None。
    pub fn result_type(&self) -> Option<TypeRef> {
        match self {
            Instruction::Op { ty, .. }
            | Instruction::CallDirect { ty, .. }
            | Instruction::CallClosure { ty, .. }
            | Instruction::CallExtern { ty, .. }
            | Instruction::Alloc { ty, .. }
            | Instruction::GetElemPtr { ty, .. }
            | Instruction::Load { ty, .. }
            | Instruction::LoadSymbol { ty, .. } => Some(*ty),

            // 不产生值的指令
            Instruction::Store { .. } => None,

            // TODO: 向量操作待实现 与 SIMD 相关
            Instruction::VLoad => None,
            Instruction::VStore => None,
            Instruction::VGather => None,
            Instruction::VScatter => None,
        }
    }
}

impl PartialEq for Value {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Value::Unit, Value::Unit) => true,
            (Value::Bool(a), Value::Bool(b)) => a == b,
            (Value::Int32(a), Value::Int32(b)) => a == b,
            (Value::UInt32(a), Value::UInt32(b)) => a == b,
            (Value::Float32(a), Value::Float32(b)) => a.to_bits() == b.to_bits(),
            (Value::InstValue(a), Value::InstValue(b)) => a == b,
            (Value::BlockParam(b1, i1), Value::BlockParam(b2, i2)) => b1 == b2 && i1 == i2,
            (Value::FnParam(f1, i1), Value::FnParam(f2, i2)) => f1 == f2 && i1 == i2,
            (Value::Memory(a), Value::Memory(b)) => a == b,
            (Value::Function(a), Value::Function(b)) => a == b,
            (Value::Symbol(a), Value::Symbol(b)) => a == b,
            (Value::Aggregate(a), Value::Aggregate(b)) => a == b,
            (Value::FreeVar(a), Value::FreeVar(b)) => a == b,
            (Value::SelfRef(a), Value::SelfRef(b)) => a == b,
            (
                Value::VectorSplat {
                    elem: e1,
                    lanes: l1,
                },
                Value::VectorSplat {
                    elem: e2,
                    lanes: l2,
                },
            ) => e1 == e2 && l1 == l2,
            (Value::VectorLiteral(a), Value::VectorLiteral(b)) => a == b,
            _ => false,
        }
    }
}

impl Eq for Value {}

// 3. 为 Value 类型手动实现 Hash Trait
impl Hash for Value {
    fn hash<H: Hasher>(&self, state: &mut H) {
        // 首先哈希枚举的变体，这非常重要
        std::mem::discriminant(self).hash(state);
        match self {
            Value::Unit => {}
            Value::Bool(b) => b.hash(state),
            Value::Int32(i) => i.hash(state),
            Value::UInt32(u) => u.hash(state),
            // 对于 f32，我们哈希它的二进制表示
            Value::Float32(f) => f.to_bits().hash(state),
            Value::InstValue(r) => r.hash(state),
            Value::BlockParam(b, i) => {
                b.hash(state);
                i.hash(state);
            }
            Value::FnParam(f, i) => {
                f.hash(state);
                i.hash(state);
            }
            Value::Memory(m) => m.hash(state),
            Value::Function(f) => f.hash(state),
            Value::Symbol(s) => s.hash(state),
            Value::Aggregate(vals) => vals.hash(state),
            Value::FreeVar(f) => f.hash(state),
            Value::SelfRef(s) => s.hash(state),
            Value::VectorSplat { elem, lanes } => {
                elem.hash(state);
                lanes.hash(state);
            }
            Value::VectorLiteral(vals) => vals.hash(state),
        }
    }
}
impl Value {
    const EPSILON: f32 = 1e-6;

    fn float_eq(a: f32, b: f32) -> bool {
        // This is no longer used for PartialEq, but might be useful elsewhere.
        (a - b).abs() < Self::EPSILON
    }

    /// 如果这个值是函数引用，返回函数引用
    pub fn as_function(&self) -> Option<FnRef> {
        match self {
            Value::Function(fn_ref) => Some(*fn_ref),
            _ => None,
        }
    }

    /// --- 关键修复：新增 as_symbol 方法 ---
    /// 如果这个值是全局符号引用，返回符号引用
    pub fn as_symbol(&self) -> Option<SymbolRef> {
        match self {
            Value::Symbol(symbol_ref) => Some(*symbol_ref),
            _ => None,
        }
    }
}
impl Control {
    /// 返回一个终止指令的所有可能的后继基本块。
    pub fn get_successors(&self) -> Vec<BlockRef> {
        match self {
            Control::Jump { target, .. } => vec![*target],
            Control::Branch {
                then_block,
                else_block,
                ..
            } => vec![*then_block, *else_block],
            Control::Select {
                targets, fallback, ..
            } => {
                let mut succs = targets.clone();
                succs.push(*fallback);
                succs
            }
            Control::Return { .. } | Control::Unreachable => vec![],
        }
    }
}
