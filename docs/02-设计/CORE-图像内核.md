# CORE 图像内核设计

> 来源：`CORE-20261216-02`（图像内核 v1）。本文写当前有效的设计，给 N08（主界面）、N09（导出）和以后改内核的人看。
> 状态：第一段（解码、色彩、调整、图层、金样）和第二段的内核部分（接契约的编辑文档、登记表、"看"类命令、缩略图）已实现；空壳应用的"打开照片"、按登记表生成的滑块面板和"打不开"的提示已做（外壳一侧的做法见 `ARCH-架构总览.md` 1.10），在空壳应用里的实机验收（V11）2026-12-19 已做；解码缓存 2026-12-20 已做（第 6 节）。

## 1. 模块划分

| crate | 职责 | 平台相关 |
|---|---|---|
| `shimmer-core` | 色彩、调整算法、混合、蒙版、三段管线（CPU 和 GPU）、输出转换、测量、金样比对 | 否（GPU 经 wgpu） |
| `shimmer-decode` | 解码子进程的主进程一侧（启动、超时、取消、重启、共享内存）和子进程本身 `shimmer-decode-worker` | 进程管理和共享内存有 Windows / Unix 两份 |
| `shimmer-raw-sys` | LibRaw 的编译和薄 C 接口，只在子进程里用 | 否 |

与计划第 4 节的差异：计划写的是"解码和显示放进 `shimmer-platform`"。实际把解码放进单独的 `shimmer-decode`，因为 `shimmer-platform` 依赖 Tauri，而子进程不应带上界面框架；LibRaw 单独成 `shimmer-raw-sys`，好让 C++ 的编译与其余代码隔开。显示器色彩配置的读取仍归 `shimmer-platform`（第二段）。

## 2. 三段管线

```
照片文件 ──(子进程)──> 工作空间像素 ──> 缩小图金字塔 ──> 图层（从下到上）──> 输出段 ──> 编码值
           解码+输入色彩                2560/1280/640       调整/像素图层         观感+色彩空间
```

1. **冲洗**（子进程）：RAW 经 LibRaw 去马赛克、按拍摄白平衡、相机矩阵转到 Rec.2020、线性 16 位；JPEG、PNG、TIFF 按文件的色彩配置经 Little CMS 2 转到工作空间、32 位浮点。方向（EXIF / LibRaw 的 flip）在这里转正，主进程拿到的都是正的图。
2. **图层**：契约编辑文档（`shimmer_contract::EditDocument`）的 `layers` 从下到上，先由 `doc::compile` 编成内核的图层参数（见第 8 节）。每层先算"本层结果"（调整图层：对下方结果做白平衡 → 影调 → 色彩；像素图层：本层像素），再按混合模式与下方合成，权重 = 不透明度 × 蒙版（× 像素图层的透明度）。关闭的图层不参与。
3. **输出**：RAW 加基础观感曲线 → 转到目标色彩空间并编码（0～1）。裁剪旋转的位置在观感之前，本版没有。

与计划 3.1 的差异：计划把 RAW 的基础观感曲线放在冲洗段。实际放在输出段，原因是观感曲线会把高光压到 1 以内，放在冲洗段会让后面的"高光""白色""曝光"拿不到超过 1 的数据，减曝光救不回高光。放在输出段后，所有调整都作用在未压缩的线性数据上。

## 3. 色彩

- **工作空间**：线性 Rec.2020，白点 D65，`f32` RGBA。超过 1 的值不截断；负值（宽色域输入在 Rec.2020 之外的颜色，例如 ProPhoto 的极端绿）读入时保留，只把非数换成 0、绝对值限制在 65504 以内。调整里取幂之前先 `max(0)`。
- **输入**（子进程里，不可信的配置文件只在子进程里解析）：

  | 情况 | 用的色彩 |
  |---|---|
  | RAW | LibRaw 的相机矩阵，`output_color = Rec.2020`，线性 |
  | 文件带 ICC（RGB） | 该配置文件；灰度 ICC 用其灰度曲线配 sRGB 基色 |
  | ICC 坏了或不是 RGB/灰度 | 按 sRGB，并在 `meta.warnings` 里提示 |
  | PNG 的 sRGB 块 | sRGB |
  | PNG 的 gAMA / cHRM | 按其曲线和基色 |
  | 都没有，8/16 位 | sRGB |
  | 都没有，浮点 TIFF | 线性 sRGB |
  | CMYK、YCCK | 不支持，明确报错（错误码 −300001） |

  转换意图：感知（Perceptual）；矩阵型配置文件下与相对色度相同。
