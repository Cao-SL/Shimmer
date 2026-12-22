# BUILD-20261216-01 工程骨架——Review 报告

> 变更编号：`BUILD-20261216-01`<br>
> 对应计划：`docs/06-开发计划/20261216_BUILD-01_工程骨架_需求计划.md`<br>
> 代码基线：`2a2ea5c`<br>
> Review 轮次：R1<br>
> Review 日期：`2026-12-16`<br>
> 当前结论：部分通过

## 1. Review 范围

- 审查的提交（分支 `BUILD-20261216-01`，都只在本机，没有推送）：`3d2bba7`、`f2caf93`、`880e556`、`0849449`。同一分支上的 `0e4a32b`（本计划和路线文档）、`7f6732d`（N05～N09 的计划，属于别的 ChangeId）不在审查范围内。
- 审查的内容：`src\`（四个库包、应用外壳、界面工程）、`tests\`、`tools\dev\`、`.github\workflows\product.yml`、`docs\02-设计\ARCH-架构总览.md`、`THIRD-PARTY-NOTICES.md` 的「产品」一节。
- 审查方式：代码由 Opus 执行方实现；本报告由协调方（Fable）写。协调方做了：治理检查、敏感信息人工复查、读执行方留下的检查汇总、测试日志、测量结果和截图、自己启动一次应用、自己再跑一遍 `verify.ps1 quick`（结果见 5.2）。**没有逐行审查全部 1.1 万行代码**。
- 不包含：GitHub 上的自动构建和安装包（负责人 2026-12-16 指示「先不用github」，没有推送）；macOS 上的任何表现。

## 2. 实际改动

| 文件/组件 | 实际变化 | 与计划一致 |
|---|---|---|
| `src\Cargo.toml`、`src\crates\`（contract、core、io、platform） | 工作区和四个库包。contract、io 是空包；core 有测试图、预览缩小图、曝光（WGSL 和 CPU 各一套，没有硬件显卡时用 CPU）；platform 有预览显示接口、日志、路径、窗口 | 是 |
| `src\app\src-tauri\` | Tauri 2 应用外壳，标识符 `app.shimmer.desktop`，版本号取自工作区 | 是 |
| `src\app\ui\` | React + Vite 界面：测试图、曝光滑块、浅深色、中英文；设计 token 由 `tokens.json` 生成 CSS 变量、TypeScript 和 Rust 常量 | 是 |
| `tests\` | 跨包的预览管线集成测试 | 是 |
| `tools\dev\` | `verify.ps1` 三个档位和缓存、编译锁、颜色字面量检查、平台无关检查、依赖清单核对、联网检查程序、日志检查、拖动延迟测量、图标生成 | 是 |
| `src\deny.toml` | 许可证、来源、禁用包（含 HTTP 客户端类）的检查配置 | 是；漏洞库检查没有放进去，见 R1-02 |
| `.github\workflows\product.yml` | 两个平台的编译、测试、检查、安装包，夜间全量 | 文件已写；**没有在 GitHub 上运行过** |
| `docs\02-设计\ARCH-架构总览.md` | 新建，目录结构和分层规则 | 是 |
| `THIRD-PARTY-NOTICES.md` | 新增「产品」一节：直接依赖表和自动生成的清单（Rust 284 个，界面 33 个） | 是 |
| 应用图标 | 5 个图标文件；高分屏图标按 Tauri 默认名会被敏感信息扫描误判成邮箱，改名 `256x256.png` | 是（实现细节） |

## 3. 计划任务核对

| 计划任务 | 状态 | 证据 |
|---|---|---|
| 建分支，提交文档 | 完成 | `0e4a32b` |
| 工作区、四个库包和应用外壳；平台无关检查 | 完成 | `3d2bba7`；`check-platform-independence.ps1` 在 `verify` 里通过 |
| 编译锁、`verify.ps1` 三个档位和缓存 | 完成 | `f2caf93`、`880e556`；V4、V5 |
| 应用外壳和最小界面 | 完成 | `3d2bba7`、`f2caf93`；截图 |
| 预览显示接口；GPU 与 CPU 两条路 | 完成 | Windows 走 WebView2 共享内存，其他平台走通用通道；GPU 与 CPU 一致性测试在微软软件渲染器上跑过 |
| 设计 token 和颜色字面量检查 | 完成 | V6 |
| 日志 | 完成 | V9 |
| 自动构建工作流 | 文件完成，未运行 | 负责人指示先不用 GitHub |
| 许可证检查、依赖登记与自动核对、联网检查 | 完成 | V7、V8、V10 |
| 架构总览 | 完成 | `docs\02-设计\ARCH-架构总览.md` |
| 合入前验证 | 未完成 | V1、V2、V11 没有验证，不能申请合入 |
| 同号 Review | 完成 | 本文件 |

## 4. 验收标准核对

| 验收标准 | 结果 | 证据 |
|---|---|---|
| V1 GitHub 自动构建两个平台通过 | 未验证 | 没有推送；工作流文件没有运行过 |
| V2 自动构建产出两个安装包 | 未验证 | 同上 |
| V3 Windows 开发机：安装、启动、卸载；显示测试图；拖动曝光 | 部分通过 | 启动、显示、拖动：通过（执行方用真实鼠标把曝光拖到 +2.94，画面变亮，截图在 `.tmp\BUILD-20261216-01\run-launch1\`；协调方自己启动一次，窗口标题"浮光"，12 秒内没有退出）。安装包的安装和卸载：未验证（本机没有打安装包）。延迟只记录，见 5.5 |
| V4 `verify.ps1` 三个档位和缓存 | 通过 | `full` 11 项通过，125 秒；随后两次 `quick` 全部命中缓存；`ci` 通过，79.7 秒。汇总在 `.tmp\BUILD-20261216-01\verify\` |
| V5 编译锁 | 通过 | 持锁期间另起一个编译，排队 856 秒后才开始。之后 N05～N08 四个执行方实际都在用这把锁 |
| V6 颜色字面量被拦 | 通过 | 临时写 `#ff0000`，检查报 `src\App.tsx:90`；还原后通过 |
| V7 GPL 依赖被拦 | 通过，做法与计划有出入 | 计划写"只在测试分支上"；实际没有建分支，在工作目录里临时加了一个许可证为 GPL-3.0-only 的本地包，cargo-deny 和依赖清单核对都报失败，随后还原。目的达到，见 R1-03 |
| V8 运行 10 分钟网络连接为零 | 通过，有限制 | 两次各 600 秒、约 1.8 万次采样，应用和 WebView2 的连接都是 0 项。限制见 R1-04 |
| V9 日志 | 通过 | 三次运行的日志检查通过（5 行，最大 709 字节）；往副本里加入密钥样式字符串和像素数字后检查报出 3 处；轮换和 1 MiB 上限有单元测试 |
| V10 依赖登记与实际一致 | 通过 | 核对通过；删掉清单一行后核对失败 |
| V11 macOS 自动构建能编译并出包 | 未验证 | 没有推送；**macOS 未验证** |

