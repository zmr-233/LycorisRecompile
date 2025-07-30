#!/bin/bash

# 获取当前脚本所在的文件夹路径
SCRIPT_DIR=$(dirname "$(realpath "$0")")

# 进入脚本所在的文件夹
cd "$SCRIPT_DIR" || { echo "Failed to change directory to $SCRIPT_DIR"; exit 1; }

# 检查是否提供了目标文件名参数
if [ -z "$1" ]; then
  echo "Usage: ./debug.sh <target_file>"
  exit 1
fi

# 获取目标文件名（不带后缀）
TARGET_FILE=$(basename "$1" | cut -d '.' -f 1)

# # 使用 perf record 运行编译器，并根据目标文件名生成输出文件
# perf record -g -- ./target/debug/compiler --stage lexer -o "${TARGET_FILE}.lexer" --rust-log info -- "$1" > compiler.log 2>&1


# perf record -g -- ./target/debug/compiler --stage parser -o "${TARGET_FILE}.ast" --rust-log info -- "$1" > compiler.log 2>&1

# perf record -g -- ./target/debug/compiler --stage ssa -o "${TARGET_FILE}.ir" --rust-log info -- "$1" > compiler.log 2>&1

# perf record -g -- ./target/debug/compiler --stage ssa-opt -o "${TARGET_FILE}.ssa" --rust-log info -- "$1" > compiler.log 2>&1

# perf record -g -- ./target/debug/compiler --stage virtual-asm -o "${TARGET_FILE}.vasm_no_opt" --rust-log info -- "$1" > compiler.log 2>&1

# perf record -g -- ./target/debug/compiler --stage virtual-asm-opt -o "${TARGET_FILE}.vasm" --rust-log info -- "$1" > compiler.log 2>&1

# perf record -g -- ./target/debug/compiler --stage asm -o "${TARGET_FILE}.s" --rust-log info -- "$1" > compiler.log 2>&1


perf record -g -- ./target/debug/compiler --stage asm -o "${TARGET_FILE}.s"  --dump --rust-log info -- "$1" > compiler.log 2>&1


