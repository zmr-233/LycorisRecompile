use crate::prelude::*;
use std::collections::{HashMap, HashSet};

//==============================================================================
// 类型系统
//==============================================================================

/// 类型上下文
#[derive(Debug, Clone)]
pub struct TypeContext {
    pub types: RefMap<TypeRef, TypeData>,

    // 缓存最常见类型
    pub unit_ty: TypeRef,
    pub bool_ty: TypeRef,
    pub int32_ty: TypeRef,
    pub uint32_ty: TypeRef,
    pub f32_ty: TypeRef,
}

/// 类型枚举定义 -- 使用 TypeRef 来避免 Box
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TypeData {
    Unit,
    Bool,
    Int32,
    UInt32,
    Float32,
    /// 函数类型
    Function {
        params: Vec<TypeRef>,
        ret: TypeRef,
        kind: FunctionKind,
    },
    /// 聚合类型 -- 元组/数组
    Aggregate(AggType),
    /// 指针类型
    Ptr {
        /// 指向的类型
        pointee: TypeRef,
        /// 所在地址空间
        space: AddressSpace,
    },
    /// 向量类型 -- SIMD
    Vector {
        /// 向量元素类型
        elem: TypeRef,
        /// 向量的宽度 -- 元素个数
        lanes: u32,
    },
}

/// 函数种类
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FunctionKind {
    DirectFn,
    ClosureFn,
}

/// 聚合类型种类枚举 -- FIX: 数组/元组的统一表示
/// 在以前的版本中由于函数式语言传统，元组被视为值，数组被视为引用
/// ----导致两者内存优化机会并不公平
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AggKind {
    Tuple,
    Array(ArrayLen),
}

/// 数组长度 -- 区分编译时已知/运行时确定
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArrayLen {
    Const(u32), // 获得栈分配的优化机会
    Dynamic,    // 堆分配
}

/// 聚合类型 -- 统一数组/元组的描述信息
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AggType {
    /// 聚合类型的种类
    pub kind: AggKind,
    /// 字段类型列表
    /// 元组 - 包含所有字段的类型
    /// 数组 - 只包含单个元素类型
    pub fields: Vec<TypeRef>,
}

//==============================================================================
// 值系统
//==============================================================================

/// 值的枚举类型
#[derive(Debug, Clone)] // PartialEq, Eq 均已经在 ir_impl.rs中实现
pub enum Value {
    // === 常量值 ===
    Unit,
    Bool(bool),
    Int32(i32),
    UInt32(u32),
    Float32(f32),

    // === SSA 值 ===
    /// 指令产生的值
    InstValue(InstRef),
    // ^^^^^^^^^^^^^^^ ValueRef  取代了 %12 这样的显式变量定义 改为 InstValue 隐式传递
    // 因为 InstRef <==> Slot 完全等价
    /// 基本块参数
    BlockParam(BlockRef, usize), // ：使用索引 usize 代替 BlockParamRef
    /// 函数参数
    FnParam(FnRef, usize), // ：同样为函数参数使用索引

    // === 内存和函数引用 ===
    /// 内存区域引用
    Memory(MemRef), // Function : MemRegion 内存区域完整描述
    /// 函数引用
    Function(FnRef),
    /// 符号引用
    Symbol(SymbolRef),

    Aggregate(Vec<Value>),
    // === 闭包特有值 ===
    /// 自由变量
    FreeVar(FnFreeVarRef),
    /// 自引用 -- 递归闭包
    SelfRef(FnRef),

    // === 向量常量 ===
    /// 单值复制多份得到向量 <2,2,2,2>
    VectorSplat {
        /// 目标值
        elem: Box<Value>,
        /// 向量宽度
        lanes: u32,
    },
    /// 向量字面值 <1,2,3,4>
    VectorLiteral(Vec<Value>),
}

/// 值列表
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Values(pub Vec<Value>);

//==============================================================================
// 操作集
//==============================================================================

