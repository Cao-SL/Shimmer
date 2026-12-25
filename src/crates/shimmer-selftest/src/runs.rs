//! 一次只跑一项测试；记住最近几次的结果和产物（只在内存里，程序关了就没了）。
use crate::{Artifact, Finished, drag, export, golden};
use sha2::{Digest, Sha256};
use shimmer_export::job::Env;
use shimmer_io::{CancelToken, ExportDir, Opts, WritablePath, WritableRoot};
use shimmer_remote::{
    proto::*,
    scrub::{local_names, scrub},
    store::hex,
};
use std::{
    collections::VecDeque,
    panic::{AssertUnwindSafe, catch_unwind},
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, Instant},
};

/// 留着最近几次的结果
const KEEP: usize = 4;
const WORK: &str = "work";

struct Run {
    info: RunInfo,
    cancel: CancelToken,
    report: Option<TestReport>,
    artifacts: Vec<Artifact>,
}

struct Inner {
    env: Env,
    /// 程序数据目录里的 `remote/`；测试的临时文件放在它下面的 `work/`
    root: WritableRoot,
    /// 量拖动延迟时启动的程序，就是正在运行的这个
    exe: PathBuf,
    runs: Mutex<VecDeque<Run>>,
}

#[derive(Clone)]
pub struct Runs(Arc<Inner>);

fn err(code: ErrorCode, m: &str) -> RemoteError {
    RemoteError::new(code, m)
}

fn unknown() -> RemoteError {
    err(ErrorCode::UnknownRun, "没有这次运行（只留最近几次，程序重启后也没有了）")
}

impl Runs {
    pub fn new(env: Env, root: WritableRoot, exe: PathBuf) -> Self {
        Self(Arc::new(Inner { env, root, exe, runs: Mutex::default() }))
    }

    fn lock(&self) -> MutexGuard<'_, VecDeque<Run>> {
        self.0.runs.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn find<R>(&self, run: &str, f: impl FnOnce(&mut Run) -> Result<R, RemoteError>) -> Result<R, RemoteError> {
        f(self.lock().iter_mut().find(|r| r.info.run == run).ok_or_else(unknown)?)
    }

    pub fn running(&self) -> Option<RunInfo> {
        self.lock().iter().find(|r| r.info.state == RunState::Running).map(|r| r.info.clone())
    }

    pub fn start(&self, spec: TestSpec) -> Result<RunInfo, RemoteError> {
        let me = self.clone();
        self.start_with(spec.suite(), move |run, cancel| me.execute(&spec, run, cancel))
    }

    fn start_with(
        &self,
        suite: &str,
        work: impl FnOnce(&str, &CancelToken) -> Finished + Send + 'static,
    ) -> Result<RunInfo, RemoteError> {
        let info = RunInfo {
            run: hex(&shimmer_remote::crypto::random::<8>()),
            suite: suite.into(),
            state: RunState::Running,
            done: 0,
            total: 0,
        };
        let cancel = CancelToken::new();
        {
            let mut runs = self.lock();
            if runs.iter().any(|r| r.info.state == RunState::Running) {
                return Err(err(ErrorCode::Busy, "已经有一项测试在跑，等它结束或先取消"));
            }
            while runs.len() >= KEEP {
                runs.pop_front();
            }
            runs.push_back(Run { info: info.clone(), cancel: cancel.clone(), report: None, artifacts: Vec::new() });
        }
        let (me, id, name) = (self.clone(), info.run.clone(), suite.to_owned());
        let task = move || {
            let started = Instant::now();
            log::info!("远程调试：开始测试 {name}");
            let f = catch_unwind(AssertUnwindSafe(|| work(&id, &cancel)))
                .unwrap_or_else(|_| Finished::failed(&name, started, "测试时程序出错（详情见日志）"));
            log::info!("远程调试：测试 {name} 结束，{:?}", f.report.state);
            me.finish(&id, f);
        };
        if std::thread::Builder::new().name("remote-test".into()).spawn(task).is_err() {
            self.finish(&info.run, Finished::failed(suite, Instant::now(), "开不了线程"));
        }
        Ok(info)
    }

    fn finish(&self, run: &str, f: Finished) {
        let Finished { mut report, artifacts } = f;
        // 底层库的报错里可能带路径，和日志一样过滤
        let names = local_names();
        let clean = |s: &mut Option<String>| {
            if let Some(s) = s {
                *s = scrub(s, &names);
            }
        };
        clean(&mut report.reason);
        match &mut report.detail {
            Detail::Golden { cases, .. } => cases.iter_mut().for_each(|c| clean(&mut c.error)),
            Detail::Export { formats, .. } => formats.iter_mut().for_each(|f| clean(&mut f.error)),
            Detail::Drag { .. } | Detail::None => {}
        }
        report.artifacts = artifacts
            .iter()
            .map(|(name, b)| ArtifactInfo {
                name: name.clone(),
                bytes: b.len() as u64,
                sha256: hex(&Sha256::digest(b)),
            })
            .collect();
        let _ = self.find(run, |r| {
            r.info.state = report.state;
            r.artifacts = artifacts;
            r.report = Some(report);
            Ok(())
        });
    }

