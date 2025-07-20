//! SSA IR
//!
//! 具体设计如下:
//! - 无显式Phi指令: 使用带参数的 Terminator(args) 和利用 BlockParam 机制自然处理(可以理解为基于参数位置的Phi)
//! - 无显式VarName: 使用 Value::Inst(InstructionRef) 包装指令生成的值，不再显式定义VarName, 对于Def-use分析非常方便，而且容易打印
//! - 函数式数组: 每次改变数组的值都应该视作获得了一个全新的数组
//! - 显式Memory SSA: 放弃把Memory SSA作为附加元信息，直接在SSA IR中对Memory SSA进行显式建模
//! - 封装任何低级内存操作: 移除 Load/Store/GetElemPtr等所有低级内存操作和寻址，统一使用Array操作
//! - 明确数组的Type: 移除 Type::Array 只允许 Type::ArrayPtr, 理由如下:
//!     如果 Array 独立作为一种类型存在会非常奇怪, 因为任何的数组操作实质都是在对"指针"这个"数组句柄"进行操作,
//!     因此统一用ArrayPtr描述，能抹平把Array作为参数传递和作为局部值存在的二义性
//! - 明确数组的Value: 移除Memory等意义不明确的值，新增 ArrayMem(MemRef) , 指向 ArrayMem 的详细内存描述
//!     ```rust,no-run
//!     ref_1 = Instruction::ArrayAlloc{mem=Value::ArrayMem(ArrayMemRef), ...}
//!     ref_2 = Instruction::ArrayGet{mem=Value::ArrayMem(ArrayMemRef),ptr=Value::Inst(ref_1), ...} // 视作使用 ref_1 定义的新ptr
//!     ref_3 = Instruction::ArrayPut{mem=Value::ArrayMem(ArrayMemRef), ptr=Value::Inst(ref_1), ...}
//!     ```
//!     意味着所有的数组写入将会被视作生成了"全新的ArrayPtr"(函数式)
//!
//! - ArrayMem 类型: 和LLVM MemorySSA 语义类似，带有内存版本号, 内存位置, 访问模式等完整信息
//! - Value::GlobalSymbol: 直接使用 GlobalRef 包装全局符号(仅标量), 通过 GlobalMem(ArrayMemRef) 来表示全局变量的内存版本
//!     将全局标量变量视为 ar[1] 的方案
//!
//! 理由如下:
//! - 无显式 Phi + BlockParam 来源于 Cranelift编译器的设计
//! - 竞赛编译器无需考虑编译器性能，只考虑目标产物性能，因此可以用高开销的IR
//! - 使用函数式数组，统一了Memory SSA和普通SSA的语义，甚至能把数组当作普通的Value参与优化
//!
//! 构造方式:
//! - 使用两阶段构造 AST → Partial SSA → Full SSA
//! - AST → PSSA: 简单的一对一翻译语法转换，不处理任何复杂的数组计算
//! - PSSA: 进行一系列必要的 ssa_analysis 获得下一步改写的必要信息 (例如支配树分析)
//! - PSSA → SSA: 类似于LLVM MemorySSA 使用 ssa_analysis 的分析信息逐步改写, 完善 BlockParam (Phi)
//!
//! MemorySSA的LLVM原始文档和代码
//!    - docs/markdown/06-MemorySSA.md
//!    - docs/others/MemorySSA/MemorySSA.h
//!    - docs/others/MemorySSA/MemorySSA.cpp
//!    - docs/others/MemorySSA/MemorySSAUpdater.h
//!    - docs/others/MemorySSA/MemorySSAUpdater.cpp
//!
//! 代码结构如下:
//! - compiler/src/ssa/ir.rs 核心SSA IR定义
//! - compiler/src/ssa/ir_impl.rs 存放所有impl实现 (非格式化打印)
//! - compiler/src/ssa/ir_fmt.rs 格式化打印 (单纯的Display不够，格式化SSA需要完整Module上下文)
//! - compiler/src/ssa/ir_test.rs SSA相关测试

use crate::prelude::*;
use std::collections::{HashMap, HashSet};

//==============================================================================
// 类型系统
//==============================================================================

/// 类型数据
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TypeData {
    Unit,
    Bool,
    Int32,
    Float32,
    // 多维数组平铺为单层 ArrayPtr
    // 例如 int[2][3] 应该是 ArrayPtr { elem: int32, dims: [Some(2), Some(3)] }
    ArrayPtr {
        elem: TypeRef,      // 元素类型
        dims: U32OptVecRef, // 维度 -- None表示未知维度
    },
}

