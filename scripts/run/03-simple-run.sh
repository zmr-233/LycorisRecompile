#!/bin/bash

source "$(dirname "${BASH_SOURCE[0]}")/../../scripts_utils/libbash.sh" 2>/dev/null || true
source "$(dirname "${BASH_SOURCE[0]}")/../test/"*.sh 2>/dev/null || true


TESTS_DIR="tests/公开样例与运行时库"
TESTS_SELF_DIR="tests_self"

# 所有要编译的测试目录
declare -a TEST_DIRS=(
    # "tests/公开样例与运行时库/functional"
    # "tests/公开样例与运行时库/performance"
    # "tests/公开样例与运行时库/hidden_functional"
    # "tests/公开样例与运行时库/final_performance"
    "tests_2025/functional"
    "tests_2025/h_functional"
    "tests_self"
)

# 要跳过的测试
declare -a SKIP_TESTS=(
    # "65_color.sy" # 127.56s - 133.57s
    # "86_long_code2.sy" # 9985ms
    # "29_long_line.sy" # 51248ms
    # "13_LCA.sy"
    # "39_fp_params.sy" # 浮点问题
    # "30_many_dimensions.sy" # 21387ms
    # "34_multi_loop.sy" # 342010ms
    # "38_light2d.sy" # 183442ms
    # "00_bitset1.sy" # 3578552ms
    # "00_bitset2.sy" # 7066447ms
    # "00_bitset3.sy"

    # "62_percolation.sy"
    # "04_break_continue.sy"
    # "26_scope4.sy"
    # "33_multi_branch.sy"
    # "35_math.sy"
)

suffix_by() {
    local stage=$1
    case "$stage" in
        "parser")
            echo "ast"
            ;; 
        "ssa")
            echo "ssa"
            ;;
        "interp")
            echo "interp"
            ;;
        "lir")
            echo "lir"
            ;;
        *)
            echo "ast"
            ;;
    esac
}