    fn progress(&self, run: &str, cancel: &CancelToken, done: u32, total: u32) -> bool {
        let _ = self.find(run, |r| {
            (r.info.done, r.info.total) = (done, total);
            Ok(())
        });
        !cancel.is_cancelled()
    }

    fn execute(&self, spec: &TestSpec, run: &str, cancel: &CancelToken) -> Finished {
        let tick = |done, total| self.progress(run, cancel, done, total);
        if let TestSpec::Golden { renderer, filter } = spec {
            return golden::run(filter.as_deref(), &|| golden::real_gpu(*renderer), *renderer, &tick);
        }
        let started = Instant::now();
        // 上次没删干净的（测量窗口刚退出时，网页组件还占着文件）这次先清掉
        self.clean();
        let work = self.0.root.join(WORK).and_then(|w| w.join(run));
        let made = work.and_then(|w| self.0.env.fs.create_dir_all(&w, Opts::default()).wait().map(|()| w));
        let work = match made {
            Ok(w) => w,
            Err(e) => {
                return Finished::failed(spec.suite(), started, format!("建不了临时目录：{}", e.kind().label()));
            }
        };
        let f = match spec {
            TestSpec::Drag { renderer, repeats, seconds } => {
                let p = drag::Params { renderer: *renderer, repeats: *repeats, seconds: *seconds };
                drag::run(&self.0.exe, &self.0.env.fs, &work, &p, &tick)
            }
            TestSpec::Export { megapixels } => {
                export::run(&self.0.env, &ExportDir::new(work.as_path()), *megapixels, cancel, &tick)
            }
            TestSpec::Golden { .. } => unreachable!("上面已经处理"),
        };
        self.clean();
        f
    }

    /// 删掉测试的临时目录。只碰 `remote/work/`。
    fn clean(&self) {
        let Ok(dir): Result<WritablePath, _> = self.0.root.join(WORK) else { return };
        for wait in [0, 300, 1500] {
            std::thread::sleep(Duration::from_millis(wait));
            match self.0.env.fs.remove_tree(&dir, Opts::default()).wait() {
                Ok(()) => return,
                Err(e) if e.kind() == shimmer_io::ErrorKind::NotFound => return,
                Err(_) => {}
            }
        }
        log::warn!("远程调试：测试的临时文件没有删干净，下次测试时再清");
    }

    pub fn status(&self, run: &str) -> Result<RunInfo, RemoteError> {
        self.find(run, |r| Ok(r.info.clone()))
    }

    pub fn result(&self, run: &str) -> Result<TestReport, RemoteError> {
        self.find(run, |r| r.report.clone().ok_or_else(|| err(ErrorCode::UnknownRun, "还没有跑完")))
    }

    pub fn artifact(&self, a: &ArtifactArgs) -> Result<(u64, Vec<u8>), RemoteError> {
        self.find(&a.run, |r| {
            let (_, b) = r
                .artifacts
                .iter()
                .find(|(n, _)| *n == a.name)
                .ok_or_else(|| err(ErrorCode::UnknownArtifact, "没有这份产物"))?;
            let from = usize::try_from(a.offset).unwrap_or(usize::MAX).min(b.len());
            Ok((b.len() as u64, b[from..(from + ARTIFACT_CHUNK).min(b.len())].to_vec()))
        })
    }

    pub fn cancel(&self, run: &str) -> Result<RunInfo, RemoteError> {
        self.find(run, |r| {
            r.cancel.cancel();
            Ok(r.info.clone())
        })
    }

