use ferris_says::say;
use std::fs;
use std::io::{BufWriter, stdout};
use std::path::Path;

mod lexer;
mod ast;
mod parse;
mod sema;

use lexer::{LexerConfig, SourceManager};

use crate::lexer::source_manager;

fn lexer_m_example() {
    SourceManager::lexer_from_file_example();
}

fn main() {
    let text = vec![
        " 君が持ってきた漫画\n",
        "くれた知らない名前のお花\n",
        "今日はまだ来ないかな？\n",
        "初めての感情知ってしまった\n",
        "窓に飾った絵画をなぞってひとりで宇宙を旅して\n",
        "それだけでいいはずだったのに\n",
        "君の手を握ってしまったら\n",
        "孤独を知らないこの街には\n",
        "もう二度と帰ってくることはできないのでしょう\n",
        "君が手を差し伸べた 光で影が生まれる\n",
        "歌って聞かせて この話の続き\n",
        "連れて行って見たことない星まで",
    ];

    let mut writer = BufWriter::new(stdout().lock());
    say(&text.join("\n"), 48, &mut writer).unwrap();

    lexer_m_example();
}