/// 操作码 -- 取代enum中固定数量的方式
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Op {
    // === 算术运算 - 有符号整数 ===
    AddI,
    SubI,
    MulI,
    DivI,
    RemI, // 取余

    // === 算术运算 - 无符号整数 ===
    AddU,
    SubU,
    MulU,
    DivU,
    RemU, // 取余

    // === 浮点算术运算 ===
    AddF,
    SubF,
    MulF,
    DivF,
    RemF, // 浮点取余

    // === 位运算 ===
    And, // &
    Or,  // |
    Xor, // ^
    Not, // ! / ~

    // === 移位运算 ===
    Shl,  // <<
    ShrU, // 逻辑右移 >>
    ShrI, // 算术右移 >>

    // === 比较运算 - 有符号整数 ===
    EqI, // ==
    NeI, // !=
    LtI, // <
    LeI, // <=
    GtI, // >
    GeI, // >=

    // === 比较运算 - 无符号整数 ===
    EqU, // ==
    NeU, // !=
    LtU, // <
    LeU, // <=
    GtU, // >
    GeU, // >=

    // === 比较运算 - 浮点数 ===
    EqF, // ==
    NeF, // !=
    LtF, // <
    LeF, // <=
    GtF, // >
    GeF, // >=

    // === 逻辑运算 ===
    LogAnd, // &&
    LogOr,  // ||
    LogNot, // !

    // === 一元运算 ===
    Neg,
    Abs,
    Sqrt,

    // === 类型转换 ===
    I2D,            // 整数转浮点
    D2I(RoundMode), // 浮点转整数 带舍入模式
    Sext,           // 符号扩展
    Zext,           // 零扩展
    Trunc,          // 截断
    Bitcast,        // 位转换

    // === 向量运算 ===
    VAdd,
    VSub,
    VMul,
    VDiv,
    VFma, // 向量融合乘加
}

/// 浮点舍入模式枚举
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RoundMode {
    /// 舍入到最近偶数
    RoundNearestEven,
    /// 向零舍入
    RoundTowardZero,
    /// 向下舍入
    RoundDown,
    /// 向上舍入
    RoundUp,
    /// 舍入到最近最大幅度
    RoundNearestMaxMagnitude,
}

/// 符号定义
#[derive(Debug, Clone)]
pub struct Symbol {
    pub id: SymbolRef,
    pub name: String,
    pub ty: TypeRef,

    /// 数据值用于常量）
    pub data: Option<Value>,
    /// 函数引用用于函数符号）
    pub thunk: Option<FnRef>,
    /// 链接属性
    pub linkage: Linkage,
}

/// 链接属性
#[derive(Debug, Clone)]
pub enum Linkage {
    /// 内部链接，仅在当前编译单元内可见
    Internal,
    /// 外部链接 -- 对其他模块可见
    External,
    /// 私有链接 -- 编译单元内私有
    Private,
    /// 弱符号
    Weak,
}

//==============================================================================
// SIMD 向量操作
//==============================================================================

// 向量已经被当作了"普通Value"，因此向量操作直接使用Op
// 向量内存操作则直接在Inst中定义?

//==============================================================================
// 原子操作 - 如果要引入并行化循环...
//==============================================================================

/// 原子操作
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AtomicRmwOp {
    // === 算术原子操作 ===
    AddI, // *ptr += val (signed)
    SubI, // *ptr -= val (signed)
    AddU, // *ptr += val (unsigned)
    SubU, // *ptr -= val (unsigned)

    // === 位运算原子操作 ===
    And, // *ptr &= val
    Or,  // *ptr |= val
    Xor, // *ptr ^= val

    // === 交换操作 ===
    Exchange,        // old = *ptr; *ptr = val; return old
    CompareExchange, // if (*ptr == expected) { *ptr = desired; return true; }

    // === RISCV特有的最小/最大操作 ===
    MinI, // *ptr = min(*ptr, val) (signed)
    MaxI, // *ptr = max(*ptr, val) (signed)
    MinU, // *ptr = min(*ptr, val) (unsigned)
    MaxU, // *ptr = max(*ptr, val) (unsigned)
}

/// 内存序
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryOrder {
    /// 松散序：无同步或排序约束
    /// 只保证操作的原子性，不保证与其他内存操作的顺序
    Relaxed,
    /// 获取序：读操作的获取语义
    /// 防止后续内存操作重排到此操作之前
    Acquire,
    /// 释放序：写操作的释放语义
    /// 防止之前的内存操作重排到此操作之后
    Release,
    /// 获取-释放序：结合获取和释放语义
    /// 用于读-修改-写操作
    AcqRel,
    /// 顺序一致序：最强的内存序
    /// 保证全局的顺序一致性，性能开销最大
    SeqCst,
}

//==============================================================================
// 指令集
//==============================================================================

/// 指令枚举
#[derive(Debug, Clone)]
pub enum Instruction {
    /// 算术/逻辑操作
    Op { ty: TypeRef, op: Op, vals: Values },