- **输出**（`output::OutputTransform`）：两种形式，CPU 和 GPU 用同一张表。
  - 矩阵 + 一维表（4096 点，按 √x 取下标）：内置空间（sRGB、Display P3、Adobe RGB、ProPhoto、线性 Rec.2020）和矩阵型 ICC。超出 0～1 的值截断后编码（相对色度）。
  - 矩阵 + 33³ 三维表：查找表型 ICC。先用近似矩阵（目标三个基色经 Little CMS 2 转成 XYZ 得到，白点归一）换到目标的近似线性 RGB 并截到 0～1，再查表（坐标按 √x 分布，三线性插值）；表的值由 Little CMS 2 以感知意图算出。表只覆盖目标色域，格子不跨截断边界：以 sRGB 配置文件当查找表测，与矩阵形式在色域内最大差 0.4/255（早先按工作空间取下标时色域边上达 25/255）。
- **显示**：第二段由 `shimmer-platform` 取系统报告的显示器配置文件，交给 `OutputTransform::from_icc`；取不到时用 `builtin(Srgb)`。

## 4. 调整算法（第一批）

参数名称、单位、范围按计划 3.1 的表；超出范围的值先截断，非数当 0。一个调整图层内部顺序固定：白平衡 → 影调 → 色彩。

- **白平衡**：工作空间里的 3×3 矩阵。
  - RAW 的最底层（基础调整）：绝对色温 2000～50000 K、色调 ±150。矩阵 W = M · diag(新系数 / 拍摄系数) · M⁻¹，M 是相机 RGB → 工作空间，新系数由"该色温和色调的光源在相机里的响应"算出。没有相机矩阵时退回 Bradford 适应；单色相机不变。**色温为 0 或非正数时按拍摄白平衡（不变）**，色调也不生效。
  - 已成像的图，以及 RAW 上的其他图层：相对值 ±100，每单位 1 mired（正值更暖），色调每单位 Δuv = 1/3000（正值偏品红）；用 Bradford 适应，0 为不变。
  - 拍摄白平衡对应的色温和色调由 `adjust::as_shot_kelvin` 在网格上反推，给界面显示滑块的初始位置。
- **影调**：曝光是线性增益 2^EV；其余在亮度的编码值 g = Y^(1/2.2) 上做一条单调曲线，再按亮度比例缩放 RGB（色相不变）：
  - 对比度：三次 S 曲线，0、中灰（0.18 线性）、1 不动；1 以上按端点斜率延伸。
  - 高光、阴影：以亮度区间平滑加权的局部曝光（smoothstep，高光 0.45～1，阴影 0～0.55），没有空间范围，所以没有光晕。
  - 白色、黑色：分别抬压亮部和暗部的二次项。
- **色彩**：饱和度在亮度不变的前提下按 (1+k) 放大与灰的差，−100 为黑白；自然饱和度的权重随已有的鲜艳程度下降，并在肤色方向（sRGB 0.85/0.65/0.53）附近减弱 70%。

每个函数在 `pipeline.wgsl` 里有逐项对应的版本，改一边必须改另一边，并提高 `RENDER_VERSION`。

## 5. 混合与蒙版

- 九种混合模式：正常、变暗、变亮、颜色、明度在工作空间（线性）里算；正片叠底、滤色、叠加、柔光先用 sRGB 曲线编码再算、结果解码回线性（与其他修图软件的习惯一致）。滤色、叠加、柔光的编码值先截到 0～1；正片叠底不截。颜色和明度用 W3C 的 SetLum，亮度系数取工作空间的，只把负值拉回。
- 合成：结果 = 下方 + (混合结果 − 下方) × 不透明度 × 蒙版。透明度通道保持下方的。
- 蒙版：从全不选（0）开始依次处理各部分。每部分的值 m 先羽化、再按需反相（1 − m），然后"加"取 max(已有, m)，"减"取 已有 × (1 − m)。羽化半径按原图长边的比例（契约的单位，0～0.5），换算成蒙版像素后做三次盒式模糊（近似高斯）。位图铺满整张原图；先在位图自己的分辨率上算好，渲染时按原图归一化坐标双线性取样，所以与预览尺寸无关。本版只有位图部分，其他形状（画笔、渐变、亮度和颜色范围）在 N11。
- 像素图层：图按长边原大、以 `center`（原图归一化坐标）为中心、按 `scale` 缩放、按 `rotation`（度，顺时针）旋转摆放；摆放是一个 2×3 仿射（原图坐标 → 图层坐标），落在图层外的位置取下方结果。图层宽高比与原图不同时按长边对齐。

