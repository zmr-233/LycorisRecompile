#!/bin/bash

source "$(dirname "${BASH_SOURCE[0]}")/../../scripts_utils/libbash.sh" 2>/dev/null || true
source "$(dirname "${BASH_SOURCE[0]}")/../test/"*.sh 2>/dev/null || true


TESTS_DIR="tests/公开样例与运行时库"

suffix_by() {
    local stage=$1
    case "$stage" in
        "parser")
            echo "ast"
            ;;
        "ssa")
            echo "ssa"
            ;;
        *)
            echo "ast"  # 默认后缀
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
        if [ -d "$TESTS_DIR/$category" ]; then
            for sy_file in "$TESTS_DIR/$category"/*.sy; do
                if [ -f "$sy_file" ]; then
                    local target_file="${sy_file%.sy}.${suffix}"
                    local log_file="${sy_file%.sy}.log"
                    local test_name
                    test_name=$(basename "$sy_file")

                    if RUST_BACKTRACE=1 RUST_LOG=info RUSTFLAGS="-A warnings" cargo run -- "$sy_file" --stage "$stage" -o "$target_file" > "$log_file" 2>&1; then
                        local timing_line
                        timing_line=$(grep -E "\\e\[90m\[.*ms\]" "$log_file" | tail -1)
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

    local duration=$((SECONDS - start_time))

    # 打印总结报告
    echo
    ECHO "BLUE_BOLD" "TEST SUMMARY:"
    SUCCESS "Passed: $success_count"
    ERROR "Failed: $failure_count"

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
            rm -f "$TESTS_DIR/$category"/*.ast "$TESTS_DIR/$category"/*.log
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
        "run")
            local stage=${2:-"parser"}
            local sy_file="${3:-$TESTS_DIR/functional/00_main.sy}"
            local suffix=$(suffix_by "$stage")

            local target_file="${sy_file%.sy}.${suffix}"
            local log_file="${sy_file%.sy}.log"
            if RUST_BACKTRACE=1 RUST_LOG=debug RUSTFLAGS="-A warnings" cargo run -- "$sy_file" --stage "$stage" -o "$target_file" > "$log_file" 2>&1; then
                SUCCESS "Run successful: $target_file"
                return 0
            else
                ERROR "Run failed: see $log_file for details"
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
