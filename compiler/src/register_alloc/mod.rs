//! 寄存器分配模块。
//!
//! 此模块负责将无限的虚拟寄存器 (`Slot`, `FSlot`) 映射到有限的
//! 物理寄存器 (`PhysicalReg`)。这是编译后端最核心和复杂的阶段之一。
//!
//! 整体流程采用线性扫描 (Linear Scan) 算法，分为以下几个步骤:
//! 1. **活跃性分析 (`liveness.rs`)**: 计算每个基本块入口和出口的活跃虚拟寄存器集合。
//! 2. **活跃区间计算 (`live_interval.rs`)**: 基于活跃性分析的结果，为每个虚拟寄存器
//!    计算其生命周期，形成“活跃区间”。
//! 3. **线性扫描分配 (`linear_scan.rs`)**: 实现核心的线性扫描算法。它遍历所有活跃区间，
//!    尝试为它们分配物理寄存器。当寄存器不足时，它会利用 `spill_cost_analysis_pass`
//!    提供的成本信息，智能地选择成本最低的虚拟寄存器进行“溢出”（spill）。
//! 4. **代码重写 (`rewriter.rs`)**: 根据分配器的决策，修改 Virtual RV IR。这包括
//!    替换虚拟寄存器为物理寄存器，以及在必要时插入加载/存储指令（溢出代码）。
//! 5. **编译遍封装 (`pass.rs`)**: 将整个分配流程封装成一个 `RegisterAllocPass`，
//!    以便无缝集成到编译管线 (`pipeline.rs`) 中。

// 声明此目录下的其他文件为子模块。
pub mod linear_scan;
pub mod liveness;
pub mod live_interval;
pub mod pass;
pub mod rewriter;
pub mod target_info; // 修复 1: 将 target_info.rs 声明为公共模块

// 公开导出 RegisterAllocPass，以便管线可以使用它。
// 这是此模块对外的最主要公共接口。
pub use pass::RegisterAllocPass;

// 为了方便，也重新导出 TargetInfo 和 PhysicalReg。
// 修复 2: 使用正确的相对路径 `self` 来引用当前模块的子模块
pub use self::target_info::{PhysicalReg, TargetInfo};