/// 数组描述 -- 仅仅用于ArrayAlloc构造数组使用
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ArrayDesc {
    /// 元素类型
    pub elem: TypeRef,
    /// 维度信息（None表示未知，用于函数参数）
    pub dims: U32OptVecRef,
    /// 是否为参数
    pub is_param: bool,
    /// 是否为常量数组
    pub is_const: bool,
}

//==============================================================================
// 值系统
//==============================================================================

/// 值定义
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, strum::Display)]
pub enum Value {
    /// 常量
    #[strum(serialize = "{c}")]
    Const { c: ConstValue },
    /// 指令结果
    #[strum(serialize = "%inst.{inst}")]
    Inst { inst: InstructionRef },
    /// 函数参数
    #[strum(serialize = "%arg.{func}.{idx}")]
    FnParam { func: FunctionRef, idx: u32 },
    /// 块参数
    #[strum(serialize = "%bb{block}.p{idx}")]
    BlockParam { block: BasicBlockRef, idx: u32 },
    /// 数组内存版本
    #[strum(serialize = "#mem.{func}.{mem}")]
    ArrayMem { func: FunctionRef, mem: ArrayMemRef },
    /// 全局符号 -- 仅标量
    #[strum(serialize = "@{sym}")]
    GlobalSymbol { sym: GlobalRef },
    /// 全局变量内存版本
    #[strum(serialize = "#mem.{mem}")]
    GlobalMem { mem: ArrayMemRef },
    // 仅仅用于AST -> PSSA 构造时占位符
    #[strum(serialize = "@placeholder.{id}")]
    Placeholder { id: i32 },
}

/// 常量值
#[derive(Debug, Copy, Clone, strum::Display)] // PartialEq, Eq 在 ir_impl.rs 中 手动实现了
pub enum ConstValue {
    /// 单元类型
    #[strum(serialize = "unit")]
    Unit,
    /// 布尔值
    #[strum(serialize = "{val}")]
    Bool { val: bool },
    /// 32位整数
    #[strum(serialize = "{val}")]
    Int32 { val: i32 },
    /// 32位浮点数
    #[strum(serialize = "{val}")]
    Float32 { val: f32 },
}

//==============================================================================
// 内存信息
//==============================================================================

/// 数组内存信息
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ArrayMem {
    /// 内存版本号
    pub version: u32,
    /// 基础类型
    pub base_type: TypeRef,
    /// 数组维度信息
    pub dims: ArrayDims,
    /// 总大小（字节）
    pub total_size: u32,
    /// 访问模式
    pub access_pattern: AccessPattern,
    /// 内存位置
    pub location: MemoryLocation,
    /// 是否为常量数组
    pub is_const: bool,
}

/// 数组维度信息
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ArrayDims {
    /// 各维度大小
    pub sizes: U32Vec,
    /// 各维度步长
    pub strides: U32Vec,
}

/// 访问模式
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AccessPattern {
    /// 顺序访问
    Sequential,
    /// 跨步访问
    Strided { stride: u32 },
    /// 随机访问
    Random,
    /// 未知
    Unknown,
}

/// 内存位置
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MemoryLocation {
    Unknown,
    Stack { offset: u32 },
    Global { symbol: GlobalRef },
    Heap,
}

//==============================================================================
// 操作集
//==============================================================================

/// 二元运算符
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, strum::Display)]
pub enum Op {
    // 整数运算
    // INeg → 0 - val, FNeg → 0.0 - val, Not → val == false
    #[strum(to_string = "iadd")]
    IAdd,
    #[strum(to_string = "isub")]
    ISub,
    #[strum(to_string = "imul")]
    IMul,
    #[strum(to_string = "idiv")]
    IDiv,
    #[strum(to_string = "imod")]
    IMod,
    // 浮点运算
    #[strum(to_string = "fadd")]
    FAdd,
    #[strum(to_string = "fsub")]
    FSub,
    #[strum(to_string = "fmul")]
    FMul,
    #[strum(to_string = "fdiv")]
    FDiv,
    // 比较运算
    #[strum(to_string = "eq")]
    Eq, // ==
    #[strum(to_string = "ne")]
    Ne, // !=
    #[strum(to_string = "lt")]
    Lt, // <
    #[strum(to_string = "le")]
    Le, // <=
    #[strum(to_string = "gt")]
    Gt, // >
    #[strum(to_string = "ge")]
    Ge, // >=
    // 逻辑运算
    #[strum(to_string = "and")]
    And, // &&
    #[strum(to_string = "or")]
    Or, // ||
}