# 处理单个测试目录
process_test_directory() {
    local test_dir="$1"
    local stage="$2"
    local suffix="$3"
    local success_count_ref="$4"
    local failure_count_ref="$5"
    local failed_tests_ref="$6"
    
    local dir_name=$(basename "$test_dir")
    NOTE "----- $dir_name ----"
    
    if [ -d "$test_dir" ]; then
        for sy_file in "$test_dir"/*.sy; do
            if [ -f "$sy_file" ]; then
                local target_file="${sy_file%.sy}.${suffix}"
                local log_file="${sy_file%.sy}.log"
                local test_name
                test_name=$(basename "$sy_file")
                
                # 检查是否需要跳过测试
                if [[ " ${SKIP_TESTS[@]} " =~ " $test_name " ]]; then
                    WARN "$test_name -- Skipped"
                    continue
                fi
                
                # 解释器批量测试模式：需要.out文件才执行
                if [ "$stage" = "interp" ]; then
                    local out_file="${sy_file%.sy}.out"
                    if [ ! -f "$out_file" ]; then
                        WARN "$test_name -- Skipped -- no .out"
                        continue
                    fi
                fi
                
                # 构造额外参数
                local extra_args=""
                if [ "$stage" = "interp" ]; then
                    local in_file="${sy_file%.sy}.in"
                    local out_file="${sy_file%.sy}.out"
                    if [ -f "$in_file" ]; then
                        extra_args="$extra_args --target-stdin $in_file"
                    fi
                    extra_args="$extra_args --target-stdout $out_file"
                fi
                if RUST_BACKTRACE=1 RUST_LOG=info RUSTFLAGS="-A warnings" cargo run --release -- "$sy_file" --stage "$stage" -o "$target_file" $extra_args > "$log_file" 2>&1; then
                    local timing_line
                    timing_line=$(grep -E '\\e\[90m\[.*ms\]' "$log_file" | tail -1)
                    if [ -n "$timing_line" ]; then
                        SUCCESS "$test_name -- $timing_line"
                    else
                        SUCCESS "$test_name -- No timing information found"
                    fi
                    eval "$success_count_ref=\$((\$$success_count_ref + 1))"
                else
                    ERROR "$test_name -- Compilation failed! See $log_file"
                    # 打印日志文件的最后几行以快速查看错误
                    # tail -n 10 "$log_file"
                    eval "$failure_count_ref=\$((\$$failure_count_ref + 1))"
                    eval "$failed_tests_ref+=('$test_name')"
                fi
            fi
        done
    fi
}

compile_tests() {
    local start_time=$SECONDS
    local stage=${1:-"parser"}
    local suffix=$(suffix_by "$stage")
    RUSTFLAGS="-A warnings" cargo build --release || { ERROR "编译器构建失败"; return 1; }

    local success_count=0
    local failure_count=0
    local failed_tests=()

    # 遍历所有测试目录
    for test_dir in "${TEST_DIRS[@]}"; do
        process_test_directory "$test_dir" "$stage" "$suffix" "success_count" "failure_count" "failed_tests"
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

    ECHO "YELLOW_BOLD" "[Time] Total time: ${duration}s"
}


clean_tests() {
    # 清理所有测试目录
    for test_dir in "${TEST_DIRS[@]}"; do
        if [ -d "$test_dir" ]; then
            rm -f *.ast *.log *.ssa *.interp *.lir
        fi
    done
    SUCCESS "Cleaned up all!"
}

main() {
    case "$1" in
        "clean")
            clean_tests
            return $?
            ;;
        "parser")
            compile_tests "parser"
            return $?
            ;;
        "ssa")
            compile_tests "ssa"
            return $?
            ;;
        "interp")
            compile_tests "interp"
            return $?
            ;;
        "lir")
            compile_tests "lir"
            return $?
            ;;
        "run-file")
            local stage=${2:-"parser"}
            local sy_file="${3:-$TESTS_DIR/functional/00_main.sy}"
            local suffix=$(suffix_by "$stage")

            local target_file="${sy_file%.sy}.${suffix}"
            local log_file="${sy_file%.sy}.log"
            
            # 构造解释器参数
            local extra_args=""
            if [ "$stage" = "interp" ]; then
                local in_file="${sy_file%.sy}.in"
                local out_file="${sy_file%.sy}.out"
                if [ -f "$in_file" ]; then
                    extra_args="$extra_args --target-stdin $in_file"
                fi
                if [ -f "$out_file" ]; then
                    extra_args="$extra_args --target-stdout $out_file"
                fi
            fi
            
            if RUST_BACKTRACE=1 RUST_LOG=debug RUSTFLAGS="-A warnings" cargo run -- "$sy_file" --stage "$stage" -o "$target_file" $extra_args > "$log_file" 2>&1; then
                SUCCESS "Run successful: $target_file (log saved to $log_file)"
                return 0
            else
                ERROR "Run failed: see $log_file for details"
                return 1
            fi
            ;;
        # 生成文件并同时输出到终端
        "run")
            local stage=${2:-"parser"}
            local sy_file="${3:-$TESTS_DIR/functional/00_main.sy}"
            local suffix=$(suffix_by "$stage")

            local target_file="${sy_file%.sy}.${suffix}"
            local log_file="${sy_file%.sy}.log"
            
            # 构造解释器参数（run模式不需要输出文件，直接输出到stdout）
            local extra_args=""
            if [ "$stage" = "interp" ]; then
                local in_file="${sy_file%.sy}.in"
                local out_file="${sy_file%.sy}.out"
                if [ -f "$in_file" ]; then
                    extra_args="$extra_args --target-stdin $in_file"
                fi
                if [ -f "$out_file" ]; then
                    extra_args="$extra_args --target-stdout $out_file"
                fi
                # 解释器交互模式也输出到.interp文件
                target_file="${sy_file%.sy}.interp"
            fi
            
            # 运行编译器，将日志输出到文件和终端
            RUST_BACKTRACE=1 RUST_LOG=debug RUSTFLAGS="-A warnings" cargo run -- "$sy_file" --stage "$stage" -o "$target_file" $extra_args 2>&1 | tee "$log_file"
            # 获取管道中第一个命令的退出码
            local compile_exit_code=${PIPESTATUS[0]}
            
            if [ $compile_exit_code -eq 0 ]; then
                # 编译成功后，输出目标文件内容到终端
                echo "========== Output Content =========="
                cat "$target_file"
                echo "===================================="
                SUCCESS "Run successful: $sy_file (output saved to $target_file, log saved to $log_file)"
                return 0
            else
                ERROR "Run failed (log saved to $log_file)"
                return 1
            fi
            ;;
        *)
            compile_tests
            return $?
            ;;
    esac
}

main "$@"
exit $?