## 5. 验证结果

### 5.0 脚本证据

<!-- 证据开始：由 New-Change.ps1 -EvidenceFor 生成，不要手改 -->
生成：2026-12-16 14:00，`New-Change.ps1 -EvidenceFor BUILD-20261216-01`；比较范围：`2a2ea5c` → 当前工作区（含未跟踪文件）

| 检查 | 结果 | 说明 |
|---|---|---|
| 改动文件 | 94 个 | 新增 87、修改 7；已跟踪文件 +14999 / -92 行 |
| 索引 | 通过 | 17 行；22 份讨论稿、计划、任务单和 Review |
| Markdown 相对链接 | 通过 | 54 个文件，47 个相对链接 |
| AGENTS.md 大小 | 通过 | 9717 / 10240 字节 |
| git diff --check | 通过 | 2a2ea5c → 工作区（含未跟踪文件） |
| 敏感信息扫描 | 通过 | 2a2ea5c → 工作区（含未跟踪文件）；88 个文件、15169 行新增内容；内置规则 12 条，本地词表 0 项、本地规则 2 条 |
| 自动化测试 | 不适用 | 统一验证入口在工程骨架（M0）建立前还没有产品测试；治理脚本自身的测试见 `tools/governance/tests/` |

警告：

- 同时处于「开发中」的复杂任务有 7 个，超过 3 个（流程规范第 9 节）

