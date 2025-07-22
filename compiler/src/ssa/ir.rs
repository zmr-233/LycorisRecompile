//! SSA IR
//!
//! 具体设计如下:
//! - 无显式Phi指令: 使用参数化的 Terminator(args) 和 BlockParam 机制, 无显式Phi指令
//!     —— 因为块参数本质上就是一个共同约定的寄存器/栈位置，完全不需要知道前驱信息; 块参数不会像Phi那样显示记录自己的前驱信息
//!     为了构造方便，前驱等信息可从 SSAConstructInfo 获取
//! - 无显式 VarName: 使用 Value::Inst(InstructionRef) 来封装指令生成的值
//! - 显式类型化MemorySSA: 直接在 TypeData::ArrayPtr 中显式获得 ArrayMem信息, 这样意味着能从类型上进行指针分析和相关优化
//! - 函数式数组: 每次执行 ArrayPut/ArraySlice 都会在语义上视作创建一个新的数组，尽管在汇编级别数组的基地址相同
//!     对于 array.get %inst1.0 获取值来说 %inst1.0 本身是一个值 Value::Inst{ty: ArrayPtr, inst: InstRef, idx: 0} ，类型为ArrayPtr, InstRef可能指向ArrayAlloc指令
//! - 数组显式展平为一维内存条带: 即使源数组看起来是多维的, 所有数组也都有一维内存模型, 并在 ArrayPtr 显式使用dims=Vec 来存储所有维度的大小
//! - 封装低级内存操作: 无低级的 Load/Store/GetElemPtr, 仅使用高级的数组操作，提供 ArrayAlloc/ArrayGet/ArrayPut/ArraySlice 来处理数组元素
//! - 区分全局标量/全局数组操作: 全局标量操作使用 GlobalScalarGet/GlobalScalarSet, 而全局数组仍然复用 ArrayXXX 操作
//!     对于全局数组操作使用 ptr = Value::GlobalSymbol(GlobalRef) 来获得内存地址
//!     将全局标量视作 int a[1] 的特殊数组，意味着所有 Global 都使用 ArrayInit 来进行初始化
//! - 严格SSA语义的多返回值: 使用 Value::Inst(InstructionRef, idx) 来表示多返回值的情况, 尤其是处理带有副作用的函数调用时, 需要返回额外的数组指针
//!     %inst1.0, %inst1.1, ... , %inst1.X = Call ... 这并不违反SSA语义, 而且使用该办法解决了带有副作用的函数，需要返回新数组的问题
//!
//! 其他备注:
//! - 无显式 Phi + BlockParam 来源于 Cranelift编译器的设计, 数据流会更直观, 避免PhiWall
//! - "函数式数组" 仅仅只在SSA IR语义上成立, 因为SysY2022是C语言子集, 不会发生真正的CoW, 在汇编上永远都是同一块内存基址
//! - 竞赛编译器无需考虑编译器性能开销问题
//! - ILSE 天然处理多个函数返回值问题
//! - 使用函数式数组能统一数组操作和普通值的SSA语义
//!
//! 构造方式:
//! - 使用两阶段构造 AST → Partial SSA → Full SSA
//! - AST → PSSA: 简单的一对一翻译语法转换, 允许填入 @placeholder.x 占位符
//! - PSSA: 进行一系列必要的 ssa_analysis 获得下一步改写的必要信息 (例如支配树分析)
//! - PSSA → SSA: 使用 ssa_analysis 的分析信息逐步改写, 完善 BlockParam (Phi), 消除所有 @placeholder.x 占位符
//!
//! 值得注意:
//!
//! A. "去别名分析": 不同于LLVM IR, 在函数式数组的语义下，要做的实际上是"去别名分析"
//!     - 最坏情况下假设所有参数数组都可能别名
//!     - 但是通过维度信息、调用图分析、切片分析等，去证明某些数组肯定不别名
//!     - 对于"不变切片"（不修改、不逃逸的切片），可以进行活跃变量分析
//!     - 当不变切片的活跃区间没有和其他数组的 ArrayPut 重合时，可以进行"去别名"
//!     - 这种方法允许将指令引用移动到更早的位置，优化代码执行顺序
//!     
//!     具体到实现上，在函数式语义下:
//!     ```ssa
//!     %inst1.0 = array.alloc i32[2,3,4]
//!     %inst2.0 = array.put %inst1.0 [1,0,1] = 42                  # 这里返回了一个全新的数组 %inst2.0
//!     %inst3.0 = array.get %inst2.0 [1,0,2]                       # 去别名分析能够让 get %inst2.0 变成 %inst1.0, 这样就可以允许移动了
//!     %inst4.0, %inst4.1 = call @ArraySumFunc(%inst2.0, 2, 3, 4)  # 这里传入了 %inst2.0, 普遍最坏推断使得该函数要返回 %inst4.1 的新数组
//!     %inst5.0 = array.get %inst4.1 [0,1,2]                       # 通过去别名分析让 get %inst4.1 变成 %inst1.0, 这样就可以允许移动了
//!     ...
//!     ```
//!     意味着分析的重点从"它们是否别名？" 转变为"它们是否共享同一个底层内存，并且在两次访问之间发生了修改？" 的问题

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
    // 例如 int[2][3]   => ArrayPtr { elem: Int32, dims: [2, 3] }
    //      int[][3]    => ArrayPtr { elem: Int32, dims: [None, 3] }
    //      int[]       => ArrayPtr { elem: Int32, dims: [None] }
    ArrayPtr {
        elem: TypeRef,      // 基本元素类型 -- 只可能是 Bool, Int32, Float32 不可能嵌套ArrayPtr
        dims: U32OptVecRef, // 切片维度 -- None表示未知维度 -- 注意这不是原始维度，原始维度需要在 ArrayMem 上递归
        mem: ArrayMemRef, // 内存信息 -- 在构造 TypeData 的时候，应该用RefMap::insert 而不是 RefMap::intern 来插入 ArrayMem,
                          // 防止多个ptr获得同一个mem, 因为ArrayMem 带有 version 内存版本
    },
}

