//! SSA IR 方法实现
use super::ir::*;
use crate::prelude::*;

//==============================================================================
// 值系统
//==============================================================================

impl ValueData {
    /// 判断是否为常量
    pub fn is_const(&self) -> bool {
        matches!(self, ValueData::Const { .. })
    }

    /// 判断是否为指令结果
    pub fn is_inst(&self) -> bool {
        matches!(self, ValueData::Inst { .. })
    }

    /// 获取指令引用 -- 如果是指令结果
    pub fn as_inst(&self) -> Option<(Inst, u32)> {
        match self {
            ValueData::Inst { inst, idx, .. } => Some((*inst, *idx)),
            _ => None,
        }
    }

    /// 获取值的类型
    #[inline(always)]
    pub fn ty(&self) -> Type {
        match self {
            ValueData::Const { ty, .. } => *ty,
            ValueData::Inst { ty, .. } => *ty,
            ValueData::BlockParam { ty, .. } => *ty,
            ValueData::GlobalSymbol { ty, .. } => *ty,
            ValueData::Alias { ty, .. } => *ty,
            ValueData::Union { ty, .. } => *ty,
        }
    }

    /// 创建常量值的便捷方法
    pub fn unit_val(ty: Type) -> ValueData {
        ValueData::Const {
            ty,
            c: ConstValue::Unit,
        }
    }

    pub fn bool_val(ty: Type, val: bool) -> ValueData {
        ValueData::Const {
            ty,
            c: ConstValue::Bool { val },
        }
    }

    pub fn int32_val(ty: Type, val: i32) -> ValueData {
        ValueData::Const {
            ty,
            c: ConstValue::Int32 { val },
        }
    }

    pub fn float32_val(ty: Type, val: f32) -> ValueData {
        ValueData::Const {
            ty,
            c: ConstValue::Float32 { val },
        }
    }

    pub fn bbp_val(ty: Type, block: Block, idx: u32) -> ValueData {
        ValueData::BlockParam { ty, block, idx }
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
            ConstValue::Int64 { val } => *val == 0,
            ConstValue::Float32 { val } => val.abs() < Self::EPSILON,
            ConstValue::Float64 { val } => (*val as f32).abs() < Self::EPSILON, // 临时使用f32精度
        }
    }
}

impl PartialEq for ConstValue {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (ConstValue::Unit, ConstValue::Unit) => true,
            (ConstValue::Bool { val: a }, ConstValue::Bool { val: b }) => a == b,
            (ConstValue::Int32 { val: a }, ConstValue::Int32 { val: b }) => a == b,
            (ConstValue::Int64 { val: a }, ConstValue::Int64 { val: b }) => a == b,
            (ConstValue::Float32 { val: a }, ConstValue::Float32 { val: b }) => {
                Self::float_eq(*a, *b)
            }
            (ConstValue::Float64 { val: a }, ConstValue::Float64 { val: b }) => {
                // 临时使用f32精度进行比较
                Self::float_eq(*a as f32, *b as f32)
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
            ConstValue::Int64 { val: i } => {
                4u8.hash(state);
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
            ConstValue::Float64 { val: f } => {
                5u8.hash(state);
                // 浮点数的hash需要特殊处理，因为NaN != NaN
                if f.is_nan() {
                    // 所有NaN都映射到同一个hash值
                    0u64.hash(state);
                } else {
                    // 使用位表示进行hash，避免-0.0和+0.0的问题
                    f.to_bits().hash(state);
                }
            }
        }
    }
}

//==============================================================================
// 指令系统
//==============================================================================

/// 指令映射器trait
pub trait InstructionMapper {
    /// 映射一个Value
    fn map_value(&mut self, value: Value) -> Value;

    /// 映射一个ValueVec
    fn map_value_vec(&mut self, value_vec: ValueVec, pool: &mut ValueVecPool) -> ValueVec;

    /// 映射一个块调用
    fn map_block_call(&mut self, block_call: BlockCall, pool: &mut ValueVecPool) -> BlockCall;

    /// 映射一个FuncRef
    fn map_func_ref(&mut self, func_ref: FuncRef) -> FuncRef;

    /// 映射一个跳转表  
    fn map_jump_table(&mut self, table: JumpTable, pool: &mut ValueVecPool) -> JumpTable;

    /// 映射一个Global引用
    fn map_global(&mut self, global: Global) -> Global {
        // 默认实现：不改变全局引用
        global
    }

    /// 映射一个ArrayInit
    fn map_array_init(&mut self, init: ArrayInit, pool: &mut ValueVecPool) -> ArrayInit;
}

