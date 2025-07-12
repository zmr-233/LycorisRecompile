//! Lexer 模块
//!
//! 简洁高效的 SysY2022 词法分析器

use super::{CompilerContext, CompilerError, CompilerPass, CompilerStage};

pub mod token;
pub mod token_impl;
#[cfg(test)]
pub mod token_test;

pub use token::{Token, TokenPos, TokenType};
pub use token_impl::Lexer;

#[derive(derive_new::new, Debug)]
pub struct LexerPass;

impl CompilerPass for LexerPass {
    fn name(&self) -> &'static str {
        "lexer"
    }

    fn run(&mut self, ctx: &mut CompilerContext) -> Result<(), CompilerError> {
        // 检查输入文件
        let input_file = &ctx.settings.sources;
        if !input_file.exists() {
            return Err(CompilerError::lexer_error(
                0,
                0,
                "Input file does not exist",
            ));
        }

        // 读取源代码
        let source_code = std::fs::read_to_string(input_file).map_err(|e| {
            CompilerError::lexer_error(0, 0, &format!("Failed to read file: {}", e))
        })?;

        // 创建词法分析器并分析
        let mut lexer = Lexer::new(source_code);
        let tokens = lexer.tokenize()?;

        // 如果只需要词法分析阶段，输出tokens
        if ctx.settings.stage == CompilerStage::Lexer {
            if let Some(output_file) = &ctx.settings.target {
                self.write_tokens_to_file(&tokens, &output_file.to_string_lossy())?;
            } else {
                self.print_tokens(&tokens);
            }
        }

        // 更新当前阶段
        ctx.cur_stage = CompilerStage::Lexer;

        // 将 tokens 存储到 CompilerContext 中
        ctx.tokens = Some(tokens);

        Ok(())
    }

    fn stage(&self) -> CompilerStage {
        CompilerStage::Lexer
    }
}

impl LexerPass {
    /// 打印tokens到标准输出
    fn print_tokens(&self, tokens: &[Token]) {
        for token in tokens {
            if token.is_eof() {
                break;
            }
            println!("{:?}", token);
        }
    }

    /// 将tokens写入文件
    fn write_tokens_to_file(
        &self,
        tokens: &[Token],
        output_file: &str,
    ) -> Result<(), CompilerError> {
        use std::io::Write;

        let mut file = std::fs::File::create(output_file).map_err(|e| {
            CompilerError::lexer_error(0, 0, &format!("Failed to create output file: {}", e))
        })?;

        for token in tokens {
            if token.is_eof() {
                break;
            }
            writeln!(file, "{:?}", token).map_err(|e| {
                CompilerError::lexer_error(0, 0, &format!("Failed to write to file: {}", e))
            })?;
        }

        Ok(())
    }
}
