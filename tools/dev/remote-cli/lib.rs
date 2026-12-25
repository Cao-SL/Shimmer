//! 测试版浮光的远程调试客户端（开发工具，不进产品）。
//!
//! 标准输出只有一份 JSON，进度和提示写在标准错误，方便脚本和 AI 读。退出码：0 成功；1 出错（输出里有
//! `error.code` 和 `error.message`）；2 用法不对；3 测试跑完了但没有通过。
//!
//! 设备的地址和密钥存在仓库之外的 `devices.json`；配置目录落在 Git 仓库里时拒绝运行（`.tmp` 除外，它不入库）。
//! 设备发来的产物名字只当作相对路径用，字符有限制，写不到指定目录之外。
use serde_json::{Value, json};
use shimmer_core::compare;
use shimmer_io::{Fs, FsConfig, Opts, SourcePath, WritableRoot};
use shimmer_remote::{
    client::{self, ClientError, Session},
    proto::{
        AppInfo, ArtifactInfo, DEFAULT_PORT, DeviceInfo, LogsInfo, RendererInfo, RunInfo, RunState, StatusInfo,
        TestReport,
    },
    store::DeviceStore,
};
use shimmer_selftest::golden::read_png16;
use std::{
    path::{Path, PathBuf},
    time::Duration,
};

pub const USAGE: &str = "用法：shimmer-remote [--config <配置目录>] <命令>
  pair <地址[:端口]> --name <给设备起的名字> [--code <配对码>] [--as <给设备主人看的客户端名字>]
  devices                              列出配对过的设备
  forget <设备>                        删掉本机存的配对（设备上的要在设备上撤销）
  address <设备> <新地址[:端口]>       设备换了地址
  info <设备>                          设备、程序、渲染设备和服务的状态
  logs <设备> [--lines <行数>]
  test <设备> golden [--renderer hardware|software] [--filter <编号开头>] [--out <目录>] [--no-wait]
  test <设备> drag   [--renderer hardware|software] [--repeats <次>] [--seconds <秒>] [--out <目录>] [--no-wait]
  test <设备> export [--megapixels <百万像素，1～60>] [--out <目录>] [--no-wait]
  result <设备> <运行编号> [--out <目录>]
  cancel <设备> <运行编号>
  golden-compare <--out 的目录> [--golden <参考图目录>]   把取回的图和仓库里的参考图比
  call <设备> <协议命令> [<参数 JSON>]                     原样发一条请求
配对码最好不写在 --code 里：命令行会留在终端的历史记录里。不给时从标准输入读一行。--out 把报告写成 report.json，产物按名字存在旁边。";

/// 一次运行的全部产物最多取这么多。仓库里全部金样参考图加起来约 9 MB
const MAX_ARTIFACTS: u64 = 256 << 20;

pub struct Done {
    pub output: Value,
    pub exit: i32,
}

pub enum Failure {
    Usage(String),
    Error { code: String, message: String },
}

type R<T> = Result<T, Failure>;

fn fail(code: &str, message: impl Into<String>) -> Failure {
    Failure::Error { code: code.into(), message: message.into() }
}

fn usage(m: impl std::fmt::Display) -> Failure {
    Failure::Usage(format!("{m}\n{USAGE}"))
}

impl From<ClientError> for Failure {
    fn from(e: ClientError) -> Self {
        fail(&e.code(), e.to_string())
    }
}

impl From<shimmer_remote::RemoteError> for Failure {
    fn from(e: shimmer_remote::RemoteError) -> Self {
        fail("local", e.message)
    }
}

/// 跑一条命令。`read_code` 在没给配对码时调用，`note` 收进度。
pub fn run(args: &[String], read_code: &dyn Fn() -> String, note: &dyn Fn(&str)) -> Done {
    match Cli::parse(args).and_then(|c| c.run(read_code, note)) {
        Ok(d) => d,
        Err(Failure::Usage(m)) => Done { output: json!({"error": {"code": "usage", "message": m}}), exit: 2 },
        Err(Failure::Error { code, message }) => {
            Done { output: json!({"error": {"code": code, "message": message}}), exit: 1 }
        }
    }
}