改动文件：

| 状态 | 文件 |
|---|---|
| 新增 | `.github/workflows/product.yml` |
| 修改 | `docs/00-当前状态与交接.md` |
| 修改 | `docs/00-开发变更索引.md` |
| 修改 | `docs/00-总览与路线图.md` |
| 修改 | `docs/01-需求/产品需求总纲.md` |
| 新增 | `docs/02-设计/ARCH-架构总览.md` |
| 修改 | `docs/02-设计/README.md` |
| 修改 | `docs/05-开发记忆/2026-12.md` |
| 新增 | `docs/06-开发计划/20261216_AGENT-01_大模型接入与图像理解方案_方案讨论.md` |
| 新增 | `docs/06-开发计划/20261216_ARCH-04_首个正式版总体开发计划_方案讨论.md` |
| 新增 | `docs/06-开发计划/20261216_BUILD-01_工程骨架_需求计划.md` |
| 新增 | `docs/06-开发计划/20261216_CORE-01_契约v1与通用操作接口_需求计划.md` |
| 新增 | `docs/06-开发计划/20261216_CORE-02_图像内核v1_需求计划.md` |
| 新增 | `docs/06-开发计划/20261216_IO-02_项目包与文件访问_需求计划.md` |
| 新增 | `docs/06-开发计划/20261216_IO-03_导出_需求计划.md` |
| 新增 | `docs/06-开发计划/20261216_UI-01_界面设计方向与设计系统_方案讨论.md` |
| 新增 | `docs/06-开发计划/20261216_UI-02_主界面v1_需求计划.md` |
| 新增 | `docs/07-Review报告/20261216_BUILD-01_工程骨架_Review报告.md` |
| 新增 | `prototypes/ui-mock/index.html` |
| 新增 | `prototypes/ui-mock/README.md` |
| 新增 | `rustfmt.toml` |
| 新增 | `src/app/src-tauri/.gitignore` |
| 新增 | `src/app/src-tauri/build.rs` |
| 新增 | `src/app/src-tauri/Cargo.toml` |
| 新增 | `src/app/src-tauri/icons/128x128.png` |
| 新增 | `src/app/src-tauri/icons/256x256.png` |
| 新增 | `src/app/src-tauri/icons/32x32.png` |
| 新增 | `src/app/src-tauri/icons/icon.icns` |
| 新增 | `src/app/src-tauri/icons/icon.ico` |
| 新增 | `src/app/src-tauri/src/engine.rs` |
| 新增 | `src/app/src-tauri/src/main.rs` |
| 新增 | `src/app/src-tauri/src/tokens.rs` |
| 新增 | `src/app/src-tauri/tauri.conf.json` |
| 新增 | `src/app/ui/index.html` |
| 新增 | `src/app/ui/locales/en.json` |
| 新增 | `src/app/ui/locales/zh-CN.json` |
| 新增 | `src/app/ui/package.json` |
| 新增 | `src/app/ui/pnpm-lock.yaml` |
| 新增 | `src/app/ui/src/App.tsx` |
| 新增 | `src/app/ui/src/bench.ts` |
| 新增 | `src/app/ui/src/i18n.ts` |
| 新增 | `src/app/ui/src/locale.ts` |
| 新增 | `src/app/ui/src/main.tsx` |
| 新增 | `src/app/ui/src/preview.ts` |
| 新增 | `src/app/ui/src/styles.css` |
| 新增 | `src/app/ui/tests/i18n.test.mjs` |
| 新增 | `src/app/ui/tokens/build-tokens.mjs` |
| 新增 | `src/app/ui/tokens/tokens.css` |
| 新增 | `src/app/ui/tokens/tokens.json` |
| 新增 | `src/app/ui/tokens/tokens.ts` |
| 新增 | `src/app/ui/tsconfig.json` |
| 新增 | `src/app/ui/vite.config.ts` |
| 新增 | `src/Cargo.lock` |
| 新增 | `src/Cargo.toml` |
| 新增 | `src/crates/shimmer-contract/Cargo.toml` |
| 新增 | `src/crates/shimmer-contract/src/lib.rs` |
| 新增 | `src/crates/shimmer-core/Cargo.toml` |
| 新增 | `src/crates/shimmer-core/src/auto.rs` |
| 新增 | `src/crates/shimmer-core/src/cpu.rs` |
| 新增 | `src/crates/shimmer-core/src/gpu.rs` |
| 新增 | `src/crates/shimmer-core/src/image.rs` |
| 新增 | `src/crates/shimmer-core/src/lib.rs` |
| 新增 | `src/crates/shimmer-core/src/params.rs` |
| 新增 | `src/crates/shimmer-core/src/proxy.rs` |
| 新增 | `src/crates/shimmer-core/src/shader.wgsl` |
| 新增 | `src/crates/shimmer-core/src/test_image.rs` |
| 新增 | `src/crates/shimmer-io/Cargo.toml` |
| 新增 | `src/crates/shimmer-io/src/lib.rs` |
| 新增 | `src/crates/shimmer-platform/Cargo.toml` |
| 新增 | `src/crates/shimmer-platform/src/lib.rs` |
| 新增 | `src/crates/shimmer-platform/src/logging.rs` |
| 新增 | `src/crates/shimmer-platform/src/paths.rs` |
| 新增 | `src/crates/shimmer-platform/src/preview.rs` |
| 新增 | `src/crates/shimmer-platform/src/webview2.rs` |
| 新增 | `src/crates/shimmer-platform/src/window.rs` |
| 新增 | `src/deny.toml` |
| 新增 | `tests/Cargo.toml` |
| 新增 | `tests/lib.rs` |
| 新增 | `tests/preview_pipeline.rs` |
| 修改 | `THIRD-PARTY-NOTICES.md` |
| 新增 | `tokens.json` |
| 新增 | `tools/dev/build-lock.ps1` |
| 新增 | `tools/dev/check-color-literals.ps1` |
| 新增 | `tools/dev/check-log.ps1` |
| 新增 | `tools/dev/check-platform-independence.ps1` |
| 新增 | `tools/dev/deps-inventory.mjs` |
| 新增 | `tools/dev/make-icon.mjs` |
| 新增 | `tools/dev/measure-drag.ps1` |
| 新增 | `tools/dev/net-check.ps1` |
| 新增 | `tools/dev/net-check/Cargo.toml` |
| 新增 | `tools/dev/net-check/lib.rs` |
| 新增 | `tools/dev/net-check/main.rs` |
| 新增 | `tools/dev/verify.ps1` |
| 新增 | `tools/dev/with-build-lock.ps1` |
<!-- 证据结束 -->

