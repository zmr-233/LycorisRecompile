//! 用的 RefMap 疑似intern的时间复杂度有点高，编写性能测试看一眼情况

/*
性能测试结果分析

📊 性能差异对比

- 不启用统计 (cargo test): 3.81 μs/op
- 启用统计 (cargo test --features intern-stats): 5.75 μs/op
- 性能开销: 约 51% 的性能损失

🎯 详细性能数据

不同规模测试（无统计 vs 有统计）：

- 50元素：2.02 vs 2.96 μs/op (+47%)
- 100元素：3.30 vs 4.13 μs/op (+25%)
- 200元素：6.48 vs 8.43 μs/op (+30%)
- 250元素：8.14 vs 10.12 μs/op (+24%)

不同场景表现：

- 唯一元素（最坏情况）：性能开销最明显
- 重复元素（最优情况）：性能开销相对较小
- 混合场景：中等性能开销
*/
#[cfg(test)]
mod tests {
    use crate::prelude::*;
    use std::time::Instant;

    #[test]
    fn test_slot_map() {}

    /// 基准测试：测试RefMap的intern性能
    #[test]
    fn bench_refmap_intern_performance() {
        println!("\n=== RefMap Intern Performance Benchmark ===");

        // 测试不同的数据规模（避免触发panic阈值）
        let test_sizes = vec![50, 100, 200, 250];

        for size in test_sizes {
            bench_intern_with_size(size);
        }
    }

    /// 针对特定规模的RefMap进行性能测试
    fn bench_intern_with_size(size: usize) {
        println!("\n--- Testing with {} elements ---", size);

        // 测试场景1: 所有元素都是不同的（最坏情况）
        bench_unique_elements(size);

        // 测试场景2: 有重复元素（最优情况）
        bench_with_duplicates(size);

        // 测试场景3: 混合场景
        bench_mixed_scenario(size);
    }

    /// 测试所有元素都是唯一的情况
    fn bench_unique_elements(size: usize) {
        let mut map: RefMap<TypeRef, String> = RefMap::new();

        let start = Instant::now();
        for i in 0..size {
            let value = format!("unique_value_{}", i);
            map.intern(value);
        }
        let duration = start.elapsed();

        println!(
            "  Unique elements: {} ops in {:?} ({:.2} μs/op)",
            size,
            duration,
            duration.as_micros() as f64 / size as f64
        );
    }

    /// 测试有重复元素的情况
    fn bench_with_duplicates(size: usize) {
        let mut map: RefMap<TypeRef, String> = RefMap::new();

        // 只有10个不同的值，其余都是重复的
        let unique_count = 10.min(size);

        let start = Instant::now();
        for i in 0..size {
            let value = format!("duplicate_value_{}", i % unique_count);
            map.intern(value);
        }
        let duration = start.elapsed();

        println!(
            "  With duplicates: {} ops in {:?} ({:.2} μs/op)",
            size,
            duration,
            duration.as_micros() as f64 / size as f64
        );
    }

    /// 测试混合场景：50%重复，50%唯一
    fn bench_mixed_scenario(size: usize) {
        let mut map: RefMap<TypeRef, String> = RefMap::new();

        let start = Instant::now();
        for i in 0..size {
            let value = if i % 2 == 0 {
                format!("repeated_value_{}", i % 20) // 重复值
            } else {
                format!("unique_value_{}", i) // 唯一值
            };
            map.intern(value);
        }
        let duration = start.elapsed();

        println!(
            "  Mixed scenario: {} ops in {:?} ({:.2} μs/op)",
            size,
            duration,
            duration.as_micros() as f64 / size as f64
        );
    }

    /// 测试不同类型的RefMap性能
    #[test]
    fn bench_different_types() {
        println!("\n=== Different Types Performance Test ===");

        bench_string_type();
        bench_int_type();
        bench_complex_type();
    }

