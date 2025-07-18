# ISLE 组件分析

## 文件结构

1. **cranelift-isle** - ISLE 核心编译器库
    - 词法分析器、语法分析器、语义分析器
    - 代码生成器和优化器

2. **islec** - ISLE 命令行编译器工具
    - 可独立运行的 ISLE 编译器
    - 支持 .isle 文件到 Rust 代码的编译

3. **cranelift-srcgen** - 代码生成辅助工具
    - 格式化和文件写入功能

4. **cranelift-codegen-shared** - 共享代码生成组件
    - 类型定义和共享数据结构

5. **cranelift-codegen-meta** - 元编程工具 (仅 RISCV)
    - 指令定义到 ISLE 的生成器
    - 已简化为仅支持 RISCV64

```
crates/
├── isle/                      # ISLE 核心组件
│   ├── isle/                  # 核心编译器库
│   ├── islec/                 # 命令行工具
│   └── veri/                  # 验证工具
├── cranelift-srcgen/          # 代码生成辅助
├── cranelift-codegen-shared/  # 共享组件
├── cranelift-codegen-meta/    # 元编程  -- 仅 RISCV
├── isle-templates/            # ISLE 模板文件
└── simple-compiler/           # 示例项目
```

## 构建 & 编译

```bash
# 编译 ISLE 文件为 Rust 代码
./target/debug/islec input.isle -o output.rs
```
