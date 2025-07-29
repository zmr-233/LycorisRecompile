use clap::Parser as _;
use ferris_says::say;
use lycoris::{Settings, args::CompilerArgs, prelude::*, utils::log::init_logger};
use std::io::{BufWriter, stdout};
use std::thread;
use std::time::Duration;
fn main() {
    // init_logger(); // 不要在这里初始化
    thread::spawn(|| {
        thread::sleep(Duration::from_secs(120));
        eprintln!("错误：编译时间超过120秒，已超时。");
        std::process::exit(1);
    });
    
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

    {
        let mut writer = BufWriter::new(stdout().lock());
        say(&text.join("\n"), 48, &mut writer).unwrap();
    }

    // ---
    let args = CompilerArgs::parse();
    let settings = Settings::try_from(args).unwrap_or_else(|e| {
        eprintln!("Error initializing settings: {}", e);
        std::process::exit(1)
    });

    // 在获取到配置后，用配置中的日志级别来初始化日志系统
    init_logger(&settings.rust_log);

    let mut pipeline = CompilerPipeline::new(settings);
    println!("[PIPELINE] {pipeline:#?}");

    match pipeline.run() {
        Ok(_ctx) => {
            // 成功执行
        }
        Err(e) => {
            eprintln!("Compilation error: {}", e);
            std::process::exit(1);
        }
    }
}