    // === 函数调用 ===
    /// 直接函数调用
    CallDirect {
        ty: TypeRef,
        func: FnRef,
        args: Values,
    },
    /// 间接函数调用
    CallClosure {
        ty: TypeRef,
        func: Value,
        args: Values,
    },
    /// 外部函数调用
    CallExtern {
        ty: TypeRef,
        ext_func: Symbol,
        args: Values,
    },

    // === 低级内存操作 ===
    // MemorySSA 要求所有内存操作都通过统一的 Load/Store + GetElemPtr 模型
    // 因此不再设置单独的聚合类型Pack/Extract，否则混合会使内存分析变得复杂
    /// 内存分配
    Alloc {
        ty: TypeRef,
        mem: MemRef, // 内存信息
        fills: Fill, // 初始化填充信息
    },
    /// GEP地址计算 -- 获取聚合对象中元素的地址
    GetElemPtr {
        ty: TypeRef,        // 结果指针类型
        base: Value,        // 基地址指针
        path: Vec<GepStep>, // 地址计算路径 -- 字段偏移/数组索引等
    },
    /// 内存读取
    Load {
        ty: TypeRef, // 所读取数据的类型
        ptr: Value,  // 地址
    },
    /// 内存存储
    Store {
        ty: TypeRef, // Unit
        ptr: Value,  // 地址
        val: Value,  // 存储值
    },

    // === 符号操作 ===
    /// 加载全局符号地址
    LoadSymbol { ty: TypeRef, symbol: SymbolRef },

    // === 向量内存操作 ===
    // TODO: 还没写好
    /// 向量加载操作 -- 从连续内存地址加载
    VLoad,
    /// 向量存储 -- 存储到连续内存地址
    VStore,
    /// 向量聚集 -- 从不连续的内存地址加载数据
    VGather,
    /// 向量分操作 -- 分散到不连续内存位置
    VScatter,
}

//==============================================================================
// 基础内存模型
//==============================================================================
#[derive(Debug, Clone, Copy)]
pub struct AllocMeta {
    /// If true, the address of this allocation was taken and it cannot be promoted.
    pub is_address_taken: bool,
}

/// GetElementPtr 地址计算
/// TODO: 向量化分析
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum GepStep {
    /// 编译时已知的字段偏移
    Field { offset: u32 },
    /// 运行时索引 -- 数组访问 ptr + idx * scale
    Index {
        scale: u32, // 元素大小 & 索引
        idx: Value,
    },
    /// 原始字节偏移 -- 直接低级地址计算
    Offset { offset: Value },
}

/// 内存地址
#[derive(Debug, Clone)]
pub struct Address {
    /// 基址指针
    pub base: Value,
    /// GEP 一系列偏移和索引操作
    pub path: Vec<GepStep>,
    /// 内存对齐
    pub alignment: u32,
}

bitflags::bitflags! {
    /// 内存加载标志位
    #[derive(Debug, Clone, Copy)]
    pub struct LoadFlags: u8 {
        const ATOMIC   = 0b0001;
        const VOLATILE = 0b0010;
        const NONTRAP  = 0b0100;
        const ALIGNED  = 0b1000;
    }
}

bitflags::bitflags! {
    /// 内存存储标志位
    #[derive(Debug, Clone, Copy)]
    pub struct StoreFlags: u8 {
        const ATOMIC   = 0b0001; // 原子性存储
        const VOLATILE = 0b0010; // 易失性存储  -- 防止优化
        const NONTRAP  = 0b0100; // 不会陷阱的存储
        const ALIGNED  = 0b1000; // 保证对齐的存储
    }
}

/// 内存初始化填充
#[derive(Debug, Clone)]
pub enum Fill {
    /// 零初始化
    Zero,
    /// 未定义
    Undef,
    /// 统一相同值
    Init(Value),
    /// 字段特定初始化
    Field {
        index: u32, // 字段索引 而不是偏移量
        val: Value, // 初始化值
    },
    /// 复杂初始化 -- 字节
    Pattern(Vec<u8>),
}

//==============================================================================
// 显式内存模型
//==============================================================================

/// 内存区域完整描述 -- 别名分析
#[derive(Debug, Clone)]
pub struct MemRegion {
    pub id: MemRef,
    /// 所在的地址空间
    pub space: AddressSpace,
    /// 布局信息
    pub layout: Layout,
    /// 属性标志
    pub attrs: MemAttrs,
}