/// 一元运算符
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, strum::Display)]
pub enum UnaryOp {
    // 整数运算
    #[strum(to_string = "ineg")]
    INeg,
    // 浮点运算
    #[strum(to_string = "fneg")]
    FNeg,
    // 逻辑运算
    #[strum(to_string = "not")]
    Not, // !
}

//==============================================================================
// 指令集
//==============================================================================

// InstPool已删除 - 所有RefMap已移至RefMapPool统一管理

/// 指令数据
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct InstData {
    pub inst: Instruction, // 指令类型
    pub ty: TypeRef,       // 结果类型
    pub span: SpanOpt,     // 源码位置
}

/// 指令元数据
#[derive(Debug, Clone, Copy, Default)]
pub struct InstMetadata {
    /// 是否有副作用
    pub has_side_effect: bool,
    /// 是否可以被消除
    pub can_eliminate: bool,
    /// 是否可以被移动 -- 重排序
    pub can_move: bool,
    /// 是否是纯函数
    pub is_pure: bool,
    /// 调试信息 -- 原始源代码行
    pub source_line: Option<u32>,
    /// 优化标记 -- 是否已被pass处理过
    pub optimized: bool,
}

/// 指令定义
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Instruction {
    // === 算术运算 ===
    /// 二元运算
    Binary { op: Op, lhs: Value, rhs: Value },
    /// 一元运算
    Unary { op: UnaryOp, val: Value },

    // === 控制流 ===
    /// 函数调用
    Call {
        func: FunctionRef,
        args: ValueVecRef,
    },

    // === 类型转换 ===
    /// 类型转换
    Cast { val: Value, to: TypeRef },

    // === 全局变量操作 ===
    /// 读取全局变量
    GlobalGet {
        mem: Value,    // 当前使用的内存版本
        global: Value, // Value::Global(GlobalRef) 的包装
    },
    /// 写入全局变量
    GlobalSet {
        mem: Value, // 初始内存版本
        global: Value,
        value: Value,
    },

    // === 数组操作（Memory SSA核心） ===
    /// 分配数组
    ArrayAlloc {
        mem: Value,      // 初始内存版本
        desc: ArrayDesc, // 内存构造描述
        init: ArrayInit, // 初始化模式
    },
    /// 读取数组元素
    ArrayGet {
        mem: Value,           // 初始内存版本
        ptr: Value,           // 数组指针 必须是前序ArrayAlloc/Put的结果
        indices: ValueVecRef, // 多维索引
    },
    /// 更新数组元素 -- 产生新版本
    ArrayPut {
        mem: Value, // 注意是当前所使用的内存版本, 而不是新定义的 (新定义的可能在下一个ArrayGet的mem)
        ptr: Value, // 数组指针
        indices: ValueVecRef, // 多维索引
        value: Value, // 要存储的值
    },
}

/// 数组初始化模式
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ArrayInit {
    Zero,                       // 零初始化 -- 全为0/全局数组
    List { vals: ValueVecRef }, // 使用初始化列表
    Undef,                      // 未定义 -- 局部数组
}

//==============================================================================
// 核心模块结构
//==============================================================================

/// 全局符号
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Global {
    pub name: String,     // 符号名
    pub ty: TypeRef,      // 符号类型
    pub init: GlobalInit, // 初始值
    pub is_const: bool,   // 是否为常量
    pub span: SpanOpt,    // 源码位置
}

/// 全局初始值
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GlobalInit {
    Zero,                             // 零初始化
    Const { val: ConstValue },        // 常量值
    Array { vals: GlobalInitVecRef }, // 数组初始化列表
}

/// 终结指令
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Terminator {
    /// 无条件跳转
    Jump {
        target: BasicBlockRef,
        args: ValueVecRef,
    },
    /// 条件分支
    Branch {
        cond: Value,
        then_target: BasicBlockRef,
        then_args: ValueVecRef,
        else_target: BasicBlockRef,
        else_args: ValueVecRef,
    },
    /// 函数返回
    Return { value: ValueOpt },
    /// 不可达
    Unreachable,
}

