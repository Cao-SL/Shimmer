//! V4 静态检查：除文件访问层的底层（`shimmer-io/src/backend/std_fs.rs`）以外，产品代码不得直接调用
//! 文件系统接口，也不得做内存映射。
//!
//! 检查范围：`src/` 下全部 Rust 源码（库包和应用外壳），不含测试代码：`tests/` 目录，以及 `#[cfg(test)]` 的
//! `mod … { … }` 块本身。块后面的代码、`#[cfg(test)]` 的单个函数和字段照查。
//! 按行匹配，所以写法绕开匹配（例如起别名，或 `Path::exists()` 这类挂在路径上的方法）也能骗过它；
//! 它防的是无意中直接碰文件，不防故意绕过。
//!
//! 例外清单里的每一项都要写明理由；新增例外要在计划和 Review 里说明。能只豁免几行的就写成 [`Scope::Lines`]，
//! 同一个文件里的其他代码照查。
use std::path::{Path, PathBuf};

/// 豁免的范围。
enum Scope {
    /// 整个文件
    File,
    /// 只有这几行（去掉行首行尾空白后完全相同）；文件里没有这一行时检查失败，免得留下过期的豁免
    Lines(&'static [&'static str]),
}
use Scope::{File, Lines};

/// 允许直接碰文件系统的地方（文件相对 `src/`）及理由。
const ALLOWED: &[(&str, Scope, &str)] = &[
    ("crates/shimmer-io/src/backend/std_fs.rs", File, "文件访问层的底层，唯一的入口"),
    ("crates/shimmer-platform/src/logging.rs", File, "N04：日志写到程序自己的日志目录，早于文件访问层；待迁移"),
    (
        "crates/shimmer-platform/src/window.rs",
        Lines(&[r#"std::fs::create_dir_all(&o.data.webview).context("建不了 WebView2 数据目录")?;"#]),
        "N04：建 WebView2 的数据目录（程序自己的目录）；待迁移",
    ),
    (
        "app/src-tauri/src/main.rs",
        Lines(&[r#"std::fs::write(&bench.out, body).map_err(|e| format!("写不了结果文件：{e}"))?;"#]),
        "N04：性能测试模式（bench 特性，发布的安装包不开）把结果写到命令行指定的文件；待迁移",
    ),
    (
        "crates/shimmer-contract/src/generate.rs",
        File,
        "N05：contract-gen 开发工具读写仓库里生成的 schema 和 TypeScript 文件，不在产品的运行路径上；\
         契约包不依赖 shimmer-io（IO-20261216-02 合并契约时登记，已报给 N05）",
    ),
    (
        "crates/shimmer-decode/src/cache.rs",
        File,
        "N06：解码缓存读写自己的缓存目录，照片只以只读方式打开、读开头和末尾各 64 KiB 算键；\
         整图要按文件映射给内核，访问层没有映射接口（UI-20261216-02 合并 N06、N07 时登记）；待迁移",
    ),
    (
        "crates/shimmer-decode/src/decoder.rs",
        File,
        "N06：只读打开照片，直接读进和解码子进程共用的内存，读完就关。没有访问层的超时保护，\
         照片在断掉的网络盘上时会等系统自己超时（UI-20261216-02 合并时登记）；待迁移",
    ),
    (
        "crates/shimmer-decode/src/shm.rs",
        File,
        "N06：macOS 上主进程和解码子进程之间的共享内存，不是文件（UI-20261216-02 合并时登记）",
    ),
    (
        "crates/shimmer-remote/src/audit.rs",
        Lines(&["let mut f = std::fs::OpenOptions::new().create(true).append(true).open(self.path.as_path())?;"]),
        "ARCH-20261216-02：测试版的审计日志一条一条往后追加，访问层只有整文件原子写；文件名固定，在程序自己的数据目录里",
    ),
    (
        "crates/shimmer-remote/src/store.rs",
        Lines(&["std::fs::set_permissions(path.as_path(), Permissions::from_mode(0o600))"]),
        "ARCH-20261216-02：非 Windows 上把存密钥的文件设成只有本人能读写，访问层没有设权限的接口；只改自己刚写的那个文件",
    ),
    (
        "crates/shimmer-selftest/build.rs",
        File,
        "ARCH-20261216-02：构建脚本，只在编译时读仓库里的金样用例，把它们编进测试版，不在产品的运行路径上",
    ),
    (
        "crates/shimmer-raw-sys/build.rs",
        File,
        "N06：编译 LibRaw 的构建脚本，只在编译时读源码目录，不在产品里（UI-20261216-02 合并时登记）",
    ),
];

/// 视为"直接碰文件系统"的写法。
const PATTERNS: &[&str] = &[
    "std::fs",
    "fs::File",
    "fs::OpenOptions",
    "fs::read",
    "fs::write",
    "fs::remove",
    "fs::rename",
    "fs::create_dir",
    "fs::copy",
    "fs::metadata",
    "fs::hard_link",
    "File::open",
    "File::create",
    "OpenOptions::new",
    "memmap",
    "mmap",
    "tokio::fs",
    "async_std::fs",
];

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        let p = e.path();
        let name = e.file_name().to_string_lossy().into_owned();
        if e.file_type().unwrap().is_dir() {
            // 构建输出、依赖、前端和测试目录不查
            if !matches!(name.as_str(), "target" | "node_modules" | "tests" | "gen" | "dist" | "ui") {
                rust_files(&p, out);
            }
        } else if name.ends_with(".rs") {
            out.push(p);
        }
    }
}

/// 一份源码里直接碰文件系统的行：（行号，匹配到的写法，内容）。跳过 `#[cfg(test)]` 的测试模块。
///
/// 模块的结尾按缩进找：代码都经过 rustfmt，块的 `}` 和 `mod` 对齐、独占一行。找不到结尾时后面的内容照查
/// （宁可多报）。
fn direct_fs_lines(text: &str) -> Vec<(usize, &'static str, String)> {
    let lines: Vec<&str> = text.lines().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        if lines[i].trim() == "#[cfg(test)]"
            && let Some(end) = test_module_end(&lines, i + 1)
        {
            i = end + 1;
            continue;
        }
        let code = lines[i].split("//").next().unwrap_or("");
        if let Some(p) = PATTERNS.iter().find(|p| code.contains(*p)) {
            out.push((i + 1, *p, lines[i].trim().to_owned()));
        }
        i += 1;
    }
    out
}

/// `#[cfg(test)]` 后面（可以隔着别的属性和注释）是 `mod … {` 时，返回这个块最后一行的下标。
fn test_module_end(lines: &[&str], mut at: usize) -> Option<usize> {
    while lines.get(at).is_some_and(|l| l.trim_start().starts_with("#[") || l.trim_start().starts_with("//")) {
        at += 1;
    }
    let line = lines.get(at)?;
    let item = line.trim_start();
    let item = item.strip_prefix("pub ").or_else(|| item.strip_prefix("pub(crate) ")).unwrap_or(item);
    if !item.starts_with("mod ") || !item.trim_end().ends_with('{') {
        return None;
    }
    let close = format!("{}}}", &line[..line.len() - line.trim_start().len()]);
    (at + 1..lines.len()).find(|&n| lines[n].trim_end() == close)
}

#[test]
fn 只有访问层的底层直接碰文件系统() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap();
    let mut files = Vec::new();
    rust_files(&src, &mut files);
    assert!(files.len() > 10, "没找到源码：{}", src.display());
    let mut problems = Vec::new();
    // 豁免的文件和行都要真的在用到，用不到的豁免要删掉
    let mut unused: Vec<String> = Vec::new();
    for (a, scope, _) in ALLOWED {
        match scope {
            File => unused.push((*a).to_owned()),
            Lines(l) => unused.extend(l.iter().map(|l| format!("{a}：{l}"))),
        }
    }
    for f in &files {
        let rel = f.strip_prefix(&src).unwrap().to_string_lossy().replace('\\', "/");
        let scope = ALLOWED.iter().find(|(a, ..)| *a == rel).map(|(_, s, _)| s);
        for (n, p, line) in direct_fs_lines(&std::fs::read_to_string(f).unwrap()) {
            let used = match scope {
                Some(File) => Some(rel.clone()),
                Some(Lines(l)) if l.contains(&line.as_str()) => Some(format!("{rel}：{line}")),
                _ => None,
            };
            match used {
                Some(u) => unused.retain(|x| *x != u),
                None => problems.push(format!("{rel}:{n}：{p}：{line}")),
            }
        }
    }
    assert!(problems.is_empty(), "以下代码直接碰了文件系统，请改用 shimmer-io：\n{}", problems.join("\n"));
    assert!(unused.is_empty(), "以下豁免已经用不到，请从清单里删掉：\n{}", unused.join("\n"));
}

