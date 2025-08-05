# LycorisRecompile

编译器采用分阶段模块化设计，各模块的详细文档位于 compiler/src/ 目录下编译器各阶段的子模块内。

## 脚本 & 命令说明

```bash
# Build compiler
RUSTFLAGS="-A warnings" cargo build

# Build with release optimizations
RUSTFLAGS="-A warnings" cargo build --release

# Run compiler with specific stage
# 注意运行的位置是相对于 compiler/Cargo.toml，意味着要用'../tests'才能访问到测试
RUSTFLAGS="-A warnings" cargo run -- --help
RUSTFLAGS="-A warnings" cargo run -- input.sysy --stage lexer -o output.tokens
RUSTFLAGS="-A warnings" cargo run -- input.sysy --stage parser -o output.ast
RUSTFLAGS="-A warnings" cargo run -- input.sysy -S -o output.s  # Generate assembly (default -O0)
RUSTFLAGS="-A warnings" cargo run -- input.sysy -S -o output.s -O1  # With optimization

# 批量测试公开样例
./scripts/run/04.sh
```
