pub mod args;
pub mod asm_emitter; // 在这里添加新模块的声明
pub mod lexer;

pub mod parser;
pub mod pass;
pub mod pipeline;
pub mod register_alloc;
pub mod ssa;
pub mod utils;
pub mod virtual_rv;
pub mod virtual_rv_pass;

/// 包含pipeline中的核心类型
pub mod prelude {
    pub use crate::pipeline::{
        CompilerContext, CompilerPass, CompilerPipeline, CompilerStage, MainPass, Optimization,
    };
    pub use crate::utils::prelude::*;

    // 重新导出所有 refmap 类型，包括 InstRef
    pub use crate::utils::refmap::{
        // 参数引用类型
        BlockParamRef,
        BlockRef,
        // AST 引用类型
        CompUnitRef,
        DeclRef,
        ExprRef,
        FnFreeVarRef,
        FnParamRef,
        FnRef,
        InstRef,
        Key,
        MTRef,
        // 内存引用类型
        MemRef,
        RefMap,
        RefSecMap,
        StmtRef,
        SymbolRef,
        // SSA/IR 引用类型
        TypeRef,
    };

    // 重新导出错误处理类型
    pub use crate::utils::error::{CEResult, CompilerError};
}

use crate::{args::CompilerArgs, prelude::*};
use std::{collections::HashSet, path::PathBuf};
use strum::IntoEnumIterator;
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

    /// Dump intermediate representations for each stage
    pub dump: bool,

    /// 更详细信息输出 -- 如liveness analysis的详细输出
    pub verbose: bool,

    /// 目标编译阶段
    pub stage: CompilerStage,

    /// 优化选项
    pub optimizations: HashSet<Optimization>,

    /// 阶段特定设置
    pub stage_settings: StageSettings,
}

impl TryFrom<CompilerArgs> for Settings {
    type Error = CompilerError;

    fn try_from(args: CompilerArgs) -> Result<Self, Self::Error> {
        // ：直接从 args 读取 stage 和 assembly 字段，不再通过 stage_arg
        // clap 会确保 -S 和 --stage 不会同时使用。
        // 如果 -S 存在，则为 ASM 阶段。
        // 否则，使用 --stage 的值，如果也未提供，则默认为 ASM 阶段。
        let stage = if args.assembly {
            CompilerStage::ASM
        } else {
            args.stage.unwrap_or(CompilerStage::ASM)
        };

        let optimizations = if !args.optimize_arg.optimize.is_empty() {
            args.optimize_arg.optimize.iter().cloned().collect()
        } else {
            match args.optimize_arg.optlevel {
                0 => HashSet::new(),                 // -O0 -- 不进行任何优化
                1 => Optimization::iter().collect(), // -O1 -- 所有优化
                _ => return Err(CompilerError::argument_error("Invalid optimization level")),
            }
        };

        let stage_settings = match stage {
            CompilerStage::Interp => StageSettings::Interpreter {
                target_stdin: args.target_stdin.clone(),
                target_stdout: args.target_stdout.clone(),
            },
            _ => {
                // 目标非解释器阶段 -- target_stdin 和 target_stdout 应该为 None
                if args.target_stdin.is_some() || args.target_stdout.is_some() {
                    return Err(CompilerError::argument_error(
                        "target_stdin & target_stdout only valid in Interpreter stage",
                    ));
                }
                StageSettings::Other
            }
        };

        Ok(Settings {
            rust_log: args.rust_log,
            inter_result_dir: None,
            sources: args.source.clone(),
            target: args.target.clone(),
            dump: args.dump,
            verbose: args.verbose,
            stage,
            optimizations,
            stage_settings,
        })
    }
}
