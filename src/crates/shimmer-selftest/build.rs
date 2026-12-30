//! 把 `testdata/golden/` 里程序生成的那些用例的编辑文档和容差编进程序，设备上不需要仓库也能跑。
//! 用例和 `shimmer-core` 的金样测试是同一份（那边逐字节核对 `document.json`），新增的用例会自动进来。
use std::{fs, path::Path};

/// 这几组不在内：`samples` 和 `samples_tools` 要真实照片，不进测试版；`export` 走导出的流程，不是 GPU 的事
const SKIP: [&str; 3] = ["samples", "samples_tools", "export"];

fn names(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("读不了金样目录：{e}"))
        .filter_map(|e| e.ok().filter(|e| e.path().is_dir())?.file_name().into_string().ok())
        .collect();
    v.sort();
    v
}

fn main() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../testdata/golden");
    println!("cargo:rerun-if-changed={}", root.display());
    let mut out = String::from("pub const CASES: &[Case] = &[\n");
    for scene in names(&root).iter().filter(|s| !SKIP.contains(&s.as_str())) {
        println!("cargo:rerun-if-changed={}", root.join(scene).display());
        for case in names(&root.join(scene)) {
            let dir = root.join(scene).join(&case);
            let read = |f: &str| {
                let p = dir.join(f);
                println!("cargo:rerun-if-changed={}", p.display());
                fs::read_to_string(&p).unwrap_or_else(|e| panic!("读不了 {scene}/{case}/{f}：{e}"))
            };
            out += &format!(
                "    Case {{ id: {:?}, document: {:?}, meta: {:?} }},\n",
                format!("{scene}/{case}"),
                read("document.json"),
                read("case.json")
            );
        }
    }
    out += "];\n";
    let to = Path::new(&std::env::var("OUT_DIR").unwrap()).join("cases.rs");
    fs::write(to, out).unwrap();
}