## 6. 内存和速度

- **缩小图金字塔**（`source::Pyramid`）：长边 2560、1280、640 三级，打开照片时一次建好；预览取不小于所需尺寸的最小一级再缩放。
- **图层结果缓存**（`pipeline::LayerCache`）：键是（照片、区域和尺寸、图层前缀的指纹），默认上限 512 MB。拖动最上面一层时，下面各层的结果直接取缓存。
- **全尺寸出图**（`pipeline::render_tiles`）：按横条分块，每块读原图、做全部图层和输出，交给调用方写文件；整张图的结果不同时在内存里。块之间可以留重叠（本版的调整都是逐像素的，不需要）。
- **GPU**（`gpu_pipeline::GpuPipeline`）：一次渲染一个计算调度，每个像素在着色器里做完全部图层和输出。输入块每次从 CPU 上传。出任何错都返回错误，`AutoPipeline` 丢掉 GPU 版、改用 CPU 版，不丢编辑。
- **解码缓存**（`shimmer_decode::cache::DecodeCache`，计划 2.4）：同一张照片第二次打开时读缓存，不再解码。
  - 位置：`DataDirs::cache` 下的 `decoded`（Windows 是应用本机数据目录下的 `cache`；macOS 是系统给应用的缓存目录；用 `--data-dir` 时在那个目录里）。可以随时整个删掉，下次自动重建。照片所在目录不写缓存。
  - 键：照片的完整路径、大小、修改时间、开头和末尾各 64 KiB、解码选项，一起算 SHA-256；文件名是这个哈希（`<64 位十六进制>.sdc`），缓存文件名、目录和文件内容里都没有照片的路径和文件名。算键时只以只读方式打开照片。
  - 版本：文件头里有缓存格式版本（`CACHE_FORMAT`）和一个指纹，指纹由 `DECODE_VERSION`、解码协议版本、应用版本号、字节序、缩小图级数和算法（用程序生成的小图实算一次缩小图）算出；不符就删掉重建。解码库（LibRaw、zune-jpeg 等）升级改变结果时要升 `DECODE_VERSION`。
  - 内容：解码后的整图（命中时只读映射给内核，不占私有内存）、各级缩小图（读进内存）、色彩信息（二进制逐位保存）、解码说明（JSON，含 RAW 的拍摄色温色调和提示）。命中和不命中得到的照片、照片说明和渲染出的画面逐字节相同。
  - 校验：文件头有 SHA-256，各级缩小图有 64 位校验和，文件长度要与头里记的一致；整图像素不校验（要读几百 MB，命中就不快了）。
  - 写入：照片显示后在后台线程写，先写临时文件、刷盘再改名；写之前重算一次键，照片在解码期间变了就不写。
  - 上限：默认 2 GiB（`DEFAULT_MAX_BYTES`），超过时删最久没用的（命中时更新修改时间）；单张超过上限的不缓存；正在被映射、删不掉的条目跳过。`clear()` 只删自己格式的文件，没有界面入口。
  - 失败：缓存目录建不了、写不进去、文件坏了或版本不符，都改为直接解码，日志只记一条不含路径的警告（扩展名、错误代码），坏文件当场删掉，应用不退出。
  - 格式：RAW、JPEG、PNG、TIFF 都缓存。实测 3000×2000 的 JPEG 打开一次约 0.9 秒（大部分是转到工作空间的色彩转换），不是"远小于 1 秒"；代价是已成像的图每像素 16 字节，这张 JPEG 的缓存约 179 MB。

## 7. 解码子进程

