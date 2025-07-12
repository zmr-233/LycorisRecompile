#!/bin/bash

source "$(dirname "${BASH_SOURCE[0]}")/../scripts_utils/libbash.sh" 2>/dev/null || true
source "$(dirname "${BASH_SOURCE[0]}")/../test/"*.sh 2>/dev/null || true

TESTS_DIR="tests/公开样例与运行时库"

compile_tests() {
    RUSTFLAGS="-A warnings" cargo build || { ERROR "编译器构建失败"; return 1; }
    
    for category in functional performance hidden_functional final_performance; do
        if [ -d "$TESTS_DIR/$category" ]; then
            for sy_file in "$TESTS_DIR/$category"/*.sy; do
                if [ -f "$sy_file" ]; then
                    ast_file="${sy_file%.sy}.ast"
                    log_file="${sy_file%.sy}.log"
                    
                    if RUST_LOG=info RUSTFLAGS="-A warnings" cargo run -- "$sy_file" --stage parser -o "$ast_file" > "$log_file" 2>&1; then
                        timing_line=$(grep -E "\\e\[90m\[.*ms\]" "$log_file" | tail -1)
                        if [ -n "$timing_line" ]; then
                            SUCCESS "$(basename "$sy_file") -- $timing_line"
                        else
                            SUCCESS "$(basename "$sy_file") -- No timing information found"
                        fi
                    else
                        ERROR "$(basename "$sy_file") -- Compilation failed!"
                    fi
                fi
            done
        fi
    done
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
        *)
            compile_tests
            return $?
            ;;
    esac
}

main "$@"
exit $?
