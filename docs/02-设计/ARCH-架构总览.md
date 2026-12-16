# ARCH 架构总览

浮光的代码怎么分层、放在哪里。技术栈的取舍见 ADR-0007；本文件只写当前有效的结构和规则，结构变了就改这里。

- 建立：`BUILD-20261216-01`（工程骨架），本版只有"目录结构与分层规则"一节。
- 其余各节（编辑栈与渲染管线、工程文件、AI 指令层、预览显示的最终方案等）由对应需求建立。

## 1. 目录结构与分层规则

### 1.1 目录

```text
src\                              Rust 工作区根（Cargo.toml、Cargo.lock、deny.toml）
├── crates\
│   ├── shimmer-contract\         契约的唯一模型模块：编辑操作、AI 工具、工程文件格式的类型，
│   │                             操作登记表和通用调用接口（N05 起）
│   ├── shimmer-core\             图像内核：渲染器（GPU 与 CPU 两条路）、预览缩小图、测试图
│   ├── shimmer-io\               文件访问与项目包（N07 起）
│   └── shimmer-platform\         平台适配层：窗口与 WebView2 设置、预览显示通道、数据目录、日志
└── app\
    ├── src-tauri\                应用外壳（Tauri 2）：命令行参数、渲染线程、界面调用的命令、打包配置、图标
    └── ui\                       界面（TypeScript + React + Vite）
        ├── src\                  界面代码
        ├── tokens\               设计 token：tokens.json 是唯一来源，生成 tokens.css、tokens.ts 和外壳用的 tokens.rs
        ├── locales\              界面文字（zh-CN、en，键必须相同）
        └── tests\                界面的单元测试（node --test）
tests\                            跨包的集成测试（Rust 包 shimmer-tests）
tools\dev\                        开发工具：verify.ps1（统一验证入口）、编译锁、各项检查、联网检查程序
.github\workflows\product.yml     产品的自动构建
```

工作区成员都在 `src\Cargo.toml` 的 `members` 里登记；`tests\` 和 `tools\dev\net-check\` 不在 `src\` 下，用 `package.workspace` 指回工作区。

### 1.2 依赖方向

```text
app/ui  ──(命令和预览通道)──▶  app/src-tauri
                                  │
                 ┌────────────────┼────────────────┐
                 ▼                ▼                ▼
          shimmer-platform   shimmer-core    （以后）shimmer-io
                                  │                │
                                  └──▶ shimmer-contract ◀──┘
```

- 只能从上往下依赖，不能反过来：`shimmer-core`、`shimmer-io` 不得依赖 `shimmer-platform` 或应用外壳；`shimmer-contract` 不依赖本仓库的其他包。
- 界面只通过外壳的命令和预览显示通道与内核交流，不直接碰文件和图像数据。

### 1.3 平台无关（铁律 5）

- `shimmer-core`、`shimmer-contract`、`shimmer-io` 两个平台编译同一份源码：不得出现按平台区分的条件编译（`cfg(windows)`、`target_os` 等），不得有按平台区分的依赖，不得直接依赖平台专用的包。由 `tools\dev\check-platform-independence.ps1` 检查。
- 平台差异只放在 `shimmer-platform` 和 `app\src-tauri`。第三方库内部怎么区分平台不在此限。

### 1.4 AI 不另开通道

- 内核和骨架里没有 AI 专用代码。AI 以后通过 `shimmer-contract` 里的通用接口调用内核，与界面、测试用的是同一套（`ARCH-20261216-04` 第 10 节）。大模型接入的包在 N13 建立。

### 1.5 预览显示通道

- 接口在 `shimmer-platform` 的 `preview` 模块（`PreviewPresenter`），界面对应 `app\ui\src\preview.ts`。内核和界面只认这个接口。
- 现在两种实现：Windows 走 WebView2 共享内存；其他平台走通用通道（Tauri 二进制通道，已知更慢），macOS 先用它。以后换成"内核直接画原生窗口"时新增一种实现，不改内核和界面。
- 流控：同时在路上的帧最多两个；只保留最新一个请求，旧的丢弃；网页画完一帧后确认，确认前不再写那块内存。

### 1.6 渲染器

- 同一套 WGSL 着色器在 GPU 上运行，另有逐像素一致的 CPU 版本。默认有硬件显卡用显卡，否则用 CPU；GPU 出错先重建一次，再出错就改用 CPU，不退出（R-007）。
- 微软的软件渲染器（WARP）上传数据太慢，只在测试里用来核对 GPU 与 CPU 的结果一致。

### 1.7 设计 token

- 颜色、字号、间距、圆角、动效只从 `app\ui\tokens\tokens.json` 取，分基础、语义（分浅色和深色）、组件三层，另有紧凑密度和减少动效的覆盖值。业务代码用 CSS 变量（`var(--color-accent)`）或 `tokens.ts` 的 `cssVar()`。
- 改 token 后运行 `pnpm tokens`；生成结果与源文件不一致、界面代码里出现颜色字面量，验证都会失败。

### 1.8 版本号、标识符和数据位置

- 应用版本只写在 `src\Cargo.toml` 的 `workspace.package.version`；`tauri.conf.json` 不写版本。
- 应用标识符 `app.shimmer.desktop`（首个对外测试版之前定死，改了会让用户数据目录变化）。
- 程序自己的数据（日志、WebView2 数据）在系统给应用的本地数据目录下；测试和检查时用 `--data-dir` 指到临时目录。

### 1.9 验证入口

- `tools\dev\verify.ps1 -Mode quick|full|ci`，本地和自动构建跑同一份脚本；本地运行持有编译锁，同一时间只跑一个编译。检查项和缓存规则见脚本开头的说明。
