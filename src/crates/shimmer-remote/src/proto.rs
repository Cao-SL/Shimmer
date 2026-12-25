//! 远程调试协议 1.0 的全部数据形状和命令表。
//!
//! 契约文档：`docs/03-规范/契约/远程调试协议.md`；schema 由本文件的类型生成（测试 `schema.rs` 核对）。
//! 改动按契约变更处理（铁律 4）。
use schemars::JsonSchema;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;

/// 每个连接的第一条报文都带着它。发布版的程序文件里搜不到这个字符串。
pub const MAGIC: &str = "SHIMMER-REMOTE";
/// 本程序实现的协议版本。
pub const VERSION: Version = Version { major: 1, minor: 0 };
/// 默认监听的端口。
pub const DEFAULT_PORT: u16 = 47615;

/// 配对码的位数。
pub const CODE_DIGITS: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Version {
    pub major: u16,
    pub minor: u16,
}

impl Version {
    /// 主版本相同才能通话；次版本只增加命令和字段，两边按各自认识的来。
    pub fn compatible(self, other: Self) -> bool {
        self.major == other.major
    }
}

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}", self.major, self.minor)
    }
}

// ---------------------------------------------------------------- 握手（明文）

/// 客户端的第一条报文。二进制内容用 Base64。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Hello {
    pub magic: String,
    pub version: Version,
    pub open: Open,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase", deny_unknown_fields)]
pub enum Open {
    /// 配对：OPAQUE 的第一条消息（CredentialRequest）
    Pair { opaque: String },
    /// 已配对，建立一次连接：客户端编号、临时公钥、随机数
    Connect { client_id: String, ephemeral: String, nonce: String },
}

/// 设备的第一条应答。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase", deny_unknown_fields)]
pub enum HelloReply {
    /// OPAQUE 的第二条消息（CredentialResponse）
    Pair {
        version: Version,
        opaque: String,
    },
    Connect {
        version: Version,
        ephemeral: String,
        nonce: String,
        confirm: String,
    },
    /// 不接受。这条是明文、没有认证，只用来给人看原因；客户端不据此改动任何东西
    Refused {
        version: Version,
        code: ErrorCode,
    },
}

/// 客户端的第二条报文：证明自己算出了同样的密钥。之后全部加密。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase", deny_unknown_fields)]
pub enum Finish {
    /// OPAQUE 的第三条消息（CredentialFinalization）
    Pair {
        opaque: String,
    },
    Connect {
        confirm: String,
    },
}

/// 配对成功后，客户端在加密通道里报上自己的名字。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PairInfo {
    /// 给设备主人看的名字
    pub name: String,
}

/// 设备登记好之后的答复。长期密钥两边各自导出，不在报文里。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Paired {
    pub client_id: String,
    pub level: Level,
}

// ---------------------------------------------------------------- 请求和应答（加密）

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Request {
    pub id: u64,
    pub cmd: String,
    #[serde(default)]
    pub args: Value,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Response {
    pub id: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<RemoteError>,
}

/// 稳定的错误码。`message` 只给人看。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum ErrorCode {
    /// 协议主版本不同
    UnsupportedVersion,
    /// 报文格式不对
    BadMessage,
    /// 现在没有开放配对（没有配对码，或已经用过）
    PairingClosed,
    /// 配对码过期
    CodeExpired,
    /// 猜错次数太多，配对码作废
    CodeVoided,
    /// 配对码不对
    WrongCode,
    /// 没有配对过，或已经被撤销
    NotPaired,
    /// 对方没有证明自己有长期密钥
    AuthFailed,
    /// 会话到期，重新连接
    SessionExpired,
    /// 命令没有登记
    UnknownCommand,
    /// 命令超出允许的级别
    LevelDenied,
    /// 参数不对
    BadArgs,
    /// 已经有一项测试在跑，或者请求太频繁
    Busy,
    /// 没有这次运行，或它还没有结果
    UnknownRun,
    /// 没有这份产物
    UnknownArtifact,
    /// 同时连着的太多
    TooManyConnections,
    /// 审计日志写不进去，拒绝执行
    AuditUnavailable,
    /// 设备上的存储出错
    Storage,
    /// 设备内部错误
    Internal,
    /// 更新版本的设备发来的、这个版本不认识的错误码
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RemoteError {
    pub code: ErrorCode,
    pub message: String,
}

impl RemoteError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self { code, message: message.into() }
    }
}

