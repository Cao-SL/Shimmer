//! 项目包的命令行检查工具（`IO-20261216-02` V11）。界面（N08）接上之前，用它在开发机上实际打开文件夹、
//! 看项目包里有什么、验证自动保存。所有读写都经过文件访问层，原图只读。
//!
//! ```text
//! shimmer-project open  <文件夹> --projects <项目目录>
//! shimmer-project photos <照片…> --projects <项目目录>
//! shimmer-project info  <项目包>
//! shimmer-project check <项目包>
//! shimmer-project edit  <项目包> <照片编号> <命令 JSON 或 @文件> [--variant <修法>]
//! ```
use shimmer_contract::project::{layout, load_export_log, load_photo_edits, load_project};
use shimmer_io::{
    ErrorKind, Fs, FsConfig, Library, LibraryConfig, Opts, PhotoStatus, Project, ProjectScanEvent, ScanOptions,
    SourcePath, TEMP_SUFFIX, WritablePath, WritableRoot,
    lock::{LOCK_FILE, LOCK_INFO_FILE},
    project::MAX_JSON_BYTES,
};
use std::{
    path::{Path, PathBuf},
    process::ExitCode,
    sync::mpsc,
    time::{Duration, Instant},
};

const USAGE: &str = "用法：
  shimmer-project open   <文件夹> --projects <项目目录>     打开文件夹（第一次时建立项目），扫描核对，列出照片
  shimmer-project photos <照片…> --projects <项目目录>      打开单张照片（散图项目）
  shimmer-project info   <项目包>                           项目概况：照片、状态、修法
  shimmer-project check  <项目包>                           检查项目包里的每个文件
  shimmer-project edit   <项目包> <照片编号> <命令 JSON 或 @文件> [--variant <修法>]
                                                            执行一条编辑命令，等自动保存写盘后退出";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (opts, pos) = split_args(&args);
    let r = match pos.first().map(String::as_str) {
        Some("open") if pos.len() == 2 => projects(&opts).and_then(|dir| open(&dir, Path::new(&pos[1]))),
        Some("photos") if pos.len() >= 2 => projects(&opts).and_then(|dir| photos(&dir, &pos[1..])),
        Some("info") if pos.len() == 2 => info(Path::new(&pos[1])),
        Some("check") if pos.len() == 2 => check(Path::new(&pos[1])),
        Some("edit") if pos.len() == 4 => edit(
            Path::new(&pos[1]),
            &pos[2],
            &pos[3],
            opts.iter().find(|(k, _)| k == "--variant").map(|(_, v)| v.as_str()),
        ),
        _ => Err(USAGE.to_owned()),
    };
    match r {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(e) => {
            eprintln!("{e}");
            ExitCode::from(2)
        }
    }
}

fn split_args(args: &[String]) -> (Vec<(String, String)>, Vec<String>) {
    let (mut opts, mut pos) = (Vec::new(), Vec::new());
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if a.starts_with("--") {
            opts.push((a.clone(), it.next().cloned().unwrap_or_default()));
        } else {
            pos.push(a.clone());
        }
    }
    (opts, pos)
}

fn projects(opts: &[(String, String)]) -> Result<PathBuf, String> {
    opts.iter().find(|(k, _)| k == "--projects").map(|(_, v)| PathBuf::from(v)).ok_or_else(|| USAGE.to_owned())
}

fn library(projects: &Path) -> Library {
    Library::new(Fs::new(FsConfig::default()), LibraryConfig::new(projects, env!("CARGO_PKG_VERSION")))
}

fn open(projects: &Path, folder: &Path) -> Result<bool, String> {
    let p = library(projects).open_folder(&SourcePath::new(folder)).map_err(|e| e.to_string())?;
    report(&p, true)
}

fn photos(projects: &Path, files: &[String]) -> Result<bool, String> {
    let files: Vec<SourcePath> = files.iter().map(SourcePath::new).collect();
    let p = library(projects).open_photos(&files).map_err(|e| e.to_string())?;
    println!("新加入 {} 张", p.summary().added.len());
    report(&p, true)
}

fn info(pkg: &Path) -> Result<bool, String> {
    let projects = pkg.parent().unwrap_or(Path::new("."));
    let p = library(projects).open_project(pkg).map_err(|e| e.to_string())?;
    report(&p, true)
}

