//! SSA IR
//!
//! 具体设计如下:
//! - 无显式Phi指令: 使用参数化的 Terminator(args) 和 BlockParam 机制, 无显式Phi指令
//!     —— 因为块参数本质上就是一个共同约定的寄存器/栈位置，完全不需要知道前驱信息; 块参数不会像Phi那样显示记录自己的前驱信息
//! - 无显式 VarName: 使用 Value::Inst(InstructionRef) 来封装指令生成的值, 纯粹的SSA形式
//! - 显式的内存状态追踪: 类似于 MemorySSA 的内存令牌，但不同之处在于:
//!     - 指针与内存状态分离: ArrayPtr 只负责描述指针本身(元素类型，维度), 不包含任何内存状态信息
//!     - 内存对象 MemoryObject: 内存对象代表一个绝对唯一的内存分配单元，只有三种情况--来源于Alloc，来源于Global，以及未知(作为函数参数传入的)
//!     - 内存令牌 MemoryToken: 内存令牌现在是一个 First-class Value (一等公民值), 具有TypeData::MemToken类型，能够在IR中传递，并与一个MemoryObject关联, 并拥有版本号 —— 代表该内存在某个程序点上的状态
//!         注意: 内存令牌存在哪?: 虽然内存令牌是一个一等公民值, 但是并没有 Value::MemToken {...} 这样的类型，原因是内存令牌只可能由 函数参数, 全局变量, 内存分配, 内存赋值产生
//!               这四个对应于: Value::FnParam, Value::GlobalSymbol, Value::Inst(InstructionRef, idx); 因此实际上内存令牌是通过 Analyzer 根据 get_token(Value) 推导/查询缓存产生的
//!     - 显示依赖: 所有内存读写指令Get/Put 都必须显式地消费/产生内存令牌, 从而在SSA图中构建出清晰、无歧义的内存依赖链
//! - 精细化的内存操作语义:
//!     - ArrayAlloc: 创建一个新的 MemoryObject, 并返回两个值 —— Value::Inst(ty, InstRef, idx) (类型为ArrayPtr) 和 Value::Inst(ty, InstRef, idx) (类型为MemToken, 版本为0)
//!     - ArrayPut: 状态修改操作，消费一个 MemToken 并只返回一个值(因为没有修改指针) —— Value::Inst(ty: MemToken, InstRef, idx: 0) 代表内存新状态, 版本号增加
//!     - ArrayGet: 是只读操作, 只能返回基本类型的值, 消费一个 MemToken 来证明其读取的内存状态是合法的, 但不产生新的令牌; 返回的值是 Value::Inst(InstRef) (类型为Int32/Float32/Bool)
//!     - ArraySlice: 是一个纯粹的指针计算操作，完全不涉及内存令牌, 接收一个 ArrayPtr类型的值，产生一个新的 Value::Inst(InstRef) (类型为ArrayPtr)
//!     - Call: 是潜在的状态修改操作, 消费其ptr参数对应的所有 MemToken, 并(在保守情况下)为它们各自产生一个新的 MemToken 作为返回值
//!         函数调用带有约定: 所有传入的指针必须紧随其后传入内存令牌，形成: ret_val, token1', token2', ..., tokenX' = Call @func(..., ptr1, token1, ptr2, token2, ...., ptrX, tokenX)
//!         而且在细化的内存分析中, Call 可能还会返回全局变量的内存令牌
//! - 数组显式展平为一维内存条带: 所有数组仍然被看作一维内存条带模型，多维索引的地址计算在后端处理, 不会出现嵌套指针, ArrayPtr的类型dims携带维度信息
//! - 封装低级内存操作: 无低级的 Load/Store/GetElemPtr, 仅使用高级的数组操作，提供 ArrayAlloc/ArrayGet/ArrayPut/ArraySlice 来处理数组元素
//!     ArrayGet 被设计为加载索引值，只返回基本元素类型; 而数组切片则必须要使用 ArraySlice
//! - 全局变量对应唯一的内存对象: 每个全局变量都定义一个唯一的 MemoryObject, 对全局变量的访问也必须通过传递其对应的MemToken来进行
//!     - 将全局标量视作 int a[1] 的特殊数组，意味着所有 Global 都使用 ArrayInit 来进行初始化, 但只能通过 GlobalScalarGet/Set 来操作
//!     - 全局数组的访问仍然使用 ArrayGet/ArrayPut 操作, 但需要传入 GlobalSymbol 来获取内存地址
//! - 严格SSA语义的多返回值: 该特性现在至关重要, 用于 ArrayAlloc (返回ptr和token) 和 Call 指令 (返回计算结果和多个新token)
//!     - 具体原理: 使用 Value::Inst(InstructionRef, idx) 来表示多返回值的情况, 尤其是处理带有副作用的函数调用时, 需要消耗和返回token
//!     - %inst1.0, %inst1.1, ... , %inst1.X = Call ... 这并不违反SSA语义, 而且使用该办法解决了多个返回值的指令
//!
//! 其他备注:
//! - 无显式 Phi + BlockParam 来源于 Cranelift编译器的设计, 数据流会更直观, 避免PhiWall
//! - "函数式数组" 汇编上永远都是同一块内存基址。新模型通过分离指针和令牌，更精确地体现了这一点
//! - 竞赛编译器无需考虑编译器性能开销问题
//! - ILSE 天然处理多个函数返回值问题
//! - 需要增强的IR验证器: 该模型依赖于严格的约定
//!
//! 构造方式:
//! - 使用两阶段构造 AST → Partial SSA → Full SSA
//! - AST → PSSA: 简单的一对一翻译语法转换, 允许填入 @placeholder.x 占位符
//! - PSSA: 进行一系列必要的 ssa_analysis 获得下一步改写的必要信息 (例如支配树分析)
//! - PSSA → SSA: 使用 ssa_analysis 的分析信息逐步改写, 完善 BlockParam (Phi), 消除所有 @placeholder.x 占位符, 并且完成所有内存令牌的正确处理
//!
//! 值得注意:
//!
//! A. 内存依赖的显式化
//!     内存令牌在SSA图中创建了不可否认的依赖边，这从根本上保证了内存操作的顺序正确性，杜绝了优化器进行不安全的重排
//!     ```
//!     %ptrA:ptr, $memA_v0:token = array.alloc i32[10]
//!     // alloc创建了对象A，并返回指针ptrA和对象A的初始状态memA_v0
//!     %ptrA:ptr, %memA_v0:token = array.alloc i32[10]
//!     // put消费状态v0，产生新状态v1。这条指令显式依赖 %memA_v0
//!     %memA_v1:token = array.put %ptrA, [0], 42, (%memA_v0)
//!     // get消费状态v1。这条指令显式依赖 %memA_v1
//!     %val:i32 = array.get %ptrA, [1], (%memA_v1)
//!     // 依赖链: %memA_v0 -> %memA_v1 -> %val。优化器绝不会将get移动到put之前。
//!     ```
//!
//! B. 独立内存对象的并行优化
//!     这是Per-Object模型的核心优势。不同内存对象的操作位于独立的依赖链上，互不干扰，为优化器提供了巨大的并行和重排空间
//!     ```
//!     %ptrA:ptr, %memA0:token = array.alloc i32[10]
//!     %ptrB:ptr, %memB0:token = array.alloc i32[10]
//!
//!     // 写A：消费memA0，产生memA1
//!     %memA1:token = array.put %ptrA, [0], 1, (%memA0)
//!
//!     // 写B：消费memB0，产生memB1
//!     %memB1:token = array.put %ptrB, [0], 2, (%memB0)
//!
//!     // 优化器看到，put B操作依赖memB0，与memA0/memA1无关。
//!     // 因此，两个put操作的顺序可以任意调换，甚至可以并行执行。
//!   ```
//!
//! C. 函数调用的保守建模与过程间分析
//!     模型通过"抽象令牌"为函数内部的未知别名情况提供了保底的正确性，并通过IPA来消除这种保守性
//!     这个抽象别名作为 MemoryObject::FnParamUnknown { func: FunctionRef },
//!     例如对于如下C语言代码:
//!     ```c
//!     int array_arg(int a0[], int a1[][2], int a2[][2][2]) {
//!       return a0[0] +
//!              a1[1][0] +
//!              a2[0][0][1];
//!     }
//!     
//!     int main() {
//!         int array[2][2][2] = {0};
//!         int result = array_arg(array[0][0],array[0], array);
//!         array[1][1][1] = 3;
//!         return array[0][1][1];
//!     }   
//!     ```
//!   1. 函数内部-保守: array_arg 内部对所有参数指针的操作，都依赖于一个统一的、抽象的入口令牌 (使用FnParamUnknown构造的内存对象)
//!      ```
//!      // fn array_arg(a0:ptr, a0_tok:token, a1:ptr, a1_tok:token, ...)
//!      // 在没有IPA信息时，编译器保守地将a0_tok, a1_tok等都视为同一个抽象令牌。
//!      // 如果函数是只读的，它最后会原样返回收到的入口令牌。
//!      ```
//!   2. 调用点-具体: main函数在调用时，提供了具体的令牌
//!      ```
//!      // %memA0是具体的、已知的令牌
//!      // call保守地认为内存状态会被改变，故返回一个新的令牌%memA1
//!      %result:i32, %memA1:token = call @array_arg(%slice1, %memA0, %slice2, %memA0, ...)
//!      // 后续操作必须依赖 %memA1
//!      %memA2:token = array.put %ptrA, [1], 99, (%memA1)
//!      ```
//!   3. IPA优化 IPA分析array_arg后发现是readonly的，于是知道memA1和memA0实际上是等价的:
//!     优化器可以将所有对memA1的使用替换为memA0，从而消除memA0 -> %memA1这条伪依赖，使得array.put不再依赖于call
//!
//! D. 通过指针与令牌分析实现"去别名分析"
//!   "去别名分析"的目标，是证明一个get操作可以安全地使用一个更早版本的内存令牌，从而打破依赖
//!   ```
//!   %ptrA:ptr, %memA0:token = array.alloc i32[10]
//!   // 写 a[0]
//!   %memA1:token = array.put %ptrA, [0], 42, (%memA0)
//!   // 读 a[1]
//!   %val:i32 = array.get %ptrA, [1], (%memA1)
//!   ```
//!   分析与优化过程:
//!   1. 优化器看到 %val 依赖于 %memA1
//!   2. 它追溯 %memA1 的来源，找到了 array.put 指令
//!   3. 关键分析: 它比较put的索引[0]和get的索引[1]。通过简单的常量分析，它证明了两者-不重叠
//!   4. 变换: 既然put操作没有影响到get要读取的位置，那么get操作就不需要等待put完成, 它可以安全地使用put操作 - 之前 - 的内存状态
//!   5. IR重写: 优化器将get指令重写为：
//!      ```ssa
//!      // 重写后的get现在依赖v0状态，不再依赖put指令
//!      %val:i32 = array.get %ptrA, [1], (%memA0)
//!      ```
//!   这个变换打破了put和get之间的依赖，为指令调度和其它优化创造了机会，这才是内存令牌模型下，"去别名分析"的真正作用