/// 为可变引用实现InstructionMapper
impl<T: InstructionMapper> InstructionMapper for &mut T {
    fn map_value(&mut self, value: Value) -> Value {
        (**self).map_value(value)
    }

    fn map_value_vec(&mut self, value_vec: ValueVec, pool: &mut ValueVecPool) -> ValueVec {
        (**self).map_value_vec(value_vec, pool)
    }

    fn map_block_call(&mut self, block_call: BlockCall, pool: &mut ValueVecPool) -> BlockCall {
        (**self).map_block_call(block_call, pool)
    }

    fn map_func_ref(&mut self, func_ref: FuncRef) -> FuncRef {
        (**self).map_func_ref(func_ref)
    }

    fn map_jump_table(&mut self, table: JumpTable, pool: &mut ValueVecPool) -> JumpTable {
        (**self).map_jump_table(table, pool)
    }

    fn map_global(&mut self, global: Global) -> Global {
        (**self).map_global(global)
    }

    fn map_array_init(&mut self, init: ArrayInit, pool: &mut ValueVecPool) -> ArrayInit {
        (**self).map_array_init(init, pool)
    }
}

impl InstructionData {
    pub fn branch_destination<'a>(&'a self, jump_tables: &'a JumpTables) -> &'a [BlockCall] {
        match self {
            Self::Jump { target } => std::slice::from_ref(target),
            Self::Brif { targets, .. } => targets.as_slice(),
            Self::BranchTable { table, .. } => jump_tables.get(*table).unwrap().all_branches(),
            _ => &[],
        }
    }