#[test]
fn 只跳过测试模块本身_前后的代码都查() {
    let text = r#"
impl A {
    #[cfg(test)]
    fn code(&self) {}
    fn a() { std::fs::read("1"); }
}
#[cfg(test)]
#[allow(dead_code)]
// 说明
mod inner {
    fn t() {
        std::fs::read("测试里可以");
    }
}
fn b() {
    std::fs::read("2");
}
mod outer {
    #[cfg(test)]
    mod tests {
        fn t() { std::fs::read("测试里可以"); }
    }
    fn c() { std::fs::read("3"); } // std::fs::read
}
#[cfg(test)]
mod in_other_file;
fn d() { std::fs::read("4"); }
// std::fs::read("注释不算")
#[cfg(test)]
fn helper() { std::fs::read("5"); }
#[cfg(test)]
mod tests {
    fn t() { std::fs::read("测试里可以"); }
}
"#;
    let found: Vec<String> =
        direct_fs_lines(text).into_iter().map(|(_, _, l)| l.split('"').nth(1).unwrap_or_default().to_owned()).collect();
    assert_eq!(found, ["1", "2", "3", "4", "5"]);
}

#[test]
fn 检查本身能发现问题() {
    // 防止检查因为路径或匹配写错而永远通过
    let sample = "    let f = std::fs::File::open(p)?;";
    assert!(PATTERNS.iter().any(|p| sample.contains(p)));
    let std_fs = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/backend/std_fs.rs");
    let text = std::fs::read_to_string(std_fs).unwrap();
    assert!(PATTERNS.iter().any(|p| text.contains(p)), "底层文件里应该能匹配到");
}
