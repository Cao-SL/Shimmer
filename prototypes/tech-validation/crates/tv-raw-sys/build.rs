//! 用 cc 把 LibRaw 源码和薄包装编成一个静态库。源码目录由环境变量 LIBRAW_DIR 给出。
use std::path::{Path, PathBuf};

fn collect(dir: &Path, out: &mut Vec<PathBuf>) {
    let entries =
        std::fs::read_dir(dir).unwrap_or_else(|e| panic!("读不到目录 {}：{e}", dir.display()));
    for path in entries.map(|e| e.expect("读目录项失败").path()) {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        if path.is_dir() {
            collect(&path, out);
        } else if name.ends_with(".cpp") && !name.ends_with("_ph.cpp") {
            // *_ph.cpp 是空实现占位，和正式实现同时编译会重复定义
            out.push(path);
        }
    }
}

fn main() {
    println!("cargo:rerun-if-env-changed=LIBRAW_DIR");
    println!("cargo:rerun-if-changed=csrc/tv_raw.cpp");
    let Some(dir) = std::env::var_os("LIBRAW_DIR").map(PathBuf::from) else {
        panic!(
            "没有设置环境变量 LIBRAW_DIR。先运行 scripts/fetch-libraw.sh <目录> 取 LibRaw 源码，再把 LIBRAW_DIR 设为该目录的绝对路径。"
        );
    };
    let header = dir.join("libraw/libraw.h");
    if !header.is_file() {
        panic!(
            "LIBRAW_DIR 指向的目录里没有 libraw/libraw.h：{}。应指向 LibRaw 源码的根目录（绝对路径）。",
            dir.display()
        );
    }
    println!("cargo:rerun-if-changed={}", dir.join("src").display());

    let mut files = Vec::new();
    collect(&dir.join("src"), &mut files);
    files.sort();
    files.push("csrc/tv_raw.cpp".into());

    // 没有定义 USE_JPEG、USE_ZLIB、USE_X3FTOOLS、USE_DNGSDK、USE_LCMS：
    // 有损 DNG、deflate 压缩 DNG、Sigma X3F、JPEG XL DNG、ICC 转换都不可用。
    let mut build = cc::Build::new();
    build
        .cpp(true)
        .files(&files)
        .include(&dir)
        .define("LIBRAW_NODLL", None)
        .define("LIBRAW_BUILDLIB", None)
        .flag_if_supported("/EHsc")
        .flag_if_supported("/utf-8")
        // LibRaw 官方构建默认开 OpenMP。不开时 4000 万像素 X-Trans 去马赛克要 9 秒以上。
        // 苹果自带的 clang 没有 OpenMP，macOS 上是单线程。需要 vcomp140.dll（随 VC++ 运行库）。
        .flag_if_supported("/openmp")
        .std("c++17")
        .opt_level(2) // 调试构建也优化，否则解码慢一个数量级
        .warnings(false)
        .compile("tv_raw");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        println!("cargo:rustc-link-lib=ws2_32"); // LibRaw 用到 htons 等函数
    }
}