    fn bench_string_type() {
        let mut map: RefMap<TypeRef, String> = RefMap::new();
        let size = 200;

        let start = Instant::now();
        for i in 0..size {
            map.intern(format!("test_string_{}", i % 100));
        }
        let duration = start.elapsed();

        println!(
            "  String type: {} ops in {:?} ({:.2} μs/op)",
            size,
            duration,
            duration.as_micros() as f64 / size as f64
        );
    }

    fn bench_int_type() {
        let mut map: RefMap<GlobalRef, i32> = RefMap::new();
        let size = 200;

        let start = Instant::now();
        for i in 0..size {
            map.intern(i % 100);
        }
        let duration = start.elapsed();

        println!(
            "  i32 type: {} ops in {:?} ({:.2} μs/op)",
            size,
            duration,
            duration.as_micros() as f64 / size as f64
        );
    }

    #[derive(Debug, Clone, PartialEq)]
    struct ComplexData {
        id: usize,
        name: String,
        values: Vec<i32>,
    }

    fn bench_complex_type() {
        let mut map: RefMap<FunctionRef, ComplexData> = RefMap::new();
        let size = 500; // 减少复杂类型的测试规模

        let start = Instant::now();
        for i in 0..size {
            let data = ComplexData {
                id: i % 50,
                name: format!("complex_{}", i % 50),
                values: vec![i as i32, (i * 2) as i32, (i * 3) as i32],
            };
            map.intern(data);
        }
        let duration = start.elapsed();

        println!(
            "  Complex type: {} ops in {:?} ({:.2} μs/op)",
            size,
            duration,
            duration.as_micros() as f64 / size as f64
        );
    }

    /// 压力测试：测试接近panic阈值的情况
    #[test]
    fn bench_stress_test() {
        println!("\n=== Stress Test ===");

        let mut map: RefMap<BasicBlockRef, String> = RefMap::new();
        let size = 250; // 接近300的阈值但不会panic

        let start = Instant::now();
        for i in 0..size {
            map.intern(format!("stress_test_{}", i));
        }
        let duration = start.elapsed();

        println!(
            "  Stress test ({}): {} ops in {:?} ({:.2} μs/op)",
            size,
            size,
            duration,
            duration.as_micros() as f64 / size as f64
        );

        // 验证所有元素都已正确存储
        assert_eq!(map.len(), size);
        println!("  Final map size: {}", map.len());
    }

    /// 对比测试：模拟启用和未启用统计功能的性能差异
    #[test]
    fn compare_with_without_stats() {
        println!("\n=== Performance Comparison Test ===");

        let size = 200;

        // 这个测试会根据编译时是否启用intern-stats feature来显示不同的性能
        let start = Instant::now();
        let mut map: RefMap<InstructionRef, String> = RefMap::new();

        for i in 0..size {
            map.intern(format!("comparison_test_{}", i % 100));
        }

        let duration = start.elapsed();

        #[cfg(feature = "intern-stats")]
        println!(
            "  WITH intern-stats: {} ops in {:?} ({:.2} μs/op)",
            size,
            duration,
            duration.as_micros() as f64 / size as f64
        );

        #[cfg(not(feature = "intern-stats"))]
        println!(
            "  WITHOUT intern-stats: {} ops in {:?} ({:.2} μs/op)",
            size,
            duration,
            duration.as_micros() as f64 / size as f64
        );
    }

    /// 内存使用测试
    #[test]
    fn test_memory_usage() {
        println!("\n=== Memory Usage Test ===");

        let mut map: RefMap<ConstantRef, String> = RefMap::new();
        let size = 200;

        // 测试内存使用模式
        for i in 0..size {
            if i % 100 == 0 {
                println!("  Processed {} items, map size: {}", i, map.len());
            }
            map.intern(format!("memory_test_{}", i % 50));
        }

        println!(
            "  Final map size: {} (expected ~50 unique items)",
            map.len()
        );
        assert!(
            map.len() <= 50,
            "Map should contain at most 50 unique items"
        );
    }
}
