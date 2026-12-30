//! 契约目录里的 schema 与代码里的类型一致。更新：设环境变量 `SHIMMER_UPDATE_SCHEMA=1` 跑本测试。
use shimmer_remote::proto::{COMMANDS, Level, VERSION, schema_json};
use std::path::Path;

fn contract(name: &str) -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../docs/03-规范/契约").join(name)
}

#[test]
fn schema_与代码一致() {
    let path = contract("remote-debug.v1.0.schema.json");
    let want = schema_json();
    if std::env::var_os("SHIMMER_UPDATE_SCHEMA").is_some() {
        std::fs::write(&path, &want).unwrap();
    }
    let have = std::fs::read_to_string(&path).unwrap().replace("\r\n", "\n");
    assert!(have == want, "schema 与代码不一致：设 SHIMMER_UPDATE_SCHEMA=1 重新生成，并按契约变更走流程");
}

/// 契约文档的命令表和代码里的一致：每条命令一行，级别写对，没有多余的。
#[test]
fn 契约文档的命令表与代码一致() {
    let doc = std::fs::read_to_string(contract("远程调试协议.md")).unwrap();
    assert!(doc.contains(&format!("协议版本：{VERSION}")));
    let rows: Vec<(String, String)> = doc
        .lines()
        .skip_while(|l| !l.starts_with("## 5. 命令"))
        .skip(1)
        .take_while(|l| !l.starts_with("`testStart` 的三种测试"))
        .filter(|l| l.starts_with("| `"))
        .map(|l| {
            let c: Vec<_> = l.split('|').map(str::trim).collect();
            (c[1].trim_matches('`').to_owned(), c[2].to_owned())
        })
        .collect();
    let want: Vec<(String, String)> = COMMANDS
        .iter()
        .map(|c| (c.name.to_owned(), if c.level == Level::Observe { "观察" } else { "测试" }.to_owned()))
        .collect();
    assert_eq!(rows, want);
}
