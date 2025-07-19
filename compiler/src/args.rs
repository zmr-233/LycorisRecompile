use super::{CompilerStage, Optimization};
use clap::{ArgAction, Args, Parser};
use std::path::PathBuf;

/// 命令行参数
#[derive(Parser, Debug)]
#[command(version, about, long_about = None)]
#[command(propagate_version = true)]
pub struct CompilerArgs {
    /// Source code to compile
    pub source: PathBuf,

    /// Target file
    #[arg(short = 'o', long)]
    pub target: Option<PathBuf>,

    /// Turn debugging information on
    #[arg(short, long)]
    pub verbose: bool,

    /// Set RUST_LOG level. e.g. info, warn, error
    #[arg(long, default_value = "warn")]
    pub rust_log: String,

    #[command(flatten)]
    pub optimize_arg: OptimizeArg,

    #[command(flatten)]
    pub stage_arg: CompilerStageArg,

    /// Redirect standard target input for interpreter
    #[arg(long)]
    pub target_stdin: Option<PathBuf>,

    /// Used to validate whether the program’s output is correct
    #[arg(long)]
    pub target_stdout: Option<PathBuf>,
}

// 为了生成 <--stage <STAGE>|--assembly> 而使用的关联技巧
#[derive(Args, Debug)]
// #[group(required = true, multiple = false)] // 移除 group 属性
pub struct CompilerStageArg {
    /// Which stage to compile
    #[arg(long, conflicts_with = "assembly")] // 使用 conflicts_with 来处理互斥
    pub stage: Option<CompilerStage>, // 改为 Option 类型，以便在不指定时为 None

    /// ASM stage (shortcut for --stage=asm)
    #[arg(short = 'S', long)]
    pub assembly: bool,
}

// 为了生成 <--optlevel <OPTLEVEL>|--optimize <OPTIMIZE>> 而使用的关联技巧
#[derive(Args, Debug)]
#[group(required = false, multiple = false)]
pub struct OptimizeArg {
    /// Optimization 0-1
    #[arg(short = 'O', long, default_value_t=0, value_parser = clap::value_parser!(u8).range(0..2))]
    pub optlevel: u8,

    /// Manually specify the required optimizations
    #[arg(long, action = ArgAction::Append, value_delimiter = ',')]
    pub optimize: Vec<Optimization>,
}
