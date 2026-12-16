# IO 文件访问与项目包——设计

> 对应需求：`IO-20261216-02`（N07）；方案来源：`IO-20261216-01`<br>
> 代码：`src/crates/shimmer-io/`<br>
> 状态：第一段（文件访问层）已实现；第二段（项目包本身）等契约 v1（`CORE-20261216-01`）的类型提交后实现

本文写给要调用文件访问层的模块：内核（N06）、主界面（N08）、导出（N09）、共享目录（N10）。
每节标明接口是否**已稳定**（以后只加不改）、**可能会变**（第二段接入契约时调整）。

## 1. 总原则

1. **只有一个地方能碰文件**：产品代码里所有文件读写都经过 `shimmer_io::Fs`。直接调用标准库文件接口的只有底层
   `backend/std_fs.rs`；`tests/fs_access_static.rs` 每次 `cargo test` 都会检查（例外清单见第 9 节）。
2. **原图只读，靠类型保证**：
   - 照片和照片文件夹是 `SourcePath`，只能读。写类操作不接受它，写错地方编译不过（`location.rs` 里有两个 `compile_fail` 示例作证）。
   - 程序能写的地方只有 `WritableRoot`（项目包、缓存）里的 `WritablePath`，以及只能新建、永不覆盖的 `ExportPath`。
   - 运行时再加一道：扫描过、加入过的照片文件夹会被登记（`Fs::protect_source`），之后任何写入落在里面都被拒绝
     （报"无权限"），即使有人把项目包建在了照片文件夹里。
3. **界面永远不等文件**：每个操作都在后台线程执行，有期限（默认 15 秒）、可取消，返回 `IoTask`。
4. **不做内存映射**：读进内存或分段读。
5. **任何文件错误都不会让程序退出**：所有错误按第 3 节分类返回；后台操作里的 panic 被接住并报"其他"。

## 2. 公开接口

### 2.1 入口和任务（已稳定）

| 接口 | 说明 |
|---|---|
| `Fs::new(FsConfig)` | 建访问层。可以克隆，克隆的是同一个（共用线程池）。应用里只建一个 |
| `FsConfig { default_timeout, min_threads, max_threads, os_error_classifier }` | 默认 15 秒、2～32 个线程；`os_error_classifier` 由应用装上平台的系统错误码表（第 3 节） |
| `Opts::default().timeout(d).cancel(&token)` | 单次操作的期限和取消令牌 |
| `IoTask<T>` | `.wait()` 阻塞等待；也实现了 `Future`，可以在任何异步运行时（Tauri 的命令）里 `.await`。最晚在期限到时有结果 |
| `CancelToken` | `cancel()` 后所有登记了它的操作立即以"已取消"结束，后台在下一块数据之前停下 |

期限的含义：调用方最晚在"期限 + 调度时间"拿到结果（测试里不超过期限 + 1 秒）。底层被卡住的系统调用没法从外面打断，
那个线程会留在后台，结果被丢弃；线程池会补新线程（见第 8 节"已知限制"）。

### 2.2 位置（已稳定）

| 类型 | 能做什么 |
|---|---|
| `SourcePath::new(p)` | 照片或照片文件夹。`join`、`parent`。只能读 |
| `WritableRoot::project_package(p)` / `WritableRoot::cache(p)` | 可写根目录。`join(相对路径)` 得到 `WritablePath`；不接受绝对路径、`..`、盘符 |
| `WritablePath` | `join`、`parent`（到根为止）、`relative` |
| `ExportDir::new(p).file(文件名)` | 导出位置里的一个文件（只能是一个路径段），得到 `ExportPath` |

### 2.3 操作（已稳定）

