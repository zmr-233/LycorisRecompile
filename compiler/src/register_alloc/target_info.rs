//! 封装目标架构（RISC-V）的特定信息。
//!
//! 此模块定义了物理寄存器、它们的分类（调用者/被调用者保存、参数等），
//! 以及 RISC-V 标准调用约定所需的其他所有信息。
//! 它是寄存器分配器与具体硬件解耦的关键。

use std::collections::HashSet;
use std::fmt;

/// 代表一个真实的 RISC-V 物理寄存器。
///
/// 我们同时定义了整数寄存器 (x0-x31) 和浮点寄存器 (f0-f31)，
/// 并使用它们在 ABI (Application Binary Interface) 中的标准名称。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[repr(u32)] //  3.1: 添加稳定的内存表示
#[allow(dead_code)] // 允许未使用的变体，因为我们将完整定义它们
pub enum PhysicalReg {
    // === 整数寄存器 (x0-x31) ===
    Zero = 0, // x0, 硬编码为 0
    Ra,       // x1, 返回地址
    Sp,       // x2, 栈指针
    Gp,       // x3, 全局指针
    Tp,       // x4, 线程指针
    T0,       // x5, 临时寄存器
    T1,       // x6
    T2,       // x7
    S0,       // x8, 被调用者保存寄存器 (通常用作帧指针)
    S1,       // x9
    A0,       // x10, 参数/返回值
    A1,       // x11
    A2,       // x12
    A3,       // x13
    A4,       // x14
    A5,       // x15
    A6,       // x16
    A7,       // x17
    S2,       // x18, 被调用者保存寄存器
    S3,       // x19
    S4,       // x20
    S5,       // x21
    S6,       // x22
    S7,       // x23
    S8,       // x24
    S9,       // x25
    S10,      // x26
    S11,      // x27
    T3,       // x28, 临时寄存器
    T4,       // x29
    T5,       // x30
    T6,       // x31

    // === 浮点寄存器 (f0-f31) ===
    Ft0,  // f0, 浮点临时寄存器
    Ft1,  // f1
    Ft2,  // f2
    Ft3,  // f3
    Ft4,  // f4
    Ft5,  // f5
    Ft6,  // f6
    Ft7,  // f7
    Fs0,  // f8, 浮点被调用者保存寄存器
    Fs1,  // f9
    Fa0,  // f10, 浮点参数/返回值
    Fa1,  // f11
    Fa2,  // f12
    Fa3,  // f13
    Fa4,  // f14
    Fa5,  // f15
    Fa6,  // f16
    Fa7,  // f17
    Fs2,  // f18, 浮点被调用者保存寄存器
    Fs3,  // f19
    Fs4,  // f20
    Fs5,  // f21
    Fs6,  // f22
    Fs7,  // f23
    Fs8,  // f24
    Fs9,  // f25
    Fs10, // f26
    Fs11, // f27
    Ft8,  // f28, 浮点临时寄存器
    Ft9,  // f29
    Ft10, // f30
    Ft11, // f31
}

//  3.2: 添加一个安全的转换实现
impl TryFrom<u32> for PhysicalReg {
    type Error = ();

    fn try_from(value: u32) -> Result<Self, Self::Error> {
        if value <= Self::Ft11 as u32 {
            // SAFETY: 我们添加了 #[repr(u32)] 并检查了边界，
            // 因此这个 transmute 是安全的。
            Ok(unsafe { std::mem::transmute(value) })
        } else {
            Err(())
        }
    }
}

impl fmt::Display for PhysicalReg {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // 使用小写 ABI 名称，这在汇编代码中更常见
        write!(f, "{}", format!("{:?}", self).to_lowercase())
    }
}

pub const INT_ARG_REGS: [u32; 8] = [10, 11, 12, 13, 14, 15, 16, 17]; // a0-a7
// 修复：使用正确的浮点物理寄存器编号 (fa0-fa7 对应 42-49)
pub const FLOAT_ARG_REGS: [u32; 8] = [42, 43, 44, 45, 46, 47, 48, 49]; // fa0-fa7