use crate::prelude::*;
use core::fmt;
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
        dims: U32OptVecRef, // 切片维度 -- None表示未知维度 -- 注意这不是原始维度
    },
    /// 内存令牌类型
    MemToken,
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

/// 内存对象 -- 唯一且不重叠的内存分配单元
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, strum::Display)]
pub enum MemoryObject {
    /// 必须由 ArrayAlloc 在栈/堆上分配 -- 指向ArrayAlloc指令
    #[strum(serialize = "alloc({inst})")]
    ArrayAlloc { inst: InstructionRef },
    /// 全局标量内存 + 全局数组内存
    #[strum(serialize = "global({symbol})")]
    Global { symbol: GlobalRef },
    /// 代表函数参数传入 -- 来源不明的参数所指向的内存对象
    #[strum(serialize = "fn-p({func})")]
    FnParamUnknown { func: FunctionRef },
    // 注意: 没有 BlockParam 类型的内存对象!
    // 因为控制流不会改变内存对象的性质，控制流不会重分配内存
    // 因此控制流上的内存对象一定是清晰的
}

/// 内存令牌
/// 内存令牌存在哪?: 虽然内存令牌是一个一等公民值, 但是并没有 Value::MemToken {...} 这样的类型
/// 原因是内存令牌只可能由 函数参数, 全局变量, 内存分配, 内存赋值产生
/// 这四个对应于: Value::FnParam, Value::GlobalSymbol, Value::Inst(InstructionRef, idx)
/// 因此实际上内存令牌是通过 Analyzer 根据 get_token(Value) 推导/查询缓存产生的
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct MemoryToken {
    /// 内存对象引用
    pub object: MemoryObject,
    /// 内存版本号 -- 类似于 MemorySSA
    pub version: u32,
}