/// 扫描核对后打印概况和照片列表。
fn report(p: &Project, scan: bool) -> Result<bool, String> {
    let s = p.summary();
    println!("项目：{}（{}）", s.name, s.id);
    println!("项目包：{}", p.package().display());
    if let Some(ro) = &s.read_only {
        println!("只读：{:?}，{}", ro.reason, ro.message);
    }
    if s.took_over_lock {
        println!("上一个实例没有正常退出，接管了项目锁");
    }
    if scan {
        let t0 = Instant::now();
        let (tx, rx) = mpsc::channel();
        p.scan(ScanOptions::default(), move |e| {
            let _ = tx.send(e);
        });
        let mut first = None;
        loop {
            let e = rx.recv_timeout(Duration::from_secs(120)).map_err(|_| "扫描没有结束".to_owned())?;
            match e {
                ProjectScanEvent::Batch { folders, others, .. } => {
                    first.get_or_insert(t0.elapsed());
                    for f in folders {
                        println!("  [文件夹] {}", f.name);
                    }
                    for o in others {
                        println!("  [只列名字] {}", o.name);
                    }
                }
                ProjectScanEvent::Done { listed, ignored, photos, added, offline } => println!(
                    "列出 {listed} 项（忽略 {ignored} 项），照片 {photos} 张，新加入 {added}，没找到 {offline}；第一批 {:?}",
                    first.unwrap_or_default()
                ),
                ProjectScanEvent::Failed { error } => println!("列不下去：{:?}", error.kind),
                ProjectScanEvent::Checked { checked, ok, replaced, offline, unreadable } => {
                    println!(
                        "核对 {checked} 张：正常 {ok}，被替换 {replaced}，离线 {offline}，读不了 {unreadable}；共用 {:?}",
                        t0.elapsed()
                    );
                    break;
                }
                ProjectScanEvent::Cancelled => break,
            }
        }
    }
    let views = p.describe(&p.summary().photo_ids);
    println!("{:<18} {:<28} {:>10} {:>2} {:<6} {:<10} 修法", "编号", "文件名", "大小", "星", "旗标", "状态");
    for v in &views {
        let variants: Vec<String> = v
            .variants
            .iter()
            .map(|x| {
                format!(
                    "{}{}{}",
                    if x.id == v.active_variant { "*" } else { "" },
                    x.name,
                    if x.edited { "（改过）" } else { "" }
                )
            })
            .collect();
        let status = match v.status {
            PhotoStatus::Ok => "正常".to_owned(),
            PhotoStatus::Offline => format!("离线{}", reason(v.status_reason)),
            PhotoStatus::Unreadable => format!("读不了{}", reason(v.status_reason)),
            PhotoStatus::Replaced => "被替换".to_owned(),
        };
        let flag = format!("{:?}", v.flag);
        println!(
            "{:<18} {:<28} {:>10} {:>2} {:<6} {:<10} {}{}",
            v.id,
            v.file_name,
            v.size_bytes,
            v.rating,
            flag,
            status,
            variants.join("、"),
            v.edits_read_only.as_ref().map(|m| format!("  [只读：{m}]")).unwrap_or_default()
        );
    }
    p.close().map_err(|e| e.to_string())?;
    Ok(true)
}

fn reason(r: Option<ErrorKind>) -> String {
    r.map(|k| format!("（{}）", k.label())).unwrap_or_default()
}

fn edit(pkg: &Path, photo: &str, request: &str, variant: Option<&str>) -> Result<bool, String> {
    let projects = pkg.parent().unwrap_or(Path::new("."));
    // `@文件`：从文件读请求（Windows PowerShell 5.1 传给程序的参数会丢掉双引号）
    let request = match request.strip_prefix('@') {
        Some(file) => {
            let fs = Fs::new(FsConfig::default());
            let b = fs.read_all(&SourcePath::new(file), 1 << 20, Opts::default()).wait().map_err(|e| e.to_string())?;
            String::from_utf8(b).map_err(|_| "请求文件不是 UTF-8".to_owned())?
        }
        None => request.to_owned(),
    };
    let p = library(projects).open_project(pkg).map_err(|e| e.to_string())?;
    let reply = p.edit(photo, variant, &request).map_err(|e| e.to_string())?;
    println!("{reply}");
    let accepted = reply.contains(r#""ok":true"#);
    // 不主动保存：等自动保存写盘，验证它真的会写
    let t0 = Instant::now();
    while p.has_unsaved() && t0.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_millis(20));
    }
    // 写盘一开始 has_unsaved 就变成 false；flush 会等正在写的那次写完，写失败时返回错误
    let auto = !p.has_unsaved();
    let written = p.flush();
    println!("自动保存用了 {:?}", t0.elapsed());
    if let Err(e) = &written {
        println!("没有写成：{e}");
    }
    p.close_anyway().map_err(|e| e.to_string())?;
    Ok(accepted && auto && written.is_ok())
}

