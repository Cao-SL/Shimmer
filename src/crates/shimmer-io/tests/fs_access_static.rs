//! V4 静态检查：除文件访问层的底层（`shimmer-io/src/backend/std_fs.rs`）以外，产品代码不得直接调用
//! 文件系统接口，也不得做内存映射。
//!
//! 检查范围：`src/` 下全部 Rust 源码（库包和应用外壳），不含测试代码（`tests/` 目录和 `#[cfg(test)]` 之后的部分）。
//! 按行匹配，所以写法绕开匹配（例如起别名）也能骗过它；它防的是无意中直接碰文件，不防故意绕过。
//!
//! 例外清单里的每一项都要写明理由；新增例外要在计划和 Review 里说明。
use std::path::{Path, PathBuf};

/// 允许直接碰文件系统的文件（相对 `src/`）及理由。
const ALLOWED: &[(&str, &str)] = &[
    ("crates/shimmer-io/src/backend/std_fs.rs", "文件访问层的底层，唯一的入口"),
    ("crates/shimmer-platform/src/logging.rs", "N04：日志写到程序自己的日志目录，早于文件访问层；待迁移"),
    ("crates/shimmer-platform/src/window.rs", "N04：建 WebView2 的数据目录（程序自己的目录）；待迁移"),
    ("app/src-tauri/src/main.rs", "N04：性能测试模式把结果写到命令行指定的文件；待迁移"),
    (
        "crates/shimmer-contract/src/generate.rs",
        "N05：contract-gen 开发工具读写仓库里生成的 schema 和 TypeScript 文件，不在产品的运行路径上；\
         契约包不依赖 shimmer-io（IO-20261216-02 合并契约时登记，已报给 N05）",
    ),
    (
        "crates/shimmer-decode/src/cache.rs",
        "N06：解码缓存读写自己的缓存目录，照片只以只读方式打开、读开头和末尾各 64 KiB 算键；\
         整图要按文件映射给内核，访问层没有映射接口（UI-20261216-02 合并 N06、N07 时登记）；待迁移",
    ),
    (
        "crates/shimmer-decode/src/decoder.rs",
        "N06：只读打开照片，直接读进和解码子进程共用的内存，读完就关。没有访问层的超时保护，\
         照片在断掉的网络盘上时会等系统自己超时（UI-20261216-02 合并时登记）；待迁移",
    ),
    (
        "crates/shimmer-decode/src/shm.rs",
        "N06：macOS 上主进程和解码子进程之间的共享内存，不是文件（UI-20261216-02 合并时登记）",
    ),
    (
        "crates/shimmer-raw-sys/build.rs",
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

#[test]
fn 只有访问层的底层直接碰文件系统() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap();
    let mut files = Vec::new();
    rust_files(&src, &mut files);
    assert!(files.len() > 10, "没找到源码：{}", src.display());
    let mut problems = Vec::new();
    for f in &files {
        let rel = f.strip_prefix(&src).unwrap().to_string_lossy().replace('\\', "/");
        if ALLOWED.iter().any(|(a, _)| *a == rel) {
            continue;
        }
        let text = std::fs::read_to_string(f).unwrap();
        for (n, line) in text.lines().enumerate() {
            let code = line.split("//").next().unwrap_or("");
            // 测试模块之后的内容不查
            if line.trim_start().starts_with("#[cfg(test)]") {
                break;
            }
            if let Some(p) = PATTERNS.iter().find(|p| code.contains(*p)) {
                problems.push(format!("{rel}:{}：{p}：{}", n + 1, line.trim()));
            }
        }
    }
    assert!(problems.is_empty(), "以下代码直接碰了文件系统，请改用 shimmer-io：\n{}", problems.join("\n"));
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
