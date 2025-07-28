#!/bin/bash

source "$(dirname "${BASH_SOURCE[0]}")/../../scripts_utils/libbash.sh" 2>/dev/null || true
source "$(dirname "${BASH_SOURCE[0]}")/../test/"*.sh 2>/dev/null || true


TESTS_DIR="tests/公开样例与运行时库"
TESTS_SELF_DIR="tests_self"

# 要跳过的测试
declare -a SKIP_TESTS=(
    "30_many_dimensions.sy" # 20s
    "65_color.sy" # 127.56s
    # "00_bitset1.sy"
    # "00_bitset2.sy"
    # "00_bitset3.sy"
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
        *)
            echo "ast"
            ;;
    esac
}

compile_tests() {
    local start_time=$SECONDS
    local stage=${1:="parser"}
    local suffix=$(suffix_by "$stage")
    RUSTFLAGS="-A warnings" cargo build || { ERROR "编译器构建失败"; return 1; }
    
    local success_count=0
    local failure_count=0
    local failed_tests=()

    for category in functional performance hidden_functional final_performance; do
    # for category in functional; do
        NOTE "----- $category ----"
        if [ -d "$TESTS_DIR/$category" ]; then
            for sy_file in "$TESTS_DIR/$category"/*.sy; do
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
                    
                    if RUST_BACKTRACE=1 RUST_LOG=info RUSTFLAGS="-A warnings" cargo run -- "$sy_file" --stage "$stage" -o "$target_file" $extra_args > "$log_file" 2>&1; then
                        local timing_line
                        timing_line=$(grep -E '\\e\[90m\[.*ms\]' "$log_file" | tail -1)
                        if [ -n "$timing_line" ]; then
                            SUCCESS "$test_name -- $timing_line"
                        else
                            SUCCESS "$test_name -- No timing information found"
                        fi
                        ((success_count++))
                    else
                        ERROR "$test_name -- Compilation failed!"
                        ((failure_count++))
                        failed_tests+=("$test_name")
                    fi
                fi
            done
        fi
    done

    # 处理 tests_self 目录
    NOTE "----- tests_self ----"
    if [ -d "$TESTS_SELF_DIR" ]; then
        for sy_file in "$TESTS_SELF_DIR"/*.sy; do
            if [ -f "$sy_file" ]; then
                local target_file="${sy_file%.sy}.${suffix}"
                local log_file="${sy_file%.sy}.log"
                local test_name
                test_name=$(basename "$sy_file")
                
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
                
                if RUST_BACKTRACE=1 RUST_LOG=info RUSTFLAGS="-A warnings" cargo run -- "$sy_file" --stage "$stage" -o "$target_file" $extra_args > "$log_file" 2>&1; then
                    local timing_line
                    timing_line=$(grep -E '\\e\[90m\[.*ms\]' "$log_file" | tail -1)
                    if [ -n "$timing_line" ]; then
                        SUCCESS "$test_name -- $timing_line"
                    else
                        SUCCESS "$test_name -- No timing information found"
                    fi
                    ((success_count++))
                else
                    ERROR "$test_name -- Compilation failed!"
                    ((failure_count++))
                    failed_tests+=("$test_name")
                fi
            fi
        done
    fi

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
    for category in functional performance hidden_functional final_performance test_single; do
        if [ -d "$TESTS_DIR/$category" ]; then
            rm -f "$TESTS_DIR/$category"/*.ast "$TESTS_DIR/$category"/*.log "$TESTS_DIR/$category"/*.ssa "$TESTS_DIR/$category"/*.interp
        fi
    done
    # 清理 tests_self 目录
    if [ -d "$TESTS_SELF_DIR" ]; then
        rm -f "$TESTS_SELF_DIR"/*.ast "$TESTS_SELF_DIR"/*.log "$TESTS_SELF_DIR"/*.ssa "$TESTS_SELF_DIR"/*.interp
    fi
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
                SUCCESS "Run successful: $target_file"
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