    pub fn cancel_all(&self) {
        self.lock().iter().for_each(|r| r.cancel.cancel());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use shimmer_io::{ExportHooks, Fs, FsConfig};

    fn runs() -> (Runs, PathBuf) {
        let d = std::env::temp_dir().join(format!("shimmer-runs-{}", shimmer_io::random_id()));
        std::fs::create_dir_all(&d).unwrap();
        let env = Env { fs: Fs::new(FsConfig::default()), hooks: ExportHooks::default() };
        (Runs::new(env, WritableRoot::cache(&d), "shimmer-no-such-program".into()), d)
    }

    fn wait(r: &Runs, id: &str) -> TestReport {
        for _ in 0..3000 {
            if let Ok(t) = r.result(id) {
                return t;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("没有跑完");
    }

    fn passed(artifacts: Vec<Artifact>) -> Finished {
        let mut f = Finished::new("x", Instant::now(), RunState::Passed, None, None, Detail::None);
        f.artifacts = artifacts;
        f
    }

    #[test]
    fn 一次只跑一项_能取消_产物按名字取() {
        let (r, d) = runs();
        let a = r
            .start_with("x", |_, c| {
                while !c.is_cancelled() {
                    std::thread::sleep(Duration::from_millis(5));
                }
                passed(vec![("a/b.png".into(), vec![3; ARTIFACT_CHUNK + 10])])
            })
            .unwrap();
        assert_eq!(r.running().unwrap().run, a.run);
        assert_eq!(r.start(TestSpec::Export { megapixels: 1 }).unwrap_err().code, ErrorCode::Busy);
        assert_eq!(r.result(&a.run).unwrap_err().code, ErrorCode::UnknownRun);
        r.cancel(&a.run).unwrap();
        let t = wait(&r, &a.run);
        assert_eq!((t.artifacts[0].bytes, t.artifacts.len()), (ARTIFACT_CHUNK as u64 + 10, 1));
        let get = |name: &str, offset| {
            r.artifact(&ArtifactArgs { run: a.run.clone(), name: name.into(), offset }).map(|(_, b)| b.len())
        };
        assert_eq!(get("a/b.png", 0).unwrap(), ARTIFACT_CHUNK);
        assert_eq!(get("a/b.png", ARTIFACT_CHUNK as u64).unwrap(), 10);
        assert_eq!(get("a/b.png", u64::MAX).unwrap(), 0);
        assert_eq!(get("a/c.png", 0).unwrap_err().code, ErrorCode::UnknownArtifact);
        assert_eq!(r.status("nope").unwrap_err().code, ErrorCode::UnknownRun);
        std::fs::remove_dir_all(d).unwrap();
    }

    /// 底层库的报错里可能带路径，传回去之前遮掉
    #[test]
    fn 失败原因里的路径遮掉() {
        let (r, dir) = runs();
        let i = r
            .start_with("golden", |_, _| {
                let t = Instant::now();
                let mut f = Finished::failed("golden", t, r"编译不过 D:\某某 (1)\a.wgsl");
                let case = |error| GoldenCase {
                    id: "tone/a".into(),
                    passed: false,
                    max_abs_8bit: 0.0,
                    mean_de: 0.0,
                    max_de: 0.0,
                    ssim: 0.0,
                    gpu_ms: 0.0,
                    cpu_ms: 0.0,
                    error,
                };
                let cases = vec![case(Some(r"读 \\nas\某某\x".into())), case(None)];
                f.report.detail = Detail::Golden { worst_max_abs_8bit: 0.0, worst_case: None, cases };
                f
            })
            .unwrap();
        let text = serde_json::to_string(&wait(&r, &i.run)).unwrap();
        assert!(text.contains("编译不过 [路径]") && text.contains("读 [路径]") && !text.contains("某某"), "{text}");
        let i = r
            .start_with("export", |_, _| {
                let mut f = Finished::failed("export", Instant::now(), "x");
                let one =
                    ExportTiming { format: "jpg 8".into(), ms: 0.0, bytes: 0, error: Some(r"写 E:\某某\y".into()) };
                f.report.detail = Detail::Export { width: 1, height: 1, prepare_ms: 0.0, formats: vec![one] };
                f
            })
            .unwrap();
        let text = serde_json::to_string(&wait(&r, &i.run)).unwrap();
        assert!(text.contains("写 [路径]") && !text.contains("某某"), "{text}");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn 测试里崩溃算失败_只留最近几次() {
        let (r, d) = runs();
        let first = r.start_with("x", |_, _| panic!("测试：崩溃")).unwrap();
        assert_eq!(wait(&r, &first.run).state, RunState::Failed);
        for _ in 0..KEEP {
            let a = r.start_with("x", |_, _| passed(vec![])).unwrap();
            wait(&r, &a.run);
        }
        assert_eq!(r.status(&first.run).unwrap_err().code, ErrorCode::UnknownRun);
        std::fs::remove_dir_all(d).unwrap();
    }

    /// 只在自己的目录里写，量完删掉
    #[test]
    fn 导出计时之后不留文件_拖动测量打不开窗口是失败() {
        let (r, d) = runs();
        let a = r.start(TestSpec::Export { megapixels: 1 }).unwrap();
        assert_eq!(wait(&r, &a.run).state, RunState::Passed);
        let b = r.start(TestSpec::Drag { renderer: RendererChoice::Hardware, repeats: 1, seconds: 1 }).unwrap();
        let t = wait(&r, &b.run);
        assert_eq!(t.state, RunState::Failed);
        assert!(t.reason.unwrap().contains("测量窗口"));
        assert_eq!(std::fs::read_dir(&d).unwrap().count(), 0, "临时文件都删了");
        std::fs::remove_dir_all(d).unwrap();
    }
}