/// 地址空间枚举 -- 分类不同的内存区域
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum AddressSpace {
    Stack,
    Heap,
    /// 全局变量
    Global(SymbolRef),
    /// 只读数据段
    RoData,
    /// 外部内存/FFI
    Extern,
    /// 临时/溢出内存 -- 寄存器类型
    Scratch,
}

/// FIX: 内存区域的布局描述
#[derive(Debug, Clone)]
pub struct Layout {
    // TODO: 不知道怎么写
}

bitflags::bitflags! {
    /// 内存区域属性
    #[derive(Debug, Clone, Copy)]
    pub struct MemAttrs: u16 {
        /// 只读
        const READONLY   = 0b0000_0001;
        /// 分配点唯一 -- 不会产生别名
        const NOALIAS    = 0b0000_0010;
        /// 不会逃逸
        const NOCAPTURE  = 0b0000_0100;
        /// 可能原子操作
        const ATOMIC     = 0b0000_1000;
        /// 易失性内存访问 -- 不能被优化消除
        const VOLATILE   = 0b0001_0000;
        /// 允许非对齐访问 -- 硬件支持非对齐访问减少对齐检查
        const UNALIGNED  = 0b0010_0000;
        /// 适合向量化 -- 访问模式规整，可以进行 SIMD 优化
        const VECTORIZABLE = 0b0100_0000;
        /// 提升为栈分配
        const STACK_PROMOTABLE = 0b1000_0000;
    }
}

//==============================================================================
// 内存元数据 -- 分析获得
//==============================================================================
/// 函数内存布局 -- 用于后续内存分配
#[derive(Debug, Clone)]
pub struct MemoryLayout {
    /// 函数栈帧的总字节
    pub stack_size: u32,

    /// 函数最大对齐字节
    pub max_align: u32,
}

//==============================================================================
// Memory SSA -- 将内存状态建模为SSA
//==============================================================================

/// Memory SSA 的内存令牌值
/// 代表某个时刻的全局内存状态
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum MemoryToken {
    /// 函数入口的初始内存状态
    Entry(FnRef),
    /// 由某条指令定义的内存状态 (例如 Store)
    Inst(InstRef),
    /// 块的内存参数 (Phi 节点)
    BlockParam {
        block: BlockRef,
        id: MTRef,
        /// ：为 Phi 节点添加一个字段来存储其输入（来自前驱块）
        uses: Vec<MTRef>,
    },
}

/// Memory SSA 的指令元数据
#[derive(Debug, Clone, Default)]
pub struct MemoryInstMeta {
    /// 该指令使用的内存状态 (输入)
    /// ：类型应为 MTRef，存储内存状态的引用
    pub uses: Vec<MTRef>,
    /// 该指令定义的内存状态 (输出)
    /// ：类型应为 Option<MTRef>，存储新内存状态的引用
    pub def: Option<MTRef>,
    /// 该指令是否修改内存
    pub may_modify_memory: bool,
    /// 该指令所属的别名集
    pub alias_set: Option<AliasSetId>,
}

/// 别名集合ID，用于将可能别名的内存访问分组
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct AliasSetId(pub u32);

/// Memory SSA 的基本块元数据
#[derive(Debug, Clone, Default)]
pub struct MemoryBlockMeta {
    /// 该块的内存令牌参数（相当于内存状态的 Phi 节点）
    /// 映射：别名集 ID -> 该别名集对应的内存参数引用
    pub memory_params: HashMap<AliasSetId, MTRef>,
    // 移除 entry_memory 和 exit_memory，这些状态在重命名期间动态追踪
}

//==============================================================================
// 核心模块结构
//==============================================================================

/// SSA 核心上下文
#[derive(Debug, Clone)]
pub struct SSAContext {
    /// 类型数据
    pub types: RefMap<TypeRef, TypeData>,
    /// 函数数据
    pub functions: RefMap<FnRef, Function>,
    /// 全局块存储，确保 BlockRef 全局唯一
    pub blocks: RefMap<BlockRef, Block>,
    /// 全局符号
    pub globals: RefMap<SymbolRef, Symbol>,
    /// 内存模型
    pub mem_regions: RefMap<MemRef, MemRegion>,
    /// 指针类型缓存
    pub(super) pointer_cache: std::collections::HashMap<(TypeRef, AddressSpace), TypeRef>,

    // --- 新增：块所有者缓存，用于快速查找 ---
    pub block_owner: HashMap<BlockRef, FnRef>,