| 操作 | 接受的位置 | 说明 |
|---|---|---|
| `metadata`、`exists` | 任何可读位置 | `exists` 只有"不存在"算 false，离线等仍是错误 |
| `list_dir` | 任何可读位置 | 一次取回；大目录用 `scan_folder` |
| `read_range(p, offset, len)` | 任何可读位置 | 分块读，可取消 |
| `read_all(p, max_bytes)` | 任何可读位置 | 超过上限不读，报"其他" |
| `write_atomic` | `WritablePath` | 临时文件 + 落盘 + 改名替换。任何时刻被强制结束，目标要么是旧内容、要么是新内容 |
| `write_new_atomic` | `WritablePath` | 同上但不覆盖：目标已存在时失败，`is_already_exists()` 为真 |
| `rename` | `WritablePath` → 同一根目录下的 `WritablePath` | 目标已存在时替换 |
| `remove_file`、`remove_tree` | `WritablePath` | `remove_tree` 不能删根目录本身 |
| `create_dir_all` | `WritablePath` | |
| `cleanup_temp_files(root, older_than)` | `WritableRoot` | 清理遗留的临时文件（`.<名字>.<随机>.shimmer-tmp`），只删早于 `older_than` 的 |
| `export_new` | `ExportPath` | 原子地新建，**永不覆盖**；同名已存在时失败，由调用方换名重试（N09 负责加序号） |
| `protect_source` | `SourcePath` | 登记照片文件夹；`scan_folder`、缩略图生成会自动登记 |

### 2.4 扫描（已稳定；扫描结果缓存在第二段）

`Fs::scan_folder(&SourcePath, ScanOptions) -> Scan`，在单独的线程里扫：

- 只扫这一层，子文件夹作为 `EntryKind::Folder` 列出。
- 分类按扩展名：`Photo { raw }`、`Video`、`Other`、`Folder`；扩展名表在 `scan.rs` 的常量里。是否真能解码由内核报告。
- 忽略 `._*`、`.DS_Store` 和本程序的临时文件（计数在 `Finished { ignored }` 里）。
- **不读任何文件的内容**：大小和修改时间来自列目录本身（测试用访问记录证明扫描期间没有打开过任何文件）。
- 事件：`Batch(Vec<ScanEntry>)`、`Finished { listed, ignored }`、`Failed(IoError)`、`Cancelled`。第一批最多 64 项就送出，之后每批最多 512 项或每 100 毫秒。
- `ScanControl`：`pause`、`resume`、`cancel`。没暂停却超过 `stall_timeout`（默认 15 秒）没有进展时，`next_event` 返回一次"超时"失败。
- `ScanEntry` 可序列化给界面（`name`、`kind`、`size`、`modified_ms`；`path` 不序列化，界面要用时由命令层另给）。

### 2.5 指纹和照片状态（比较规则已稳定；`Fingerprint` 的字段名可能随契约调整）

- `Fs::quick_fingerprint(p)`：大小 + 修改时间 + 头尾各 64 KB 的 XXH3-128。
- `Fs::full_hash(p)`：整个文件的 XXH3-128，分块、可取消。大文件请给足期限。
- `fingerprint::compare(a, b) -> Identity`：
  1. 大小或快速哈希不同 → `Different`；
  2. 两边都有完整哈希 → 以它为准；
  3. 两边都有拍摄信息且同一字段都有值却不同 → `Different`；
  4. 修改时间相同（或一边没有）→ `Same`，否则 → `Likely`。
- `Fs::check_photo(p, stored) -> PhotoCheck { state, current }`，`state` 是：
  - `Online { identity }`：在原处，内容没变；
  - `Offline { reason }`：不存在、离线或超时。编辑记录照常保留；
  - `Replaced`：同一路径上内容换了。**界面提示用户，不自动套用原来的编辑**；
  - `Unreadable { reason }`：在，但读不了（无权限、被占用……）。
  - 快速比较是 `Likely` 且存的指纹有完整哈希时，自动再算一次完整哈希确认。
- 拍摄信息（`CaptureInfo`：拍摄时间、机型、尺寸）由解码器（N06）读出后填入，本模块只比较。

### 2.6 项目锁（已稳定）

`Fs::lock_project(&WritableRoot(项目包), app_version) -> LockOutcome`：

- `Acquired { lock, took_over }`：拿到锁。`took_over` 有值表示上一个实例没有正常退出，锁被接管（可在界面上提示"上次没有正常关闭"）。
- `ReadOnly { holder }`：别的实例正在写，只读打开并提示。
- 机制：项目包里的 `.shimmer-lock` 用操作系统的独占锁锁住（`File::try_lock`），持有者进程结束时系统自动释放，
  所以"对方在不在"不靠猜；`.shimmer-lock.json` 记持有者信息和每 5 秒一次的心跳，正常释放时删除。