struct Cli {
    words: Vec<String>,
    flags: Vec<(String, String)>,
}

/// 每条命令认识的选项。多写、写错都报错，不悄悄忽略
fn known_flags(cmd: &str) -> &'static [&'static str] {
    match cmd {
        "pair" => &["name", "code", "as"],
        "logs" => &["lines"],
        "test" => &["renderer", "filter", "repeats", "seconds", "megapixels", "out", "no-wait"],
        "result" => &["out"],
        "golden-compare" => &["golden"],
        _ => &[],
    }
}

impl Cli {
    fn parse(args: &[String]) -> R<Self> {
        let (mut words, mut flags) = (Vec::new(), Vec::new());
        let mut it = args.iter();
        while let Some(a) = it.next() {
            match a.strip_prefix("--") {
                Some("no-wait") => flags.push(("no-wait".into(), String::new())),
                Some(f) => {
                    let v = it.next().ok_or_else(|| usage(format!("--{f} 后面缺少内容")))?;
                    flags.push((f.to_owned(), v.clone()));
                }
                None => words.push(a.clone()),
            }
        }
        let cmd = words.first().ok_or_else(|| usage("缺少命令"))?;
        if let Some((f, _)) = flags.iter().find(|(f, _)| f != "config" && !known_flags(cmd).contains(&f.as_str())) {
            return Err(usage(format!("{cmd} 没有 --{f} 这个选项")));
        }
        Ok(Self { words, flags })
    }

    fn flag(&self, name: &str) -> Option<&str> {
        self.flags.iter().find(|(f, _)| f == name).map(|(_, v)| v.as_str())
    }

    fn word(&self, at: usize, what: &str) -> R<&str> {
        self.words.get(at).map(String::as_str).ok_or_else(|| usage(format!("缺少{what}")))
    }

    fn number(&self, name: &str) -> R<Option<u32>> {
        self.flag(name).map(|v| v.parse().map_err(|_| usage(format!("--{name} 要写整数")))).transpose()
    }

    fn run(&self, read_code: &dyn Fn() -> String, note: &dyn Fn(&str)) -> R<Done> {
        let fs = Fs::new(FsConfig::default());
        let ok = |output: Value| Ok(Done { output, exit: 0 });
        let cmd = self.word(0, "命令")?;
        let max_words = match cmd {
            "devices" => 1,
            "pair" | "forget" | "info" | "logs" | "golden-compare" => 2,
            "address" | "test" | "result" | "cancel" => 3,
            "call" => 4,
            _ => return Err(usage(format!("没有 {cmd} 这个命令"))),
        };
        if let Some(extra) = self.words.get(max_words) {
            return Err(usage(format!("多出来的内容：{extra}")));
        }
        if cmd == "golden-compare" {
            return self.golden_compare(&fs);
        }
        let store = DeviceStore::new(fs.clone(), &WritableRoot::cache(self.config_dir()?))?;
        match cmd {
            "devices" => ok(json!({ "devices": store.list()? })),
            "pair" => {
                let address = with_port(self.word(1, "设备地址")?);
                let name = self.flag("name").ok_or_else(|| usage("缺少 --name"))?;
                if name.is_empty() || name.chars().count() > 64 {
                    return Err(usage("设备名字要在 1～64 个字之间"));
                }
                // 配对码只能用一次，先确认存得下
                store.check()?;
                let code = self.flag("code").map_or_else(read_code, str::to_owned);
                let p = client::pair(&address, &code, self.flag("as").unwrap_or("开发机"))?;
                store.put(name, &address, &p.client_id, &p.key)?;
                ok(json!({ "paired": name, "clientId": p.client_id, "level": p.level }))
            }
            "forget" => {
                let name = self.word(1, "设备名字")?;
                if !store.remove(name)? { Err(unknown_device(name)) } else { ok(json!({ "forgotten": name })) }
            }
            "address" => {
                let (name, to) = (self.word(1, "设备名字")?, with_port(self.word(2, "新地址")?));
                if !store.set_address(name, &to)? { Err(unknown_device(name)) } else { ok(json!({ "updated": name })) }
            }
            _ => {
                let name = self.word(1, "设备名字")?;
                let d = store.get(name)?.ok_or_else(|| unknown_device(name))?;
                self.with_device(cmd, &fs, &mut Session::connect(&d.address, &d.client_id, &d.key)?, note)
            }
        }
    }