- 协议：一行一条 JSON（版本 `PROTOCOL = 1`，单行上限 64 KiB），像素经共享内存。主进程把照片文件以只读方式读进共享内存交给子进程，子进程不碰文件路径。
- 子进程先报所需输出大小（`Need`），主进程建好输出共享内存再让它写，避免大图复制。
- 超时：总时长 120 秒、无进度 30 秒、启动 15 秒（新编出的子进程第一次启动时被杀毒软件扫描，本机实测超过 5 秒）；取消令牌每 50 毫秒检查一次，取消或超时时结束子进程，2 秒内返回。
- 子进程放在 Windows 的 Job Object 里，内存上限 2560 MB，主进程退出时一起结束；子进程崩溃时不弹系统错误框。
- 出错后丢弃子进程；复用的子进程崩溃时换新的重试一次；每个子进程最多处理 50 张。
- 主进程核对答复：尺寸与数据长度一致、矩阵和系数有限且合理、字符串截短、警告最多 8 条。
- **损坏文件的识别**：RAW 解完后把结果与内嵌 JPEG 预览各缩成 16×16 的对数亮度图算相关系数（`meta.preview_similarity`），低于 0.8 时在 `meta.warnings` 里提示"内容可能已损坏"。没有内嵌预览或预览太小时不做。
- 错误码：−300001 不支持、−300002 损坏、−300003 太大、−300004 色彩配置；LibRaw 的错误码原样转发。 主进程把各种失败归成八个原因代码（`shimmer_decode::reason`：`unsupported`、`corrupt`、`unreadable`、`tooLarge`、`timeout`、`decoderUnavailable`、`outOfMemory`、`other`，`Failure::reason()`）交给界面，界面按语言显示一句话；解码库给的原文不给用户看，日志里也只记代码。
- **数据不完整的 JPEG**：先按严格模式解，完整的文件一遍就成、结果与宽松模式相同；严格模式报"数据没到结尾就断了"时再按宽松模式解一遍，照片照样打开（缺的部分是灰色），并在 `meta.warnings` 里提示"照片数据不完整"。zune-jpeg 0.5 没有单独的错误类型，只能认错误文字（`worker\raster.rs` 的 `jpeg_truncated`）；升级 zune-jpeg 后文字可能变，`tests\raster.rs` 的截断测试会发现。这类文件要解两遍。

## 8. 契约文档 → 内核（`doc::compile`）

渲染输入是契约的编辑文档（`shimmer_contract::EditDocument`，见 `docs\03-规范\契约\编辑文档.md`），内核里没有第二套文档结构。每次渲染前 `pipeline::prepare(&doc, &source, &assets, up_to_layer)` 把文档编成 `Prepared`（每层一组着色器参数，加蒙版、像素图层的图和各层前缀的指纹）。

| 文档里的 | 内核怎么做 |
|---|---|
| `develop.color.whiteBalance` 为 `custom`（只在 RAW 上） | 在所有图层之前加一层绝对白平衡（第 4 节）。`asShot` 不加；`custom` 用在非 RAW 上跳过（`rawOnly`）；`auto` 跳过（`notImplemented`） |
| `develop.decode.highlights` ≠ `clip`、`develop.color.profile` ≠ `auto`、`develop.lens.enabled` | 跳过（`notImplemented`）：本版解码固定截断高光、用 LibRaw 的相机矩阵、不做镜头校正 |
| 调整图层、修饰图层的操作 | 按顺序；`adjust.whiteBalance`（相对值）、`adjust.tone`、`adjust.color` 有算法（`doc::IMPLEMENTED`，登记表据此标 `implemented`）；其余操作跳过（`notImplemented`，内核编译时不查登记表，所以不认识的类型也记这个码；引擎另在 `unknown` 列表里标出）；有算法但版本不是 1 的跳过（`unknown`）。同一种调整在一层里只有一份（契约规则），万一有多份，后面的整份覆盖前面的；顺序固定为白平衡 → 影调 → 色彩 |
| 像素图层 | 资产须已放进 `Assets`（PNG 字节经 `Assets::insert_png` 解码：8/16 位，灰度、RGB、带透明度；按 sRGB 转到工作空间）；缺资产跳过整层（`missingAsset`） |
| 蒙版 | 只有位图部分（`bitmap`，资产须是灰度 PNG，彩色的跳过整层，记 `badAsset`；铺满整张原图，即契约说的画布，本版画布固定为整张原图）；有其他形状的部分时跳过整层（`notImplemented`），没有任何部分时什么都没选中，这一层不起作用 |
| 不认识的图层种类、混合模式、蒙版形状 | 跳过整层（`unknown`） |
| `geometry`（裁剪、旋转、翻转）、`canvas` | 跳过（`notImplemented`），按整张原图渲染 |
| `up_to_layer`（`prepare` 的参数） | 只做到这一层（含）；编号不存在时报错 |
| 契约"看"类命令的 `stage`（N05 合入后，`viewer.rs` 的 `staged`） | `full`：文档原样；`upToLayer`：传给 `up_to_layer`；`original`：换成冲洗设置取默认值、只有空的基础调整图层的文档（输出几何照抄，本版照样跳过） |

