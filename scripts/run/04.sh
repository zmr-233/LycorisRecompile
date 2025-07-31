#!/bin/bash

# 加载工具库，如果不存在则使用备用方案
source "$(dirname "${BASH_SOURCE[0]}")/../../scripts_utils/libbash.sh" 2>/dev/null || true
if [ -z "$_LIBBASH_SH_" ]; then
    SUCCESS() { echo -e "\e[32m[SUCCESS]\e[0m $1"; }
    ERROR() { echo -e "\e[31m[ERROR]\e[0m $1"; }
    INFO() { echo -e "\e[34m[INFO]\e[0m $1"; }
    ECHO() {
        case "$1" in
            "BLUE_BOLD") shift; echo -e "\e[1;34m$@\e[0m";;
            "YELLOW_BOLD") shift; echo -e "\e[1;33m$@\e[0m";;
            *) echo "$@";;
        esac
    }
fi

# 定义路径和命令
TESTS_DIR="tests/torun"
COMPILER_BIN="cargo run --"
GCC="riscv64-linux-gnu-gcc"
QEMU="qemu-riscv64 -L /usr/riscv64-linux-gnu"

# 运行并检查测试用例
run_and_check_tests() {
    local filter_prefix="$1"
    local start_time=$SECONDS

    # 首先构建编译器
    INFO "Building compiler..."
    RUSTFLAGS="-A warnings" cargo build || { ERROR "Compiler build failed"; return 1; }
    
    # 构建运行时库 libsysy.a
    INFO "Building runtime library libsysy.a..."
    local sylib_c_path="$TESTS_DIR/sylib.c"
    local sylib_obj_path="$TESTS_DIR/sylib.o"
    local libsysy_path="$TESTS_DIR/libsysy.a"

    if [ ! -f "$sylib_c_path" ]; then
        ERROR "Runtime library source not found: $sylib_c_path"; return 1;
    fi

    if ! $GCC -c -DOPT_TEST "$sylib_c_path" -o "$sylib_obj_path"; then
        ERROR "Failed to compile runtime library."; return 1;
    fi

    rm -f "$libsysy_path"
    if ! ar rcs "$libsysy_path" "$sylib_obj_path"; then
        ERROR "Failed to create runtime library archive."; return 1;
    fi
    SUCCESS "Runtime library built successfully."
    
    local success_count=0
    local failure_count=0
    local failed_tests=()
    local timing_results=()

    # --- 新增功能：根据前缀筛选测试集 ---
    local all_categories=("functional" "performance" "hidden_functional" "final_performance" "h_functional")
    local categories_to_run=()
    if [ -n "$filter_prefix" ]; then
        INFO "Running tests with filter: '$filter_prefix*'"
        for category in "${all_categories[@]}"; do
            if [[ "$category" == "$filter_prefix"* ]]; then
                categories_to_run+=("$category")
            fi
        done
    else
        INFO "Running all test categories."
        categories_to_run=("${all_categories[@]}")
    fi

    if [ ${#categories_to_run[@]} -eq 0 ]; then
        ERROR "No test categories found matching filter: '$filter_prefix'"; return 1;
    fi

    # 遍历所有筛选后的测试类别
    for category in "${categories_to_run[@]}"; do
        local category_dir="$TESTS_DIR/$category"
        if [ ! -d "$category_dir" ]; then continue; fi
        
        INFO "Running tests in: $category"
        for sy_file in "$category_dir"/*.sy; do
            if [ ! -f "$sy_file" ]; then continue; fi

            local test_name; test_name=$(basename "$sy_file" .sy)
            local base_path="${sy_file%.sy}"
            local s_file="${base_path}.s"
            local executable_file="${base_path}.o"
            local log_file="${base_path}.log"
            local in_file="${base_path}.in"
            local out_file="${base_path}.out"

            rm -f "$log_file"

            if ! $COMPILER_BIN -S -o "$s_file" "$sy_file" > "$log_file" 2>&1; then
                ERROR "$test_name ($category) -- Compiler failed"; ((failure_count++)); failed_tests+=("$test_name ($category)"); continue
            fi

            if ! $GCC -no-pie "$s_file" -L"$TESTS_DIR" -lsysy -o "$executable_file" >> "$log_file" 2>&1; then
                ERROR "$test_name ($category) -- Linking failed"; ((failure_count++)); failed_tests+=("$test_name ($category)"); continue
            fi

            if [ ! -f "$out_file" ]; then
                ERROR "$test_name ($category) -- Missing expected output file"; ((failure_count++)); failed_tests+=("$test_name ($category)"); continue
            fi

            # --- 核心修复：彻底分离 stdout 和 stderr ---
            local actual_stdout; local run_stderr; local actual_exit_code
            local tmp_stderr; tmp_stderr=$(mktemp)

            if [ -f "$in_file" ]; then
                actual_stdout=$($QEMU "$executable_file" < "$in_file" 2> "$tmp_stderr")
            else
                actual_stdout=$($QEMU "$executable_file" 2> "$tmp_stderr")
            fi
            actual_exit_code=$?
            run_stderr=$(<"$tmp_stderr")
            rm "$tmp_stderr"

            # 从 stderr (而不是混合输出) 中提取计时信息
            local timing_line; timing_line=$(echo "$run_stderr" | grep '^TOTAL:')
            if [ -n "$timing_line" ]; then
                local total_us; total_us=$(echo "$timing_line" | awk -F'[^0-9]+' '{ print ($2 * 3600000000) + ($3 * 60000000) + ($4 * 1000000) + $5 }')
                local time_str; time_str=$(echo "$timing_line" | sed 's/TOTAL: //')
                timing_results+=("$total_us|$test_name ($category)|$time_str")
            fi

            local expected_stdout; expected_stdout=$(head -n -1 "$out_file" | sed 's/\r$//')
            local expected_exit_code; expected_exit_code=$(tail -n 1 "$out_file" | xargs)
            
            # 直接比较纯净的 stdout，不再需要 grep 过滤
            actual_stdout=$(echo "$actual_stdout" | sed 's/\r$//')

            if [ "$actual_stdout" = "$expected_stdout" ] && [ "$actual_exit_code" -eq "$expected_exit_code" ]; then
                SUCCESS "$test_name ($category)"
                ((success_count++))
            else
                ERROR "$test_name ($category) -- Test failed!"
                ((failure_count++)); failed_tests+=("$test_name ($category)")
                {
                    echo -e "\n--- TEST FAILED: $test_name ---"
                    echo "--- EXPECTED STDOUT ---"; echo "$expected_stdout"
                    echo "--- ACTUAL STDOUT ---"; echo "$actual_stdout"
                    echo "--- STDOUT DIFF ---"; diff <(echo "$expected_stdout") <(echo "$actual_stdout")
                    echo "--- STDERR ---"; echo "$run_stderr"
                    echo "--- EXPECTED EXIT CODE ---"; echo "$expected_exit_code"
                    echo "--- ACTUAL EXIT CODE ---"; echo "$actual_exit_code"
                    echo "--------------------------"
                } >> "$log_file"
                INFO "See log for details: $log_file"
            fi
        done
    done

    local duration=$((SECONDS - start_time))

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

    if [ ${#timing_results[@]} -gt 0 ]; then
        echo
        ECHO "BLUE_BOLD" "PERFORMANCE SUMMARY (descending order):"
        printf '%s\n' "${timing_results[@]}" | \
            sort -t'|' -k1,1rn | \
            awk -F'|' '{printf "%-45s %s\n", $2, $3}'
    fi

    ECHO "YELLOW_BOLD" "[Time] Total time: ${duration}s"
    
    [ $failure_count -eq 0 ]
}

# 清理生成的文件
clean_tests() {
    INFO "Cleaning up generated files..."
    find "$TESTS_DIR" -type f \( -name "*.s" -o -name "*.o" -o -name "*.log" \) -delete
    SUCCESS "Cleaned up all!"
}

# 主函数
main() {
    cd "$(dirname "${BASH_SOURCE[0]}")/../../" || exit 1
    if [[ "$1" == "clean" ]]; then
        clean_tests
    else
        # 将第一个参数作为筛选前缀传递给测试函数
        run_and_check_tests "$1"
    fi
}

main "$@"
exit $?