    fn with_device(&self, cmd: &str, fs: &Fs, s: &mut Session, note: &dyn Fn(&str)) -> R<Done> {
        let ok = |output: Value| Ok(Done { output, exit: 0 });
        match cmd {
            "info" => {
                let device: DeviceInfo = s.call("deviceInfo", Value::Null)?;
                let app: AppInfo = s.call("appInfo", Value::Null)?;
                let renderer: RendererInfo = s.call("rendererInfo", Value::Null)?;
                let status: StatusInfo = s.call("status", Value::Null)?;
                ok(json!({ "device": device, "app": app, "renderer": renderer, "status": status }))
            }
            "logs" => {
                let args = self.number("lines")?.map_or(json!({}), |n| json!({ "lines": n }));
                ok(json!(s.call::<LogsInfo>("logs", args)?))
            }
            "test" => {
                let started: RunInfo = s.call("testStart", self.spec()?)?;
                if self.flag("no-wait").is_some() {
                    return ok(json!(started));
                }
                let mut last = None;
                loop {
                    let i: RunInfo = s.call("testStatus", json!({ "run": started.run }))?;
                    if last != Some(i.done) {
                        note(&format!("{} {}/{}", i.suite, i.done, i.total));
                        last = Some(i.done);
                    }
                    if i.state != RunState::Running {
                        return self.result(fs, s, &started.run);
                    }
                    std::thread::sleep(Duration::from_millis(500));
                }
            }
            "result" => self.result(fs, s, self.word(2, "运行编号")?),
            "cancel" => ok(json!(s.call::<RunInfo>("testCancel", json!({ "run": self.word(2, "运行编号")? }))?)),
            _ => {
                let args = match self.words.get(3) {
                    Some(t) => serde_json::from_str(t).map_err(|e| usage(format!("参数不是 JSON：{e}")))?,
                    None => Value::Null,
                };
                ok(s.call(self.word(2, "协议命令")?, args)?)
            }
        }
    }

    fn spec(&self) -> R<Value> {
        let suite = self.word(2, "测试名字（golden / drag / export）")?;
        let allowed: &[&str] = match suite {
            "golden" => &["renderer", "filter"],
            "drag" => &["renderer", "repeats", "seconds"],
            "export" => &["megapixels"],
            _ => return Err(usage(format!("没有 {suite} 这项测试"))),
        };
        let mut v = json!({ "suite": suite });
        for (f, _) in &self.flags {
            if ["config", "out", "no-wait"].contains(&f.as_str()) {
                continue;
            }
            if !allowed.contains(&f.as_str()) {
                return Err(usage(format!("{suite} 没有 --{f} 这个选项")));
            }
            v[f.as_str()] = match f.as_str() {
                "renderer" | "filter" => self.flag(f).into(),
                _ => self.number(f)?.into(),
            };
        }
        Ok(v)
    }

    fn result(&self, fs: &Fs, s: &mut Session, run: &str) -> R<Done> {
        let report: TestReport = s.call("testResult", json!({ "run": run }))?;
        if let Some(out) = self.flag("out") {
            let root = WritableRoot::cache(absolute(out)?);
            // 单份的上限在 Session::artifact 里；这里防的是份数很多，写满磁盘
            if report.artifacts.iter().map(|a| a.bytes).fold(0, u64::saturating_add) > MAX_ARTIFACTS {
                return Err(fail("protocol", "产物合起来太大，没有取"));
            }
            for a in &report.artifacts {
                let bytes = s.artifact(run, a)?;
                save(fs, &root, artifact_name(a)?, bytes)?;
            }
            save(fs, &root, "report.json", serde_json::to_vec_pretty(&report).unwrap_or_default())?;
        }
        let exit = if report.state == RunState::Passed { 0 } else { 3 };
        let mut output = json!(report);
        output["run"] = run.into();
        Ok(Done { output, exit })
    }