跳过的项列在 `Prepared.skipped`（图层编号、操作编号、原因代码、内容），渲染照常进行，不报错。蒙版的结果按（形状、资产、羽化、原图尺寸）缓存在 `Assets` 里，拖滑块时不重算。

## 9. 公共接口（给 N07、N08、N09）

| 接口 | 用途 |
|---|---|
| `shimmer_decode::Decoder::decode_file(path, Want::Image, &cancel)` → `Decoded`；`decode_bytes(bytes, hint, ..)` | 打开照片 |
| `Decoded::to_source()` → `SourceImage`；`Decoded.meta`（品牌、型号、方向、警告、相似度、耗时） | 交给内核；界面显示提示 |
| `Decoder::decode_file(path, Want::JpegPreview, ..)` | 取 RAW 的内嵌预览原样字节 |
| `Decoder::thumbnail_bytes(bytes, hint, long_edge, &cancel)`、`thumbnail_reader(&mut (Read + Seek), hint, long_edge, max_bytes, &cancel)` → `Thumbnail`（sRGB RGBA 8 位） | 图库缩略图（N07 的缓存）：RAW 先用内嵌预览、按 RAW 方向转正，没有就整图解码；不依赖 `shimmer-io` |
| `Failure` 及其 `Display` | "这张照片打不开"的原因 |
| `shimmer_core::source::Pyramid::build(Arc<SourceImage>)` | 打开后建一次 |
| `doc::Assets`（`insert_png`、`insert`） | 文档引用的资产（工程文件里的 PNG） |
| `pipeline::prepare(&EditDocument, &source, &assets, up_to_layer)` → `Prepared` | 每次编辑后编一次 |
| `pipeline::CpuPipeline::render(..)`；`gpu_pipeline::AutoPipeline::render(..)`、`name()`、`last_gpu_error` | 界面的实时预览（平台的 `PreviewPresenter` 用）：`View::fit` 整图、或 `View { region, width, height }` 取一块 |
| `viewer::PhotoViewer`（实现契约的 `Viewer`）：`Engine::set_viewer(Box::new(viewer))`；`status()`、`on_status_change(..)`、`skipped()` | 测试和 AI 的 `renderPreview`、`measure`；渲染器状态（GPU / CPU 和原因）及变化通知 |
| `viewer::registry()` | 契约内置登记表，标好内核已实现的操作（空壳应用的内存文档用它，界面据 `implemented` 生成滑块） |
| `pipeline::render_tiles(&pyramid, &prep, &transform, rows, 0, sink)` | 导出全尺寸（N09） |
| `pipeline::to_rgba8`、`to_rgba16` | 量化 |
| `output::OutputTransform::builtin(OutputSpace)`、`from_icc(bytes, name)`；`OutputSpace::icc()` | 显示和导出的色彩空间；导出时嵌入的配置文件 |
| `measure::histogram`、`histogram_bins`、`stats` | 直方图（任意格数）、区域统计 |
| `adjust::as_shot_kelvin(&RawColor)` | RAW 色温滑块的初始位置 |
| `doc::build::*` | 在代码里搭编辑文档（测试、金样） |
| `RENDER_VERSION` | 写进导出记录（契约 `ExportRecord.render_version` 的值，字段本身不变）；金样 `case.json` 也记它，测试拒绝比内核新的参考图；图层结果缓存的指纹以它开头。当前为 2（1→2：`BASE_LOOK_EV` 0.5→1.1、像素图层按契约摆放），历次改动写在 `pipeline.rs` 的注释里 |

"看"类命令的口径（`viewer.rs`）：区域按原图归一化坐标（0～1），超出返回 `invalidValue`；预览 GPU 优先、出错改用 CPU，输出 sRGB 8 位；量数固定走 CPU、区域取样长边不超过 1024。直方图是 sRGB 编码值，第 i 格是 round(v × (格数 − 1)) == i 的像素数，亮度用编码值的 Rec.709 系数；平均颜色的 `linear` 是做完图层、加观感之前的工作空间线性值，`srgb8` 是它加观感后转 sRGB 的 8 位值；过曝是任一通道线性值 ≥ 1 的比例（观感之前），欠曝是三通道 sRGB 编码值都 ≤ 0.5/255 的比例。
## 10. 金样