impl std::fmt::Display for RemoteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}（{:?}）", self.message, self.code)
    }
}

impl std::error::Error for RemoteError {}

// ---------------------------------------------------------------- 命令表

/// 能力级别，高的包含低的。只有这两级：操作界面、看用户内容、执行命令、远程安装都没有。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum Level {
    /// 只读信息
    Observe,
    /// 运行内置测试
    Test,
}

/// 登记的一条命令。
pub struct Command {
    pub name: &'static str,
    pub level: Level,
    parse: fn(Value) -> Result<Call, serde_json::Error>,
}

/// 参数已经核对过的命令。处理方只会收到这里列出的几种。
#[derive(Clone, Debug, PartialEq)]
pub enum Call {
    Status,
    DeviceInfo,
    AppInfo,
    RendererInfo,
    Logs(LogsArgs),
    TestStart(TestSpec),
    TestStatus(RunArgs),
    TestResult(RunArgs),
    TestArtifact(ArtifactArgs),
    TestCancel(RunArgs),
}

/// 没有参数的命令：省略、null 或空对象都行，有别的字段就拒绝。
fn none(v: Value) -> Result<(), serde_json::Error> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Empty {}
    if v.is_null() { Ok(()) } else { serde_json::from_value::<Empty>(v).map(|_| ()) }
}

fn args<T: DeserializeOwned>(v: Value) -> Result<T, serde_json::Error> {
    serde_json::from_value(if v.is_null() { Value::Object(Default::default()) } else { v })
}

/// 白名单：不在这张表里的一律拒绝。
pub const COMMANDS: &[Command] = &[
    Command { name: "status", level: Level::Observe, parse: |v| none(v).map(|()| Call::Status) },
    Command { name: "deviceInfo", level: Level::Observe, parse: |v| none(v).map(|()| Call::DeviceInfo) },
    Command { name: "appInfo", level: Level::Observe, parse: |v| none(v).map(|()| Call::AppInfo) },
    Command { name: "rendererInfo", level: Level::Observe, parse: |v| none(v).map(|()| Call::RendererInfo) },
    Command { name: "logs", level: Level::Observe, parse: |v| args(v).map(Call::Logs) },
    Command { name: "testStart", level: Level::Test, parse: |v| args(v).map(Call::TestStart) },
    Command { name: "testStatus", level: Level::Test, parse: |v| args(v).map(Call::TestStatus) },
    Command { name: "testResult", level: Level::Test, parse: |v| args(v).map(Call::TestResult) },
    Command { name: "testArtifact", level: Level::Test, parse: |v| args(v).map(Call::TestArtifact) },
    Command { name: "testCancel", level: Level::Test, parse: |v| args(v).map(Call::TestCancel) },
];

/// 核对一条请求：登记过、没超出级别、参数合格，三样都过才给出 [`Call`]。
pub fn authorize(cmd: &str, args: Value, granted: Level) -> Result<Call, RemoteError> {
    let Some(c) = COMMANDS.iter().find(|c| c.name == cmd) else {
        return Err(RemoteError::new(ErrorCode::UnknownCommand, "没有这条命令"));
    };
    if c.level > granted {
        return Err(RemoteError::new(ErrorCode::LevelDenied, "这台设备没有允许这一级的命令"));
    }
    let call = (c.parse)(args).map_err(|e| RemoteError::new(ErrorCode::BadArgs, format!("参数不对：{e}")))?;
    call.check().map_err(|m| RemoteError::new(ErrorCode::BadArgs, m))?;
    Ok(call)
}