impl fmt::Display for MemoryToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.object, self.version)
    }
}

//==============================================================================
// 值系统
//==============================================================================

/// 值定义
/// 在无显式VarName的系统中，Value与其说"等于什么值"，不如说是"要去哪里找这个值"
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
    /// 占位符 -- 仅仅用于AST -> PSSA 构造时占位符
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
    /// 分配数组 -- 返回两个值  %ptrA:ptr, %memA0:token = array.alloc i32[10]
    ArrayAlloc {
        elem: TypeRef,           // 元素类型
        dims: U32OptVecRef,      // 维度信息 -- 理论上直接构造时不允许有None
        is_const: bool,          // 是否为常量数组
        mem_loc: MemoryLocation, // 内存位置枚举
        init: ArrayInit,         // 初始化模式
    },
    /// 读取数组元素 -- 只允许基本类型 Int32/Float32/Bool, 切片请使用 ArraySlice
    ///
    ArrayGet {
        ptr: Value,           // 数组指针 允许是Value::GlobalSymbol(GlobalRef)
        indices: ValueVecRef, // 多维索引
        token: Value,         // 内存令牌 -- 必须是Value::MemToken(MemoryToken)
    },
    /// 更新数组元素 -- 产生新版本
    ///
    ArrayPut {
        ptr: Value,           // 数组指针
        indices: ValueVecRef, // 多维索引
        value: Value,         // 要存储的值
        token: Value,         // 内存令牌
    },
    /// 数组切片 - 获取子数组视图 -- 不涉及任何内存令牌, 只涉及指针运算
    /// int a[2][3][4];     => %inst1.0, %inst1.1: ArrayPtr{elem: Int32, dims: [2, 3, 4]}, MemToken (类型)
    ///                                           = ArrayAlloc { elem: Int32, dims: [2, 3, 4], ... }
    /// int b1[] = a[1][2]; => %inst2.0: ArrayPtr{elem: Int32, dims: [4]}
    ///                                 = ArraySlice { ptr: %inst1.0, sdims: [%c1, %c2] }  // %c1=1, %c2=2
    /// int b2[][4] = a[i]; => %inst3.0: ArrayPtr{elem: Int32, dims: [3, 4]}
    ///                                 = ArraySlice { ptr: %inst1.0, sdims: [%i] }  // %i 是变量
    /// int b3[][3][4] = a; => 这种情况不使用 ArraySlice，直接使用 %inst1.0
    ///
    /// ArraySlice.sdims 语义:
    /// sdims 是一个 Value 列表，表示要固定的前几个维度的索引
    /// - sdims 的长度 M 决定了要"消耗"多少个维度
    /// - 如果原始数组是 N 维 [D_1, D_2, ..., D_N]，且 sdims 长度为 M (M < N)
    /// - 则结果是 (N-M) 维数组 [D_{M+1}, ..., D_N]
    /// - sdims 中的每个 Value 可以是常量（立即数）或变量（运行时值）
    ///
    /// 地址计算示例:
    /// 对于 a[2][3][4]，如果 b = a[i]，那么：
    /// - b 的类型是 ArrayPtr{dims: [3, 4]}
    /// - b[j][k] 的地址 = a 的基地址 + (i * 3 * 4 + j * 4 + k) * sizeof(elem)
    /// 其中 i 是运行时确定的值，而 3 和 4 是编译时已知的维度
    ArraySlice {
        ptr: Value, // 原数组指针 -- 要么是Value::GlobalSymbol(GlobalRef), 要么是 Value::Inst(InstructionRef)
        sdims: ValueVecRef, // 切片索引 -- 每个元素是一个Value，可以是常量或变量
    },

    // === 全局标量操作 ===
    /// 读取全局标量
    GlobalScalarGet {
        global: Value, // Value::GlobalSymbol(GlobalRef) 的包装 -- 但是只允许是标量
        token: Value,  // 内存令牌
    },
    /// 写入全局标量
    GlobalScalarSet {
        global: Value,
        value: Value,
        token: Value,
    },
}

