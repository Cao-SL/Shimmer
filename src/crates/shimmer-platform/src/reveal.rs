//! 在系统的文件管理器里显示一个文件（打开它所在的文件夹并选中它）。
use std::{io, path::Path};

/// Windows 用外壳接口，不用 `explorer.exe /select,`：命令行方式实测偶尔只打开文件夹、不选中文件，
/// 失败了也不知道（资源管理器的退出码没有意义）。
#[cfg(windows)]
pub fn reveal(file: &Path) -> io::Result<()> {
    use windows::{
        Win32::{
            System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize},
            UI::Shell::{ILFree, SHOpenFolderAndSelectItems, SHParseDisplayName},
        },
        core::HSTRING,
    };
    let name = HSTRING::from(file);
    // 单独一条线程：接口要求单线程套间，调用方的线程可能已经是别的套间
    let run = move || -> windows::core::Result<()> {
        // SAFETY: 初始化与反初始化在同一线程成对；pidl 由系统分配，只在成功后使用并释放一次
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
            let mut pidl = std::ptr::null_mut();
            let r = SHParseDisplayName(&name, None, &mut pidl, 0, None).and_then(|()| {
                let r = SHOpenFolderAndSelectItems(pidl, None, 0);
                ILFree(Some(pidl));
                r
            });
            CoUninitialize();
            r
        }
    };
    let done = std::thread::Builder::new().name("reveal".into()).spawn(run)?.join();
    done.map_err(|_| io::Error::other("线程出错"))?.map_err(|e| io::Error::from_raw_os_error(e.code().0))
}

/// 只负责叫起来，不等它。
#[cfg(not(windows))]
pub fn reveal(file: &Path) -> io::Result<()> {
    command(file).spawn().map(|mut child| {
        // 收掉已经结束的子进程，不留僵尸进程
        std::thread::spawn(move || {
            let _ = child.wait();
        });
    })
}

#[cfg(target_os = "macos")]
fn command(file: &Path) -> std::process::Command {
    let mut c = std::process::Command::new("/usr/bin/open");
    c.arg("-R").arg(file);
    c
}

#[cfg(not(any(windows, target_os = "macos")))]
fn command(file: &Path) -> std::process::Command {
    let mut c = std::process::Command::new("xdg-open");
    c.arg(file.parent().unwrap_or(file));
    c
}

#[cfg(all(test, windows))]
mod tests {
    #[test]
    fn 文件不在时报错_不打开别的地方() {
        let missing = std::env::temp_dir().join("没有这个文件夹").join("a, b.png");
        assert!(super::reveal(&missing).is_err());
    }
}