    // 缓存最常见类型
    pub unit_ty: TypeRef,
    pub bool_ty: TypeRef,
    pub int32_ty: TypeRef,
    pub uint32_ty: TypeRef, // 新增
    pub f32_ty: TypeRef,
}

/* /// 这不是核心 IR 的一部分，而是给特定 Pass 的性能提示。
#[derive(Debug, Clone)]
pub struct ArrayInitInfo {
    /// 需要进行稀疏覆写的值列表，格式为 (扁平字节偏移, 值)。
    pub sparse_writes: Vec<(u32, Value)>,
    /// 整个初始化序列（清零循环 + 稀疏写入）完成后的第一个块。
    /// 解释器可以安全地跳转到这个块，跳过对循环的模拟。
    pub init_exit_block: BlockRef,
} */

/// 函数体
#[derive(Debug, Clone)]
pub struct Function {
    pub id: FnRef,
    pub name: String,
    /// 函数类型 -- TypeData::Function
    pub ty: TypeRef,
    /// 闭包捕获的自由变量
    pub free_vars: Vec<TypeRef>,
    /// 函数入口块
    pub entry: BlockRef,

    /// 所有块的引用列表 (不再是所有者)
    pub block_list: Vec<BlockRef>,
    /// 所有指令的存储
    pub instructions: RefMap<InstRef, Instruction>,

    /// 这个成本由 SpillCostAnalysisPass 计算，并在寄存器分配期间使用。
    pub spill_costs: RefSecMap<InstRef, u32>,

   // pub array_init_info: HashMap<InstRef, ArrayInitInfo>,
    /// 函数内存信息
    pub memory_layout: MemoryLayout,

    pub alloc_meta: RefSecMap<InstRef, AllocMeta>,

    // === Memory SSA 相关字段 ===
    /// Memory SSA 的指令元数据
    pub memory_inst_meta: RefSecMap<InstRef, MemoryInstMeta>,
    /// Memory SSA 的基本块元数据
    pub memory_block_meta: RefSecMap<BlockRef, MemoryBlockMeta>,
    /// 内存令牌分配器
    pub memory_tokens: RefMap<MTRef, MemoryToken>,
    /// 别名分析结果
    pub alias_sets: HashMap<AliasSetId, HashSet<InstRef>>,
}

/// 块
#[derive(Debug, Clone)]
pub enum Block {
    BasicBlock(BasicBlock),
    Loop(Loop),
}

/// 基本块
#[derive(Debug, Clone)]
pub struct BasicBlock {
    pub id: BlockRef,
    /// 使用params取代SSA Phi 例如对于如下控制流: 可以发现此时的params实际上是位置参数
    // .bb0 #entry (bool, int32, int32) {
    //     br $bb0.0 then($bb0.1) else($bb0.2)
    // }
    // .bb1 #then (int32) {
    //   let %x: int32 = add($bb1.0, 1)
    //     jump merge(%x) // 显式传参
    // }
    // .bb2 #else (int32) {
    //     let %y: int32 = add($bb2.0, 2)
    //     jump merge(%y)
    // }
    // .bb3 #merge (int32) { // 接收参数 等价于Phi
    //     return $bb3.0
    // }
    pub params: Vec<TypeRef>,
    pub inst: Vec<InstRef>,
    pub term: Option<Control>, // 必须是 Option，以表示一个块是否已被终止
}

/// 循环块
/// TODO: 向量化分析 -- 应该以SparseSecondaryMap 附加
/// 不应该直接写进块里
#[derive(Debug, Clone)]
pub struct Loop {
    pub id: BlockRef,
    /// 前置块 -- 用于循环不变量提升
    pub pre_header: Option<BlockRef>,
    /// 循环头部 -- 循环条件判断 <= BasicBlock
    pub header: BlockRef,
    /// 循环体所有基本块
    pub blocks: Vec<BlockRef>,
}

/// 控制流
/// 注意这里的args对应于 BasicBlock::params 取代了Phi
#[derive(Debug, Clone)]
pub enum Control {
    /// 无条件跳转
    Jump { target: BlockRef, args: Values },
    /// 条件分支
    Branch {
        cond: Value,
        then_block: BlockRef,
        then_args: Values,
        else_block: BlockRef,
        else_args: Values,
    },
    /// 函数返回
    Return { val: Option<Value> },
    /// 多路选择
    Select {
        cond: Value,
        targets: Vec<BlockRef>,
        fallback: BlockRef,
    },
    /// 不可达
    Unreachable,
}