/// 存储关于目标架构的所有寄存器信息。
#[derive(Debug, Clone)]
pub struct TargetInfo {
    /// 所有可用于分配的通用寄存器 (K 值)
    pub allocatable_general_regs: Vec<PhysicalReg>,
    /// 所有可用于分配的浮点寄存器
    pub allocatable_float_regs: Vec<PhysicalReg>,

    /// 调用者保存的通用寄存器
    pub caller_saved_general: HashSet<PhysicalReg>,
    /// 被调用者保存的通用寄存器
    pub callee_saved_general: HashSet<PhysicalReg>,

    /// 调用者保存的浮点寄存器
    pub caller_saved_float: HashSet<PhysicalReg>,
    /// 被调用者保存的浮点寄存器
    pub callee_saved_float: HashSet<PhysicalReg>,

    /// 用于传递整数/指针参数的寄存器 (按顺序)
    pub arg_regs: Vec<PhysicalReg>,
    /// 用于传递浮点参数的寄存器 (按顺序)
    pub float_arg_regs: Vec<PhysicalReg>,

    /// 整数/指针返回值的寄存器
    pub return_val_reg: PhysicalReg,
    /// 浮点返回值的寄存器
    pub float_return_val_reg: PhysicalReg,

    // --- 新增：明确定义的特殊用途寄存器 ---
    /// 栈指针寄存器
    pub stack_pointer_reg: PhysicalReg,
    /// 帧指针寄存器 (按惯例)
    pub frame_pointer_reg: PhysicalReg,
}

impl TargetInfo {
    /// 为标准的 RISC-V (RV64G) 架构创建一个新的 TargetInfo。
    pub fn new() -> Self {
        use PhysicalReg::*;

        // --- 定义寄存器分类 ---
        let arg_regs = vec![A0, A1, A2, A3, A4, A5, A6, A7];
        let float_arg_regs = vec![Fa0, Fa1, Fa2, Fa3, Fa4, Fa5, Fa6, Fa7];

        let caller_saved_general_list = vec![
            Ra, T0, T1, T2, T3, T4, T5, T6, A0, A1, A2, A3, A4, A5, A6, A7,
        ];
        let callee_saved_general_list = vec![S0, S1, S2, S3, S4, S5, S6, S7, S8, S9, S10, S11];

        let caller_saved_float_list = vec![
            Ft0, Ft1, Ft2, Ft3, Ft4, Ft5, Ft6, Ft7, Ft8, Ft9, Ft10, Ft11, Fa0, Fa1, Fa2, Fa3, Fa4,
            Fa5, Fa6, Fa7,
        ];
        let callee_saved_float_list =
            vec![Fs0, Fs1, Fs2, Fs3, Fs4, Fs5, Fs6, Fs7, Fs8, Fs9, Fs10, Fs11];

        // --- 构造可分配寄存器列表 ---
        // 通常，我们不分配 sp, gp, tp, zero
        let allocatable_general_regs = caller_saved_general_list
            .iter()
            .chain(callee_saved_general_list.iter())
            .copied()
            // ra (返回地址) 和 s0 (帧指针) 不应该参与通用寄存器分配。
            .filter(|&r| r != Ra && r != S0)
            // --- 关键：为 Rewriter 保留 t5 和 t6 ---
            // 这两个寄存器将永远不会被分配器分配，从而避免了冲突。
            // .filter(|&r| r != T5 && r != T6)
            .collect();

        let allocatable_float_regs = caller_saved_float_list
            .iter()
            .chain(callee_saved_float_list.iter())
            .copied()
            // --- 关键：同样为 Rewriter 保留 ft10 和 ft11 ---
            //.filter(|&r| r != Ft10 && r != Ft11)
            .collect();

        Self {
            allocatable_general_regs,
            allocatable_float_regs,
            caller_saved_general: caller_saved_general_list.into_iter().collect(),
            callee_saved_general: callee_saved_general_list.into_iter().collect(),
            caller_saved_float: caller_saved_float_list.into_iter().collect(),
            callee_saved_float: callee_saved_float_list.into_iter().collect(),
            arg_regs,
            float_arg_regs,
            return_val_reg: A0,
            float_return_val_reg: Fa0,
            // --- 初始化新增字段 ---
            stack_pointer_reg: Sp,
            frame_pointer_reg: S0,
        }
    }
}

impl Default for TargetInfo {
    fn default() -> Self {
        Self::new()
    }
}