/// SSA构造信息 - 用于两阶段SSA构造
#[derive(Debug, Clone, Default)]
pub struct SSAConstructionInfo {
    /// 未定义变量追踪: 块 -> [(变量名, 类型)]
    /// 记录use_var时找不到定义的变量 -- 供插入BlockParam使用
    pub undef_vars: HashMap<BasicBlockRef, Vec<(String, TypeRef)>>,

    /// 块前驱关系: 块 -> 前驱列表
    /// 用于计算支配关系和插入Phi节点
    pub block_predecessors: HashMap<BasicBlockRef, Vec<BasicBlockRef>>,

    /// 变量定义映射: 变量名 -> (块 -> 值)
    /// 记录每个变量在各块中定义 -- 用于SSA重命名
    pub variables: HashMap<String, HashMap<BasicBlockRef, Value>>,

    /// 已填充块集合
    /// 标记哪些块已经完成指令填充
    pub filled_blocks: HashSet<BasicBlockRef>,

    /// 占位符值映射: (块, 值) -> (变量名, 类型)
    /// 记录哪些值是占位符，以及变量名和类型
    pub placeholder_values: HashMap<(BasicBlockRef, Value), (String, TypeRef)>,
}

/// 基本块
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct BasicBlock {
    /// 块参数 -- 用于PhiNode语义
    pub params: Vec<TypeRef>,
    /// 指令列表
    pub insts: Vec<InstructionRef>,
    /// 终结指令
    pub terminator: Terminator,
    /// 源码位置
    pub span: Option<Span>,
}

/// 简化的函数定义 - RefMap已移至RefMapPool统一管理
/// SSA构造信息已移至RefMapPool.ssa_construction_info_map管理
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Function {
    /// 函数名
    pub name: String,
    /// 函数签名
    pub signature: FunctionSignature,
    /// 入口块
    pub entry: BasicBlockRef,
    /// 源码位置
    pub span: Option<Span>,
    /// 是否为外部函数（运行时库函数）
    pub is_external: bool,
}

/// 函数签名
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct FunctionSignature {
    /// 参数类型
    pub params: Vec<TypeRef>,
    /// 返回类型
    pub ret: TypeRef,
}

/// 模块 - 编译单元
#[derive(Debug, Clone)]
pub struct Module {
    /// 模块名称
    pub name: String,
    /// 统一的RefMap管理池
    pub ref_pool: RefMapPool,
    /// 常用类型缓存
    pub unit_t: TypeRef,
    pub bool_t: TypeRef,
    pub int32_t: TypeRef,
    pub float32_t: TypeRef,
    /// 入口函数
    pub entry: Option<FunctionRef>,
    /// 已使用的外部函数名称集合
    pub used_external_functions: HashSet<String>,
}

//==============================================================================
// 统一RefMap管理池 -- 集中管理所有RefMap, 因为ISLE无法处理 Vec<_> 故只能增加 VecRef
//==============================================================================

pub type ValueVec = Vec<Value>;
pub type ValueOpt = Option<Value>;
pub type GlobalInitVec = Vec<GlobalInit>;
pub type U32Vec = Vec<u32>;
pub type U32OptVec = Vec<Option<u32>>;
pub type SpanOpt = Option<Span>;

/// 值切片
pub type ValueSlice = [Value];

/// 统一引用映射池
#[derive(Debug, Clone)]
pub struct RefMapPool {
    // === Type ===
    pub types: RefMap<TypeRef, TypeData>,
    pub type_dims: RefMap<U32OptVecRef, U32OptVec>,

    // === Vec ===
    pub value_vecs: RefMap<ValueVecRef, ValueVec>,
    pub global_init_vecs: RefMap<GlobalInitVecRef, GlobalInitVec>,
    pub u32_vecs: RefMap<U32VecRef, U32Vec>,

    // === Inst & Metadata ===
    pub instructions: RefMap<InstructionRef, InstData>,
    pub inst_metadata: RefSecMap<InstructionRef, InstMetadata>,

    // === Core IR struct ===
    pub basic_blocks: RefMap<BasicBlockRef, BasicBlock>,
    pub functions: RefMap<FunctionRef, Function>,
    pub globals: RefMap<GlobalRef, Global>,
    pub array_mems: RefMap<ArrayMemRef, ArrayMem>,

    // === SSA Construction Info (separate from Function for Hash compatibility) ===
    pub ssa_construction_info_map: RefSecMap<FunctionRef, SSAConstructionInfo>,
}
