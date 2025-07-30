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

    /// Dump intermediate representations to files for each stage
    #[arg(long)]
    pub dump: bool,

    /// Turn debugging information on
    #[arg(short, long)]
    pub verbose: bool,

    /// Set RUST_LOG level. e.g. info, warn, error
    #[arg(long, default_value = "warn")]
    pub rust_log: String,

    #[command(flatten)]
    pub optimize_arg: OptimizeArg,

    /// Which stage to compile to
    #[arg(long, conflicts_with = "assembly")]
    pub stage: Option<CompilerStage>,

    /// Compile to assembly (shortcut for --stage=asm)
    #[arg(short = 'S', long, action = ArgAction::SetTrue, conflicts_with = "stage")]
    pub assembly: bool,

    /// Redirect standard target input for interpreter
    #[arg(long)]
    pub target_stdin: Option<PathBuf>,

    /// Used to validate whether the program’s output is correct
    #[arg(long)]
    pub target_stdout: Option<PathBuf>,
}

// 为了生成 <--optlevel <OPTLEVEL>|--optimize <OPTIMIZE>> 而使用的关联技巧
#[derive(Args, Debug)]
pub struct OptimizeArg {
    /// Optimization 0-1
    #[arg(short = 'O', long, default_value_t=0, value_parser = clap::value_parser!(u8).range(0..2), conflicts_with = "optimize")]
    pub optlevel: u8,

    /// Manually specify the required optimizations
    #[arg(long, action = ArgAction::Append, value_delimiter = ',', conflicts_with = "optlevel")]
    pub optimize: Vec<Optimization>,
}
