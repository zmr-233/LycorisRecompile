//! 定义虚拟 RISC-V 中间表示 (IR)。
//!
//! 这个 IR 是一个低级的、三地址码形式的表示，它使用无限数量的虚拟寄存器。
//! 它是 SSA 到 IR 降低(lowering)过程的目标，并作为后续寄存器分配阶段的输入。
//!
//! 其设计深受 RISC-V 架构（特别是 RV64）的启发，拥有独立的整数和浮点虚拟寄存器，
//! 以及能够直接映射到真实硬件能力的指令集。

use crate::prelude::*;
use crate::register_alloc::liveness::LiveReg;
use crate::ssa::ir as ssa;
use std::collections::HashMap;
use std::fmt;

//==============================================================================
// 核心标识符
//==============================================================================

/// 用于整数或指针值的虚拟寄存器。在 RV64 目标下，它代表一个 64 位的值。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Slot(pub u32);

/// 用于浮点值的虚拟寄存器。我们默认将 f32 提升到双精度进行运算。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FSlot(pub u32);

/// 用于标识函数内基本块的标签。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct VirtRvBlockLabel(pub u32);

/// 用于标识一个函数的标签。
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct VirtRvFuncLabel(pub String);

/// 用于标识一个全局数据符号的标签。
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct VirtRvGlobalLabel(pub String);

//==============================================================================
// 指令与终结符
//==============================================================================

/// 代表函数调用的返回值目标。
#[derive(Debug, Clone, Copy)]
pub enum CallDest {
    Int(Slot),
    Float(FSlot),
    None,
}

/// 新增：一个通用的操作数枚举，用于 set_operands。
/// 这使得我们可以用一个统一的接口来修改不同指令的各种操作数。
#[derive(Debug, Clone)]
pub enum Operand {
    Int(Slot),
    Float(FSlot),
    Imm(i32),
    UImm(u32), // 新增：用于表示无符号立即数（如移位量）
    Args(Vec<Slot>),
    FArgs(Vec<FSlot>),
}

/// 虚拟 RISC-V 指令。
#[derive(Debug, Clone)]
pub enum VirtRvInst {
    // --- 64位整数算术 (R-Type) ---
    Add(Slot, Slot, Slot), // dest, src1, src2
    Sub(Slot, Slot, Slot),
    Mul(Slot, Slot, Slot),
    Div(Slot, Slot, Slot),  // 有符号除法
    Divu(Slot, Slot, Slot), // 无符号除法
    Rem(Slot, Slot, Slot),  // 有符号取余
    Remu(Slot, Slot, Slot), // 无符号取余

    // --- 32位整数算术 (结果符号扩展到64位) ---
    Addw(Slot, Slot, Slot),
    Subw(Slot, Slot, Slot),
    Mulw(Slot, Slot, Slot),
    Divw(Slot, Slot, Slot),
    Remw(Slot, Slot, Slot),

    // --- 立即数算术 ---
    Addi(Slot, Slot, i32),  // 64位
    Addiw(Slot, Slot, i32), // 32位

    // --- 位运算与移位 (R-Type) ---
    And(Slot, Slot, Slot),
    Or(Slot, Slot, Slot),
    Xor(Slot, Slot, Slot),
    Sll(Slot, Slot, Slot),  // 逻辑左移
    Srl(Slot, Slot, Slot),  // 逻辑右移
    Sra(Slot, Slot, Slot),  // 算术右移
    Sllw(Slot, Slot, Slot), // 32位逻辑左移
    Srlw(Slot, Slot, Slot), // 32位逻辑右移
    Sraw(Slot, Slot, Slot), // 32位算术右移

    // --- 立即数位运算 ---
    Xori(Slot, Slot, i32),

    // --- 立即数移位 ---
    Slli(Slot, Slot, u32),
    Srli(Slot, Slot, u32),
    Srai(Slot, Slot, u32),
    Slliw(Slot, Slot, u32),
    Srliw(Slot, Slot, u32),
    Sraiw(Slot, Slot, u32),

