//! 把 LibRaw 源码和薄包装 `csrc/shimmer_raw.cpp` 编成一个静态库。
//!
//! LibRaw 源码不入库，用 `tools/dev/fetch-libraw.ps1` 取到本机（固定提交），
//! 再把环境变量 `SHIMMER_LIBRAW_DIR` 设为该目录。
//!
//! 没有源码时：默认只给出警告，编出一个"RAW 不可用"的空实现，好让不碰 RAW 的开发和检查照常编译；
//! 设了 `SHIMMER_REQUIRE_LIBRAW=1`（发布构建、自动构建）时直接失败。
use std::path::{Path, PathBuf};

/// 固定的 LibRaw 版本：0.23.0-Snapshot202611，提交 81b02b2d1a20fccdf6cc957fe4a689671be37554
const PINNED_MINOR: &str = "#define LIBRAW_MINOR_VERSION 23";
const PINNED_TAIL: &str = "#define LIBRAW_VERSION_TAIL Snapshot202611";

fn collect(dir: &Path, out: &mut Vec<PathBuf>) {
    let entries = std::fs::read_dir(dir).unwrap_or_else(|e| panic!("读不到目录 {}：{e}", dir.display()));
    for path in entries.map(|e| e.expect("读目录项失败").path()) {
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        if path.is_dir() {
            collect(&path, out);
        } else if name.ends_with(".cpp") && !name.ends_with("_ph.cpp") {
            // *_ph.cpp 是空实现占位，和正式实现同时编译会重复定义
            out.push(path);
        }
    }
}

fn main() {
    println!("cargo::rustc-check-cfg=cfg(shimmer_libraw)");
    println!("cargo:rerun-if-env-changed=SHIMMER_LIBRAW_DIR");
    println!("cargo:rerun-if-env-changed=SHIMMER_REQUIRE_LIBRAW");
    println!("cargo:rerun-if-changed=csrc/shimmer_raw.cpp");
    let required = std::env::var("SHIMMER_REQUIRE_LIBRAW").is_ok_and(|v| v == "1");
    let dir = std::env::var_os("SHIMMER_LIBRAW_DIR").map(PathBuf::from);
    let header = dir.as_ref().map(|d| d.join("libraw").join("libraw_version.h"));
    let Some((dir, header)) = dir.zip(header).filter(|(_, h)| h.is_file()) else {
        if required {
            panic!(
                "SHIMMER_REQUIRE_LIBRAW=1，但 SHIMMER_LIBRAW_DIR 没有指向 LibRaw 源码根目录（需含 libraw/libraw_version.h）"
            );
        }
        println!(
            "cargo:warning=没有 LibRaw 源码（SHIMMER_LIBRAW_DIR 未设置或不对），本次构建不能解码 RAW。见 tools/dev/fetch-libraw.ps1"
        );
        return;
    };
    let version = std::fs::read_to_string(&header).unwrap_or_default();
    if !version.contains(PINNED_MINOR) || !version.contains(PINNED_TAIL) {
        panic!("{} 不是固定的版本 0.23.0-Snapshot202611。升级 LibRaw 要改这里并跑全部 RAW 金样", header.display());
    }
    println!("cargo:rerun-if-changed={}", dir.join("src").display());
    println!("cargo:rustc-cfg=shimmer_libraw");

    let mut files = Vec::new();
    collect(&dir.join("src"), &mut files);
    files.sort();
    files.push("csrc/shimmer_raw.cpp".into());

    // 没有定义 USE_JPEG、USE_ZLIB、USE_X3FTOOLS、USE_DNGSDK、USE_LCMS：
    // 有损 DNG、deflate 压缩 DNG、Sigma X3F、JPEG XL DNG、LibRaw 自己的 ICC 转换都不可用。
    let mut build = cc::Build::new();
    build
        .cpp(true)
        .files(&files)
        .include(&dir)
        .define("LIBRAW_NODLL", None)
        .define("LIBRAW_BUILDLIB", None)
        .flag_if_supported("/EHsc")
        .flag_if_supported("/utf-8")
        // LibRaw 官方构建默认开 OpenMP；不开时 4000 万像素 X-Trans 去马赛克要 9 秒以上。
        // 苹果自带的 clang 没有 OpenMP，macOS 上是单线程。Windows 上需要 vcomp140.dll（随 VC++ 运行库）。
        .flag_if_supported("/openmp")
        .std("c++17")
        .opt_level(2) // 调试构建也优化，否则解码慢一个数量级
        .warnings(false)
        .compile("shimmer_raw");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        println!("cargo:rustc-link-lib=ws2_32"); // LibRaw 用到 htons 等函数
    }
}