### 5.1 构建

- 构建（Windows）：开发机上通过。首次完整编译开发版 964 秒，系统内存峰值 6.74 GB（共 8 GB）；发布版 519 秒，峰值 7.28 GB；改一个文件后重编发布版外壳 124 秒。发布版 `shimmer.exe` 约 12.9 MB。
- 构建（macOS）：未验证。
- 警告：`cargo clippy -- -D warnings` 通过（clippy 1.100 新规则报的 7 处已改，行为不变）。

### 5.2 自动化测试

| 测试集 / 档 | 结果 | 选择依据 / 备注 |
|---|---|---|
| `verify.ps1 full`（执行方，13:46） | 通过 | 11 项：界面依赖、token、颜色字面量、界面类型检查和测试、界面构建、平台无关、依赖清单、格式、cargo-deny、clippy、Rust 测试 |
| Rust 测试 | 42 个通过，1 个忽略 | 外壳 5、内核 22、联网检查程序 5（另有 1 个忽略）、平台层 9、集成测试 1；contract、io 是空包 |
| 界面测试 | 6 个通过 | 文字资源等 |
| `verify.ps1 ci`（执行方，13:52） | 通过 | 79.7 秒 |
| `verify.ps1 full`（协调方复核，19:55） | 通过 | 协调方在提交 `d320f1c` 上独立跑的一遍，11 项全部通过，209 秒；日志在 `.tmp\BUILD-20261216-01\verify\20261216-195540-full` |