- 文件系统不支持加锁时（部分网络共享），退回心跳：30 秒内更新过就认为对方还在。

### 2.7 缩略图缓存（已稳定；解码器由 N06 实现）

- `ThumbCache::new(fs, WritableRoot::cache(..))`；`get(key)`、`put(key, thumb)`、`get_or_make(src, fp, max_edge, decoder)`、`prune(max_bytes)`。
- 键：`ThumbCache::key(指纹, 边长, 解码器版本)`，含缓存格式版本。照片内容、解码器或格式一变，键就变，旧条目自然失效。
- 存放：`<缓存>/thumbs/v1/<键前两位>/<键>.thumb`，文件头 `SHTB` + 版本 + 格式 + 宽高。头坏了当作没有并删掉。
- 清理：按最近使用时间（命中时更新修改时间）保留到总量上限；旧版本目录整个删掉。
- **内核要实现的接口**：

  ```rust
  pub trait ThumbnailDecoder: Send + Sync {
      fn version(&self) -> u32;
      fn make_thumbnail(&self, src: &mut dyn SourceReader, max_edge: u32) -> Result<Thumbnail, String>;
  }
  pub trait SourceReader { fn size(&self) -> u64; fn read_at(&mut self, offset: u64, len: usize) -> Result<Vec<u8>, IoError>; }
  ```

  解码器只通过 `SourceReader` 按偏移量读原图（RAW 的内嵌预览图通常只要读一小段），不拿路径、不自己开文件。
  视频和其他文件不会被交给解码器，也不会被打开。

## 3. 错误分类（已稳定，计划 2.4 冻结）

| 分类 `ErrorKind` | 含义 | 可重试 |
|---|---|---|
| `Offline` 离线 | 网络断开、共享不可达、驱动器未就绪；读到一半连接断开 | 是 |
| `Timeout` 超时 | 期限内没完成 | 是 |
| `PermissionDenied` 无权限 | 系统拒绝；或访问层拒绝写入（目标在照片文件夹里、跳出可写根目录） | 否 |
| `NotFound` 不存在 | 文件或目录不在了 | 否 |
| `Busy` 被占用 | 别的程序独占打开或锁住 | 是 |
| `Cancelled` 已取消 | 调用方取消 | — |
| `DiskFull` 磁盘满 | 含配额用尽 | 否 |
| `Corrupt` 内容损坏 | 读到的内容不完整或格式不对 | 否 |
| `Other` 其他 | 以上都不是；"目标已存在（不覆盖）"也在这里，用 `is_already_exists()` 区分 | 否 |

- `IoError` 带：分类、操作（`Op`）、路径（给界面显示）、标准库的错误种类、系统错误码。
- **写日志用 `Display` 或 `Debug`**：只带路径的短标识（`*.arw#1a2b3c4d`：扩展名 + 不可逆的哈希），不带完整路径。
- 给界面的可序列化形式：`IoErrorView { kind, op, path, retryable }`。
- 分类先看系统错误码（平台的表，由应用装上），不认识再看标准库的错误种类。标准库不认识 Windows 的"共享冲突"（32）、
  "锁冲突"（33）和多数网络错误码，所以 Windows 上必须装上平台的表，否则它们会被分成"其他"。
  平台的表是 `shimmer_platform::fs_errors::classify_os_error`（Windows：2/3 不存在，5/19 无权限，32/33 被占用，
  15/21/51/53/54/55/59/64/67/1006/1222/1231/1232/1236 离线，121/1460 超时，39/112/1295 磁盘满，23 内容损坏；
  macOS：ENXIO、EHOSTDOWN 离线，EBUSY 被占用，EDQUOT 磁盘满）。**应用外壳还没有装上它**（第二段做），
  在那之前 Windows 上真实的"被占用"会报成"其他"。

## 4. 原子写和崩溃安全

