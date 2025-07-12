use super::*;
use crate::{lexer, parser};
use enum_dispatch::enum_dispatch;

use clap::ValueEnum;
use strum::{Display, EnumIter, EnumString};
use utils::error::CompilerError;

/// 编译阶段
#[derive(Debug, Copy, Clone, PartialEq, Eq, PartialOrd, Ord, ValueEnum, Display, Default)]
pub enum CompilerStage {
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

/// 所有优化项 -- 会在不同的IR阶段都有相应优化
#[derive(Debug, PartialEq, Eq, Hash, Clone, ValueEnum, Display, EnumIter, EnumString)]
pub enum Optimization {
    /// Dead code elimination
    #[strum(serialize = "dead-code-elimination")]
    DeadCodeElimination,
    /// Function inlining
    #[strum(serialize = "function-inline")]
    FunctionInline,
}

/// 中心上下文 -- 保存所有中间IR & 设置
#[derive(Debug)]
pub struct CompilerContext {
    pub settings: Settings, // 不再用OnceLock
    // pub tokens: Option<Vec<lexer::Token>>,
    pub cur_stage: CompilerStage,
}
impl CompilerContext {
    pub fn new(settings: Settings) -> Self {
        Self {
            settings,
            cur_stage: CompilerStage::None,
        }
    }
}

/// Pass trait -- 所有管线中的Pass应该使用
#[enum_dispatch]
pub trait CompilerPass {
    fn name(&self) -> &'static str;
    fn run(&mut self, ctx: &mut CompilerContext) -> Result<(), CompilerError>;
    fn stage(&self) -> CompilerStage;
}

/// 枚举静态分发 -- 替代动态分发
/// 这里的设计是让Pipeline不直接管理优化，而是从Pipeline视角来看是划分几个固定IR Pass，
/// 例如 SSAOptimizerPass 会根据settings进行一系列的优化
/// 然后这些IR Pass分别根据settings执行对应一系列优化
#[derive(Debug)]
#[enum_dispatch(CompilerPass)]
pub enum MainPass {
    Lexer(lexer::LexerPass),
    Parser(parser::ParserPass),
    // SSAOptimizer(SSAOptimizerPass),
    // ASMOptimizer(ASMOptimizerPass) -- 例如窥孔优化，超优化 ...
}

/// 编译管线
#[derive(Debug)]
pub struct CompilerPipeline {
    pub passes: Vec<MainPass>,
    pub ctx: CompilerContext,
}

impl CompilerPipeline {
    pub fn new(settings: Settings) -> Self {
        let passes = vec![
            // 在这个地方添加管线
            MainPass::Lexer(lexer::LexerPass::new()),
            MainPass::Parser(parser::ParserPass::new()),
        ];
        Self {
            passes,
            ctx: CompilerContext::new(settings),
        }
    }

    pub fn run(&mut self) -> Result<&CompilerContext, CompilerError> {
        for pass in &mut self.passes {
            if pass.stage() > self.ctx.settings.stage {
                break;
            }
            pass.run(&mut self.ctx)?;
        }
        Ok(&self.ctx)
    }
}