impl Call {
    /// 取值范围。名字类的参数只当作键去查表，从不拼成路径；这里再限制字符和长度。
    fn check(&self) -> Result<(), String> {
        let range = |what: &str, v: f64, min: f64, max: f64| {
            if v >= min && v <= max { Ok(()) } else { Err(format!("{what} 要在 {min}～{max} 之间")) }
        };
        let name = |what: &str, s: &str, extra: &str| {
            let ok = !s.is_empty()
                && s.len() <= 80
                && s.chars().all(|c| c.is_ascii_alphanumeric() || extra.contains(c))
                && !s.contains("..");
            if ok { Ok(()) } else { Err(format!("{what} 不合格式")) }
        };
        match self {
            Self::Status | Self::DeviceInfo | Self::AppInfo | Self::RendererInfo => Ok(()),
            Self::Logs(a) => range("lines", a.lines.into(), 1.0, MAX_LOG_LINES.into()),
            Self::TestStart(TestSpec::Golden { filter, .. }) => match filter {
                Some(f) => name("filter", f, "_/"),
                None => Ok(()),
            },
            Self::TestStart(TestSpec::Drag { repeats, seconds, .. }) => {
                range("repeats", (*repeats).into(), 1.0, 30.0)?;
                range("seconds", (*seconds).into(), 1.0, 30.0)
            }
            Self::TestStart(TestSpec::Export { megapixels }) => range("megapixels", (*megapixels).into(), 1.0, 60.0),
            Self::TestStatus(a) | Self::TestResult(a) | Self::TestCancel(a) => name("run", &a.run, ""),
            Self::TestArtifact(a) => {
                name("run", &a.run, "")?;
                name("name", &a.name, "_/.")
            }
        }
    }
}

// ---------------------------------------------------------------- 参数

pub const MAX_LOG_LINES: u32 = 2000;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LogsArgs {
    /// 最近多少行，1～2000
    #[serde(default = "default_lines")]
    pub lines: u32,
}

fn default_lines() -> u32 {
    200
}

/// 要跑的一组测试。全部只用程序生成的图。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "suite", rename_all = "camelCase", rename_all_fields = "camelCase", deny_unknown_fields)]
pub enum TestSpec {
    /// 金样：每个用例在 GPU 和 CPU 上各渲染一次并比较，GPU 的输出图可以取回
    Golden {
        #[serde(default)]
        renderer: RendererChoice,
        /// 只跑编号以它开头的用例，如 `tone/`
        #[serde(default, skip_serializing_if = "Option::is_none")]
        filter: Option<String>,
    },
    /// 拖动延迟：在设备上开一个测量窗口，界面自己来回拖滑块
    Drag {
        #[serde(default)]
        renderer: RendererChoice,
        #[serde(default = "default_repeats")]
        repeats: u32,
        #[serde(default = "default_seconds")]
        seconds: u32,
    },
    /// 大图导出计时：程序生成的大图导出成各种格式，写在程序自己的数据目录里，量完就删
    Export {
        /// 百万像素，1～60
        #[serde(default = "default_megapixels")]
        megapixels: u32,
    },
}

fn default_repeats() -> u32 {
    5
}
fn default_seconds() -> u32 {
    5
}
fn default_megapixels() -> u32 {
    24
}

impl TestSpec {
    pub fn suite(&self) -> &'static str {
        match self {
            Self::Golden { .. } => "golden",
            Self::Drag { .. } => "drag",
            Self::Export { .. } => "export",
        }
    }
}