    /// 取回来的 GPU 图和仓库里的参考图比，用用例自己的容差。
    fn golden_compare(&self, fs: &Fs) -> R<Done> {
        let dir = absolute(self.word(1, "取回结果的目录")?)?;
        let golden = match self.flag("golden") {
            Some(g) => absolute(g)?,
            None => PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../../testdata/golden")),
        };
        let read = |p: PathBuf, what: &str| {
            fs.read_all(&SourcePath::new(p), 64 << 20, Opts::default())
                .wait()
                .map_err(|e| fail("local", format!("读不了{what}：{}", e.kind().label())))
        };
        let bad = |what: &str, e: &dyn std::fmt::Display| fail("local", format!("{what}读不懂：{e}"));
        let report: TestReport = serde_json::from_slice(&read(dir.join("report.json"), " report.json")?)
            .map_err(|e| bad("report.json ", &e))?;
        let (mut cases, mut failed) = (Vec::new(), 0);
        for a in &report.artifacts {
            let name = artifact_name(a)?;
            let Some(id) = name.strip_suffix(".png") else { continue };
            let meta: Value =
                serde_json::from_slice(&read(golden.join(id).join("case.json"), &format!(" {id} 的 case.json"))?)
                    .map_err(|e| bad(&format!("{id} 的 case.json "), &e))?;
            let limit =
                |k: &str| meta["tolerance"][k].as_f64().ok_or_else(|| fail("local", format!("{id} 没有写容差 {k}")));
            let got = read_png16(&read(dir.join(name), &format!("取回的 {id}"))?)
                .map_err(|e| bad(&format!("取回的 {id} "), &e))?;
            let want = read_png16(&read(golden.join(id).join("reference.png"), &format!(" {id} 的参考图"))?)
                .map_err(|e| bad(&format!("{id} 的参考图"), &e))?;
            if (got.0, got.1) != (want.0, want.1) {
                failed += 1;
                cases.push(json!({ "id": id, "passed": false, "error": "尺寸和参考图不同" }));
                continue;
            }
            let d = compare::diff(got.0, got.1, &want.2, &got.2);
            let passed = f64::from(d.max_abs_8bit) <= limit("max_abs_8bit")?
                && d.mean_de <= limit("mean_de")?
                && d.ssim >= limit("min_ssim")?;
            failed += usize::from(!passed);
            cases.push(json!({ "id": id, "passed": passed, "maxAbs8bit": d.max_abs_8bit, "meanDe": d.mean_de,
                "maxDe": d.max_de, "ssim": d.ssim }));
        }
        if cases.is_empty() {
            return Err(fail("local", "目录里没有取回的金样图"));
        }
        let output = json!({ "renderer": report.renderer, "compared": cases.len(), "failed": failed, "cases": cases });
        Ok(Done { output, exit: if failed == 0 { 0 } else { 3 } })
    }

    fn config_dir(&self) -> R<PathBuf> {
        let env = |k: &str| std::env::var_os(k).filter(|v| !v.is_empty()).map(PathBuf::from);
        let dir = match self.flag("config") {
            Some(d) => absolute(d)?,
            None if cfg!(windows) => env("APPDATA").map(|d| d.join("ShimmerRemote")).ok_or_else(no_home)?,
            None if cfg!(target_os = "macos") => {
                env("HOME").map(|d| d.join("Library/Application Support/ShimmerRemote")).ok_or_else(no_home)?
            }
            None => env("HOME").map(|d| d.join(".config/shimmer-remote")).ok_or_else(no_home)?,
        };
        let ignored = dir.components().any(|c| c.as_os_str() == ".tmp");
        if !ignored && dir.ancestors().any(|a| a.join(".git").exists()) {
            return Err(fail("local", "配置目录在 Git 仓库里。它存着设备地址和密钥，请换到仓库之外"));
        }
        Ok(dir)
    }
}