/// 检查项目包：每个文件按契约读得出吗、版本、遗留的临时文件、不认识的文件。只读，不改任何文件。
fn check(pkg: &Path) -> Result<bool, String> {
    let fs = Fs::new(FsConfig::default());
    let root = WritableRoot::project_package(pkg);
    let mut files = Vec::new();
    walk(&fs, &root.as_writable(), &mut files)?;
    let mut ok = true;
    let read = |p: &WritablePath| -> Result<String, String> {
        let b = fs.read_all(p, MAX_JSON_BYTES, Opts::default()).wait().map_err(|e| e.kind().label().to_owned())?;
        String::from_utf8(b).map_err(|_| "不是 UTF-8".to_owned())
    };
    let mut photo_dirs = 0;
    for f in &files {
        let rel = f.relative().to_string_lossy().replace('\\', "/");
        let name = f.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let verdict = if rel == layout::PROJECT_FILE {
            read(f).and_then(|t| load_project(&t).map_err(|e| e.message)).map(|l| {
                format!(
                    "项目描述 {} {}，{} 张照片{}",
                    l.value.format,
                    l.value.format_version,
                    l.value.photos.len(),
                    access(&l.access)
                )
            })
        } else if rel == layout::EXPORTS_FILE {
            read(f).and_then(|t| load_export_log(&t).map_err(|e| e.message)).map(|l| {
                format!("导出记录 {}，{} 条{}", l.value.format_version, l.value.records.len(), access(&l.access))
            })
        } else if rel.starts_with(&format!("{}/", layout::PHOTOS_DIR)) && name == layout::EDIT_FILE {
            photo_dirs += 1;
            read(f).and_then(|t| load_photo_edits(&t).map_err(|e| e.message)).map(|l| {
                format!(
                    "照片编辑 {}，{} 种修法（当前 {}）{}",
                    l.value.format_version,
                    l.value.variants.len(),
                    l.value.active_variant,
                    access(&l.access)
                )
            })
        } else if name.ends_with(TEMP_SUFFIX) {
            Ok("遗留的临时文件（下次打开项目时清理）".to_owned())
        } else if name == LOCK_FILE || name == LOCK_INFO_FILE {
            Ok("项目锁".to_owned())
        } else {
            Ok("不认识的文件（原样保留）".to_owned())
        };
        match verdict {
            Ok(v) => println!("  {rel}：{v}"),
            Err(e) => {
                ok = false;
                println!("  {rel}：读不出——{e}");
            }
        }
    }
    println!(
        "{} 个文件，{photo_dirs} 张照片有编辑文件；{}",
        files.len(),
        if ok { "全部读得出" } else { "有文件读不出" }
    );
    Ok(ok)
}

fn access(a: &shimmer_contract::Access) -> String {
    match a {
        shimmer_contract::Access::Editable => String::new(),
        shimmer_contract::Access::ReadOnly { message, .. } => format!("；只读：{message}"),
    }
}

fn walk(fs: &Fs, dir: &WritablePath, out: &mut Vec<WritablePath>) -> Result<(), String> {
    let items = fs.list_dir(dir, Opts::default()).wait().map_err(|e| format!("列不了目录：{}", e.kind().label()))?;
    let mut items: Vec<_> = items.into_iter().collect();
    items.sort_by(|a, b| a.name.cmp(&b.name));
    for i in items {
        let p = dir.join(&i.name).map_err(|e| e.to_string())?;
        if i.kind == shimmer_io::FileKind::Dir {
            walk(fs, &p, out)?;
        } else {
            out.push(p);
        }
    }
    Ok(())
}