/// 要求用哪种渲染设备。要求了硬件却没有时，测试算失败，不会悄悄换成软件渲染。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum RendererChoice {
    #[default]
    Hardware,
    /// 系统的软件渲染器；没有显卡的机器上用来走通流程
    Software,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RunArgs {
    /// `testStart` 给出的编号
    pub run: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ArtifactArgs {
    pub run: String,
    /// 结果里 `artifacts` 列出的名字。只在那张表里查，不是文件路径
    pub name: String,
    #[serde(default)]
    pub offset: u64,
}

// ---------------------------------------------------------------- 结果

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct StatusInfo {
    pub protocol: Version,
    pub level: Level,
    /// 本次会话还剩多少秒
    pub session_seconds_left: u64,
    /// 现在连着的会话数（含自己）
    pub sessions: u32,
    pub paired_clients: u32,
    /// 正在跑的测试
    pub running: Option<RunInfo>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DeviceInfo {
    /// 系统和版本
    pub os: String,
    pub arch: String,
    pub cpu: Option<String>,
    pub logical_cores: u32,
    pub memory_bytes: Option<u64>,
    pub gpus: Vec<GpuInfo>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct GpuInfo {
    pub name: String,
    pub backend: String,
    /// 软件渲染（没有真的显卡）
    pub software: bool,
    pub driver: Option<String>,
    pub dedicated_memory_bytes: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AppInfo {
    pub version: String,
    /// 编译时的提交号；不在 Git 检出目录里编译时没有
    pub commit: Option<String>,
    /// 编译时工作区有没有没提交的改动
    pub dirty: bool,
    /// debug / release
    pub profile: String,
    /// LibRaw 版本；没有带 RAW 解码时为 null
    pub raw_decoder: Option<String>,
    pub render_version: u32,
    /// 编译用的 `rustc --version`；编译时问不到就没有
    pub rustc: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RendererInfo {
    /// 界面现在用的：`gpu` 或 `cpu`
    pub renderer: String,
    /// 用 CPU 的原因代码；用显卡时为 null
    pub reason: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct LogsInfo {
    /// 从旧到新。像路径、密钥的内容已经换成占位
    pub lines: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum RunState {
    Running,
    /// 跑完了，全部通过
    Passed,
    /// 有不通过的，或者没能跑起来。原因在报告的 `reason`
    Failed,
    Cancelled,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RunInfo {
    pub run: String,
    pub suite: String,
    pub state: RunState,
    pub done: u32,
    pub total: u32,
}

/// 一次运行的完整结果。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TestReport {
    pub suite: String,
    /// 不会是 `running`
    pub state: RunState,
    /// 没通过的原因：建不出设备、着色器编译失败、几个用例超出容差……
    pub reason: Option<String>,
    /// 实际用的渲染设备。没建起来时为 null
    pub renderer: Option<GpuInfo>,
    pub seconds: f64,
    pub detail: Detail,
    pub artifacts: Vec<ArtifactInfo>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", rename_all_fields = "camelCase", tag = "kind")]
pub enum Detail {
    /// 没跑起来
    None,
    Golden {
        cases: Vec<GoldenCase>,
        worst_max_abs_8bit: f32,
        worst_case: Option<String>,
    },
    /// `measurement` 是界面测量程序的原样结果
    Drag {
        measurement: Value,
    },
    Export {
        width: u32,
        height: u32,
        prepare_ms: f64,
        formats: Vec<ExportTiming>,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct GoldenCase {
    pub id: String,
    pub passed: bool,
    /// GPU 与同一台机器上的 CPU 相比
    pub max_abs_8bit: f32,
    pub mean_de: f64,
    pub max_de: f64,
    pub ssim: f64,
    pub gpu_ms: f64,
    pub cpu_ms: f64,
    /// 这个用例没能渲染出来的原因
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ExportTiming {
    pub format: String,
    pub ms: f64,
    pub bytes: u64,
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ArtifactInfo {
    pub name: String,
    pub bytes: u64,
    /// SHA-256，十六进制
    pub sha256: String,
}

/// 一段产物。`offset + data 的长度 == total` 时取完了。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ArtifactChunk {
    pub name: String,
    pub offset: u64,
    pub total: u64,
    /// Base64
    pub data: String,
}

/// 一段产物最多多少字节
pub const ARTIFACT_CHUNK: usize = 512 << 10;

/// 生成 schema 用：把全部报文和结果类型放在一起。
#[derive(JsonSchema)]
#[allow(dead_code)]
pub struct Protocol {
    pub hello: Hello,
    pub hello_reply: HelloReply,
    pub finish: Finish,
    pub pair_info: PairInfo,
    pub paired: Paired,
    pub request: Request,
    pub response: Response,
    pub logs_args: LogsArgs,
    pub test_spec: TestSpec,
    pub run_args: RunArgs,
    pub artifact_args: ArtifactArgs,
    pub status_info: StatusInfo,
    pub device_info: DeviceInfo,
    pub app_info: AppInfo,
    pub renderer_info: RendererInfo,
    pub logs_info: LogsInfo,
    pub run_info: RunInfo,
    pub test_report: TestReport,
    pub artifact_chunk: ArtifactChunk,
}

/// 契约目录里 schema 文件的内容。
pub fn schema_json() -> String {
    let mut v = serde_json::to_value(schemars::schema_for!(Protocol)).expect("schema 总能序列化");
    v["title"] = "浮光远程调试协议".into();
    v["description"] = format!(
        "协议 {VERSION}。由 src/crates/shimmer-remote/src/proto.rs 的类型生成，不要手改；每个属性对应一种报文或一条命令的参数、结果"
    )
    .into();
    serde_json::to_string_pretty(&v).expect("schema 总能序列化") + "\n"
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn 命令表只有这些_级别如契约所写() {
        let table: Vec<_> = COMMANDS.iter().map(|c| (c.name, c.level)).collect();
        use Level::*;
        assert_eq!(
            table,
            [
                ("status", Observe),
                ("deviceInfo", Observe),
                ("appInfo", Observe),
                ("rendererInfo", Observe),
                ("logs", Observe),
                ("testStart", Test),
                ("testStatus", Test),
                ("testResult", Test),
                ("testArtifact", Test),
                ("testCancel", Test),
            ]
        );
    }

    #[test]
    fn 没登记的命令和超出级别的命令被拒绝() {
        for cmd in ["exec", "readFile", "install", "screenshot", "openPhoto", "", "Status", "status "] {
            assert_eq!(authorize(cmd, Value::Null, Level::Test).unwrap_err().code, ErrorCode::UnknownCommand, "{cmd}");
        }
        for c in COMMANDS.iter().filter(|c| c.level == Level::Test) {
            let e = authorize(c.name, json!({"run": "a"}), Level::Observe).unwrap_err();
            assert_eq!(e.code, ErrorCode::LevelDenied, "{}", c.name);
        }
    }

    #[test]
    fn 多余的参数和像路径的参数被拒绝() {
        let bad = [
            ("status", json!({"path": "x"})),
            ("logs", json!({"path": "../x"})),
            ("logs", json!({"lines": 0})),
            ("logs", json!({"lines": 100000})),
            ("logs", json!({"file": "C:/x"})),
            ("testStart", json!({"suite": "golden", "path": "x"})),
            ("testStart", json!({"suite": "shell"})),
            ("testStart", json!({"suite": "golden", "filter": "../../"})),
            ("testStart", json!({"suite": "golden", "filter": "C:\\x"})),
            ("testStart", json!({"suite": "drag", "repeats": 1000})),
            ("testStart", json!({"suite": "drag", "seconds": 0})),
            ("testStart", json!({"suite": "export", "megapixels": 5000})),
            ("testStart", json!({"suite": "export", "dir": "x"})),
            ("testResult", json!({"run": "../a"})),
            ("testResult", json!({})),
            ("testArtifact", json!({"run": "a", "name": "../../clients.json"})),
            ("testArtifact", json!({"run": "a", "name": "C:/x"})),
            ("testArtifact", json!({"run": "a", "name": "x\u{0}y"})),
            ("testArtifact", json!({"run": "a", "name": ""})),
        ];
        for (cmd, args) in bad {
            let e = authorize(cmd, args.clone(), Level::Test).unwrap_err();
            assert_eq!(e.code, ErrorCode::BadArgs, "{cmd} {args}");
        }
    }

    #[test]
    fn 合格的请求() {
        assert_eq!(authorize("status", Value::Null, Level::Observe).unwrap(), Call::Status);
        assert_eq!(authorize("status", json!({}), Level::Observe).unwrap(), Call::Status);
        assert_eq!(authorize("logs", Value::Null, Level::Observe).unwrap(), Call::Logs(LogsArgs { lines: 200 }));
        assert_eq!(
            authorize("testStart", json!({"suite": "golden"}), Level::Test).unwrap(),
            Call::TestStart(TestSpec::Golden { renderer: RendererChoice::Hardware, filter: None })
        );
    }

    #[test]
    fn 不认识的错误码按未知处理() {
        let e: RemoteError = serde_json::from_value(json!({"code": "brandNew", "message": "x"})).unwrap();
        assert_eq!(e.code, ErrorCode::Unknown);
    }
}