    // --- 比较运算 (Set-if) ---
    Slt(Slot, Slot, Slot),
    Sltu(Slot, Slot, Slot),
    Slti(Slot, Slot, i32),
    Sltiu(Slot, Slot, i32),
    Seqz(Slot, Slot),
    Snez(Slot, Slot),

    // --- 内存访问 ---
    Lw(Slot, Slot, i32),   // 加载32位字并符号扩展 (dest, base, offset)
    Sw(Slot, Slot, i32),   // 存储32位字 (src, base, offset)
    Ld(Slot, Slot, i32),   // 新增：加载64位双字
    Sd(Slot, Slot, i32),   // 新增：存储64位双字
    Fld(FSlot, Slot, i32), // 浮点双精度加载
    Fsd(FSlot, Slot, i32), // 浮点双精度存储

    // --- 浮点算术 (双精度) ---
    FaddD(FSlot, FSlot, FSlot),
    FsubD(FSlot, FSlot, FSlot),
    FmulD(FSlot, FSlot, FSlot),
    FdivD(FSlot, FSlot, FSlot),

    // --- 浮点比较 (双精度) ---
    FeqD(Slot, FSlot, FSlot),
    FltD(Slot, FSlot, FSlot),
    FleD(Slot, FSlot, FSlot),

    // --- 类型转换与一元运算 ---
    FcvtDS(FSlot, FSlot), // 新增: 从单精度转换到双精度
    FcvtDW(FSlot, Slot),  // 从整数(Word)转换到双精度浮点(Double)
    FcvtWD(Slot, FSlot),  // 从双精度浮点(Double)转换到整数(Word)
    SextW(Slot, Slot),    // 符号扩展32位到64位 (dest, src)
    Neg(Slot, Slot),      // 整数取反
    FnegD(FSlot, FSlot),  // 浮点取反

    // --- 移动与数据加载 ---
    Mv(Slot, Slot),
    FmvD(FSlot, FSlot),
    FmvXW(FSlot, Slot), // 将整数寄存器的位移动到浮点寄存器
    FmvWX(Slot, FSlot), // 将浮点寄存器的位移动到整数寄存器
    Li(Slot, i64),
    La(Slot, VirtRvGlobalLabel),
    Lga(Slot, VirtRvFuncLabel),

    // --- 函数调用 ---
    Call {
        dest: CallDest,
        func: VirtRvFuncLabel,
        args: Vec<Slot>,
        fargs: Vec<FSlot>,
    },
    CallIndirect {
        dest: CallDest,
        func_ptr: Slot,
        args: Vec<Slot>,
        fargs: Vec<FSlot>,
    },
    /// 此指令将在 StackLayoutPass 中被消除。
    StackAlloc {
        dest: Slot,
        size: u32,
        align: u32,
    },
}

/// 块的终结符指令。
#[derive(Debug, Clone)]
pub enum VirtRvTerm {
    /// 无条件跳转
    J(VirtRvBlockLabel),
    /// 新增：条件分支终结符
    Branch {
        cond: Slot,
        then_target: VirtRvBlockLabel,
        else_target: VirtRvBlockLabel,
    },
    /// 函数返回
    Ret {
        int_val: Option<Slot>,
        float_val: Option<FSlot>,
    },

    TailCall {
        func: VirtRvFuncLabel,
        args: Vec<Slot>,
        fargs: Vec<FSlot>,
    },
    TailCallIndirect {
        func_ptr: Slot,
        args: Vec<Slot>,
        fargs: Vec<FSlot>,
    },
    Unreachable,
}

//==============================================================================
// 新增：溢出成本的数据结构
//==============================================================================