fn no_home() -> Failure {
    fail("local", "找不到放配置的用户目录，请用 --config 指定")
}

fn unknown_device(name: &str) -> Failure {
    fail("unknownDevice", format!("没有配对过叫 {name} 的设备（用 devices 看有哪些）"))
}

fn absolute(p: &str) -> R<PathBuf> {
    std::path::absolute(Path::new(p)).map_err(|_| usage(format!("路径不对：{p}")))
}

/// 没写端口时用默认端口。IPv6 要写成 `[地址]:端口`
fn with_port(a: &str) -> String {
    let has = a
        .rsplit_once(':')
        .is_some_and(|(host, p)| p.parse::<u16>().is_ok() && (!host.contains(':') || host.ends_with(']')));
    match () {
        () if has => a.to_owned(),
        () if a.contains(':') && !a.starts_with('[') => format!("[{a}]:{DEFAULT_PORT}"),
        () => format!("{a}:{DEFAULT_PORT}"),
    }
}

/// 产物名字是设备给的，不可信：只许字母、数字、`_`、`-`、`.`、`/`，不许往上走
fn artifact_name(a: &ArtifactInfo) -> R<&str> {
    let n = a.name.as_str();
    let ok = !n.is_empty()
        && n.len() <= 80
        && n.split('/').all(|p| !p.is_empty() && !p.starts_with('.'))
        && n.chars().all(|c| c.is_ascii_alphanumeric() || "_-./".contains(c));
    if ok { Ok(n) } else { Err(fail("protocol", "设备给的产物名字不合格式，没有保存")) }
}

fn save(fs: &Fs, root: &WritableRoot, name: &str, bytes: Vec<u8>) -> R<()> {
    let write = || {
        let p = root.join(name)?;
        if let Some(d) = p.parent() {
            fs.create_dir_all(&d, Opts::default()).wait()?;
        }
        fs.write_atomic(&p, bytes, Opts::default()).wait()
    };
    write().map_err(|e| fail("local", format!("写不了结果：{}", e.kind().label())))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(n: &str) -> bool {
        artifact_name(&ArtifactInfo { name: n.into(), bytes: 0, sha256: String::new() }).is_ok()
    }

    #[test]
    fn 产物名字出不了目录() {
        assert!(name("tone/a_1.png"));
        for n in
            ["", "../a", "a/../b", "/a", "a//b", r"a\b", "C:/a", "a:b", ".git/config", "a/", "名字", &"a".repeat(81)]
        {
            assert!(!name(n), "{n}");
        }
    }

    #[test]
    fn 地址补默认端口() {
        for (from, to) in [
            ("127.0.0.1", "127.0.0.1:47615"),
            ("127.0.0.1:5000", "127.0.0.1:5000"),
            ("localhost", "localhost:47615"),
            ("::1", "[::1]:47615"),
            ("[::1]", "[::1]:47615"),
            ("[::1]:5000", "[::1]:5000"),
        ] {
            assert_eq!(with_port(from), to);
        }
    }

    #[test]
    fn 写错的命令和选项报用法错() {
        for args in [
            &[][..],
            &["nope"],
            &["devices", "多"],
            &["devices", "--out", "x"],
            &["pair", "127.0.0.1"],
            &["pair", "127.0.0.1", "--name"],
            &["logs", "a", "--line", "3"],
            &["golden-compare"],
        ] {
            let args: Vec<String> = args.iter().map(|s| (*s).to_owned()).collect();
            let config =
                [args, vec!["--config".into(), std::env::temp_dir().join(".tmp/none").display().to_string()]].concat();
            let r = run(&config, &String::new, &|_| ());
            assert_eq!((r.exit, &r.output["error"]["code"]), (2, &json!("usage")), "{config:?}");
        }
    }

    #[test]
    fn 配置目录在仓库里就拒绝() {
        let here = concat!(env!("CARGO_MANIFEST_DIR"), "/config");
        let r = run(&["devices".into(), "--config".into(), here.into()], &String::new, &|_| ());
        assert_eq!(r.exit, 1);
        assert!(!Path::new(here).exists());
    }
}
