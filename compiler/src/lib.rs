pub mod args;
pub mod lexer;
pub mod pass;
pub mod utils;

use clap::ValueEnum;
use std::{collections::HashSet, path::PathBuf, sync::OnceLock};
use strum::{Display, EnumIter, EnumString, IntoEnumIterator};

use args::CompileArgs;
use utils::error::CompileError;

/// 编译阶段
#[derive(Debug, Copy, Clone, PartialEq, Eq, PartialOrd, Ord, ValueEnum, Display, Default)]

pub enum CompileStage {
    /// None stage -- Just start
    #[default]
    #[strum(serialize = "none")]
    None,

    /// Lexer stage -- Outputs Tokens
    #[strum(serialize = "lexer")]
    Lexer,
    /// Parser stage -- Outputs AST
    #[strum(serialize = "parser")]
    Parser,
    /// SSA stage -- Outputs SSA IR
    #[strum(serialize = "ssa")]
    SSA,
    /// VirtualASM stage -- Outputs virtual register assembly IR
    #[strum(serialize = "virtual-asm")]
    VirtualASM,
    /// ASM stage -- Outputs RISCV assembly
    #[strum(serialize = "asm")]
    ASM,
    /// Interpreter stage -- Executes using an internal interpreter
    #[strum(serialize = "interp")]
    Interp,
}

/// 优化项 -- 也许可以用opt trait + enum_dispatch枚举的静态分发?
#[derive(Debug, PartialEq, Eq, Hash, Clone, ValueEnum, Display, EnumIter, EnumString)]
pub enum Optimization {
    /// Dead code elimination
    #[strum(serialize = "dead-code-elimination")]
    DeadCodeElimination,
    /// Function inlining
    #[strum(serialize = "function-inline")]
    FunctionInline,
}

/// 编译阶段特定设置
#[derive(Debug, Default)]
pub enum StageSettings {
    /// 解释器阶段的特定设置
    Interpreter {
        /// 重定向标准输入
        target_stdin: Option<PathBuf>,
        /// 用于验证程序输出是否正确
        target_stdout: Option<PathBuf>,
    },
    /// 其他阶段没有特定设置
    #[default]
    Other,
}

/// 全局设置项
#[derive(Debug)]
pub struct Settings {
    /// 日志等级 -- TODO: 似乎用env_logger还要反向设置环境变量?
    pub rust_log: String,

    /// 用于输出中间IR的目录
    pub inter_result_dir: Option<PathBuf>,

    /// 源代码文件
    pub sources: PathBuf,

    /// 目标文件
    pub target: Option<PathBuf>,

    /// 是否开启调试信息
    pub verbose: bool,

    /// 目标编译阶段
    pub stage: CompileStage,

    /// 优化选项
    pub optimizations: HashSet<Optimization>,

    /// 阶段特定设置
    pub stage_settings: StageSettings,
}

fn default_rust_log() -> String {
    "info".into()
}

impl TryFrom<CompileArgs> for Settings {
    type Error = CompileError;

    fn try_from(args: CompileArgs) -> Result<Self, Self::Error> {
        let stage = if args.stage_arg.assembly {
            CompileStage::ASM
        } else {
            args.stage_arg.stage
        };

        let optimizations = if !args.optimize_arg.optimize.is_empty() {
            args.optimize_arg.optimize.iter().cloned().collect()
        } else {
            match args.optimize_arg.optlevel {
                0 => HashSet::new(),                 // -O0 -- 不进行任何优化
                1 => Optimization::iter().collect(), // -O1 -- 所有优化
                _ => return Err(CompileError::argument_error("Invalid optimization level")),
            }
        };

        let stage_settings = match stage {
            CompileStage::Interp => StageSettings::Interpreter {
                target_stdin: args.target_stdin.clone(),
                target_stdout: args.target_stdout.clone(),
            },
            _ => {
                // 目标非解释器阶段 -- target_stdin 和 target_stdout 应该为 None
                if args.target_stdin.is_some() || args.target_stdout.is_some() {
                    return Err(CompileError::argument_error(
                        "target_stdin & target_stdout only valid in Interpreter stage",
                    ));
                }
                StageSettings::Other
            }
        };

        Ok(Settings {
            rust_log: default_rust_log(),
            inter_result_dir: None,
            sources: args.source.clone(),
            target: args.target.clone(),
            verbose: args.verbose,
            stage,
            optimizations,
            stage_settings,
        })
    }
}

/// 全局设置实例
pub static SETTINGS: OnceLock<Settings> = OnceLock::new();
