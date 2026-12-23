//! 在系统的文件管理器里显示一个文件（打开它所在的文件夹并选中它）。
use std::{io, path::Path, process::Command};

/// 只负责叫起来，不等它：资源管理器正常时返回的退出码也不是 0。
pub fn reveal(file: &Path) -> io::Result<()> {
    command(file).spawn().map(|mut child| {
        // 收掉已经结束的子进程，macOS 上不留僵尸进程
        std::thread::spawn(move || {
            let _ = child.wait();
        });
    })
}

#[cfg(windows)]
fn command(file: &Path) -> Command {
    use std::os::windows::process::CommandExt;
    // 资源管理器不按一般规则拆命令行：`/select,` 后面要直接跟带引号的路径。文件名里不会有引号
    let mut c = Command::new("explorer.exe");
    let mut arg = std::ffi::OsString::from("/select,\"");
    arg.push(file);
    arg.push("\"");
    c.raw_arg(arg);
    c
}

#[cfg(target_os = "macos")]
fn command(file: &Path) -> Command {
    let mut c = Command::new("/usr/bin/open");
    c.arg("-R").arg(file);
    c
}

#[cfg(not(any(windows, target_os = "macos")))]
fn command(file: &Path) -> Command {
    let mut c = Command::new("xdg-open");
    c.arg(file.parent().unwrap_or(file));
    c
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn 带空格和逗号的路径整个放在引号里() {
        let c = command(Path::new(r"D:\我的 照片\a, b.png"));
        assert!(format!("{c:?}").contains(r#"/select,"D:\我的 照片\a, b.png""#), "{c:?}");
    }
}
