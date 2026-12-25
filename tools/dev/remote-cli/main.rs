//! shimmer-remote：测试版浮光的远程调试客户端。做法在 lib.rs。

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let read_code = || {
        eprintln!("请输入设备上显示的配对码：");
        let mut line = String::new();
        std::io::stdin().read_line(&mut line).map(|_| line).unwrap_or_default()
    };
    let r = shimmer_remote_cli::run(&args, &read_code, &|m| eprintln!("{m}"));
    println!("{}", serde_json::to_string_pretty(&r.output).unwrap_or_default());
    std::process::exit(r.exit);
}