//==============================================================================
// 数组/内存信息
//==============================================================================

/// 内存位置
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MemoryLocation {
    Unknown,
    Stack,
    Global,
    Heap,
}

/// 数组初始化模式
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ArrayInit {
    Zero,                       // 零初始化 -- 全为0/全局数组
    List { vals: ValueVecRef }, // 使用初始化列表
    Undef,                      // 未定义 -- 局部数组
}

/// 数组来源 - 用于lowering时确定地址计算方式
/// 来源只追踪上一级直接来源
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ArraySource {
    /// 来源于指令生成的数组
    Instruction {
        inst: InstructionRef, // 指向ArrayAlloc/ArraySlice指令
    },
    /// 来源于函数参数
    FnParam { func: FunctionRef, idx: u32 },
    /// 来源于基本块参数 (块参数自身，和下一级直接用块参数的ArrayPtr都是 BlockParam)
    BlockParam {
        block: BasicBlockRef, // 所在的基本块
        idx: u32,             // 参数索引
    },
    /// 全局数组
    Global { symbol: GlobalRef },
}

/// 数组内存信息
/// ArrayMem代表了独一无二的底层内存块的"某个版本"，而ArraySource则记录了这个版本是如何产生的
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ArrayMem {
    /// 数组来源
    pub source: ArraySource,
    /// 元素类型 -- 只能是基本类型
    pub elem_type: TypeRef,
    /// 内存版本号 -- 类似于 MemorySSA
    pub version: u32,
    /// 是否为常量数组
    pub is_const: bool,
    // ArrayMem 不再记录原始维度dims信息 -- 因为除了slice会制造None维度外，大部分时候原始维度和ArrayPtr的dims是相同的
    // 意味着对于切片来说需要在source上递归动态查找
    // 需要通过  slice3 -> slice2 -> slice1 -> alloc 才能获得原始维度
    // 而且较为危险的是, 在循环中, Merged可能间接引用自己, 因此需要进行循环检测 visited: HashSet 防止无限递归
    // 对于专门的内存分析Pass，需要建立 SliceChainInfo 来缓存 slice 链, 以便于快速查找原始维度和切片信息
}

