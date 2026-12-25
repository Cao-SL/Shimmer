//! 命令行工具对着一台真的调试服务跑一遍（本机回环地址）：测试由真的执行器跑，设备信息用假的。
use base64::{Engine, prelude::BASE64_STANDARD};
use serde_json::{Value, json};
use shimmer_export::job::Env;
use shimmer_io::{ExportHooks, Fs, FsConfig, WritableRoot};
use shimmer_remote::{
    proto::*,
    server::{Config, Device, Limits, PairingView, Scope, Server},
};
use shimmer_selftest::runs::Runs;
use std::{path::PathBuf, process::Command, sync::Arc};

struct Dir(PathBuf);
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct Fake(Runs);
impl Device for Fake {
    fn call(&self, call: Call) -> Result<Value, RemoteError> {
        Ok(match call {
            Call::Status => Value::Null,
            Call::DeviceInfo => json!(DeviceInfo {
                os: "测试系统".into(),
                arch: "x".into(),
                cpu: None,
                logical_cores: 1,
                memory_bytes: None,
                gpus: vec![]
            }),
            Call::AppInfo => json!(AppInfo {
                version: "0".into(),
                commit: None,
                dirty: false,
                profile: "debug".into(),
                raw_decoder: None,
                render_version: 1,
                rustc: None
            }),
            Call::RendererInfo => json!(RendererInfo { renderer: "cpu".into(), reason: Some("x".into()) }),
            Call::Logs(a) => json!(LogsInfo { lines: vec!["行".into(); a.lines as usize] }),
            Call::TestStart(s) => json!(self.0.start(s)?),
            Call::TestStatus(a) => json!(self.0.status(&a.run)?),
            Call::TestResult(a) => json!(self.0.result(&a.run)?),
            Call::TestCancel(a) => json!(self.0.cancel(&a.run)?),
            Call::TestArtifact(a) => {
                let (total, data) = self.0.artifact(&a)?;
                json!(ArtifactChunk { name: a.name, offset: a.offset, total, data: BASE64_STANDARD.encode(data) })
            }
        })
    }
    fn running(&self) -> Option<RunInfo> {
        self.0.running()
    }
    fn stopped(&self) {
        self.0.cancel_all();
    }
}

#[test]
fn 配对_看信息_跑测试_取回并和参考图比() {
    let dir = Dir(std::env::temp_dir().join(format!("shimmer-remote-cli-{}", shimmer_io::random_id())));
    let fs = Fs::new(FsConfig::default());
    let root = WritableRoot::cache(dir.0.join("device"));
    let runs = Runs::new(Env { fs: fs.clone(), hooks: ExportHooks::default() }, root.clone(), PathBuf::new());
    let cfg = Config { scope: Scope::Local, port: 0, level: Level::Test, limits: Limits::default() };
    let server = Server::start(cfg, Arc::new(Fake(runs)), fs, &root).unwrap();
    let addr = format!("127.0.0.1:{}", server.port());
    let PairingView::Open { code, .. } = server.view().pairing else { panic!() };

    // 测试的临时目录在仓库的 .tmp 里；在别处时也不在仓库里
    let config = dir.0.join("config").display().to_string();
    let cli = |args: &[&str]| {
        let o =
            Command::new(env!("CARGO_BIN_EXE_shimmer-remote")).args(["--config", &config]).args(args).output().unwrap();
        let v: Value = serde_json::from_slice(&o.stdout).unwrap_or_else(|e| panic!("标准输出不是 JSON：{e}"));
        (o.status.code().unwrap(), v)
    };

    assert_eq!(cli(&["info", "测试机"]).1["error"]["code"], "unknownDevice");
    let (exit, v) = cli(&["pair", &addr, "--name", "测试机", "--code", &code]);
    assert_eq!((exit, &v["paired"]), (0, &json!("测试机")), "{v}");
    let (_, v) = cli(&["devices"]);
    assert_eq!(v["devices"][0]["address"], addr);
    assert!(!v.to_string().contains("key"), "不输出密钥");
    let stored = std::fs::read_to_string(dir.0.join("config/devices.json")).unwrap();
    assert!(!stored.contains(&code));

    let (exit, v) = cli(&["info", "测试机"]);
    assert_eq!((exit, &v["device"]["os"], &v["status"]["level"]), (0, &json!("测试系统"), &json!("test")), "{v}");
    assert_eq!(cli(&["logs", "测试机", "--lines", "3"]).1["lines"].as_array().unwrap().len(), 3);
    assert_eq!(cli(&["logs", "测试机", "--lines", "99999"]).1["error"]["code"], "badArgs");
    let (exit, v) = cli(&["call", "测试机", "exec", r#"{"command":"whoami"}"#]);
    assert_eq!((exit, &v["error"]["code"]), (1, &json!("unknownCommand")));

    let out = dir.0.join("out").display().to_string();
    let args = ["test", "测试机", "golden", "--renderer", "software", "--filter", "tone/exposure", "--out", &out];
    let (exit, v) = cli(&args);
    if cfg!(windows) {
        assert_eq!((exit, &v["state"]), (0, &json!("passed")), "{v}");
        assert_eq!(v["renderer"]["software"], true);
        let (exit, v) = cli(&["golden-compare", &out]);
        assert_eq!((exit, &v["failed"]), (0, &json!(0)), "{v}");
        assert!(v["compared"].as_u64().unwrap() >= 1);
        // 换掉一张取回的图，要比得出来
        let id = v["cases"][0]["id"].as_str().unwrap();
        let other = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../testdata/golden/tone/blacks_minus100/reference.png");
        std::fs::copy(other, dir.0.join("out").join(format!("{id}.png"))).unwrap();
        assert_eq!(cli(&["golden-compare", &out]).0, 3);
    } else {
        // 没有软件渲染设备的系统：如实报失败和原因，不是通过
        assert!(exit == 0 || (exit == 3 && v["reason"].is_string()), "{v}");
    }

    assert_eq!(cli(&["forget", "测试机"]).0, 0);
    assert_eq!(cli(&["devices"]).1["devices"], json!([]));
    drop(server);
    assert_eq!(cli(&["pair", &addr, "--name", "x", "--code", "12345678"]).1["error"]["code"], "network");
}
