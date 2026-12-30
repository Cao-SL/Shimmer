# 第三方组件与模型许可登记

引入任何第三方库、模型权重、数据集或测试样张之前，先按 ADR-0005 第 5 条核查许可证，并在这里登记。没有登记、没有核查的不得合入。

浮光以"PolyForm Strict 1.0.0 加浮光成果许可"发布：软件只有作者可以出售，用户可以用浮光商业修图并出售成果。所以第三方组件必须同时满足：**允许作者出售包含该组件的浮光**；**允许最终用户商业使用**；模型**不得限制用户使用和出售生成的结果**。具体规则：

- GPL、AGPL 不得进入产品；LGPL 只能动态链接，并允许用户替换该库；
- MPL-2.0、CDDL-1.0 可以使用，但每个发布版都要公开所用版本的该组件源码（没改过也要），并说明获取方式（ADR-0007 第 8 条）；
- 仅限非商用（如 CC BY-NC）、仅限研究用途、禁止再分发或禁止商业再分发的，一律不进产品；
- 模型要同时核查权重和训练数据的许可，以及对生成结果的限制；
- 测试样张和评测数据的授权必须允许放进公开仓库；
- 库还要查会不会自己联网（遥测、崩溃上报、运行时下载）；能关的必须关，关不掉的写进隐私说明（ADR-0007 第 6 条）。

浮光成果许可的 "Your Outputs" 一节指向本表：用户通过下表"生成结果的使用限制"一列了解第三方组件对成果的限制。按上面的规则，进入产品的组件这一列都应为"无"。

| 名称 | 类型（库 / 模型 / 数据集 / 样张） | 版本 | 许可证 | 能否随浮光出售 | 是否允许用户商用 | 生成结果的使用限制 | 是否 GPL 类 | 链接方式或可替换性 | 是否自己联网及处理 | 用途 | 引入 ChangeId | 核查依据 |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| LibRaw | 库（C++，静态链接进解码子进程） | 0.23.0-Snapshot202611（提交 81b02b2d1a20fccdf6cc957fe4a689671be37554） | 按 CDDL-1.0 使用（LibRaw 为 LGPL-2.1 / CDDL-1.0 双许可） | 能 | 是 | 无 | 否（选 CDDL 一支，不按 LGPL 使用） | 静态链接；源码不入库，构建时由 `tools\dev\fetch-libraw.ps1` 取固定提交。**每个发布版都要公开所用版本的 LibRaw 源码并说明获取方式**（ADR-0007 第 8 条） | 不联网 | 解码 RAW | CORE-20261216-02 | ADR-0007；源码根目录的 `LICENSE.CDDL`、`COPYRIGHT` |
| Little CMS 2 | 库（C，经 `lcms2-sys` 静态链接） | 2.20（`lcms2-sys` 4.2.0 内置，只含核心，不含 GPL 的插件） | MIT | 能 | 是 | 无 | 否 | 静态链接 | 不联网 | 色彩空间转换 | CORE-20261216-02 | ADR-0007；`lcms2-sys` 包内的许可证文件 |
| Microsoft OpenMP 运行库 `vcomp140.dll` | 动态链接库（Windows 系统运行库，随 VC++ 运行库分发） | 随 VC++ 2015–2022 运行库 | Microsoft Visual C++ 可再发行组件许可 | 能（按微软允许的方式随安装包分发运行库） | 是 | 无 | 否 | 动态链接，用户可更新运行库 | 不联网 | LibRaw 多线程解码 | CORE-20261216-02 | 打包前按微软运行库再发行条款再核对一次（N24） |
| raw.pixls.us 样张 12 张 | 测试样张（不入库，只入清单） | 见 `testdata\samples\manifest.json` | CC0-1.0 | 不随产品分发 | 是 | 无 | 否 | 只在测试时从本机目录读取 | — | 金样和解码测试 | ARCH-20261216-03 / CORE-20261216-02 | 清单里每张的来源地址和许可证；入库的只有长边 1024 的参考输出 |
| libwebp | 库（C，经 `libwebp-sys` 静态链接，含 SharpYUV） | 1.6.0（`libwebp-sys` 0.14.5 内置源码） | BSD-3-Clause，另附专利授权 | 能 | 是 | 无 | 否 | 静态链接 | 不联网；构建时只编译包内源码，不下载、不找系统里的库 | 导出 WebP | IO-20261216-03 | `libwebp-sys` 包内 `vendor/COPYING`、`vendor/PATENTS`（永久、免费、允许出售；对方若以专利起诉这份实现，授权终止）；取舍见 `docs\02-设计\IO-导出.md` 第 5 节 |
| NUS 8 相机数据集（索尼 SLT-A57 部分，55 张带 24 色卡的 RAW 和色卡坐标） | 测试样张（**不入库，仅本机使用**） | 2015 年页面上的版本；本机校验值在 `.tmp\CORE-20261217-01\nus\sha256.txt` | **下载页没有任何许可或用途说明** | 不随产品分发 | 不适用（不分发） | 无 | 否 | 只在本机的色差测试里读取（`SHIMMER_CHART_DIR`）；RAW、坐标和由它们生成的图片都不进仓库、不再分发 | — | 量 RAW 颜色还原的色差，仓库里只留色差数字 | CORE-20261217-01 | ADR-0005 第 5 条"不允许放进公开仓库的只能在本机使用"；负责人 2026-12-18 同意下载并只在本机使用（`CORE-20261217-01` 讨论稿 2.1、第 10 节） |
| 24 色卡（ColorChecker Classic）标准色值，2014 年 11 月前生产的版本，CIE L\*a\*b\*（D50） | 参考数据（**不入库，仅本机使用**） | X-Rite 2016 年公布的 "New color specifications for ColorChecker SG and Classic Charts"，与 GretagMacbeth 2005 年数值一致 | X-Rite 对数值本身没有查到单独的许可声明；收录它的 colour-science 库模块标注 BSD-3-Clause | 不随产品分发 | 不适用（不分发） | 无 | 否 | 只放在本机色卡目录的清单里，测试时读取；仓库里的合成色卡自检用测试自己定的颜色，不依赖这份数据 | — | 色差测试的比较基准 | CORE-20261217-01 | 2026-12-18 协调方核对 colour-science v0.4.5 源码页的数值、来源注释和许可标注；来源说明在本机 `.tmp\CORE-20261217-01\nus\colorchecker-lab-d50.source.txt`。以后要把数值放进仓库，须先确认 X-Rite 的条款 |