//==============================================================================
// 值系统
//==============================================================================

/// 值定义
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, strum::Display)]
pub enum Value {
    /// 常量
    #[strum(serialize = "{c}")]
    Const { ty: TypeRef, c: ConstValue },
    /// 指令结果
    #[strum(serialize = "%inst.{inst}:{idx}")]
    Inst {
        ty: TypeRef,
        inst: InstructionRef,
        idx: u32, // 只有Call指令可能有多个返回值，因此其他指令都是idx: 0
    },
    /// 函数参数
    #[strum(serialize = "%arg{func}.{idx}")]
    FnParam {
        ty: TypeRef,
        func: FunctionRef,
        idx: u32,
    },
    /// 块参数
    #[strum(serialize = "%bb{block}.{idx}")]
    BlockParam {
        ty: TypeRef,
        block: BasicBlockRef,
        idx: u32,
    },
    /// 全局变量的符号 -- 标量/数组的符号均使用 GlobalSymbol
    #[strum(serialize = "@{sym}")]
    GlobalSymbol { ty: TypeRef, sym: GlobalRef },
    // 仅仅用于AST -> PSSA 构造时占位符
    #[strum(serialize = "@placeholder.{id}")]
    Placeholder { ty: TypeRef, id: i32 },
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

/// 指令元数据
#[derive(Debug, Clone, Copy, Default)]
pub struct InstructionInfo {
    /// 源码位置
    pub span: SpanOpt,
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

    // === 局部数组操作 ===
    /// 分配数组
    ArrayAlloc {
        elem: TypeRef,           // 元素类型
        dims: U32OptVecRef,      // 维度信息 -- 理论上直接构造时不允许有None
        is_const: bool,          // 是否为常量数组
        mem_loc: MemoryLocation, // 内存位置枚举
        init: ArrayInit,         // 初始化模式
    },
    /// 读取数组元素
    ArrayGet {
        ptr: Value,           // 数组指针 允许是Value::GlobalSymbol(GlobalRef)
        indices: ValueVecRef, // 多维索引
    },
    /// 更新数组元素 -- 产生新版本
    ArrayPut {
        ptr: Value,           // 数组指针
        indices: ValueVecRef, // 多维索引
        value: Value,         // 要存储的值
    },
    /// 数组切片 - 获取子数组视图
    /// int a[2][3][4];     => %inst1.0: ArrayPtr{elem: Int32, dims: [2, 3, 4], mem: ArrayMem{..}}
    ///                                 = ArrayAlloc { elem: Int32, dims: [2, 3, 4], ... }
    /// int b1[] = a[1][2]; => %inst2.0: ArrayPtr{elem: Int32, dims: [None ], mem: ArrayMem{..}}
    ///                                 = ArraySlice { ptr: %inst1.0, sdims: [1, 2, None] }
    /// int b2[][4] = a[0]; => %inst3.0: ArrayPtr{elem: Int32, dims: [None, 4], mem: ArrayMem{..}}
    ///                                 = ArraySlice { ptr: %inst1.0, sdims: [0, None, None] }
    /// int b3[][3][4] = a; => %inst4.0: ArrayPtr{elem: Int32, dims: [None, 3, 4], mem: ArrayMem{..}}
    ///                                 = ArraySlice { ptr: %inst1.0, sdims: [None, None, None] }
    ///
    /// ArraySlice.sdims vs ArrayPtr.dims:
    /// sdims 和 dims 是输入输出的关系
    /// 假设原始指针ptr指向N维数组 [D_1, D_2, ..., D_n]，那么内存被视作 一维条带 D_1 x D_2 x ... x D_n 大小
    /// 那么sdims也应该是长度N的向量 [S_1, S_2, ..., S_n], 根据 S_i 的每一个值决定了输出 dims
    /// - S_i = k 整数值: 视作 "把第i个维度的索引固定为k", 意味着 b1[] = a[1][2] 实际上是 [1][2][?] 的内存访问，因为被固定了，因此不会出现在dims中
    /// - S_i = None: 视作 "自由选择第i个维度的索引", 意味着 b2[][4] = a[0] 实际上是 [0][?][4] 的内存访问，因为没有固定，因此dims中会出现None，甚至可以越界访问
    /// 因此结果的dims就是由所有在sdims中对应位置为None的原始维度D_i按顺序组成的
    ///
    /// —— 但 b2[][4] = a[0] 之所以类型是 [0][?][4] 而不是 [0][?][?], 是因为必须要知道每个 b2[i][j] 的地址计算是 i + j * 4
    ArraySlice {
        ptr: Value, // 原数组指针 -- 要么是Value::GlobalSymbol(GlobalRef), 要么是 Value::Inst(InstructionRef)
        sdims: U32OptVecRef, // 切片维度 -- 注意与切片获得的ArrayPtr的dims进行区分!
    },