### 5.3 金样

不适用（还没有图像算法）。

### 5.4 AI 评测

不适用（没有 AI 功能）。

### 5.5 实机与人工

- Windows 实机（开发机，无独显）：发布版能启动，显示 7056×4704 的测试图，拖动曝光画面变亮；`--lang en` 显示英文。拖动延迟（只记录，不设门槛；CPU 渲染，脚本发 6000 个事件）：输入到画面更新中位 49.3 毫秒、95 分位 98.6、最大 2298.1；松手到清晰图中位 90.8 毫秒；每帧渲染中位 19.9 毫秒；网页刷新只有 29.2 Hz。深色外观只在浏览器里模拟核对了配色，**窗口实机的深色未验证**。安装包安装和卸载未验证。
- Windows 实机（GPU 设备，Win11 + RTX 5070）：待实测。
- macOS 实机：未验证。
- 人工视觉确认：未验证（负责人还没有看过）。
- AI 体验试用：执行方用真实鼠标拖过滑块；协调方看了截图，只启动没有操作。

## 6. 横切影响检查

| 项 | 结果 | 说明 |
|---|---|---|
| 工程文件的保存和读取 | 不涉及 | N05、N07 |
| 撤销重做 | 不涉及 | N05 |
| 旧工程兼容 | 不涉及 | 还没有工程文件 |
| AI 工具是否需要同步 | 不涉及 | 没有建 AI 的包，内核里没有 AI 专用代码 |
| 金样 | 不涉及 | N06 建立 |
| 两个平台 | 有影响 | 平台差异收在 `shimmer-platform` 和外壳；macOS 的通道代码写了但从来没有编译运行过 |
| 隐私 | 已检查 | 应用不联网（V8）；`deny.toml` 禁用 HTTP 客户端类的包；日志不记像素和密钥（V9） |

## 7. Review 发现

| 编号 | 级别 | 问题 | 处理 |
|---|---|---|---|
| R1-01 | P1 | V1、V2、V11 和 V3 的安装包部分没有验证；工作流文件从来没有运行过，里面有错也不会知道 | 2026-12-22 部分关闭（见第 13 节补记）：V1、V2、V11 已在 GitHub 上验证通过，剩 V3 的安装包安装和卸载。原处理意见：恢复使用 GitHub 时推送并修到通过。在那之前不能申请合入 `main` |
| R1-02 | P2 | 依赖的已知漏洞检查（cargo-deny 的 advisories）没有做，因为要从 GitHub 下载漏洞数据库 | 待修复：恢复使用 GitHub 时放进 `ci` 档；是否允许本机下载这个数据库由负责人定 |
| R1-03 | P3 | V7 没有按计划"在测试分支上"做，而是在工作目录里临时加包再还原 | 接受：不产生提交，更干净；`Cargo.lock` 已核对与提交一致 |
| R1-04 | P3 | 联网检查是定时采样，两次采样之间建立又关闭的连接会漏掉；系统代发的域名查询和系统服务的流量不算在应用名下；第二次检查里的合成拖动没有跑完 | 接受并写明限制；真正的抓包级检查留到发布前（N24） |
| R1-05 | P3 | 窗口实机的深色外观没有看过 | 待实测：负责人试用时顺带看，或 N08 做界面时一并核对 |
| R1-06 | P3 | 第一次安装界面依赖时 pnpm 往 C 盘的默认缓存目录写了约 17.7 MB；之后 `verify.ps1` 已把缓存目录改到 `.tmp` | 待清理：N08 用完 pnpm 后由协调方清掉 |
| R1-07 | P3 | `.tmp\BUILD-20261216-01\target\release\shimmer.exe` 现在是带测量功能的那一版（12:43 编译），不是最后一个提交编出来的普通发布版；协调方启动核对的就是这一版 | 接受：两版只差测量开关；最后一个提交的发布版没有重新编译运行，如实记录 |
| R1-08 | P3 | NSIS 安装包怎样处理 WebView2（是否带下载引导程序）还没有定；带引导程序意味着安装时联网 | 另行决定：第一次真正打安装包前问负责人 |
| R1-09 | P3 | MPL-2.0 的组件（cssparser、selectors 等）发布时要公开所用版本的源码 | 已有规则（ADR-0007 第 8 条）；发布前（N24）逐个确认 |