    pub fn branch_destination_mut<'a>(
        &'a mut self,
        jump_tables: &'a mut JumpTables,
    ) -> &'a mut [BlockCall] {
        match self {
            Self::Jump { target } => std::slice::from_mut(target),
            Self::Brif { targets, .. } => targets.as_mut_slice(),
            Self::BranchTable { table, .. } => {
                jump_tables.get_mut(*table).unwrap().all_branches_mut()
            }
            _ => &mut [],
        }
    }

    /// 获取指令的直接操作参数 (Instruction Arguments)
    ///
    /// 设计哲学: 采用分离设计，严格区分指令参数和控制流参数
    /// - 指令参数: 指令本身直接操作/消费的值 (由此方法返回)
    /// - 控制流参数: 传递给目标块的值 (应通过 branch_destination() 等方法访问)
    ///
    /// 这种设计遵循 Cranelift 的设计哲学，将数据流和控制流清晰分离:
    /// - Jump/Brif 等控制流指令只返回条件值，不包含块参数
    /// - 算术/内存指令返回其直接操作的所有值
    /// - 有利于独立的数据流分析和控制流分析
    ///
    /// 注意: 受限于IR设计，很难使用：
    /// pub fn arguments_mut<'a>(&'a mut self, pool: &'a mut ir::ValueListPool) -> &'a mut [Value ] 这样的方法

    pub fn arguments(&self, pool: &ValueVecPool) -> Vec<Value> {
        match self {
            Self::Binary { lhs, rhs, .. } => vec![*lhs, *rhs],
            Self::Unary { val, .. } => vec![*val],
            Self::Call { args, .. } => pool.get(*args).cloned().unwrap_or_default(),
            Self::Cast { val, .. } => vec![*val],
            Self::ArrayAlloc { init, .. } => match init {
                ArrayInit::List { vals } => pool.get(*vals).cloned().unwrap_or_default(),
                _ => vec![],
            },
            Self::ArrayGet {
                ptr,
                indices,
                token,
            } => {
                let mut args = vec![*ptr];
                if let Some(indices_vec) = pool.get(*indices) {
                    args.extend_from_slice(indices_vec);
                }
                args.push(*token);
                args
            }
            Self::ArrayPut {
                ptr,
                indices,
                value,
                token,
            } => {
                let mut args = vec![*ptr];
                if let Some(indices_vec) = pool.get(*indices) {
                    args.extend_from_slice(indices_vec);
                }
                args.extend([*value, *token]);
                args
            }
            Self::ArraySlice { ptr, sdims, .. } => {
                let mut args = vec![*ptr];
                if let Some(sdims_vec) = pool.get(*sdims) {
                    args.extend_from_slice(sdims_vec);
                }
                args
            }
            Self::StackAddr { .. } => vec![],
            Self::GlobalAddr { .. } => vec![],
            Self::Load { addr, token, .. } => vec![*addr, *token],
            Self::Store {
                addr, value, token, ..
            } => vec![*addr, *value, *token],
            Self::GlobalScalarGet { global, token } => vec![*global, *token],
            Self::GlobalScalarSet {
                global,
                value,
                token,
            } => vec![*global, *value, *token],
            Self::Jump { .. } => vec![],
            Self::BranchTable { cond, .. } => vec![*cond],
            Self::Brif { cond, .. } => vec![*cond],
            Self::ReturnCall { args, .. } => pool.get(*args).cloned().unwrap_or_default(),
            Self::Return { returns } => pool.get(*returns).cloned().unwrap_or_default(),
            Self::Unreachable => vec![],
        }
    }

    /// 判断指令是否为终结指令
    pub fn is_terminator(&self) -> bool {
        matches!(
            self,
            Self::Jump { .. }
                | Self::Return { .. }
                | Self::ReturnCall { .. }
                | Self::Brif { .. }
                | Self::BranchTable { .. }
                | Self::Unreachable
        )
    }

    /// 如果是调用指令，返回被调用函数的引用
    pub fn callee(&self) -> Option<FuncRef> {
        match self {
            InstructionData::Call { func, .. } => Some(*func),
            InstructionData::ReturnCall { func, .. } => Some(*func),
            _ => None,
        }
    }

    /// 判断指令是否为返回指令
    pub fn is_return(&self) -> bool {
        matches!(self, Self::Return { .. })
    }

    /// 深度克隆
    pub fn deep_clone(&self, pool: &mut ValueVecPool) -> Self {
        match self {
            Self::Binary { op, lhs, rhs } => Self::Binary {
                op: *op,
                lhs: *lhs,
                rhs: *rhs,
            },
            Self::Unary { op, val } => Self::Unary { op: *op, val: *val },
            Self::Call { func, args } => {
                let args_vec = pool.as_slice(*args).unwrap_or(&[]).to_vec();
                let new_args = pool.insert(args_vec);
                Self::Call {
                    func: *func,
                    args: new_args,
                }
            }
            Self::Cast { val, to } => Self::Cast { val: *val, to: *to },
            Self::ArrayAlloc {
                elem,
                dims,
                is_const,
                mem_loc,
                init,
            } => Self::ArrayAlloc {
                elem: *elem,
                dims: *dims,
                is_const: *is_const,
                mem_loc: *mem_loc,
                init: *init,
            },
            Self::ArrayGet {
                ptr,
                indices,
                token,
            } => {
                let indices_vec = pool.as_slice(*indices).unwrap_or(&[]).to_vec();
                let new_indices = pool.insert(indices_vec);
                Self::ArrayGet {
                    ptr: *ptr,
                    indices: new_indices,
                    token: *token,
                }
            }
            Self::ArrayPut {
                ptr,
                indices,
                value,
                token,
            } => {
                let indices_vec = pool.as_slice(*indices).unwrap_or(&[]).to_vec();
                let new_indices = pool.insert(indices_vec);
                Self::ArrayPut {
                    ptr: *ptr,
                    indices: new_indices,
                    value: *value,
                    token: *token,
                }
            }
            Self::ArraySlice { ptr, sdims } => {
                let sdims_vec = pool.as_slice(*sdims).unwrap_or(&[]).to_vec();
                let new_sdims = pool.insert(sdims_vec);
                Self::ArraySlice {
                    ptr: *ptr,
                    sdims: new_sdims,
                }
            }
            Self::StackAddr { slot } => Self::StackAddr { slot: *slot },
            Self::GlobalAddr { global } => Self::GlobalAddr { global: *global },
            Self::Load {
                addr,
                offset,
                ty,
                token,
            } => Self::Load {
                addr: *addr,
                offset: *offset,
                ty: *ty,
                token: *token,
            },
            Self::Store {
                addr,
                offset,
                value,
                ty,
                token,
            } => Self::Store {
                addr: *addr,
                offset: *offset,
                value: *value,
                ty: *ty,
                token: *token,
            },
            Self::GlobalScalarGet { global, token } => Self::GlobalScalarGet {
                global: *global,
                token: *token,
            },
            Self::GlobalScalarSet {
                global,
                value,
                token,
            } => Self::GlobalScalarSet {
                global: *global,
                value: *value,
                token: *token,
            },
            Self::Jump { target } => {
                let args_vec = pool.as_slice(target.args).unwrap_or(&[]).to_vec();
                let new_args = pool.insert(args_vec);
                Self::Jump {
                    target: BlockCall {
                        block: target.block,
                        args: new_args,
                    },
                }
            }
            Self::BranchTable { cond, table } => Self::BranchTable {
                cond: *cond,
                table: *table,
            },
            Self::Brif { cond, targets } => {
                let new_targets = [
                    BlockCall {
                        block: targets[0].block,
                        args: {
                            let args_vec = pool.as_slice(targets[0].args).unwrap_or(&[]).to_vec();
                            pool.insert(args_vec)
                        },
                    },
                    BlockCall {
                        block: targets[1].block,
                        args: {
                            let args_vec = pool.as_slice(targets[1].args).unwrap_or(&[]).to_vec();
                            pool.insert(args_vec)
                        },
                    },
                ];
                Self::Brif {
                    cond: *cond,
                    targets: new_targets,
                }
            }
            Self::ReturnCall { func, args } => {
                let args_vec = pool.as_slice(*args).unwrap_or(&[]).to_vec();
                let new_args = pool.insert(args_vec);
                Self::ReturnCall {
                    func: *func,
                    args: new_args,
                }
            }
            Self::Return { returns } => {
                let returns_vec = pool.as_slice(*returns).unwrap_or(&[]).to_vec();
                let new_returns = pool.insert(returns_vec);
                Self::Return {
                    returns: new_returns,
                }
            }
            Self::Unreachable => Self::Unreachable,
        }
    }

    pub fn map(&self, mut mapper: impl InstructionMapper, pool: &mut ValueVecPool) -> Self {
        match self {
            Self::Binary { op, lhs, rhs } => Self::Binary {
                op: *op,
                lhs: mapper.map_value(*lhs),
                rhs: mapper.map_value(*rhs),
            },
            Self::Unary { op, val } => Self::Unary {
                op: *op,
                val: mapper.map_value(*val),
            },
            Self::Call { func, args } => Self::Call {
                func: mapper.map_func_ref(*func),
                args: mapper.map_value_vec(*args, pool),
            },
            Self::Cast { val, to } => Self::Cast {
                val: mapper.map_value(*val),
                to: *to,
            },
            Self::ArrayAlloc {
                elem,
                dims,
                is_const,
                mem_loc,
                init,
            } => Self::ArrayAlloc {
                elem: *elem,
                dims: *dims,
                is_const: *is_const,
                mem_loc: *mem_loc,
                init: mapper.map_array_init(*init, pool),
            },
            Self::ArrayGet {
                ptr,
                indices,
                token,
            } => Self::ArrayGet {
                ptr: mapper.map_value(*ptr),
                indices: mapper.map_value_vec(*indices, pool),
                token: mapper.map_value(*token),
            },
            Self::ArrayPut {
                ptr,
                indices,
                value,
                token,
            } => Self::ArrayPut {
                ptr: mapper.map_value(*ptr),
                indices: mapper.map_value_vec(*indices, pool),
                value: mapper.map_value(*value),
                token: mapper.map_value(*token),
            },
            Self::ArraySlice { ptr, sdims } => Self::ArraySlice {
                ptr: mapper.map_value(*ptr),
                sdims: mapper.map_value_vec(*sdims, pool),
            },
            Self::StackAddr { slot } => Self::StackAddr { slot: *slot },
            Self::GlobalAddr { global } => Self::GlobalAddr { global: *global },
            Self::Load {
                addr,
                offset,
                ty,
                token,
            } => Self::Load {
                addr: mapper.map_value(*addr),
                offset: *offset,
                ty: *ty,
                token: mapper.map_value(*token),
            },
            Self::Store {
                addr,
                offset,
                value,
                ty,
                token,
            } => Self::Store {
                addr: mapper.map_value(*addr),
                offset: *offset,
                value: mapper.map_value(*value),
                ty: *ty,
                token: mapper.map_value(*token),
            },
            Self::GlobalScalarGet { global, token } => Self::GlobalScalarGet {
                global: mapper.map_value(*global),
                token: mapper.map_value(*token),
            },
            Self::GlobalScalarSet {
                global,
                value,
                token,
            } => Self::GlobalScalarSet {
                global: mapper.map_value(*global),
                value: mapper.map_value(*value),
                token: mapper.map_value(*token),
            },
            Self::Jump { target } => Self::Jump {
                target: mapper.map_block_call(*target, pool),
            },
            Self::BranchTable { cond, table } => Self::BranchTable {
                cond: mapper.map_value(*cond),
                table: mapper.map_jump_table(*table, pool),
            },
            Self::Brif { cond, targets } => Self::Brif {
                cond: mapper.map_value(*cond),
                targets: [
                    mapper.map_block_call(targets[0], pool),
                    mapper.map_block_call(targets[1], pool),
                ],
            },
            Self::ReturnCall { func, args } => Self::ReturnCall {
                func: mapper.map_func_ref(*func),
                args: mapper.map_value_vec(*args, pool),
            },
            Self::Return { returns } => Self::Return {
                returns: mapper.map_value_vec(*returns, pool),
            },
            Self::Unreachable => Self::Unreachable,
        }
    }
}
