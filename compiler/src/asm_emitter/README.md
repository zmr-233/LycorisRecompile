# Assembly Emitter 设计说明

`asm_emitter` 模块是整个编译管线的最后阶段。它负责将经过寄存器分配和栈帧布局的、具体的 `virtual_rv` IR，转换为最终的目标架构（RISC-V 64位）文本汇编代码（`.s` 文件）。

## 核心设计：两阶段处理流程

为了实现关注点分离，汇编发射过程被清晰地划分为两个主要阶段：

1.  **Lowering**: 由 `lower.rs` 中的 `Lowerer` 负责。它遍历 `virtual_rv` 程序，将其指令**降低**为一种更具体的、与汇编语法几乎一一对应的中间表示 `AsmProg`（定义在 `ir.rs` 中）。
2.  **Writing**: 由 `writer.rs` 中的 `Writer` 负责。它接收 `Lowerer` 生成的 `AsmProg`，并将其**格式化**为符合 GNU Assembler (GAS) 语法的文本字符串，最终写入输出文件。



## 组件详解

### `AsmEmitterPass` (`mod.rs`)

这是暴露给编译管线的顶层通道。它本身不包含复杂的逻辑，其主要职责是：

*   作为编译管线的最后一步被调用。
*   在其 `write_output` 方法中，实例化并驱动 `Lowerer` 和 `Writer`，完成从 `virtual_rv` IR 到最终文本文件的完整转换流程。

### `Lowerer` (`lower.rs`)

这是将 `virtual_rv` IR 转换为 `AsmIR` 的核心翻译。

*   **指令映射**: 大部分 `VirtRvInst` 指令会被一对一地映射到 `AsmInst`。例如，`VirtRvInst::Addw` 直接转换为 `AsmInst::Addw`。
*   **全局变量处理**: `Lowerer` 负责将全局变量的定义和初始化转换为汇编器伪指令。它会递归地处理复杂的初始化列表（如嵌套数组），并生成正确的 `.data`, `.word`, `.space` 等指令。
*   **大立即数/偏移量处理**: RISC-V 指令对立即数和内存访问偏移量的大小有限制（通常是12位）。`Lowerer` 会检查这些值，如果超出范围，它会生成一个指令序列来处理。例如，一个大的