## 8. 与计划的偏差

1. **没有推送，没有用 GitHub**：负责人 2026-12-16 指示「可以直接开始开发流程吗？先不用github」。验收标准本身没有改，只是 V1、V2、V11 没有验证，所以没有走变更单；状态保持"开发中"。
2. V7 的做法（R1-03）。
3. 计划写"同一时间只跑一个编译"靠约定；实际做成了全机共用的互斥量，之后的需求都依赖它。属于实现细节。

## 9. 提交边界

- 本 ChangeId 的文件：四个提交共 78 个文件左右，都在第 2 节列出的目录里。
- 保留的无关改动：`7f6732d` 是 N05～N09 的计划（别的 ChangeId），在同一分支上，是为了让各需求的分支从带计划的提交起步。
- 未暂存/未提交的内容：写本报告时，`docs\00-当前状态与交接.md`、本报告、`THIRD-PARTY-NOTICES.md` 和 `docs\02-设计\README.md` 的两处说明修正还没有提交；仓库根目录有一个 0 字节的 `tokens.json`（13:32 出现，不是本需求的文件，来源待查，没有动）。
- 敏感信息检查：`Test-Governance.ps1 -Base 0e4a32b` 和 `-Base f2caf93` 都通过。人工复查四个提交的差异：带用户名的路径、内网网段、用户名、邮箱、密钥样式、大模型网关的环境变量名、私人照片的扩展名，全部 0 命中。二进制文件只有 5 个程序生成的应用图标，没有照片，没有 EXIF。提交说明里没有敏感信息。

## 10. 文档同步

- [x] 计划文件头状态，并用 `-Sync` 同步索引（保持"开发中"）；
- [x] 当前需求/设计：`docs\02-设计\ARCH-架构总览.md`；`docs\02-设计\README.md` 的"目前为空"已改；
- [x] 契约：不涉及；
- [x] ADR：不涉及；
- [ ] 开发记忆：执行方已写入 `docs\05-开发记忆\2026-12.md`；本报告第 11 节的坑由协调方补记；
- [ ] 当前状态页（含待实测清单）：随本报告更新。

## 11. 剩余风险、待实测和未验证边界

- 待实测：RTX 5070 设备上的启动、GPU 渲染和拖动延迟；窗口实机的深色外观；负责人的目视确认。
- 未验证：GitHub 自动构建（两个平台）；Windows 安装包的安装和卸载；macOS 上的一切（编译、启动、显示、拖动、通用预览通道）；依赖的已知漏洞。
- 风险：
  - macOS 的代码从来没有被编译过，第一次在 GitHub 上构建时很可能要修一轮；后面 N05～N09 继续往上加代码，这个风险会越积越多。
  - 所有工作只在这台开发机上，没有远端备份。
  - 开发机上完整编译一次要十几分钟、内存峰值超过 7 GB；多个执行方并行时编译排队是主要的等待来源。
  - 值得记的坑：Windows PowerShell 5.1 往外部程序的标准输入写数据会带 BOM；脚本用 `param()` 接参数时，`-D` 这类参数会被 PowerShell 吃掉；从 Git Bash 调 `powershell -File` 要加执行策略参数；cargo-deny 0.22 的 `--config` 要写在 `check` 前面；敏感信息扫描会把带 `@2x` 的文件名当成邮箱。

