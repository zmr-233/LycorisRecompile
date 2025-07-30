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
            // === 算术运算 ===
            // 二元运算直接操作左右操作数
            Self::Binary { lhs, rhs, .. } => vec![*lhs, *rhs],
            // 一元运算直接操作单个操作数
            Self::Unary { val, .. } => vec![*val],

            // === 控制流 ===
            // 函数调用直接操作所有参数值
            Self::Call { args, .. } => pool.get(*args).map(|v| v.clone()).unwrap_or_default(),

            // === 类型转换 ===
            // 类型转换直接操作被转换的值
            Self::Cast { val, .. } => vec![*val],

            // === 局部数组操作 ===
            // 数组分配: 只有初始化列表时才有直接操作的值
            Self::ArrayAlloc { init, .. } => match init {
                ArrayInit::List { vals } => pool.get(*vals).map(|v| v.clone()).unwrap_or_default(),
                _ => vec![], // 零初始化和未定义初始化不操作任何值
            },
            // 数组读取: 直接操作指针、索引和内存令牌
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
            // 数组写入: 直接操作指针、索引、值和内存令牌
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
            // 数组切片: 直接操作指针和切片维度
            Self::ArraySlice { ptr, sdims } => {
                let mut args = vec![*ptr];
                if let Some(sdims_vec) = pool.get(*sdims) {
                    args.extend_from_slice(sdims_vec);
                }
                args
            }

            // === 全局标量操作 ===
            // 全局标量读取: 直接操作全局符号和内存令牌
            Self::GlobalScalarGet { global, token } => vec![*global, *token],
            // 全局标量写入: 直接操作全局符号、值和内存令牌
            Self::GlobalScalarSet {
                global,
                value,
                token,
            } => vec![*global, *value, *token],

            // === 终结指令 ===
            // 无条件跳转: 纯控制流指令，不直接操作任何值
            // 注意: 目标块的参数属于控制流参数，不在此返回
            Self::Jump { .. } => vec![],

            // 跳转表: 只直接操作条件值，跳转表本身是控制流信息
            Self::BranchTable { cond, .. } => vec![*cond],

            // 条件分支: 只直接操作条件值，目标块参数属于控制流参数
            Self::Brif { cond, .. } => vec![*cond],

            // 尾调用: 直接操作所有参数值（类似Call）
            Self::ReturnCall { args, .. } => pool.get(*args).map(|v| v.clone()).unwrap_or_default(),

            // 函数返回: 直接操作返回值
            Self::Return { returns } => pool.get(*returns).map(|v| v.clone()).unwrap_or_default(),

            // 不可达: 不操作任何值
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
        )
    }
}
