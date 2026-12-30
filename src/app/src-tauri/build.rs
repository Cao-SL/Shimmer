fn main() {
    #[cfg(feature = "remote-debug")]
    remote_debug();
    tauri_build::build();
}

/// 测试版（ARCH-20261216-02）：把带调试界面的那份网页（`dist-remote`）编进程序，并记下提交号。
/// 两份网页分开放，发布版不会误用带调试界面的那份。
#[cfg(feature = "remote-debug")]
fn remote_debug() {
    const CONFIG: &str = r#"{"build":{"frontendDist":"../ui/dist-remote"}}"#;
    let index = concat!(env!("CARGO_MANIFEST_DIR"), "/../ui/dist-remote/index.html");
    println!("cargo:rerun-if-changed={index}");
    println!("cargo:rerun-if-env-changed=TAURI_CONFIG");
    if !std::path::Path::new(index).is_file() {
        panic!("没有带调试界面的网页：先设 SHIMMER_REMOTE_DEBUG=1 运行 pnpm --dir src/app/ui build");
    }
    // tauri-build 在本进程里读这个变量，generate_context! 在编译外壳时读
    // SAFETY: 构建脚本到这里还只有一个线程
    unsafe { std::env::set_var("TAURI_CONFIG", CONFIG) };
    println!("cargo:rustc-env=TAURI_CONFIG={CONFIG}");

    // 编译器版本：测试版要能查出是不是用正式版编的（设计文档第 3 节）
    let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
    if let Ok(o) = std::process::Command::new(rustc).arg("--version").output() {
        println!("cargo:rustc-env=SHIMMER_RUSTC={}", String::from_utf8_lossy(&o.stdout).trim());
    }

    // 提交号。源码任何一处变了都重新问一遍，免得"有没有没提交的改动"是旧的
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git").args(args).output().ok()?;
        out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
    };
    for f in ["HEAD", "index", "logs/HEAD"] {
        if let Some(p) = git(&["rev-parse", "--path-format=absolute", "--git-path", f]) {
            println!("cargo:rerun-if-changed={p}");
        }
    }
    let src = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
    for d in ["crates", "app/src-tauri/src", "app/ui/src", "Cargo.toml", "Cargo.lock"] {
        println!("cargo:rerun-if-changed={src}/{d}");
    }
    if let Some(commit) = git(&["rev-parse", "HEAD"]) {
        println!("cargo:rustc-env=SHIMMER_COMMIT={commit}");
        let dirty = git(&["status", "--porcelain", "--untracked-files=no"]).is_none_or(|s| !s.is_empty());
        println!("cargo:rustc-env=SHIMMER_DIRTY={dirty}");
    }
}