- 临时文件和目标在同一目录：`.<目标名前 80 个字符>.<16 位随机>.shimmer-tmp`。写完 `sync_all` 后改名替换。
- Windows 上目标被杀毒、索引短暂打开时改名会失败：遇到"无权限"或"被占用"重试 5 次（10、20、40、80、160 毫秒）。
- 改名后对目录做 `fsync`（macOS 上有效；Windows 打不开目录，跳过）。
- "不覆盖"的写入用硬链接（目标存在时系统保证失败）；文件系统不支持硬链接时退回"先确认不存在再改名"，
  两步之间有极短的空档，别的程序恰好此刻建了同名文件会被覆盖。这只影响导出到 FAT 盘或部分网络共享。
- 调用方已经拿到"超时"或"已取消"后，后台不会再把临时文件换上去。
- 强制结束测试：子进程不停地原子写 8 个文件（1～300 KB），父进程在随机时刻（50～400 毫秒）强制结束它，
  每次检查所有文件都能解析、内容与序号一致，再清理临时文件。快速档 20 次随普通测试跑，慢速档 200 次。
- 覆盖不了的：断电时磁盘自己的缓存没落盘。

## 5. 线程

- 线程池可伸缩：有活而没有空闲线程时补一个，上限 32；空闲 30 秒的多余线程退出。
- 看门狗：全局一个线程，按期限结束超时的操作。
- 扫描：每次扫描一个线程。项目锁的心跳：每个锁一个线程。

## 6. 平台差异

- 超长路径：标准库在 Windows 上自动给超过 260 个字符的路径加 `\\?\`，测试覆盖了超过 260 个字符的读、扫描和写；`\\?\` 写法的路径也能用。
- 文件名大小写：Windows 和 macOS 默认不区分，Samba 可能区分。扫描结果与目录实际项数一致；照片身份靠指纹不靠文件名。
- Unicode 写法：macOS 上同一个名字有 NFC、NFD 两种写法。第二段做"项目里记的路径"和扫描结果的配对时统一成 NFC 再比较。
  测试 `macos_同一文件名的两种unicode写法` 在 macOS 的自动构建上验证查找不区分两种写法。**macOS 未验证**。
- 系统错误码表：见第 3 节，放在 `shimmer-platform`；macOS 的部分 **macOS 未验证**。
- `shimmer-io` 本身与平台无关（`tools/dev/check-platform-independence.ps1` 检查）。

## 7. 隐私

- 日志里路径一律用短标识（`PathTag`），不记完整路径和文件名。
- 照片内容不进日志；访问层只记录操作种类和错误分类。

## 8. 已知限制

- **线程上限**：同时卡住的操作超过 32 个时，新的操作（包括本地文件）要排队到有线程回来；它们仍然按各自的期限返回"超时"，
  不会卡住界面，但在那段时间里本地操作也会失败。共享目录专用的线程池（按卷分开）留给 N10。
- 只改了文件中间、大小和修改时间都没变的替换，快速检查认不出；有完整哈希时 `check_photo` 只在修改时间变了时才去算。
- 真实 NAS 的行为（休眠唤醒、Samba 改写文件名、锁是否可靠）只用故障注入模拟过，**待实测**（N10）。

## 9. 静态检查的例外

`src/crates/shimmer-io/tests/fs_access_static.rs` 里的例外清单：

| 文件 | 理由 |
|---|---|
| `crates/shimmer-io/src/backend/std_fs.rs` | 访问层的底层，唯一入口 |
| `crates/shimmer-platform/src/logging.rs` | N04 的日志，写程序自己的日志目录，早于访问层；待迁移 |
| `crates/shimmer-platform/src/window.rs` | N04 建 WebView2 数据目录；待迁移 |
| `app/src-tauri/src/main.rs` | N04 性能测试模式写结果文件；待迁移 |

## 10. 第二段（等契约 v1）

- 项目包：打开文件夹自动建项目（再次打开得到同一个）、散图项目、项目描述和编辑文档的读写、资产存取、自动保存（1 秒内合并写入，退出前写完）、多种修法、版本比程序新时只读、不认识的文件原样保留。
- 给界面的命令和事件；命令行检查工具；默认项目位置（"文档\浮光\项目\"，`shimmer-platform` 提供）；应用外壳装上平台的系统错误码表。
- 强制结束测试扩展到自动保存（V2 的"丢失不超过最后 2 秒"）；接入 `verify.ps1`。