/// 存储一个函数中所有虚拟寄存器的溢出成本。
#[derive(Debug, Clone, Default)]
pub struct SpillCosts {
    /// 整数/指针虚拟寄存器的成本映射。
    pub int_costs: HashMap<Slot, u32>,
    /// 浮点虚拟寄存器的成本映射。
    pub float_costs: HashMap<FSlot, u32>,
}

// 新增：为 SpillCosts 实现方法
impl SpillCosts {
    /// 获取一个虚拟寄存器的溢出成本。
    /// 如果未找到，返回一个较高的默认值。
    pub fn get_cost(&self, reg: LiveReg) -> u32 {
        const DEFAULT_COST: u32 = 1000;
        match reg {
            LiveReg::Int(s) => self.int_costs.get(&s).copied().unwrap_or(DEFAULT_COST),
            LiveReg::Float(f) => self.float_costs.get(&f).copied().unwrap_or(DEFAULT_COST),
        }
    }
}

/// 存储一个函数最终的内存布局信息。
#[derive(Debug, Clone, Default)]
pub struct FuncLayout {
    /// 函数栈帧所需的总大小（字节）。
    pub stack_size: u32,
    /// 存储局部变量（来自StackAlloc）的最终栈偏移量。
    pub local_offsets: HashMap<Slot, i32>,
    /// 由 StackLayoutPass 计算出的所有局部变量所需的总大小。
    pub locals_total_size: u32,
    /// 新增：仅用于溢出槽的区域大小。
    /// 修复：将此字段设为 pub，以便 PostAllocCleanupPass 可以访问。
    pub spill_area_size: u32,
}

// 新增：为 FuncLayout 实现方法
impl FuncLayout {
    /// 为溢出或分割分配一个栈槽，并返回其相对于帧指针的偏移量。
    pub fn allocate_stack_slot(&mut self, size: u32, align: u32) -> i32 {
        // 确保对齐
        let align_mask = align - 1;
        let current_offset = self.spill_area_size;
        let aligned_offset = (current_offset + align_mask) & !align_mask;

        self.spill_area_size = aligned_offset + size;

        // 溢出槽通常位于帧指针之下，所以偏移量是负数。
        // 我们假设局部变量区域在溢出区域之上。
        // 偏移量 = -(局部变量大小 + 新分配的槽的偏移)
        -(self.locals_total_size as i32 + aligned_offset as i32 + size as i32)
    }
}

//==============================================================================
// 核心 IR 结构
//==============================================================================

/// 虚拟 RV IR 中的一个基本块。
#[derive(Debug, Clone)]
pub struct VirtRvBlock {
    pub label: VirtRvBlockLabel,
    pub insts: Vec<VirtRvInst>,
    pub term: VirtRvTerm,
}

/// 虚拟 RV IR 中的一个函数。
#[derive(Debug, Clone)]
pub struct VirtRvFunc {
    pub name: VirtRvFuncLabel,
    pub args: Vec<Slot>,
    pub fargs: Vec<FSlot>,
    pub entry_block: VirtRvBlockLabel,
    pub blocks: HashMap<VirtRvBlockLabel, VirtRvBlock>,
    pub slot_count: u32,
    pub fslot_count: u32,
    /// 新增：保存从 SSA 传递过来的溢出成本。
    pub spill_costs: SpillCosts,
    /// 新增：保存函数的最终内存布局。
    pub layout: FuncLayout,
}

/// 一个全局变量的定义。
#[derive(Debug, Clone)]
pub struct VirtRvGlobal {
    pub label: VirtRvGlobalLabel,
    pub ty: TypeRef,
    pub init_data: Option<ssa::Value>,
}

/// 虚拟 RV IR 中的完整程序。
#[derive(Debug, Clone, Default)]
pub struct VirtRvProg {
    pub funcs: HashMap<VirtRvFuncLabel, VirtRvFunc>,
    pub globals: HashMap<VirtRvGlobalLabel, VirtRvGlobal>,
}
