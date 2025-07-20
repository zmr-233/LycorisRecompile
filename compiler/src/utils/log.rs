//! 统一日志接口

use crate::pipeline::CompilerStage;
use std::time::Instant;

// 关键修复 1: 将宏导入到当前模块的作用域
use crate::compiler_log;

pub use log::{debug, error, info, trace, warn};

/// 初始化日志
pub fn init_logger(log_level: &str) {
    // 使用 Builder 直接根据传入的 log_level 配置，而不是依赖环境变量
    env_logger::Builder::new()
        .parse_filters(log_level)
        .format_timestamp_millis()
        .try_init() // 使用 try_init 避免因重复初始化导致的 panic
        .ok(); // 忽略错误，如果日志已经初始化，则什么也不做
}

/// 日志宏
#[macro_export]
macro_rules! compiler_log {
    (trace, $phase:expr, $($arg:tt)*) => {
        log::trace!("[{}] {}", $phase, format!($($arg)*))
    };
    (debug, $phase:expr, $($arg:tt)*) => {
        log::debug!("[{}] {}", $phase, format!($($arg)*))
    };
    (info, $phase:expr, $($arg:tt)*) => {
        log::info!("[{}] {}", $phase, format!($($arg)*))
    };
    (warn, $phase:expr, $($arg:tt)*) => {
        log::warn!("[{}] {}", $phase, format!($($arg)*))
    };
    (error, $phase:expr, $($arg:tt)*) => {
        log::error!("[{}] {}", $phase, format!($($arg)*))
    };
}

/// 计时器
pub struct Timer {
    phase: CompilerStage,
    start: Instant,
    name: String,
}

impl Timer {
    pub fn new(phase: CompilerStage, name: impl Into<String>) -> Self {
        let timer = Self {
            phase,
            start: Instant::now(),
            name: name.into(),
        };
        // 关键修复 2: 直接调用导入的宏，无需 $crate:: 前缀
        compiler_log!(debug, timer.phase, "Start {}", timer.name);

        timer
    }

    /// 手动停止计时器
    pub fn stop(self) {
        let duration = self.start.elapsed();
        // 关键修复 2: 直接调用导入的宏
        compiler_log!(
            info,
            self.phase,
            "Total {} (Duration: {:?})",
            self.name,
            duration
        );
    }
}

impl Drop for Timer {
    fn drop(&mut self) {
        let duration = self.start.elapsed();
        // 关键修复 2: 直接调用导入的宏
        compiler_log!(
            debug,
            self.phase,
            "End {} (Duration: {:?})",
            self.name,
            duration
        );
    }
}

/// 计时宏
#[macro_export]
macro_rules! time_phase {
    ($phase:expr, $name:expr, $block:block) => {{
        // 注意：这里的 $crate:: 是正确的，因为它确保了 time_phase! 宏
        // 在其他模块中使用时，总能找到位于 crate 根下的 Timer。
        let _timer = $crate::utils::log::Timer::new($phase, $name);
        $block
    }};
}

// 注意：在这些宏定义内部，使用 $crate::compiler_log! 是正确且必要的。
// 这确保了当这些宏（如 lexer_log!）被导出并到其他模块中使用时，
// 它们总能通过绝对路径找到 compiler_log!。所以这里不需要修改。
#[macro_export]
macro_rules! lexer_log {
    ($level:ident, $($arg:tt)*) => {
        $crate::compiler_log!($level, $crate::pipeline::CompilerStage::Lexer, $($arg)*)
    };
}

#[macro_export]
macro_rules! parser_log {
    ($level:ident, $($arg:tt)*) => {
        $crate::compiler_log!($level, $crate::pipeline::CompilerStage::Parser, $($arg)*)
    };
}

#[macro_export]
macro_rules! ssa_log {
    ($level:ident, $($arg:tt)*) => {
        $crate::compiler_log!($level, $crate::pipeline::CompilerStage::SSA, $($arg)*)
    };
}

#[macro_export]
macro_rules! vasm_log {
    ($level:ident, $($arg:tt)*) => {
        $crate::compiler_log!($level, $crate::pipeline::CompilerStage::VirtualASM, $($arg)*)
    };
}

#[macro_export]
macro_rules! regalloc_log {
    ($level:ident, $($arg:tt)*) => {
        // 修复：将日志阶段与 Pass 的实际阶段对齐
        $crate::compiler_log!($level, $crate::pipeline::CompilerStage::VirtualAsmOpt, $($arg)*)
    };
}

#[macro_export]
macro_rules! asm_log {
    ($level:ident, $($arg:tt)*) => {
        $crate::compiler_log!($level, $crate::pipeline::CompilerStage::ASM, $($arg)*)
    };
}