    // === 全局标量操作 ===
    /// 读取全局标量
    GlobalScalarGet {
        global: Value, // Value::GlobalSymbol(GlobalRef) 的包装 -- 但是只允许是标量
    },
    /// 写入全局标量
    GlobalScalarSet { global: Value, value: Value },
}

//==============================================================================
// 核心模块结构
//==============================================================================

/// 全局符号
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Global {
    pub name: String,    // 符号名
    pub ty: TypeRef,     // 符号类型
    pub init: ArrayInit, // 初始值 -- 将全局标量视作 int a[1] 的特殊数组
    // 警告: Global ArrayInit::List 虽然使用ValueVecRef, 但是源代码保证所有Value均为编译期常量, 需要在编译期直接求值
    pub is_const: bool, // 是否为常量
    pub span: SpanOpt,  // 源码位置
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
    Return { returns: ValueVecRef },
    /// 不可达
    Unreachable,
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
    /// 返回值 -- 允许有多个返回值, 使用 Value::Inst{InstRef -> Call, ids: N } 来表示第N个返回值
    pub returns: Vec<TypeRef>,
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
    pub used_extfuncs: HashSet<String>,
}

//==============================================================================
// 辅助构造信息 -- 这个结构只在函数PSSA -> SSA的转换阶段需要
// 一旦被完全转换成SSA形式，这个信息就可以被丢弃
//==============================================================================

/// SSA构造信息 - 用于两阶段SSA构造
#[derive(Debug, Clone, Default)]
pub struct SSAConstructInfo {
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

//==============================================================================
// 统一RefMap管理池 -- 集中管理所有RefMap, 因为ISLE无法处理 Vec<_> 故只能增加 VecRef
//==============================================================================

pub type ValueVec = Vec<Value>;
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
    pub array_mems: RefMap<ArrayMemRef, ArrayMem>,

    // === Value ===
    pub value_vecs: RefMap<ValueVecRef, ValueVec>,

    // === Instruction ===
    pub instructions: RefMap<InstructionRef, Instruction>,
    pub instruction_info: RefSecMap<InstructionRef, InstructionInfo>,

    // === Core IR struct ===
    pub basic_blocks: RefMap<BasicBlockRef, BasicBlock>,
    pub functions: RefMap<FunctionRef, Function>,
    pub globals: RefMap<GlobalRef, Global>,

    // === SSA Construction Info ===
    pub ssa_construct_info: RefSecMap<FunctionRef, SSAConstructInfo>,
}
