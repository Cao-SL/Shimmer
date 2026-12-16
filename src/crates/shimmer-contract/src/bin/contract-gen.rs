//! 生成或检查契约的派生文件：JSON Schema、登记表导出文件、示例结果、TypeScript 类型。
//!
//! 用法（在 `src` 下）：
//!
//! ```text
//! cargo run -p shimmer-contract --bin contract-gen -- --check   # 有差异时退出码 1，列出文件
//! cargo run -p shimmer-contract --bin contract-gen -- --write   # 重新生成，并把手写示例改成固定格式
//! ```
//!
//! 可加 `--root <仓库根>`；默认是本包往上三级。

use std::path::PathBuf;
use std::process::ExitCode;

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let mut mode = None;
    let mut root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
    while let Some(a) = args.next() {
        match a.as_str() {
            "--check" | "--write" => mode = Some(a),
            "--root" => match args.next() {
                Some(r) => root = PathBuf::from(r),
                None => return usage(),
            },
            _ => return usage(),
        }
    }
    let result = match mode.as_deref() {
        Some("--check") => shimmer_contract::generate::check(&root).map(|stale| {
            if stale.is_empty() {
                println!("契约生成文件与代码一致");
                true
            } else {
                eprintln!("以下文件与代码不一致，请运行 contract-gen --write 后检查差异再提交：");
                for f in stale {
                    eprintln!("  {f}");
                }
                false
            }
        }),
        Some("--write") => shimmer_contract::generate::write(&root).map(|written| {
            if written.is_empty() {
                println!("没有需要更新的文件");
            }
            for f in written {
                println!("已写入 {f}");
            }
            true
        }),
        _ => return usage(),
    };
    match result {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(e) => {
            eprintln!("contract-gen 失败：{e}");
            ExitCode::from(2)
        }
    }
}

fn usage() -> ExitCode {
    eprintln!("用法：contract-gen --check | --write [--root <仓库根>]");
    ExitCode::from(2)
}