//==============================================================================
// 核心模块结构
//==============================================================================

/// 全局符号
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Global {
    pub name: String,       // 符号名
    pub ty: TypeRef,        // 符号类型
    pub dims: U32OptVecRef, // 维度信息 -- 全局标量视作 int a[1] 的特殊数组
    pub init: ArrayInit,    // 初始值 -- 将全局标量视作 int a[1] 的特殊数组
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
/// Call: 是潜在的状态修改操作, 消费其ptr参数对应的所有 MemToken, 并(在保守情况下)为它们各自产生一个新的 MemToken 作为返回值
///         函数调用带有约定: 所有传入的指针必须紧随其后传入内存令牌，形成: ret_val, token1', token2', ..., tokenX' = Call @func(..., ptr1, token1, ptr2, token2, ...., ptrX, tokenX)
///         而且在细化的内存分析中, Call 可能还会返回全局变量的内存令牌
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct FunctionSignature {
    /// 参数类型 -- 传入指针严格按照参数布局: ptr1, token1, ptr2, token2, ..., ptrN, tokenN 内存令牌紧随ptr
    pub params: Vec<TypeRef>,
    /// 返回值 -- 允许有多个返回值, 使用 Value::Inst{InstRef -> Call, ids: N } 来表示第N个返回值
    /// 返回值会出现内存令牌，代表 ret_val, token1', token2', ..., tokenX' 内存的使用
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
    pub mem_token_t: TypeRef,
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