- 位置：`testdata/golden/<场景>/<用例>/case.json` + `reference.png`（程序生成的用例另有 `document.json`，即所用的契约编辑文档，测试时逐字节核对）。`case.json` 写用例说明、渲染版本、尺寸、位深和容差。
- 场景：`tone`、`white_balance`、`color`、`layers`、`blend`、`mask`、`color_management`（程序生成的图，长边 256、16 位）；`samples`（真实样张的默认观感，长边 1024、8 位，样张不入库）。
- 指标：8 位下逐像素最大误差、平均 ΔE2000、SSIM。程序生成：2 / 0.2 / 0.995；样张：4 / 0.3 / 0.99。
- 运行：`cargo test -p shimmer-core --test golden`；样张：设 `SHIMMER_SAMPLES_DIR`，`cargo test -p shimmer-decode --release --test samples -- --ignored`。
- 对比页：设 `SHIMMER_GOLDEN_REPORT=<目录>`（放在 `.tmp\<ChangeId>\` 下），生成 `index.html`，每个用例并排参考图、新结果、差异热图。
- 更新参考图：只能逐个列出，`SHIMMER_GOLDEN_UPDATE=scene/case,...`；`missing` 只补没有参考图的用例。没有"全部更新"。更新须按验证分级规范的受控流程，附新旧对比页给负责人看。

## 11. 已知限制

- RAW 高光：LibRaw 用截断（`highlight = 0`），过曝区域没有重建，可能偏色；以后可改为混合或重建模式。
- 基础观感曲线（`BASE_LOOK_EV` = 1.1 档、`SHOULDER_START`）按 12 张样张与相机内嵌预览的平均亮度差（中位数约 0.6 档）从 0.5 调到 1.1，仍是初值，要等负责人看了 V12 对比页再定。
- 跳过的项（第 8 节）只在 `Prepared.skipped` 和 `PhotoViewer::skipped` 里；契约的 `renderPreview`、`measure` 回复里没有放跳过清单的位置。
- 有损 DNG、deflate 压缩 DNG、JPEG XL DNG、Sigma X3F：LibRaw 编译时没有开相应的库，打不开。
- macOS：LibRaw 没有 OpenMP（苹果的 clang 不带），解码单线程；子进程的内存上限没有实现。**macOS 未验证**。
- GPU：只在软件渲染（WARP）上验证过，真显卡**待实测**。
- 旧的 N04 渲染器（`AutoRenderer`、`CpuRenderer`、`GpuRenderer`、`Params`、`PreviewSource`）从 `CORE-20261216-02` 接空壳应用起不再被应用使用（应用改走 `prepare` + `AutoPipeline`），代码仍在 `shimmer-core` 里，删除另行安排。
- 打不开的原因已按界面语言显示（原因代码，第 7 节）。解码的提示（`meta.warnings`，如"内容可能已损坏""照片数据不完整"）仍是子进程直接给的中文句子，英文界面上也显示中文。
- 解码缓存（第 6 节）：整图像素不校验，磁盘坏块或别的程序改了缓存文件的像素区不会被发现（文件头和缩小图有校验）；导出（N09）要不要在用缓存前核对一遍、或直接从原图重新解码，由 N09 定。缓存按照片的完整路径算键，同一张照片换了位置或改了名会再解一次、再占一份，旧的一份等超过上限时才删。已成像的图（JPEG、PNG、TIFF）每像素 16 字节，缓存比原文件大很多（2400 万像素约 370 MB），默认上限 2 GiB 只够放几张。"清空缓存"只有函数（`DecodeCache::clear`），界面入口在 N08；缓存目录里是照片的解码结果，将来写隐私说明时要写上。
- 解码缓存在 macOS 上**未验证**（映射、`app_cache_dir`）。Unix 上别的程序把映射着的缓存文件截短，读到那一段时进程会收到 SIGBUS 而退出；我们自己从不原地改缓存文件（只写新文件再改名、删除），正常使用不会遇到。Windows 上映射着的文件删不掉、也不能被改名覆盖，淘汰和清空时跳过，下次再删。