程序库登记在下面的「产品」一节。

## 产品

浮光产品代码（`src\`、`tests\`、`tools\dev\`）用到的第三方组件，`BUILD-20261216-01` 建立。上面的总表登记需要逐项说明的组件（模型、数据集、样张、动态链接库等）；这里登记程序库。

- 核查规则同上（ADR-0005 第 5 条）。允许的许可证：Apache-2.0、BSD-2-Clause、BSD-3-Clause、ISC、MIT、MPL-2.0、Unicode-3.0、Zlib；只在开发和构建时使用、不进安装包的工具另外允许 0BSD、BlueOak-1.0.0、CC0-1.0、CC-BY-4.0、Python-2.0。
- 自动把关：`tools\dev\deps-inventory.mjs`（两种语言的全部依赖，许可证和清单是否一致）和 `cargo-deny`（`src\deny.toml`，Rust 依赖的许可证、来源和禁用的包），由 `tools\dev\verify.ps1` 和自动构建运行。下面的自动清单由脚本生成，不要手改；新增或升级依赖后运行 `node tools/dev/deps-inventory.mjs --write`，再在直接依赖表里补上用途和联网情况。
- MPL-2.0 的组件在发布时要公开所用版本的源码（ADR-0007 第 8 条）；自动清单里许可证列含 MPL-2.0 的都算，发布前逐个确认它是否进了安装包。

### 直接依赖

| 名称 | 用在哪里 | 用途 | 是否自己联网及处理 |
|---|---|---|---|
| `tauri` | 应用外壳、平台层 | 桌面窗口、网页界面与 Rust 之间的调用 | 自身不联网；不启用更新、HTTP 等插件。网页运行环境见下两行 |
| `tauri-build` | 应用外壳（编译时） | 生成外壳的编译配置、把界面打进可执行文件 | 不联网 |
| `wgpu` | 内核 | GPU 渲染（Windows 用 Direct3D 12，macOS 用 Metal） | 不联网 |
| `pollster` | 内核 | 等待 GPU 的异步结果 | 不联网 |
| `bytemuck` | 内核；解码（主进程一侧） | 把参数按字节传给 GPU；解码缓存按字节读写像素 | 不联网 |
| `serde`、`serde_json` | 各包 | 参数、命令和结果的序列化 | 不联网 |
| `schemars` | 契约模块（`shimmer-contract`，`CORE-20261216-01` 引入） | 由 Rust 类型生成契约的 JSON Schema（再由此生成 TypeScript 类型） | 不联网 |
| `anyhow` | 各包 | 错误信息 | 不联网 |
| `log` | 各包 | 日志接口（日志写到本机文件，不上传） | 不联网 |
| `twox-hash` | 文件访问层 | 照片指纹和缩略图缓存的键（XXH3）；只开 `std`、`xxhash3_64`、`xxhash3_128`，不带默认的随机数依赖 | 不联网 |
| `tauri-plugin-dialog` | 应用外壳（`IO-20261216-02` 变更单 1 引入；`CORE-20261216-02` 的"打开照片"也用） | 系统的"选择文件夹 / 选择照片"对话框（Windows 系统文件对话框，macOS NSOpenPanel）；只在 Rust 里调用，没有给网页开权限（不加 capabilities），不初始化 `tauri-plugin-fs`。连带 `rfd`（MIT）、`tauri-plugin-fs`、`tauri-plugin`（MIT OR Apache-2.0） | 不联网 |
| `webview2-com` | 平台层（Windows） | 创建 WebView2 环境、共享内存预览通道 | 不联网 |
| `windows` | 平台层（Windows） | Windows 系统接口 | 不联网 |
| `windows-version` | 平台层（Windows） | 读系统版本写进日志 | 不联网 |
| `windows-sys` | 联网检查程序（Windows，只在开发和自动构建里用）；解码（Windows） | 读系统的连接表；解码子进程的 Job Object、共享内存、进程内存统计 | 不联网（只读本机连接表） |
| `lcms2` | 内核、解码子进程 | Little CMS 2 的 Rust 接口：输入和输出的色彩空间转换 | 不联网 |
| `zune-jpeg`、`zune-core` | 解码子进程；导出模块的测试 | 解 JPEG；读回导出的 JPEG 核对 | 不联网 |
| `png` | 解码子进程；内核；导出；应用外壳；内核、解码和应用外壳的测试 | 解 PNG；内核里解像素图层和位图蒙版的 PNG 资产；外壳的缩略图缓存存成 PNG；测试里读写金样参考图、生成打开照片用的测试图 | 不联网 |
| `tiff` | 解码子进程；导出；解码的测试 | 解 TIFF；测试里生成 TIFF；导出 TIFF | 不联网 |
| `libwebp-sys` | 导出（`IO-20261216-03` 引入） | libwebp 1.6.0 的 Rust 绑定（MIT）：导出 WebP。只开 `std`、`parallel`；libwebp 本身见总表 | 不联网 |
| `libc` | 解码（macOS）；平台层（macOS） | 共享内存、进程管理；导出时不覆盖的改名、查剩余空间 | 不联网 |
| `cc` | LibRaw 编译（编译时） | 调用 C++ 编译器编 LibRaw | 不联网 |
| `sha2`（测试版另带 0.10 版，配 `opaque-ke`） | 解码（主进程一侧）、导出（记录里修改步骤的哈希）；解码和内核的测试 | 解码缓存的键、版本指纹和文件头校验；测试里核对样张和"原图只读"的哈希、金样里资产引用的哈希 | 不联网 |
| `opaque-ke` | 远程调试（`shimmer-remote`），**只在测试版**（`ARCH-20261216-02` 引入，下面七行同） | 配对：OPAQUE（RFC 9807），配对码不能离线试。4.0.1，Apache-2.0 或 MIT；NCC Group 2021 年审计。连带上一代的 `curve25519-dalek` 4、`digest` 0.10、`rand` 0.8 等 | 不联网 |
| `x25519-dalek` | 同上 | 每次连接的临时密钥交换。3.0.0，BSD-3-Clause | 不联网 |
| `chacha20poly1305` | 同上 | 报文加密和防篡改。0.11.0，Apache-2.0 或 MIT；NCC Group 审计过 | 不联网 |
| `hkdf` | 同上 | 导出密钥（HKDF-SHA256）。0.13.0，MIT 或 Apache-2.0 | 不联网 |
| `getrandom` | 同上 | 取系统的安全随机数。0.4，MIT 或 Apache-2.0 | 不联网 |
| `subtle` | 同上 | 固定时间比较。2.6，BSD-3-Clause | 不联网 |
| `zeroize` | 同上 | 密钥用完清零。1.9，Apache-2.0 或 MIT | 不联网 |
| `base64` | 同上；应用外壳（只在测试版） | 报文里的二进制内容 | 不联网 |
| `shimmer-remote` 自己 | 测试版 | 上面几个库自己都不联网；由本项目的 `server.rs` 在用户打开“允许远程调试”后监听一个局域网端口，不主动连出 | 见左 |
| `react`、`react-dom` | 界面 | 界面框架 | 不联网 |
| `@tauri-apps/api` | 界面 | 调用外壳的命令、接收预览通道 | 不联网 |
| `lucide-react` | 界面 | 图标（以 React 组件形式内联绘制，不加载图标字体或外部文件）；`UI-20261216-02` 引入。ISC 许可；其中部分图标源自 Feather（MIT），两份版权声明随包保留在其 LICENSE 中 | 不联网 |
| `vite`、`@vitejs/plugin-react` | 界面（开发和构建） | 打包界面 | 构建时不联网；`pnpm dev` 只在本机 5173 端口提供开发服务 |
| `typescript`、`@types/react`、`@types/react-dom` | 界面（开发） | 类型检查 | 不联网 |
| `@tauri-apps/cli` | 打包（只在自动构建里用） | 打安装包、生成图标 | 打 NSIS 安装包时会从 GitHub 下载 NSIS 等打包工具，只发生在 GitHub 的运行器上；生成图标不联网 |
| WebView2 运行时（Windows 系统组件，不随浮光分发） | 界面运行环境 | 显示界面 | 浮光用自建环境启动它：`--disable-component-update --disable-background-networking`，崩溃转储只留本机（`IsCustomCrashReportingEnabled`）。安装包在用户电脑缺少 WebView2 时会下载微软的安装程序（Tauri 默认的 downloadBootstrapper） |
| WKWebView（macOS 系统组件） | 界面运行环境 | 显示界面 | 系统组件；macOS 上是否有连接未验证 |

<!-- deps-inventory:begin 由 tools/dev/deps-inventory.mjs 生成，不要手改 -->

### Rust 依赖（347 个，含编译工具和测试用的包；其中 38 个标了"测试版"的不在发布版里）

| 包 | 版本 | 许可证 | 平台 |
|---|---|---|---|
| adler2 | 2.0.1 | 0BSD OR MIT OR Apache-2.0 | Windows、macOS |
| aead | 0.6.1 | MIT OR Apache-2.0 | Windows、macOS（测试版） |
| aho-corasick | 1.1.5 | Unlicense OR MIT | Windows、macOS |
| alloc-no-stdlib | 3.0.0 | BSD-3-Clause | Windows、macOS |
| alloc-stdlib | 0.3.0 | BSD-3-Clause | Windows、macOS |
| allocator-api2 | 0.2.22 | MIT OR Apache-2.0 | Windows、macOS |
| anyhow | 1.0.105 | MIT OR Apache-2.0 | Windows、macOS |
| arrayvec | 0.7.9 | MIT OR Apache-2.0 | Windows、macOS |
| autocfg | 1.5.2 | Apache-2.0 OR MIT | Windows、macOS |
| base16ct | 0.2.0 | Apache-2.0 OR MIT | Windows、macOS（测试版） |
| base64 | 0.21.7 | MIT OR Apache-2.0 | macOS |
| base64 | 0.23.1 | MIT OR Apache-2.0 | Windows、macOS |
| bit-set | 0.11.1 | Apache-2.0 OR MIT | Windows、macOS |
| bit-vec | 0.10.2 | Apache-2.0 OR MIT | Windows、macOS |
| bitflags | 2.13.2 | MIT OR Apache-2.0 | Windows、macOS |
| block-buffer | 0.10.4 | MIT OR Apache-2.0 | Windows、macOS（测试版） |
| block-buffer | 0.12.2 | MIT OR Apache-2.0 | Windows、macOS |
| block2 | 0.6.2 | MIT | macOS |
| brotli | 9.1.5 | BSD-3-Clause AND MIT | Windows、macOS |
| brotli-decompressor | 6.4.2 | BSD-3-Clause/MIT | Windows、macOS |
| bytemuck | 1.25.2 | Zlib OR Apache-2.0 OR MIT | Windows、macOS |
| bytemuck_derive | 1.12.1 | Zlib OR Apache-2.0 OR MIT | Windows、macOS |
| byteorder | 1.5.1 | Unlicense OR MIT | Windows、macOS |
| bytes | 1.12.2 | MIT | Windows、macOS |
| camino | 1.2.6 | MIT OR Apache-2.0 | Windows、macOS |
| cargo-platform | 0.3.3 | MIT OR Apache-2.0 | Windows、macOS |
| cargo_metadata | 0.23.1 | MIT | Windows、macOS |
| cargo_toml | 1.0.1 | Apache-2.0 OR MIT | Windows、macOS |
| cc | 1.14.0 | MIT OR Apache-2.0 | Windows、macOS |
| cfb | 0.14.0 | MIT | Windows、macOS |
| cfg-if | 1.0.5 | MIT OR Apache-2.0 | Windows、macOS |
| cfg_aliases | 0.2.2 | MIT | Windows、macOS |
| chacha20 | 0.10.2 | MIT OR Apache-2.0 | Windows、macOS（测试版） |
| chacha20poly1305 | 0.11.0 | Apache-2.0 OR MIT | Windows、macOS（测试版） |
| cipher | 0.5.3 | MIT OR Apache-2.0 | Windows、macOS（测试版） |
| cmov | 0.5.4 | Apache-2.0 OR MIT | Windows、macOS |
| codespan-reporting | 0.13.1 | Apache-2.0 | Windows、macOS |
| concurrent-queue | 2.5.0 | Apache-2.0 OR MIT | Windows、macOS |
| const-oid | 0.10.3 | Apache-2.0 OR MIT | Windows、macOS |
| const-oid | 0.9.6 | Apache-2.0 OR MIT | Windows、macOS（测试版） |
| cookie | 0.18.4 | MIT OR Apache-2.0 | Windows、macOS |
| core-foundation | 0.10.1 | MIT OR Apache-2.0 | macOS |
| core-foundation-sys | 0.8.7 | MIT OR Apache-2.0 | macOS |
| core-graphics | 0.25.0 | MIT OR Apache-2.0 | macOS |
| core-graphics-types | 0.2.0 | MIT OR Apache-2.0 | macOS |
| cpufeatures | 0.2.17 | MIT OR Apache-2.0 | Windows、macOS（测试版） |
| cpufeatures | 0.3.2 | MIT OR Apache-2.0 | Windows、macOS |
| crc32fast | 1.5.6 | MIT OR Apache-2.0 | Windows、macOS |
| crossbeam-channel | 0.5.17 | MIT OR Apache-2.0 | Windows、macOS |
| crossbeam-utils | 0.8.23 | MIT OR Apache-2.0 | Windows、macOS |
| crypto-bigint | 0.5.5 | Apache-2.0 OR MIT | Windows、macOS（测试版） |
| crypto-common | 0.1.7 | MIT OR Apache-2.0 | Windows、macOS（测试版） |
| crypto-common | 0.2.2 | MIT OR Apache-2.0 | Windows、macOS |
| cssparser | 0.38.0 | MPL-2.0 | Windows、macOS |
| cssparser-macros | 0.7.1 | MPL-2.0 | Windows、macOS |
| ctor | 1.0.14 | Apache-2.0 OR MIT | Windows、macOS |
| ctutils | 0.4.9 | Apache-2.0 OR MIT | Windows、macOS |
| curve25519-dalek | 4.1.3 | BSD-3-Clause | Windows、macOS（测试版） |
| curve25519-dalek | 5.1.0 | BSD-3-Clause | Windows、macOS（测试版） |
| curve25519-dalek-derive | 0.1.1 | MIT/Apache-2.0 | Windows（测试版） |
| darling | 0.24.1 | MIT | Windows、macOS |
| darling_core | 0.24.1 | MIT | Windows、macOS |
| darling_macro | 0.24.1 | MIT | Windows、macOS |
| der | 0.7.10 | Apache-2.0 OR MIT | Windows、macOS（测试版） |
| deranged | 0.5.9 | MIT OR Apache-2.0 | Windows、macOS |
| derive-where | 1.7.0 | MIT OR Apache-2.0 | Windows、macOS（测试版） |
| derive_more | 2.1.1 | MIT | Windows、macOS |
| derive_more-impl | 2.1.1 | MIT | Windows、macOS |
| digest | 0.10.7 | MIT OR Apache-2.0 | Windows、macOS（测试版） |
| digest | 0.11.3 | MIT OR Apache-2.0 | Windows、macOS |
| dirs | 7.0.0 | MIT OR Apache-2.0 | Windows、macOS |
| dirs-sys | 0.5.0 | MIT OR Apache-2.0 | Windows、macOS |
| dispatch2 | 0.3.1 | Zlib OR Apache-2.0 OR MIT | macOS |
| displaydoc | 0.2.7 | MIT OR Apache-2.0 | Windows、macOS |
| document-features | 0.2.12 | MIT OR Apache-2.0 | Windows、macOS |
| dom_query | 0.30.0 | MIT | Windows、macOS |
| dpi | 0.1.2 | Apache-2.0 AND MIT | Windows、macOS |
| dtoa | 1.0.11 | MIT OR Apache-2.0 | Windows、macOS |
| dtoa-short | 0.3.5 | MPL-2.0 | Windows、macOS |
| dunce | 1.0.5 | CC0-1.0 OR MIT-0 OR Apache-2.0 | Windows、macOS |
| dyn-clone | 1.0.20 | MIT OR Apache-2.0 | Windows、macOS |
| elliptic-curve | 0.13.8 | Apache-2.0 OR MIT | Windows、macOS（测试版） |
| embed-resource | 3.0.12 | MIT | Windows、macOS |
| embed_plist | 1.2.2 | MIT OR Apache-2.0 | macOS |
| equivalent | 1.0.3 | Apache-2.0 OR MIT | Windows、macOS |
| erased-serde | 0.4.12 | MIT OR Apache-2.0 | Windows、macOS |
| fastrand | 2.5.0 | Apache-2.0 OR MIT | Windows、macOS |
| fdeflate | 0.3.7 | MIT OR Apache-2.0 | Windows、macOS |
| ff | 0.13.1 | MIT/Apache-2.0 | Windows、macOS（测试版） |
| find-msvc-tools | 0.1.18 | MIT OR Apache-2.0 | Windows、macOS |
| flate2 | 1.1.11 | MIT OR Apache-2.0 | Windows、macOS |
| fnv | 1.0.7 | Apache-2.0 / MIT | Windows、macOS |
| foldhash | 0.2.0 | Zlib | Windows、macOS |
| foreign-types | 0.5.0 | MIT/Apache-2.0 | Windows、macOS |
| foreign-types-macros | 0.2.4 | MIT/Apache-2.0 | Windows、macOS |
| foreign-types-shared | 0.3.1 | MIT/Apache-2.0 | Windows、macOS |
| form_urlencoded | 1.2.3 | MIT OR Apache-2.0 | Windows、macOS |
| generic-array | 0.14.7 | MIT | Windows、macOS（测试版） |
| getrandom | 0.3.4 | MIT OR Apache-2.0 | Windows、macOS |
| getrandom | 0.4.4 | MIT OR Apache-2.0 | Windows、macOS |
| glob | 0.3.4 | MIT OR Apache-2.0 | Windows、macOS |
| gpu-allocator | 0.28.0 | MIT OR Apache-2.0 | Windows、macOS |
| group | 0.13.0 | MIT/Apache-2.0 | Windows、macOS（测试版） |
| half | 2.7.1 | MIT OR Apache-2.0 | Windows、macOS |
| hashbrown | 0.12.3 | MIT OR Apache-2.0 | Windows、macOS |
| hashbrown | 0.16.1 | MIT OR Apache-2.0 | Windows、macOS |
| hashbrown | 0.17.2 | MIT OR Apache-2.0 | Windows、macOS |
| heck | 0.5.0 | MIT OR Apache-2.0 | Windows、macOS |
| hkdf | 0.12.4 | MIT OR Apache-2.0 | Windows、macOS（测试版） |
| hkdf | 0.13.0 | MIT OR Apache-2.0 | Windows、macOS（测试版） |
| hmac | 0.12.1 | MIT OR Apache-2.0 | Windows、macOS（测试版） |
| hmac | 0.13.0 | MIT OR Apache-2.0 | Windows、macOS（测试版） |
| html5ever | 0.40.1 | MIT OR Apache-2.0 | Windows、macOS |
| http | 1.6.0 | MIT OR Apache-2.0 | Windows、macOS |
| hybrid-array | 0.4.16 | MIT OR Apache-2.0 | Windows、macOS |
| ico | 0.6.0 | MIT | Windows、macOS |
| icu_collections | 2.4.0 | Unicode-3.0 | Windows、macOS |
| icu_locale_core | 2.4.0 | Unicode-3.0 | Windows、macOS |
| icu_normalizer | 2.4.0 | Unicode-3.0 | Windows、macOS |
| icu_normalizer_data | 2.4.0 | Unicode-3.0 | Windows、macOS |
| icu_properties | 2.4.0 | Unicode-3.0 | Windows、macOS |
| icu_properties_data | 2.4.0 | Unicode-3.0 | Windows、macOS |
| icu_provider | 2.4.0 | Unicode-3.0 | Windows、macOS |
| ident_case | 1.0.1 | MIT/Apache-2.0 | Windows、macOS |
| idna | 1.1.0 | MIT OR Apache-2.0 | Windows、macOS |
| idna_adapter | 1.2.2 | Apache-2.0 OR MIT | Windows、macOS |
| indexmap | 1.9.3 | Apache-2.0 OR MIT | Windows、macOS |
| indexmap | 2.15.0 | Apache-2.0 OR MIT | Windows、macOS |
| infer | 0.22.0 | MIT | Windows、macOS |
| inout | 0.2.6 | MIT OR Apache-2.0 | Windows、macOS（测试版） |
| itoa | 1.0.19 | MIT OR Apache-2.0 | Windows、macOS |
| jobserver | 0.1.36 | MIT OR Apache-2.0 | Windows、macOS |
| json-patch | 5.0.0 | MIT/Apache-2.0 | Windows、macOS |
| jsonptr | 0.8.2 | MIT OR Apache-2.0 | Windows、macOS |
| keyboard-types | 0.8.3 | MIT OR Apache-2.0 | Windows、macOS |
| lcms2 | 6.3.0 | MIT | Windows、macOS |
| lcms2-sys | 4.2.0 | MIT | Windows、macOS |
| libc | 0.2.191 | MIT OR Apache-2.0 | Windows、macOS |
| libloading | 0.8.9 | ISC | Windows、macOS |
| libm | 0.2.16 | MIT | Windows、macOS |
| libwebp-sys | 0.14.5 | MIT | Windows、macOS |
| litemap | 0.8.3 | Unicode-3.0 | Windows、macOS |
| litrs | 1.1.0 | MIT OR Apache-2.0 | Windows、macOS |
| lock_api | 0.4.14 | MIT OR Apache-2.0 | Windows、macOS |
| log | 0.4.35 | MIT OR Apache-2.0 | Windows、macOS |
| macro_rules_attribute | 0.2.3 | Apache-2.0 OR MIT OR Zlib | Windows、macOS |
| macro_rules_attribute-proc_macro | 0.2.3 | Apache-2.0 OR MIT OR Zlib | Windows、macOS |
| markup5ever | 0.40.0 | MIT OR Apache-2.0 | Windows、macOS |
| memchr | 2.8.4 | Unlicense OR MIT | Windows、macOS |
| mime | 0.3.18 | MIT OR Apache-2.0 | Windows、macOS |
| miniz_oxide | 0.8.9 | MIT OR Zlib OR Apache-2.0 | Windows、macOS |
| miniz_oxide | 0.9.1 | MIT OR Zlib OR Apache-2.0 | Windows、macOS |
| mio | 1.2.6 | MIT | Windows、macOS |
| muda | 0.22.2 | Apache-2.0 OR MIT | Windows、macOS |
| naga | 31.0.1 | MIT OR Apache-2.0 | Windows、macOS |
| naga-types | 31.0.1 | MIT OR Apache-2.0 | Windows、macOS |
| new_debug_unreachable | 1.0.6 | MIT | Windows、macOS |
| num-conv | 0.2.2 | MIT OR Apache-2.0 | Windows、macOS |
| num-traits | 0.2.19 | MIT OR Apache-2.0 | Windows、macOS |
| objc2 | 0.6.5 | MIT | macOS |
| objc2-app-kit | 0.3.2 | Zlib OR Apache-2.0 OR MIT | macOS |
| objc2-core-foundation | 0.3.2 | Zlib OR Apache-2.0 OR MIT | macOS |
| objc2-core-graphics | 0.3.2 | Zlib OR Apache-2.0 OR MIT | macOS |
| objc2-encode | 4.1.0 | MIT | macOS |
| objc2-exception-helper | 0.1.1 | Zlib OR Apache-2.0 OR MIT | macOS |
| objc2-foundation | 0.3.2 | MIT | macOS |
| objc2-io-surface | 0.3.2 | Zlib OR Apache-2.0 OR MIT | macOS |
| objc2-metal | 0.3.2 | Zlib OR Apache-2.0 OR MIT | macOS |
| objc2-quartz-core | 0.3.2 | Zlib OR Apache-2.0 OR MIT | macOS |
| objc2-uniform-type-identifiers | 0.3.2 | Zlib OR Apache-2.0 OR MIT | macOS |
| objc2-web-kit | 0.3.2 | Zlib OR Apache-2.0 OR MIT | macOS |
| once_cell | 1.21.4 | MIT OR Apache-2.0 | Windows、macOS |
| opaque-ke | 4.0.1 | Apache-2.0 OR MIT | Windows、macOS（测试版） |
| option-ext | 0.2.0 | MPL-2.0 | Windows、macOS |
| ordered-float | 5.5.1 | MIT | Windows、macOS |
| parking_lot | 0.12.5 | MIT OR Apache-2.0 | Windows、macOS |
| parking_lot_core | 0.9.12 | MIT OR Apache-2.0 | Windows、macOS |
| pastey | 0.2.3 | MIT OR Apache-2.0 | Windows、macOS |
| percent-encoding | 2.3.2 | MIT OR Apache-2.0 | Windows、macOS |
| phf | 0.14.0 | MIT | Windows、macOS |
| phf_codegen | 0.14.0 | MIT | Windows、macOS |
| phf_generator | 0.14.0 | MIT | Windows、macOS |
| phf_macros | 0.14.0 | MIT | Windows、macOS |
| phf_shared | 0.14.0 | MIT | Windows、macOS |
| pin-project-lite | 0.2.19 | Apache-2.0 OR MIT | Windows、macOS |
| pkg-config | 0.3.34 | MIT OR Apache-2.0 | Windows、macOS |
| plist | 1.10.5 | MIT | Windows、macOS |
| png | 0.18.1 | MIT OR Apache-2.0 | Windows、macOS |
| pollster | 0.4.0 | Apache-2.0/MIT | Windows、macOS |
| poly1305 | 0.9.1 | Apache-2.0 OR MIT | Windows、macOS（测试版） |
| potential_utf | 0.1.6 | Unicode-3.0 | Windows、macOS |
| powerfmt | 0.2.1 | MIT OR Apache-2.0 | Windows、macOS |
| precomputed-hash | 0.1.1 | MIT | Windows、macOS |
| presser | 0.3.1 | MIT OR Apache-2.0 | Windows、macOS |
| proc-macro2 | 1.0.107 | MIT OR Apache-2.0 | Windows、macOS |
| profiling | 1.0.18 | MIT OR Apache-2.0 | Windows、macOS |
| quick-error | 2.0.1 | MIT/Apache-2.0 | Windows、macOS |
| quick-xml | 0.42.0 | MIT | Windows、macOS |
| quote | 1.0.47 | MIT OR Apache-2.0 | Windows、macOS |
| rand | 0.8.8 | MIT OR Apache-2.0 | Windows、macOS（测试版） |
| rand_core | 0.10.1 | MIT OR Apache-2.0 | Windows、macOS（测试版） |
| rand_core | 0.6.4 | MIT OR Apache-2.0 | Windows、macOS（测试版） |
| range-alloc | 0.1.5 | MIT OR Apache-2.0 | Windows |
| raw-window-handle | 0.6.2 | MIT OR Apache-2.0 OR Zlib | Windows、macOS |
| raw-window-metal | 1.1.0 | MIT OR Apache-2.0 | macOS |
| ref-cast | 1.0.27 | MIT OR Apache-2.0 | Windows、macOS |
| ref-cast-impl | 1.0.27 | MIT OR Apache-2.0 | Windows、macOS |
| regex | 1.13.2 | MIT OR Apache-2.0 | Windows、macOS |
| regex-automata | 0.4.19 | MIT OR Apache-2.0 | Windows、macOS |
| regex-syntax | 0.8.12 | MIT OR Apache-2.0 | Windows、macOS |
| renderdoc-sys | 1.1.0 | MIT OR Apache-2.0 | Windows、macOS |
| rfd | 0.18.0 | MIT | Windows、macOS |
| rustc-hash | 1.1.0 | Apache-2.0/MIT | Windows、macOS |
| rustc-hash | 2.1.5 | Apache-2.0 OR MIT | Windows、macOS |
| rustc_version | 0.4.1 | MIT OR Apache-2.0 | Windows、macOS |
| same-file | 1.0.6 | Unlicense/MIT | Windows、macOS |
| schemars | 0.8.22 | MIT | Windows、macOS |
| schemars | 1.2.3 | MIT | Windows、macOS |
| schemars_derive | 0.8.22 | MIT | Windows、macOS |
| schemars_derive | 1.2.3 | MIT | Windows、macOS |
| scopeguard | 1.2.0 | MIT OR Apache-2.0 | Windows、macOS |
| sec1 | 0.7.3 | Apache-2.0 OR MIT | Windows、macOS（测试版） |
| selectors | 0.41.0 | MPL-2.0 | Windows、macOS |
| semver | 1.0.28 | MIT OR Apache-2.0 | Windows、macOS |
| serde | 1.0.230 | MIT OR Apache-2.0 | Windows、macOS |
| serde-untagged | 0.1.9 | MIT OR Apache-2.0 | Windows、macOS |
| serde_core | 1.0.230 | MIT OR Apache-2.0 | Windows、macOS |
| serde_derive | 1.0.230 | MIT OR Apache-2.0 | Windows、macOS |
| serde_derive_internals | 0.29.1 | MIT OR Apache-2.0 | Windows、macOS |
| serde_derive_internals | 0.30.0 | MIT OR Apache-2.0 | Windows、macOS |
| serde_json | 1.0.157 | MIT OR Apache-2.0 | Windows、macOS |
| serde_repr | 0.1.21 | MIT OR Apache-2.0 | Windows、macOS |
| serde_spanned | 1.1.3 | MIT OR Apache-2.0 | Windows、macOS |
| serde_with | 3.25.0 | MIT OR Apache-2.0 | Windows、macOS |
| serde_with_macros | 3.25.0 | MIT OR Apache-2.0 | Windows、macOS |
| serialize-to-javascript | 0.1.2 | MIT OR Apache-2.0 | Windows、macOS |
| serialize-to-javascript-impl | 0.1.2 | MIT OR Apache-2.0 | Windows、macOS |
| servo_arc | 0.5.0 | MIT OR Apache-2.0 | Windows、macOS |
| sha2 | 0.10.9 | MIT OR Apache-2.0 | Windows、macOS（测试版） |
| sha2 | 0.11.3 | MIT OR Apache-2.0 | Windows、macOS |
| shlex | 2.0.1 | MIT OR Apache-2.0 | Windows、macOS |
| simd-adler32 | 0.3.10 | MIT | Windows、macOS |
| siphasher | 1.0.5 | MIT OR Apache-2.0 | Windows、macOS |
| smallvec | 1.16.6 | MIT OR Apache-2.0 | Windows、macOS |
| socket2 | 0.6.7 | MIT OR Apache-2.0 | Windows、macOS |
| stable_deref_trait | 1.2.1 | MIT OR Apache-2.0 | Windows、macOS |
| static_assertions | 1.1.0 | MIT OR Apache-2.0 | Windows、macOS |
| static_vcruntime | 3.0.0 | MIT OR Apache-2.0 OR Zlib | Windows、macOS |
| string_cache | 0.11.0 | MIT OR Apache-2.0 | Windows、macOS |
| string_cache_codegen | 0.11.2 | MIT OR Apache-2.0 | Windows、macOS |
| strsim | 0.11.1 | MIT | Windows、macOS |
| subtle | 2.6.1 | BSD-3-Clause | Windows、macOS（测试版） |
| swift-rs | 1.0.9 | MIT OR Apache-2.0 | macOS |
| syn | 2.0.119 | MIT OR Apache-2.0 | Windows、macOS |
| syn | 3.0.10 | MIT OR Apache-2.0 | Windows、macOS |
| synstructure | 0.14.0 | MIT | Windows、macOS |
| tao | 0.38.0 | Apache-2.0 | Windows、macOS |
| tauri | 2.13.1 | Apache-2.0 OR MIT | Windows、macOS |
| tauri-build | 2.8.1 | Apache-2.0 OR MIT | Windows、macOS |
| tauri-codegen | 2.8.1 | Apache-2.0 OR MIT | Windows、macOS |
| tauri-macros | 2.8.1 | Apache-2.0 OR MIT | Windows、macOS |
| tauri-plugin | 2.8.1 | Apache-2.0 OR MIT | Windows、macOS |
| tauri-plugin-dialog | 2.9.0 | Apache-2.0 OR MIT | Windows、macOS |
| tauri-plugin-fs | 2.8.0 | Apache-2.0 OR MIT | Windows、macOS |
| tauri-runtime | 2.13.1 | Apache-2.0 OR MIT | Windows、macOS |
| tauri-runtime-wry | 2.14.0 | Apache-2.0 OR MIT | Windows、macOS |
| tauri-utils | 2.11.1 | Apache-2.0 OR MIT | Windows、macOS |
| tauri-winres | 0.3.7 | MIT | Windows、macOS |
| tendril | 0.5.1 | MIT OR Apache-2.0 | Windows、macOS |
| thiserror | 2.0.21 | MIT OR Apache-2.0 | Windows、macOS |
| thiserror-impl | 2.0.21 | MIT OR Apache-2.0 | Windows、macOS |
| tiff | 0.11.3 | MIT | Windows、macOS |
| time | 0.3.55 | MIT OR Apache-2.0 | Windows、macOS |
| time-core | 0.1.9 | MIT OR Apache-2.0 | Windows、macOS |
| time-macros | 0.2.32 | MIT OR Apache-2.0 | Windows、macOS |
| tinystr | 0.8.5 | Unicode-3.0 | Windows、macOS |
| tokio | 1.54.2 | MIT | Windows、macOS |
| toml | 1.2.3+spec-1.1.0 | MIT OR Apache-2.0 | Windows、macOS |
| toml_datetime | 1.1.3+spec-1.1.0 | MIT OR Apache-2.0 | Windows、macOS |
| toml_parser | 1.1.7+spec-1.1.0 | MIT OR Apache-2.0 | Windows、macOS |
| toml_writer | 1.2.0+spec-1.1.0 | MIT OR Apache-2.0 | Windows、macOS |
| twox-hash | 2.1.5 | MIT | Windows、macOS |
| typeid | 1.0.3 | MIT OR Apache-2.0 | Windows、macOS |
| typenum | 1.20.1 | MIT OR Apache-2.0 | Windows、macOS |
| unicode-ident | 1.0.27 | (MIT OR Apache-2.0) AND Unicode-3.0 | Windows、macOS |
| unicode-segmentation | 1.14.0 | MIT OR Apache-2.0 | Windows |
| unicode-width | 0.2.3 | MIT OR Apache-2.0 | Windows、macOS |
| universal-hash | 0.6.1 | MIT OR Apache-2.0 | Windows、macOS（测试版） |
| url | 2.5.9 | MIT OR Apache-2.0 | Windows、macOS |
| urlpattern | 0.6.0 | MIT | Windows、macOS |
| utf8_iter | 1.1.0 | Apache-2.0 OR MIT | Windows、macOS |
| utf_types | 1.0.0 | Apache-2.0 OR MIT | Windows、macOS |
| uuid | 1.29.3 | Apache-2.0 OR MIT | Windows、macOS |
| version_check | 0.9.5 | MIT/Apache-2.0 | Windows、macOS |
| voprf | 0.5.0 | MIT | Windows、macOS（测试版） |
| vswhom | 0.1.0 | MIT | Windows |
| vswhom-sys | 0.1.3 | MIT | Windows |
| walkdir | 2.5.1 | Unlicense/MIT | Windows、macOS |
| web-time | 1.1.0 | MIT OR Apache-2.0 | Windows、macOS |
| web_atoms | 0.3.0 | MIT OR Apache-2.0 | Windows、macOS |
| webview2-com | 0.39.1 | MIT | Windows |
| webview2-com-macros | 0.8.1 | MIT | Windows |
| webview2-com-sys | 0.39.1 | MIT | Windows |
| weezl | 0.1.12 | MIT OR Apache-2.0 | Windows、macOS |
| wgpu | 31.0.1 | MIT OR Apache-2.0 | Windows、macOS |
| wgpu-core | 31.0.1 | MIT OR Apache-2.0 | Windows、macOS |
| wgpu-core-deps-apple | 31.0.1 | MIT OR Apache-2.0 | macOS |
| wgpu-core-deps-windows | 31.0.1 | MIT OR Apache-2.0 | Windows |
| wgpu-hal | 31.0.1 | MIT OR Apache-2.0 | Windows、macOS |
| wgpu-naga-bridge | 31.0.1 | MIT OR Apache-2.0 | Windows、macOS |
| wgpu-sync | 31.0.1 | MIT OR Apache-2.0 | Windows、macOS |
| wgpu-types | 31.0.1 | MIT OR Apache-2.0 | Windows、macOS |
| winapi-util | 0.1.11 | Unlicense OR MIT | Windows |
| window-vibrancy | 0.8.1 | Apache-2.0 OR MIT | Windows、macOS |
| windows | 0.62.2 | MIT OR Apache-2.0 | Windows |
| windows-collections | 0.3.2 | MIT OR Apache-2.0 | Windows |
| windows-core | 0.62.2 | MIT OR Apache-2.0 | Windows |
| windows-future | 0.3.2 | MIT OR Apache-2.0 | Windows |
| windows-implement | 0.60.2 | MIT OR Apache-2.0 | Windows |
| windows-interface | 0.59.3 | MIT OR Apache-2.0 | Windows |
| windows-link | 0.2.1 | MIT OR Apache-2.0 | Windows |
| windows-numerics | 0.3.1 | MIT OR Apache-2.0 | Windows |
| windows-result | 0.4.1 | MIT OR Apache-2.0 | Windows |
| windows-strings | 0.5.1 | MIT OR Apache-2.0 | Windows |
| windows-sys | 0.61.2 | MIT OR Apache-2.0 | Windows |
| windows-threading | 0.2.1 | MIT OR Apache-2.0 | Windows |
| windows-version | 0.1.7 | MIT OR Apache-2.0 | Windows |
| winnow | 1.0.5 | MIT | Windows、macOS |
| winreg | 0.56.0 | MIT | Windows |
| writeable | 0.6.4 | Unicode-3.0 | Windows、macOS |
| wry | 0.58.2 | Apache-2.0 OR MIT | Windows、macOS |
| x25519-dalek | 3.0.0 | BSD-3-Clause | Windows、macOS（测试版） |
| yoke | 0.8.4 | Unicode-3.0 | Windows、macOS |
| yoke-derive | 0.8.4 | Unicode-3.0 | Windows、macOS |
| zerocopy | 0.8.66 | BSD-2-Clause OR Apache-2.0 OR MIT | Windows、macOS |
| zerocopy-derive | 0.8.66 | BSD-2-Clause OR Apache-2.0 OR MIT | Windows、macOS |
| zerofrom | 0.1.8 | Unicode-3.0 | Windows、macOS |
| zerofrom-derive | 0.1.8 | Unicode-3.0 | Windows、macOS |
| zeroize | 1.9.2 | Apache-2.0 OR MIT | Windows、macOS（测试版） |
| zeroize_derive | 1.5.0 | Apache-2.0 OR MIT | Windows、macOS（测试版） |
| zerotrie | 0.2.5 | Unicode-3.0 | Windows、macOS |
| zerovec | 0.11.9 | Unicode-3.0 | Windows、macOS |
| zerovec-derive | 0.11.7 | Unicode-3.0 | Windows、macOS |
| zlib-rs | 0.6.10 | Zlib | Windows、macOS |
| zmij | 1.0.23 | MIT | Windows、macOS |
| zune-core | 0.5.5 | MIT OR Apache-2.0 OR Zlib | Windows、macOS |
| zune-jpeg | 0.5.15 | MIT OR Apache-2.0 OR Zlib | Windows、macOS |

### 界面依赖：随产品发布（7 个）

| 包 | 版本 | 许可证 |
|---|---|---|
| @tauri-apps/api | 2.13.0 | Apache-2.0 OR MIT |
| @types/react | 19.3.4 | MIT |
| csstype | 3.2.4 | MIT |
| lucide-react | 1.92.0 | ISC |
| react-dom | 19.3.1 | MIT |
| react | 19.3.1 | MIT |
| scheduler | 0.28.0 | MIT |

### 界面依赖：只在开发和构建时使用（27 个）

| 包 | 版本 | 许可证 |
|---|---|---|
| @oxc-project/types | 0.162.0 | MIT |
| @rolldown/binding-darwin-arm64 | 1.5.0 | MIT |
| @rolldown/binding-win32-x64-msvc | 1.5.0 | MIT |
| @rolldown/pluginutils | 1.1.2 | MIT |
| @tauri-apps/cli-darwin-arm64 | 2.13.1 | Apache-2.0 OR MIT |
| @tauri-apps/cli-win32-x64-msvc | 2.13.1 | Apache-2.0 OR MIT |
| @tauri-apps/cli | 2.13.1 | Apache-2.0 OR MIT |
| @types/react-dom | 19.3.0 | MIT |
| @typescript/typescript-darwin-arm64 | 7.0.2 | Apache-2.0 |
| @typescript/typescript-win32-x64 | 7.0.2 | Apache-2.0 |
| @vitejs/plugin-react | 6.3.1 | MIT |
| detect-libc | 2.1.2 | Apache-2.0 |
| fdir | 6.5.0 | MIT |
| fsevents | 2.3.3 | MIT |
| lightningcss-darwin-arm64 | 1.33.0 | MPL-2.0 |
| lightningcss-win32-x64-msvc | 1.33.0 | MPL-2.0 |
| lightningcss | 1.33.0 | MPL-2.0 |
| nanoid | 3.3.20 | MIT |
| napi-windows-process-start-time | 0.1.0 | MIT |
| picocolors | 1.1.1 | ISC |
| picomatch | 4.0.7 | MIT |
| postcss | 8.5.35 | MIT |
| rolldown | 1.5.0 | MIT |
| source-map-js | 1.3.0 | BSD-3-Clause |
| tinyglobby | 0.2.17 | MIT |
| typescript | 7.0.2 | Apache-2.0 |
| vite | 8.4.4 | MIT |

<!-- deps-inventory:end -->