## 12. R1 结论

**部分通过。** 本机能验证的 V4～V10 和 V3 的启动、显示、拖动部分通过；V1、V2、V11 和安装包没有验证。骨架可以作为 N05～N09 的开发基础（已经在用）；**不能申请合入 `main`**，要等恢复使用 GitHub、两个平台的自动构建通过之后再复审。

## 13. 后续记录

R1 未通过时在本文件追加复审，不新建"二次 Review"文件；合入后的实测结果也追加在这里。

### 复核补记 2026-12-16

- 写 R1 时协调方另起的一遍 `verify.ps1 quick` 一直在排队等编译锁，会话结束时被中断，没有结果。
- 当晚 19:55 在提交 `d320f1c` 上改跑 `verify.ps1 -Mode full`：11 项全部通过（界面依赖、token、颜色字面量、界面检查、界面构建、平台无关、依赖清单、格式、cargo-deny、clippy 72 秒、Rust 测试 98 秒），共 209 秒。
- 结论不变：部分通过，不申请合入。
### 复核补记 2026-12-22（GitHub 自动构建）

负责人 2026-12-22 指示「现在查并修」。以下是协调方（Fable）自己做的，改动很小（两个脚本里一个变量改名、一个新的辅助脚本、工作流三步的调用方式），没有派执行方。

- **第一次运行就暴露的错**（R1-01 预言的那种）：`verify.ps1`、`build-lock.ps1` 给 `$isWindows` 赋值，PowerShell 7 里它是只读的内置变量，脚本一启动就报错。本机是 Windows PowerShell 5.1，测不出来。修复提交 `4aeb501`。
- **V1 通过**：运行 50997792854（提交 `4aeb501`），许可证检查、构建（Windows）、构建（macOS）都成功。macOS 上不跑联网检查（工作流如此）。
- **V2 通过**：产出 `Shimmer-Windows-unsigned`（3.1 MB）、`Shimmer-macOS-unsigned`（5.1 MB）。没有下载，没有试装。
- **V11 通过**：macOS 上编译、自动测试、出包通过。**Mac 上的启动、显示、拖动未验证。**
- **V3 的安装包部分仍未验证**：Windows 安装包没有在开发机上安装、启动、卸载过。
- 本机：`verify.ps1 -Mode full` 通过（11 项）；`run.ps1` 三种情况手工试过；治理检查通过。
- 新增的做法：构建失败的原因发成公开注解，`read-annotations.mjs` 匿名可读。局限：注解只有报错行和日志最后约 90 行，测试进程崩溃时看不出崩在哪个测试。
- 其他分支的结果不属于本需求，记在当前状态页：三个分支通过；`CORE-20261216-02`、`CORE-20261217-01` 有 macOS 金样的编辑文档比对问题和一次 Windows 测试崩溃。

| 验证 | 结果 |
|---|---|
| 自动化结果 | 本机全量通过；GitHub 两个平台通过 |
| 金样图像对比 | 不适用（本需求没有金样；GPU 与 CPU 一致性测试随自动化测试跑） |
| AI 评测 | 不适用 |
| Windows 实机 | 本次没有新做；安装包安装和卸载未验证 |
| macOS 实机 | 未验证 |
| 人工视觉验收 | 未验证 |

**结论不变：部分通过。** 离"通过"只差 V3 的安装包安装和卸载；补上之后复审，再申请合入 `main`。
