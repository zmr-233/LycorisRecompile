use clap::Parser as _;
use ferris_says::say;
use lycoris::{
    CompilerPipeline, Settings,
    args::CompilerArgs,
    lexer::{Lexer, LexerConfig},
};
use std::io::{BufWriter, stdout};

#[allow(dead_code)]
fn lexer_example() {
    let source_code = "int main() { return 0X77; } == != <= >=->++--&&||";
    let config = LexerConfig::default();
    let lexer = Lexer::new(source_code, config);

    for token_result in lexer {
        match token_result {
            Ok(token) => println!("Token: {:?}", token),
            Err(e) => eprintln!("Error: {}", e),
        }
    }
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

    // ---
    let args = CompilerArgs::parse();
    let settings = Settings::try_from(args).unwrap_or_else(|e| {
        eprintln!("Error initializing settings: {}", e);
        std::process::exit(1)
    });
    let mut pipeline = CompilerPipeline::new(settings);
    dbg!(&pipeline);

    let _ = pipeline.run().is_ok();

    // lexer_example();
}
