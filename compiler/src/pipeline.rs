use crate::{
    Settings,
    asm_emitter::AsmEmitterPass,
    lexer,
    parser,
    pass::{
        ir_builder_pass::SSAGenPass,
        // 错误路径，从这里移除
        ssa_optimizer_pass::SSAOptimizerPass,
    },
    prelude::*,
    register_alloc::GraphColorAllocPass,
    virtual_rv::SSAToVirtRvPass,
    // 修正：从 virtual_rv_pass 导入
    virtual_rv_pass::{PeepholePass, PostAllocCleanupPass, StackLayoutPass},
};
use clap::ValueEnum;
use enum_dispatch::enum_dispatch;
use std::{fs::File, path::PathBuf};
use strum::{Display, EnumIter, EnumString};

/// 编译阶段
#[derive(
    Debug, Copy, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, EnumIter, ValueEnum, Display, Default,
)]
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
    /// SSA Optimization stage
    #[strum(serialize = "ssa-opt")]
    SSAOpt,
    /// VirtualASM stage -- Outputs virtual register assembly IR
    #[strum(serialize = "virtual-asm")]
    VirtualASM,
    /// 新增：分配后优化的阶段
    #[strum(serialize = "virtual-asm-opt")]
    VirtualAsmOpt,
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
    pub settings: Settings,
    pub tokens: Option<Vec<lexer::Token>>,
    pub ast_context: Option<parser::ast::AstContext>,
    pub ast_root: Option<parser::ast::CompUnitRef>,
    pub ssa_context: Option<crate::ssa::ir::SSAContext>,
    pub virtual_rv_prog: Option<crate::virtual_rv::ir::VirtRvProg>,
    pub cur_stage: CompilerStage,
    pub metadata: crate::utils::metadata::CompilerMetadata,
}
impl CompilerContext {
    pub fn new(settings: Settings) -> Self {
        Self {
            settings,
            tokens: None,
            ast_context: None,
            ast_root: None,
            ssa_context: None,
            virtual_rv_prog: None, // 3. 初始化新字段
            cur_stage: CompilerStage::None,
            metadata: crate::utils::metadata::CompilerMetadata::new(),
        }
    }
}

/// Pass trait -- 所有管线中的Pass应该使用
#[enum_dispatch]
pub trait CompilerPass {
    fn name(&self) -> &'static str;
    fn run(&mut self, ctx: &mut CompilerContext) -> CEResult<()>;
    fn stage(&self) -> CompilerStage;
    fn write_output(&self, ctx: &CompilerContext, writer: &mut dyn std::io::Write) -> CEResult<()>;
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
    SSAGen(SSAGenPass),
    SSAOptimizer(SSAOptimizerPass),
    SSAToVirtRv(SSAToVirtRvPass),
    StackLayout(StackLayoutPass), // 在寄存器分配前运行
    Peephole(PeepholePass),
    RegisterAlloc(GraphColorAllocPass),
    PostAllocCleanup(PostAllocCleanupPass),
    AsmEmitter(AsmEmitterPass),
    Metadata(MetadataPass),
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
            MainPass::Lexer(lexer::LexerPass::new()),
            MainPass::Parser(parser::ParserPass::new()),
            MainPass::SSAGen(SSAGenPass::new()),
            MainPass::SSAOptimizer(SSAOptimizerPass::new()),
            MainPass::SSAToVirtRv(SSAToVirtRvPass::new()),
            MainPass::Peephole(PeepholePass::new()),
            MainPass::StackLayout(StackLayoutPass::new()), // 添加新 Pass 到管线
            
            MainPass::RegisterAlloc(GraphColorAllocPass::new()),
            MainPass::PostAllocCleanup(PostAllocCleanupPass::new()),
            MainPass::AsmEmitter(AsmEmitterPass::new()),
            MainPass::Metadata(MetadataPass::new()),
        ];
        Self {
            passes,
            ctx: CompilerContext::new(settings),
        }
    }

    pub fn run(&mut self) -> Result<&CompilerContext, CompilerError> {
        let target_stage = self.ctx.settings.stage;
        let output_file = self.ctx.settings.target.clone();

        for pass in &mut self.passes {
            let stage = pass.stage();
            let start_time = self.ctx.metadata.phase_start(stage);
            if stage > target_stage && !self.ctx.settings.dump {
                break;
            }

            pass.run(&mut self.ctx)?;

            if self.ctx.settings.dump {
                // Dump 模式：为每个阶段生成带后缀的文件
                if let Some(dump_path) =
                    Self::get_dump_path_for_stage(stage, &self.ctx.settings.sources)
                {
                    Self::write_output(pass, &self.ctx, Some(&dump_path))?;
                }
            } else if stage == target_stage {
                // 非 Dump 模式：只输出最终目标阶段的文件
                Self::write_output(pass, &self.ctx, output_file.as_ref())?;
            }

            // 跳过不需要计时
            if stage == CompilerStage::None || stage == CompilerStage::Interp {
                continue;
            } else {
                self.ctx.metadata.phase_end(stage, start_time);
            }
        }

        Ok(&self.ctx)
    }

    /// 根据 dump 模式为特定阶段生成输出路径
    fn get_dump_path_for_stage(stage: CompilerStage, source_path: &PathBuf) -> Option<PathBuf> {
        let extension = match stage {
            CompilerStage::Lexer => "lexer",
            CompilerStage::Parser => "ast",
            CompilerStage::SSA => "ir",
            CompilerStage::SSAOpt => "ssa",
            CompilerStage::VirtualASM => "vasm_no_opt",
            CompilerStage::VirtualAsmOpt => "vasm",
            CompilerStage::ASM => "s",
            _ => return None, // 其他阶段没有文件输出
        };

        let mut path = source_path.clone();
        path.set_extension(extension);
        Some(path)
    }

    /// 根据output_file输出到文件/stdout
    fn write_output(
        pass: &MainPass,
        ctx: &CompilerContext,
        output_file: Option<&PathBuf>,
    ) -> CEResult<()> {
        use std::io::{BufWriter, stdout};

        if let Some(output_file) = output_file {
            let file = File::create(output_file)
                .map_err(|e| CompilerError::argument_error(&format!("Error crate file {}", e)))?;
            let mut writer = BufWriter::new(file);
            pass.write_output(ctx, &mut writer)?;
        } else {
            let stdout = stdout();
            let mut writer = BufWriter::new(stdout.lock());
            pass.write_output(ctx, &mut writer)?;
        }

        Ok(())
    }
}
