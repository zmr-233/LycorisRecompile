#!/bin/bash

# 获取当前脚本所在的文件夹路径
SCRIPT_DIR=$(dirname "$(realpath "$0")")

# 进入脚本所在的文件夹
cd "$SCRIPT_DIR" || { echo "Failed to change directory to $SCRIPT_DIR"; exit 1; }

# 删除旧的 overflow.s 文件
rm -f ./overflow.s
rm -f ./t2.out

# 执行 perf 命令记录性能
perf record -g -- ./target/debug/compiler --stage asm -o 39_fp_params.s --rust-log trace -- ./30_many_dimensions.sy  > compiler.log 2>&1

# 使用 riscv64-linux-gnu-gcc 编译 39_fp_params.s
riscv64-linux-gnu-gcc   -no-pie  39_fp_params.s -L./thirdparty -lstd2 -g -o t2.out

# 使用 qemu-riscv64 运行编译后的 t2.out
qemu-riscv64 -L /usr/riscv64-linux-gnu ./t2.out
