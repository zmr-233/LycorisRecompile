#!/bin/bash

# 所有要编译的测试目录
declare -a TEST_DIRS=(
    "tests_2025/functional"
    "tests_2025/h_functional"
)

# 要跳过的测试
declare -a SKIP_TESTS=(
)

TARGET_DIR="target/tests_2025"

RUNTIME_LIB="../libsysy_riscv.a"
CC="riscv64-unknown-linux-gnu-gcc"  # cc 作为汇编和链接器
QEMU="qemu-riscv64"

source "$(dirname "${BASH_SOURCE[0]}")/../../scripts_utils/libbash.sh" 2>/dev/null || true
source "$(dirname "${BASH_SOURCE[0]}")/../test/"*.sh 2>/dev/null || true

function file_ends_with_newline() {
    [[ $(tail -c1 "$1" | wc -l) -gt 0 ]]
}

# 处理单个测试目录
process_test_directory() {
    local test_dir="$1"
    local success_count_ref="$2"
    local failure_count_ref="$3"
    local failed_tests_ref="$4"
    
    local dir_name=$(basename "$test_dir")
    NOTE "----- $dir_name ----"
    
    if [ ! -d "$test_dir" ]; then
        ERROR "$test_dir not exist"
        exit 1
    fi

    mkdir -p "${TARGET_DIR}/${test_dir}"

    for sy_file in "$test_dir"/*.sy; do
        local test_name
        test_name=$(basename "$sy_file" .sy)
        
        # 检查是否需要跳过测试
        if [[ " ${SKIP_TESTS[@]} " =~ " $test_name " ]]; then
            WARN "$test_name -- Skipped"
            continue
        fi

        local log_file="${TARGET_DIR}/${test_dir}/${test_name}.log"
        local asm_file="${TARGET_DIR}/${test_dir}/${test_name}.s"
        RUST_BACKTRACE=1 RUST_LOG=info RUSTFLAGS="-A warnings" cargo run -r -- "$sy_file" -S -o "$asm_file" >"$log_file" 2>&1
        if [ $? -ne 0 ]; then
            ERROR "$test_name -- Compilation failed!"
            eval "$failure_count_ref=\$((\$$failure_count_ref + 1))"
            eval "$failed_tests_ref+=('$test_name')"
            continue
        fi

        local elf_file="${TARGET_DIR}/${test_dir}/${test_name}.elf"
        $CC -o "$elf_file" -O0 -static "$asm_file" "$RUNTIME_LIB"
        if [ $? -ne 0 ]; then
            ERROR "$test_name -- Linkage failed!"
            eval "$failure_count_ref=\$((\$$failure_count_ref + 1))"
            eval "$failed_tests_ref+=('$test_name')"
            continue
        fi

        local input_file="${test_dir}/${test_name}.in"
        if [ ! -f $input_file ]; then
            input_file=/dev/null
        fi
        local stdout_file="${TARGET_DIR}/${test_dir}/${test_name}.stdout"
        local stderr_file="${TARGET_DIR}/${test_dir}/${test_name}.stderr"
        local result_file="${TARGET_DIR}/${test_dir}/${test_name}.result"
        $QEMU "$elf_file" <"$input_file" >"$stdout_file" 2>"$stderr_file"
        retval=$?
        if file_ends_with_newline "$stdout_file"; then
            printf -- "$retval\n" | cat "$stdout_file" - >"$result_file"
        elif [ -s "$stdout_file" ]; then
            printf -- "\n$retval\n" | cat "$stdout_file" - >"$result_file"
        else
            printf -- "$retval\n" | cat "$stdout_file" - >"$result_file"
        fi

        local ans_file="${test_dir}/${test_name}.out"
        diffout="${TARGET_DIR}/${test_dir}/${test_name}.diff"
        if diff -u "$ans_file" "$result_file" >"$diffout"; then
            SUCCESS "$test_name"
            eval "$success_count_ref=\$((\$$success_count_ref + 1))"
        else
            ERROR "$test_name -- Wrong answer!"
            eval "$failure_count_ref=\$((\$$failure_count_ref + 1))"
            eval "$failed_tests_ref+=('$test_name')"
        fi
    done
}

compile_tests() {
    RUSTFLAGS="-A warnings" cargo build -r || { ERROR "编译器构建失败"; return 1; }
    
    local success_count=0
    local failure_count=0
    local failed_tests=()

    # 遍历所有测试目录
    for test_dir in "${TEST_DIRS[@]}"; do
        process_test_directory "$test_dir" "success_count" "failure_count" "failed_tests"
    done

    local duration=$((SECONDS - start_time))
    local skipped_count=${#SKIP_TESTS[@]}
    # 打印总结报告
    echo
    ECHO "BLUE_BOLD" "TEST SUMMARY:"
    SUCCESS "Passed: $success_count"
    WARN "Skipped: $skipped_count"
    ERROR "Failed: $failure_count"
    echo ""

    if [ $skipped_count -gt 0 ]; then
        WARN "Skipped tests:"
        for test in "${SKIP_TESTS[@]}"; do
            echo -e "  - $test"
        done
    fi

    if [ $failure_count -gt 0 ]; then
        ERROR "Failed tests:"
        for test in "${failed_tests[@]}"; do
            echo -e "  - $test"
        done
    fi
}

compile_tests
exit $?
