# IO 文件访问与项目包——设计

> 对应需求：`IO-20261216-02`（N07）、`IO-20261216-01`（N10，共享目录）<br>
> 代码：`src/crates/shimmer-io/`<br>
> 状态：第一段（文件访问层）、第二段（项目包、命令行检查工具）、给界面的命令层（变更单 1，见 2.9 节）已实现；项目文件的类型来自契约 v1（`shimmer_contract::project`）

本文写给要调用文件访问层的模块：内核（N06）、主界面（N08）、导出（N09）、共享目录（N10）。
每节标明接口是否**已稳定**（以后只加不改）、**可能会变**（N08 接上界面、N06 接上解码器时可能调整）。

## 1. 总原则

1. **只有一个地方能碰文件**：产品代码里所有文件读写都经过 `shimmer_io::Fs`。直接调用标准库文件接口的只有底层
   `backend/std_fs.rs`；`tests/fs_access_static.rs` 每次 `cargo test` 都会检查（例外清单见第 9 节）。
2. **原图只读，靠类型保证**：
   - 照片和照片文件夹是 `SourcePath`，只能读。写类操作不接受它，写错地方编译不过（`location.rs` 里有两个 `compile_fail` 示例作证）。
   - 程序能写的地方只有 `WritableRoot`（项目包、缓存）里的 `WritablePath`，以及只能新建、永不覆盖的 `ExportPath`。
   - 运行时再加一道：扫描过、加入过的照片文件夹会被登记（`Fs::protect_source`），之后任何写入落在里面都被拒绝
     （报"无权限"），即使有人把项目包建在了照片文件夹里。
   - **程序自己的目录例外**：项目目录（`Library::new` 登记）和缩略图缓存目录（`ThumbCache::new` 登记）是程序自己的
     （`Fs::own_dir`，只在本模块内部调用，不对外开放）。用户打开"文档"、主目录或盘根这类**包含**它们的文件夹时，
     它们里面照样能写；照片文件夹里其他地方照样拒绝。例外只在"程序目录整个在照片文件夹之内"时成立：
     照片文件夹就是程序目录、或在程序目录里面时不算例外；登记过的照片文件本身永远拒绝。项目目录、缓存目录
     本身或其中的文件夹不能当照片文件夹打开（`open_folder` 报 `invalidInput`）。
     （修正前：打开包含项目目录的文件夹后，项目目录也被挡住，这个文件夹打不开，同一进程里其他项目的自动保存全部失败。）
   - "是否在照片文件夹里"的判断（`location::is_within`）先把两边规整再逐段比较：相对路径按当前目录补全（不访问磁盘）；
     `.`、`..` 按字面处理；Windows 上 `\\?\C:\` 与 `C:\`、`\\?\UNC\…` 与 `\\…` 相同，`/` 与 `\` 相同，路径段末尾的 `.` 和空格忽略；
     大小写按 Unicode 不分。认不出的写法见第 8 节。
3. **界面永远不等文件**：每个操作都在后台线程执行，有期限（默认 15 秒）、可取消，返回 `IoTask`。打开照片也走这里（第 11 节）。
4. **不做内存映射**：读进内存或分段读。
5. **任何文件错误都不会让程序退出**：所有错误按第 3 节分类返回；后台操作里的 panic 被接住并报"其他"。

## 2. 公开接口

### 2.1 入口和任务（已稳定）

| 接口 | 说明 |
|---|---|
| `Fs::new(FsConfig)` | 建访问层。可以克隆，克隆的是同一个（共用线程池）。应用里只建一个 |
| `FsConfig { default_timeout, min_threads, max_threads, os_error_classifier, hidden_attribute }` | 默认 15 秒、2～32 个线程；`os_error_classifier` 由应用装上平台的系统错误码表（第 3 节），`hidden_attribute` 由应用装上平台判断"隐藏"属性的函数（2.4 节） |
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
| `open_stream` | 任何可读位置 | 一块一块读大文件（`stream.rs`）：**每一块各有各的期限**，只要还在往前走就不算超时，停住才算；随时能取消，每块之后报进度 |
| `location_kind` | 路径 | 本机硬盘、网络位置还是移动盘，见 2.11 |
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
| `export_probe` | `ExportDir` | 出图前试一下这里能不能不覆盖地换名字（空的临时文件，试完删掉）；不支持时错误种类是 `Unsupported` |
| `export_begin` → `ExportFile` | `ExportDir` | 分段写的导出文件（`Write` + `Seek`），写完 `commit` 才出现正式名字，**永不覆盖**；大图不用整个放进内存。另有 `export_create_dir`、`export_free_space`、`cleanup_export_temp`。见 `IO-导出.md` 第 3 节 |
| `protect_source` | `SourcePath` | 登记照片文件夹；`scan_folder`、缩略图生成会自动登记 |

### 2.4 扫描（已稳定；扫描结果缓存在第二段）

`Fs::scan_folder(&SourcePath, ScanOptions) -> Scan`，在单独的线程里扫：

- 只扫这一层，子文件夹作为 `EntryKind::Folder` 列出。下面三种文件夹不列（`UI-20261216-02` 变更单 2，`scan.rs` 的 `skip_folder`），计入 `ignored`：
  - 名字以 `.` 开头的（所有系统）；
  - 带 Windows"隐藏"属性的：由 `FsConfig::hidden_attribute` 判断，应用装上平台的 `shimmer_platform::fs_attrs::is_hidden`，没装时只看名字；
  - 名字以 `.shimmer` 结尾的（浮光的项目包，不分大小写）。

  只影响列不列：直接打开、直接扫描这样的文件夹照常。只管文件夹，隐藏的照片文件照旧列出；`classify_name` 对名字的判断没有变。
- 分类按扩展名：`Photo { raw }`、`Video`、`Other`、`Folder`；扩展名表在 `scan.rs` 的常量里。是否真能解码由内核报告。
- 忽略 `._*`、`.DS_Store` 和本程序的临时文件（计数在 `Finished { ignored }` 里）。
- **不读任何文件的内容**：大小、修改时间和"隐藏"属性来自列目录本身，不为每一项另外访问磁盘（测试用访问记录证明扫描期间没有打开过任何文件）。
- 事件：`Batch(Vec<ScanEntry>)`、`Finished { listed, ignored }`、`Failed(IoError)`、`Cancelled`。第一批最多 64 项就送出，之后每批最多 512 项或每 100 毫秒。
- `ScanControl`：`pause`、`resume`、`cancel`。没暂停却超过 `stall_timeout`（默认 15 秒）没有进展时，`next_event` 返回一次"超时"失败。
- `ScanEntry` 可序列化给界面（`name`、`kind`、`size`、`modified_ms`；`path` 不序列化，界面要用时由命令层另给）。

### 2.5 指纹和照片状态（已稳定）

- 指纹的类型就是契约的 `shimmer_contract::project::Fingerprint`（`size`、`modifiedAt`、`quickHash`、`fullHash`、`captureTime`、`camera`、`width`、`height`），
  本模块只负责算和比。`quickHash` 为空串表示"还没算"（打开单张照片、扫描列目录时只有大小和修改时间），由 `fingerprint::pending`、`is_pending` 处理；
  这个约定契约里没有写明，已报给 N05。
- `Fs::quick_fingerprint(p)`：大小 + 修改时间（RFC 3339，毫秒，UTC）+ 头尾各 64 KB 的 XXH3-128（32 位十六进制）。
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
  - 快速比较是 `Likely` 且存的指纹有完整哈希时，自动再算一次完整哈希确认。完整哈希读不出来时状态停在 `Likely`，
    `current` 为空：调用方不得改动记下的指纹（记下新的修改时间、丢掉完整哈希之后，就再也认不出内容换过）。
  - 修改时间只存到毫秒。修改时间相同（同一毫秒）且快速指纹相同时直接判 `Same`，不算完整哈希。
- 拍摄信息（拍摄时间、机型、尺寸）由解码器（N06）读出后填进指纹，本模块只比较。
- 给界面的形式都是 camelCase：`PhotoState` 以 `state` 区分（`online`、`offline`、`replaced`、`unreadable`），`Identity` 是 `same`、`likely`、`different`。

### 2.6 项目锁（已稳定）

`Fs::lock_project(&WritableRoot(项目包), app_version) -> LockOutcome`：

- `Acquired { lock, took_over }`：拿到锁。`took_over` 有值表示上一个实例没有正常退出，锁被接管（可在界面上提示"上次没有正常关闭"）。
- `ReadOnly { holder }`：别的实例正在写，只读打开并提示。
- 机制：项目包里的 `.shimmer-lock` 用操作系统的独占锁锁住（`File::try_lock`），持有者进程结束时系统自动释放，
  所以"对方在不在"不靠猜；`.shimmer-lock.json` 记持有者信息和每 5 秒一次的心跳，正常释放时删除。
- 文件系统不支持加锁时（部分网络共享），退回心跳：30 秒内更新过就认为对方还在。信息文件在、但读不出或认不出内容时看它的修改时间；
  连修改时间都拿不到就当作对方还在，只读打开（宁可只读，不能两个实例同时写）。

### 2.7 缩略图缓存（已稳定；解码器由 N06 实现）

- `ThumbCache::new(fs, WritableRoot::cache(..))`；`get(key)`、`put(key, thumb)`、`get_or_make(src, fp, max_edge, decoder)`、`prune(max_bytes)`。
- 键：`ThumbCache::key(指纹, 边长, 解码器版本)`，含缓存格式版本。照片内容、解码器或格式一变，键就变，旧条目自然失效。
- 存放：`<缓存>/thumbs/v1/<键前两位>/<键>.thumb`，文件头 `SHTB` + 版本 + 格式 + 宽高。头坏了当作没有并删掉。
- 清理：按最近使用时间（命中时更新修改时间）保留到总量上限；旧版本目录整个删掉。`with_limit(字节)` 让它自己清：每存进去上限的二十分之一，
  就在后台线程里清到上限的 95%（启动后第一次存时也清一次，收拾上次留下的）。应用里的上限是 2 GiB（`thumbcache::DEFAULT_MAX_BYTES`）。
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

### 2.8 项目（可能会变：N08 接界面时可能加字段）

代码在 `src/project/`：`mod.rs`（库、项目、打开）、`edits.rs`（照片的编辑和修法）、`save.rs`（自动保存）、`sync.rs`（扫描核对）、
`locations.rs`（位置断开和恢复）、`relink.rs`（整批重新关联）、`pairs.rs`（RAW 和 JPEG 配对）；后三个见 2.11～2.13。
文件的格式、目录布局、读写校验都用契约的 `shimmer_contract::project`（`load_*` / `save_*`、`layout`），本模块只管磁盘、锁和保存时机。

**库**：`Library::new(fs, LibraryConfig { projects_dir, app_version, autosave_delay, registry })`，`with_thumbnails(cache, decoder)`。应用里只建一个；改了项目存放位置时用**同一个 `Fs`** 另建一个。
"本进程里打开了哪些项目"的登记表跟着 `Fs` 走（不在 `Library` 里），所以换了 `Library` 还认得已经打开的项目。

| 打开 | 规则 |
|---|---|
| `open_folder(文件夹)` | 项目包是 `<项目目录>/<文件夹名，清理后最多 60 字>-<路径键的 XXH3 前 8 位>.shimmer`。路径键：Windows 上 `/` 统一成 `\`，去掉末尾分隔符，Windows 和 macOS 上转小写。包里的来源不是这个文件夹（极少的哈希冲突）时依次试 `-1`…`-15`。第一次打开时建项目包；再次打开得到同一个项目、同样的照片编号。给的是 `.shimmer` 时等于 `open_project` |
| `open_photos(照片…)` | 都进"散图"项目（`<项目目录>/散图.shimmer`）。每张照片一个 `files` 来源；不是照片的跳过；已有的照片沿用原来的编号，`summary().added` 是这次新加入的 |
| `open_project(项目包)` | 必须是已有的 `.shimmer` |

- 打开时：登记照片来源为只读（`protect_source`）；拿项目锁，拿到锁就清理遗留的临时文件；读 `project.json`。
- **只读的两种原因**（`summary().readOnly`）：`locked`（另一个实例在用：什么都不写，编辑在内存里可以试，但不保存）；
  `newerVersion`（项目描述是更新的小版本：项目描述不写回，星级、旗标、修法列表改不了；照片的编辑文件各自按自己的版本决定，照常保存）。
- **打不开**（`OpenError`）：`unsupportedVersion`（主版本更新、读不懂）、`unreadable`（损坏、被删）、`invalidInput`、`io`。这些情况下**不覆盖任何文件**。
  列不出 `photos/`（超时、无权限、掉线……）也是打不开（`io`）：这份清单决定哪些照片"没编辑过、不用读磁盘"，
  不完整时一改就会把原来的编辑整个盖掉。
- **读失败不当成"没有"**：只有确实不存在才当成"没编辑过"或"新项目"。`project.json`、`photos/`、`edit.json` 报"不存在"时再核实一次
  （`confirm_missing`：从上一级往上找第一个列得出来的目录，里面确实没有这一项才算）；整个项目包不见了（盘拔掉、共享断开）按"离线"报错。
- **同一个项目在本进程里只有一份**：再次打开拿到同一个 `Project`，否则后一份会被自己进程的项目锁挡成只读。
  - 从查登记表到登记，同一个项目包只让一处走（按项目包的键一把锁）：两处同时第一次打开时，后来的等先来的打开完，拿到同一个。
  - 正在关闭、或最后一份刚被丢掉还在写盘时再打开：等它写完、放掉锁之后重新打开；关不成（有内容写不进去，项目还开着）时就给还开着的那个。
  - `open_folder` 先看这个文件夹的项目是不是正开着，是就给它，不管项目包放在哪里（改过项目存放位置也一样）；关掉之后才按现在的存放位置找。
- 项目描述被删时按项目打开报错；按文件夹打开会重新建一个（旧的照片编辑目录原样留着，但新项目的照片编号不同，不会自动认回，见第 8 节）。
- **照片的编辑**：第一次用到时才读 `photos/<编号>/edit.json`。不存在时是一份新的（一种修法 `v1`，"修法 1"）；更新的小版本只读；读不懂或损坏时这张照片报
  `editsUnreadable`，其他照片照常。没改过的照片不写编辑文件。
- **不认识的内容原样保留**：契约类型的 `extra` 字段带回未知字段；包里不认识的文件和目录不读、不删、不改。
- **照片的状态**（`ok`、`offline`、`unreadable`、`replaced`）只在内存里，不写进项目描述（契约里没有这个字段）；打开后、扫描核对之前都是 `ok`。

**操作**（都在调用线程里立即改内存，写盘交给自动保存）：

| 接口 | 说明 |
|---|---|
| `summary()`、`describe(ids)` | 概况和照片信息（`PhotoView`：编号、文件名、种类 raw/raster、格式、拍摄时间、宽高、大小、星级、旗标、状态和原因、修法、当前修法、是否改过、编辑只读的原因） |
| `scan(opts, sink) -> ScanControl` | 见下 |
| `set_rating(0..=5)`、`set_flag(none/pick/reject)` | 配成一对的 RAW 和 JPEG 两张一起写（2.13） |
| `photo_target(照片)` | 打开照片要用的：路径、项目里记着的指纹、那个位置是不是已知连不上 |
| `location()`、`check_locations()` | 照片所在的位置，见 2.11 |
| `relink_folder(文件夹, 取消, 进度) -> RelinkReport` | 整批重新关联，见 2.12 |
| `variants`、`create_variant(照片, 复制自, 名字)`、`delete_variant`、`set_active_variant`、`rename_variant` | 新修法编号是下一个空闲的 `v<n>`，默认名"修法 n"，成为当前修法；不能删最后一种 |
| `edit(照片, 修法, 请求 JSON) -> 回复 JSON` | 通用操作接口（`docs/03-规范/契约/通用操作接口.md`），每种修法一个 `Engine`，撤销历史各自独立、不保存。只读时编辑类命令回 `readOnly`。应用里不用它（编辑走 `edit_command`，见 2.9 节），命令行检查工具和测试用 |
| `engine(照片, 修法, 要改) -> Arc<Mutex<Engine>>`、`mark_edited(照片)`、`has_photo(照片)` | 给应用外壳的 `edit_command` 共用引擎（与 `edit` 是同一个）。拿到引擎的一方锁住它执行命令，文档变了之后调 `mark_edited`，约 1 秒后由自动保存线程写盘。拿到引擎后的命令不再经过项目层，所以调用方要说明用途：**要改**（修改、撤销、重做）时，项目被另一个实例占用、编辑文件只读回 `readOnly`；**只看**时照样给（只读项目能看不能改）。读不懂时回 `editsUnreadable`，项目已关闭时都回 `readOnly`。被占用的项目 `mark_edited` 什么也不做 |
| `document(照片, 修法)` | 当前文档 |
| `relink(照片, 新位置) -> Identity` | 用户给出移走或改名后的位置；`same`、`likely` 时改过去，`different` 时不改 |
| `accept_replacement(照片)` | 用户确认被替换的文件还是这张，保留编辑 |
| `thumbnail(照片, 修法, 边长)` | 阻塞；按原图出缩略图（修法暂不起作用，要等 N06 能渲染） |
| `flush()`、`has_unsaved()`、`close()`、`close_anyway()`、`is_closing()`、`is_closed()` | `close` 写完并释放锁，几处同时关闭时后来的等先来的结束再返回；有内容写不进去时返回 `CloseError`、项目不关（见下面"关闭时写不进去"）。`is_closing` 只在关闭进行中为真，关完后 `is_closed` 为真，关不成时两个都是假；都不拿锁。`Project` 最后一个克隆被丢掉时按 `close_anyway` 做。扫描进行中时扫描线程也拿着一份克隆，所以要确定写完请调 `close`，不要只丢掉自己那份。`has_unsaved` 在写盘**开始**时就变成 `false`，确定写完用 `flush` 或 `close`。开始关闭之后，所有修改都回 `readOnly`，不会"返回成功却没保存" |
| `on_event(f)` | `photoStatus`、`photoStatuses`（几张一起变，整个文件夹断开时一个事件说完）、`location`、`pairs`、`saveFailed`（带 `IoErrorView`；写盘出错会自动重试，内容不合契约时分类为 `other`、不自动重试）、`saveRecovered` |

**扫描**：每次一个线程。先列文件夹（只一层；子文件夹作为 `folders` 列出，隐藏的和项目包除外，见 2.4；打开它是另一个项目），新照片立即加入（指纹只有大小和修改时间），
大小和修改时间没变的直接算 `ok`，不在了的算 `offline`；然后逐张核对（读头尾算快速指纹，`check_photo`）。事件（以 `type` 区分）：
`batch { photos, folders, others, pairs }`（`pairs` 是配对变了的照片，没有时不写）、`done { listed, ignored, photos, added, offline }`、`failed { error }`、
`checked { checked, ok, replaced, offline, unreadable }`、`cancelled`。可以暂停、继续、取消。
扫描线程先放掉自己那份 `Project` 再发 `checked` / `cancelled`：收到它们就说明扫描已经放手。
核对到一半发现文件夹连不上时，里面剩下的直接算离线，不一张一张地等。照片按编号和路径都有索引，列目录和核对的用时和张数成正比（第 12 节）。
加入时没拿到大小和修改时间的照片（列目录时读不到）没有可比的东西，核对时补上指纹，不算 `replaced`。

**自动保存**：每个可写的项目一个线程（`shimmer-autosave`）。改动标记"脏"，最早的改动满 1 秒（`AUTOSAVE_DELAY`）就写：
项目描述、每张改过的照片各一个文件，都用原子写。写失败时改动留着，2 秒后重试，并发 `saveFailed`；重试成功发 `saveRecovered`。
项目描述在锁外生成文本（几万张照片时要几百毫秒以上，占着锁会把界面的操作挡住）。扫描核对陆续补上的指纹不逐张标记：
攒至少 1 秒、并且不短于上次写项目描述用时的 10 倍才标记一次，核对完或取消时一起标记；没来得及存的下次打开重新算。用户的改动照样 1 秒内写。
内容不合契约（程序自己的缺陷）时不写盘、发 `saveFailed`、不自动重试（重试也一样）；那张照片再次改动、`flush` 或关闭时再试，写成后发 `saveRecovered`。
强制结束时丢失的最多是最后约 1 秒加一次写盘的时间（测试的门槛是 2 秒，见第 4 节）。

**关闭时写不进去**：`close()` 返回 `CloseError { projectId, unsavedProject, unsavedPhotos, error }`（项目描述有没有写成、哪些照片的编辑没写成、第一个出错的原因），
**项目保持打开**：内容还在内存里、还能改、项目锁还拿着、自动保存每 2 秒接着重试，可以过一会儿再关。同时照常发 `saveFailed`。
选"保持打开"而不是"关掉、把没写成的内容交给调用方"：内容的格式、写到哪里、什么时候重试都是项目自己的事，交出去等于让每个调用方各写一套重试；
而且锁一放，别的实例就能写，再补写会互相盖掉。代价是写不进去的项目关不掉，所以另有 `close_anyway()`：再写一次，不管写没写成都关，返回丢了什么，只在用户明确放弃时用。
`Project` 被直接丢掉时没有人能接着重试，写不成的内容只能记日志，所以要关项目请调 `close()`。

### 2.9 给界面的命令（N08 已接上）

应用外壳 `src/app/src-tauri/src/project_cmd.rs`（计划变更单 1）。逻辑在不依赖 tauri 的 `Hub` 里，命令只是转发；启动时 `manage`
建文件访问层（装上平台的系统错误码表，第 3 节）、项目库（项目放"文档/浮光/项目"，命令行给了 `--data-dir` 时放 `<数据目录>/projects`）、
缩略图缓存（`<数据目录>/cache`），并用 `EditSession::set_store` 把 `Hub` 装到 `edit_command` 上。

- **路径令牌**：界面不接触路径。选文件夹、选照片（`project_pick_folder` / `project_pick_photos`，用 `tauri-plugin-dialog` 弹系统对话框，只在 Rust 里调用，
  不给网页开插件权限，不初始化 `tauri-plugin-fs`）和扫描结果里的子文件夹得到的是随机令牌，打开时交回来；同一路径同一个令牌；
  不认识的令牌回 `unknownToken`；最多记 10 万个，超过时清掉最早的一半（界面再选一次即可）。
- **项目**：`project_open_folder` / `project_open_photos` / `project_open_project`（返回 `ProjectSummary`，带只读原因）、`project_close`（有内容写不进去时回 `notSaved`，见下）、
  `project_subscribe`（照片状态、保存失败事件，Channel）、`project_describe`、`project_scan`（事件走 Channel，返回扫描编号）、`project_scan_control`、
  `project_set_rating`、`project_set_flag`、`project_accept_replacement`、`project_relink`、`project_thumbnail`（二进制）、
  修法 `project_variants` / `project_create_variant` / `project_delete_variant` / `project_set_active_variant` / `project_rename_variant`，共 20 个。
  N08 接界面时补了：`project_open_known`（按编号打开最近的项目）、`project_parent`（上一层文件夹的令牌，上一层在本机记录里打开过才有，否则 null；`UI-20261216-02` 变更单 1）、`project_cards`（最近项目的概要，不打开项目）、`project_photo_ids`（令牌换照片编号）、
  `projects_location` / `projects_location_set`、`settings_load` / `settings_save`、`startup_photos`（调试构建的 `--open`）；打开照片、预览、按编辑文档出缩略图和缓存在 `view_cmd.rs`，
  界面用的缩略图是 `view_thumbnail`（见 `UI-主界面.md` 6.2、6.3）。
  错误是 `{code, message}`，与 `ProjectError` / `OpenError` 相同；另有 `unknownProject`、`unknownToken`、`unknownScan`、`invalidValue`。
- **编辑只走 `edit_command`**（CORE-20261216-01 的通用操作接口，界面、测试、AI 同一个入口），不另开项目编辑命令。
  `Hub` 实现 `DocumentStore`：`DocRef { photoId, variantId }` 不带项目编号（照片编号是随机的 64 位，跨项目唯一），
  在打开的项目里按照片编号找到唯一的项目，再用 `Project::engine` 取那种修法的引擎；外壳传来的用途 `Purpose::Edit`（修改含 `batch`、撤销、重做）对应"要改"，`Purpose::View`（其余）对应"只看"。错误换成通用接口的错误码，`args.projectError` 带项目层原来的错误码：

  | 情况 | `code` | `field` |
  |---|---|---|
  | 没有打开的项目里有这张照片（含项目没打开、已关闭） | `unknownDocument` | `doc.photoId` |
  | 几个打开的项目里都有这个编号（碰撞，几乎不会发生；不猜） | `invalidValue` | `doc.photoId` |
  | 没有这种修法 | `unknownDocument` | `doc.variantId` |
  | 要改，但项目被另一个实例占用或编辑文件只读（只看时照样给引擎） | `readOnly` | `doc` |
  | 项目正在关闭或已关闭（看和改都不给） | `readOnly` | `doc` |
  | 编辑文件读不懂 | `invalidDocument` | `doc` |
  | 读编辑文件出错（`args.io` 带细节） | `unknownDocument` | `doc` |

  `changed`（文档变了）时只调 `Project::mark_edited` 做记号，写盘由自动保存线程在后台做。`changed` 被调用时还拿着引擎锁，
  而自动保存是"先拿项目状态的锁、再读引擎"，所以 `changed` 不能去问项目：照片属于哪个项目在 `engine` 时记进一张只查表的小表，
  `mark_edited` 也只写一把里面不再拿锁的小锁（`Shared::external_marks`），由保存线程（和 `flush`、`close`、`has_unsaved`）并进待保存的列表。
- **关闭项目**（`project_close`）：先写完再从打开的项目表里移除。写的这段时间里来的修改回 `readOnly`；另一次关闭、窗口关闭都等它写完。
  有内容写不进去时回 `{code: "notSaved", message, unsaved: CloseError}`，项目留在表里、还能改，界面给"再试一次""先不关"和"放弃这些修改并关闭"（`UI-主界面.md` 第 5 节）；放弃时带 `discard: true` 再调一次（再写一次，写不成也关）。
  正在关的项目又按编号打开（`project_open_known`）时，等它写完再重新打开；那个位置上现在是另一个正开着的项目时只回"找不到"，不碰它。
- **窗口关闭**（`CloseRequested`）：先把所有项目写一遍（`flush`）。都写成了就取消扫描、逐个关闭项目、释放锁，窗口照常关。
  有项目写不进去时**不关窗口**，写得进去的项目也照样开着：内容只在内存里，窗口一关就没了。外壳从 `close_subscribe` 的通道告诉界面
  `{type: "refused", unsaved: [CloseError…]}`，界面列出是哪些项目、什么原因，用户再试（`close_window`，等于再点一次关闭）或放弃（`close_window {discard: true}`，再写一次，写不成也关窗口）。
  界面能提示时（`close_ready` 带 `canPrompt`）每次关都拦；界面没有回应或出不了提示时，第二次放行（写不成的只能记日志），免得盘一直回不来时窗口关不掉；中间写成过（`saveRecovered`）则重新算第一次。`Destroyed` 时不管写没写成都关。
- 已知的小空档：界面在关闭之前拿到引擎、在关闭写完之后才改的那一次命令会返回成功但不保存（`changed` 时项目已关闭，只记日志）。
- **只读项目能看不能改**：CORE-20261216-01 在 `DocumentStore::engine` 上加了用途 `Purpose`（外壳先解析命令再决定），
  项目层据此对"只看"给引擎、对"要改"回 `readOnly`。只读项目的引擎不会写盘：`changed` 只在"改"成功之后调用，而"改"拿不到引擎；
  即使有人调用 `mark_edited`，被占用的项目也不记改动；编辑文件只读（来自更新版本）的照片，引擎自己也拒绝修改。

- **共享目录**（`IO-20261216-01`，`io_cmd.rs`）：`io_configure`（界面把副本上限、多久看一次位置告诉外壳；设置文件的格式由界面定，外壳不读）、
  `cache_info`、`cache_clear`、`originals_clear`、`project_relink_folder`（进度走 Channel，同一时间只有一个）、`project_relink_cancel`。
  `Watch` 是一条定时线程，按设置的间隔对每个打开的项目调 `check_locations`，从连不上变回来的在后台重新扫描一遍。
  重新关联之后项目包还叫旧文件夹的名字，本机记录记着新文件夹对应哪个项目包，所以再打开新文件夹得到的还是原来的项目。

### 2.10 命令行检查工具

`cargo run -p shimmer-io --bin shimmer-project -- <子命令>`：

| 子命令 | 作用 |
|---|---|
| `open <文件夹> --projects <项目目录>` | 打开文件夹（第一次时建项目），扫描核对，列出照片、状态、修法 |
| `photos <照片…> --projects <项目目录>` | 打开单张照片（散图） |
| `info <项目包>` | 同上，按项目包打开 |
| `check <项目包>` | 逐个文件检查：按契约读得出吗、版本、是否只读、遗留的临时文件、不认识的文件。只读，不改任何文件；有读不出的文件时退出码 1 |
| `edit <项目包> <照片编号> <请求 JSON 或 @文件> [--variant v2]` | 执行一条编辑命令，不主动保存，等自动保存写盘后退出；命令被拒绝、10 秒内自动保存没开始写、或写盘出错时退出码 1。`@文件` 从 UTF-8 文件读请求（Windows PowerShell 5.1 传参数时会丢掉 JSON 里的双引号） |

### 2.11 照片所在的位置（`IO-20261216-01`）

- **种类**（`LocationKind`：`local`、`network`、`removable`）：`\\服务器\共享` 和 `\\?\UNC\…` 看写法就知道，`\\?\C:\…` 不是共享。
  其余问系统（`shimmer_platform::volumes::classify`，启动时装进 `FsConfig`）：Windows 用盘符类型认映射的共享，移动硬盘在系统眼里也是"固定磁盘"，
  再问它接在什么总线上（USB、1394、存储卡）；macOS 看挂载表。都不访问那个位置里的文件，断开时也马上有结果；问不出来的按本机硬盘算（后果只是照片不先复制）。
- **状态**（`LocationState`）：`online`；`offline` 整个位置连不上或没有回应；`missing` 位置在、文件夹不见了（改名、移走）。没权限、被占用算 `online`：位置是在的。
- **定时看**：`Project::check_locations()` 对每个可能断开的来源文件夹问一次元数据，最多等 3 秒；本来好好的突然没回应时再等一次（可能刚从休眠醒来），免得误报。
  变了送 `location` 事件，断开时上面的照片一起标离线。默认每 30 秒一次，设置里可以改或关掉；扫描、核对时发现连不上也马上记下，不等下一次。
- 本机硬盘上的文件夹不定时看；扫描发现它不见了才会变成 `missing`。
- 看到"文件不存在"时（`Fs::explain`）再看一眼整个位置在不在：移动盘拔掉以后系统报的也是"找不到路径"，要说成断开，不能说成照片被删了。

### 2.12 整批重新关联（`IO-20261216-01`）

照片文件夹改了名、挪了地方、换了盘符，用户指出新的文件夹（只读、只看这一层）。参加的是照片文件夹里的全部照片，加上别处现在找不到的（散图只有后一种）。每张照片：

| 新文件夹里 | 结果 |
|---|---|
| 有同名的（不分大小写，写法完全相同的优先），指纹认得出是同一张 | 配上，路径改过去，修改跟着走 |
| 没有同名的或同名的内容不同，但有大小和快速哈希都相同的另一个文件 | 配上（换过名字） |
| 有同名的，内容变了 | 报告"内容变了"。**不套用原来的修改**：新文件以后作为没有修改的新照片出现；原来那一条留在旧路径上，显示离线，修改还在 |
| 有同名的，现在读不了 | 报告"没法核对"；路径改到新文件夹，读得了以后由扫描核对 |
| 都没有 | 报告"没找到"；路径改到新文件夹，以后补进来能接上，修改还在 |

一张都配不上、中途取消或连不上时什么都不改。改完要重新扫描一遍（外壳和界面会做）。

### 2.13 同时拍出的 RAW 和 JPEG（`IO-20261216-01`）

两张照片各有自己的编号、指纹和修改，互相把对方的绝对路径记在契约已有的 `companion` 字段里；两边互相记着才算一对（`PhotoView.companionId`）。扫描时配，`pairs.rs`。

| 同一个文件夹里 | 结果 |
|---|---|
| `IMG_1.ARW` + `IMG_1.JPG`（扩展名大小写、`.jpeg` 都行） | 配成一对 |
| `IMG_1.ARW` + `img_1.jpg`（名字大小写不同） | 不配，各占一格 |
| `IMG_1.ARW` + `img_1.arw` | 不配（两张都是 RAW） |
| 只有 RAW，或只有 JPEG | 单独一格 |
| 三个以上同名的照片（如 ARW、JPG、DNG） | 都不配：不猜哪两张是一对。以前配着的拆开 |
| `IMG_1.ARW` + `IMG_1.PNG`（或 TIFF、HEIC） | 不配：不是相机同时拍的 |
| `IMG_1.ARW` + `IMG_1.JPG` + `IMG_1.MP4` | RAW 和 JPEG 照样配，视频不算 |
| 不同文件夹里的同名文件（散图） | 不配 |

- 旧项目没有配对信息，打开后第一次扫描时自动配上。以前两张各标各的：星级取高的那个，旗标以 RAW 为准、RAW 没标过时用 JPEG 的。两张各自的修改都不动。
- 其中一张不在了（文件夹完整列完之后）就拆开，剩下的单独一格；一起断开时还是一对。拆开后星级和旗标各留一份，修改都在。
- 界面怎么合成一格、怎么切换见 `UI-主界面.md` 2.2、2.3。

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
  macOS：ENXIO、EHOSTDOWN 离线，EBUSY 被占用，EDQUOT 磁盘满）。应用外壳启动时在 `project_cmd::manage` 里装上（2.9 节）。
  命令行检查工具没有装（`shimmer-io` 不依赖平台包），所以它在 Windows 上会把真实的"被占用"报成"其他"。

## 4. 原子写和崩溃安全

- 临时文件和目标在同一目录：`.<目标名前 80 个字符>.<16 位随机>.shimmer-tmp`。写完 `sync_all` 后改名替换。
- Windows 上目标被杀毒、索引短暂打开时改名会失败：遇到"无权限"或"被占用"重试 5 次（10、20、40、80、160 毫秒）。
- 改名后对目录做 `fsync`（macOS 上有效；Windows 打不开目录，跳过）。
- "不覆盖"的写入用硬链接（目标存在时系统保证失败）；文件系统不支持硬链接时退回"先确认不存在再改名"，
  两步之间有极短的空档，别的程序恰好此刻建了同名文件会被覆盖。这只影响导出到 FAT 盘或部分网络共享。
- 调用方拿到"超时"或"已取消"之后：
  - 还没走到改名这一步的，后台不会再把临时文件换上去，清掉临时文件。
  - 已经卡在改名里的收不回来（系统调用已经发出），以后可能真的换上去——所以"超时"的意思是**不知道写没写成**，目标要么是旧内容、要么是这次的完整内容，调用方要再写一次才算数。
  - **不会盖掉后来写成的内容**：同一个目标上的改名、删除按先后排队（`commit.rs`），先发出的没完成之前，后来的不发出，一直等到自己的期限为止，等不到就放弃并清掉临时文件，由调用方以后再试（自动保存 2 秒一次）。
    只给每次写入编号、改名之前核对"自己是不是最新的"不够：核对完再卡住，新的先换上、旧的才落地，照样盖掉。
  - 排队只在一个 `Fs` 之内。别的实例由项目锁挡着：`close()` 写不成时项目不关、锁不放；`close_anyway()` 或丢掉项目时，如果还有改名卡着，等它落地才放锁（这期间别的实例只读，本进程里再打开会等，等不到报"超时"）。
- 强制结束测试：子进程不停地原子写 8 个文件（1～300 KB），父进程在随机时刻（50～400 毫秒）强制结束它，
  每次检查所有文件都能解析、内容与序号一致，再清理临时文件。快速档 20 次随普通测试跑，慢速档 200 次。
- 自动保存的强制结束测试（`tests/autosave_kill.rs`，V2）：子进程打开项目，不停地改一张照片的曝光（序号/1000）、另一张的修法名称（`seq-序号`）、
  第三张的星级，第四张走产品界面的路（`Project::engine` 拿引擎改、再 `mark_edited`），每改一轮打印序号；星级只有 0～5，每 100 轮换一次值，按能取到的值检查丢失上限；
  父进程在第一行之后随机 0.3～4 秒强制结束它。检查：所有文件都能按契约读出；保存下来的序号不小于
  "强制结束前 2 秒时已经收到的最大序号"，也不大于"收到的最大序号 + 1"（子进程先改后打印序号，在两者之间被结束时磁盘上恰好多 1）；重开项目可写（接管了锁）、遗留的临时文件被清掉。快速档 5 次随普通测试跑，
  慢速档 200 次（`cargo test -p shimmer-io --test autosave_kill -- --ignored v2_强制结束200次`）。
- 覆盖不了的：断电时磁盘自己的缓存没落盘。

## 5. 线程

- 线程池可伸缩：有活而没有空闲线程时补一个，上限 32；空闲 30 秒的多余线程退出。**每个卷（盘符、共享）各有一组**（键见 `volume.rs` 的 `volume_key`）：
  卡住的共享目录只占满自己那一组，本机和别的位置照常。
- 看门狗：全局一个线程，按期限结束超时的操作。
- 扫描：每次扫描一个线程（项目的扫描核对也是）。项目锁的心跳：每个锁一个线程。每个可写的项目一个自动保存线程。
- 改名、删除的排队等待在线程池里进行，占一个线程，最多等到那次操作的期限。每个项目同一时间只有一次写盘，所以卡住的盘最多让每个项目占住两个线程（卡住的一次、等着的一次）。
- 打开项目：同一个项目包一把锁，打开的全过程拿着，里面会等文件操作；拿着它时不再拿别的项目包的这种锁。
- 项目的状态在一把锁里；写盘在锁外（先收集要写的内容）。锁的顺序是"项目状态 → 引擎"；拿着引擎锁时（`edit_command` 的 `changed`）只能调 `mark_edited`。事件回调在状态锁里调用，回调里不能再调项目的方法（会死锁），只转发。

## 6. 平台差异

- 超长路径：标准库在 Windows 上自动给超过 260 个字符的路径加 `\\?\`，测试覆盖了超过 260 个字符的读、扫描和写；`\\?\` 写法的路径也能用。
- 文件名大小写：Windows 和 macOS 默认不区分，Samba 可能区分。扫描结果与目录实际项数一致；照片身份靠指纹不靠文件名。
- Unicode 写法：macOS 上同一个名字有 NFC、NFD 两种写法。第二段做"项目里记的路径"和扫描结果的配对时统一成 NFC 再比较。
  测试 `macos_同一文件名的两种unicode写法` 在 macOS 的自动构建上验证查找不区分两种写法。**macOS 未验证**。
- 系统错误码表：见第 3 节，放在 `shimmer-platform`；macOS 的部分 **macOS 未验证**。
- "隐藏"属性：只有 Windows 有，判断放在 `shimmer-platform` 的 `fs_attrs.rs`；macOS 访达的隐藏标记没有处理。命令行检查工具没有装这个判断（`shimmer-io` 不依赖平台包），所以它在 Windows 上仍会列出带"隐藏"属性、名字又普通的文件夹。
- `shimmer-io` 本身与平台无关（`tools/dev/check-platform-independence.ps1` 检查）。

## 7. 隐私

- 日志里路径一律用短标识（`PathTag`），不记完整路径和文件名。
- 照片内容不进日志；访问层只记录操作种类和错误分类。

## 8. 已知限制

- **线程上限**：同一个卷上同时卡住的操作超过 32 个时，这个卷上新的操作要排队到有线程回来；它们仍然按各自的期限返回"超时"，
  不会卡住界面，也不影响别的卷。macOS 上卷按 `/Volumes/<名字>` 分，挂载在别处的共享和本机算在一组里。
- 照片放在可能断开的位置、来源又是本机盘符识别不出来的（虚拟盘、`subst` 出来的盘符）时，按本机硬盘处理：不复制副本，不定时看。
- 重新关联时，同名但内容变了的照片会留下一条离线的旧记录（为了不丢修改），界面上没有把它从项目里去掉的入口。
- 只改了文件中间、大小和修改时间都没变的替换，快速检查认不出；有完整哈希时 `check_photo` 只在修改时间变了时才去算。
- 真实 NAS 和移动硬盘的行为（休眠唤醒、Samba 改写文件名、锁是否可靠、拔线后系统报什么错误）只用故障注入模拟过，**待实测**。
- 项目只对应一层文件夹：子文件夹是另一个项目。"包含子文件夹"留给以后。
- 项目描述被删后按文件夹重新打开，会建一个新项目、照片编号重新分配；旧的照片编辑目录留在包里不会被认回（不删）。
- 照片移走、改名后只能由用户指出新位置：整个文件夹用 `relink_folder`；单张的 `relink` 界面没有接。不做自动找回（N10 计划 2.1 明确不做）。
- 撤销历史不保存，关掉项目后撤销不了以前的改动。
- 资产（`assets/`）的存取这一版没有做（还没有用到资产的操作类型）；包里已有的资产目录原样保留。
- 项目层的 `thumbnail` 按原图出，不反映修法；反映修法的缩略图由应用外壳的 `view_thumbnail` 渲染（同一个缓存）。
- "是否在照片文件夹里"只按路径字面判断，不访问磁盘：符号链接、目录联接、Windows 的 8.3 短文件名（`PROGRA~1`）、
  macOS 上同一文件名的两种 Unicode 写法（NFC/NFD）认不出。前三种要解析真实路径（网络路径上可能卡住），
  最后一种要引入 Unicode 规范化的库（新依赖）；N10 也没有做（计划 2.1 明确不做）。这一道是"类型保证"之外的兜底，写类操作本来就不接受照片路径。
- 项目目录放在照片文件夹里面时（用户打开"文档"、主目录），程序会在那个照片文件夹的子目录（项目目录）里写项目包；
  照片文件夹的其他地方、照片本身不会被写。计划 2.2 第 5 条"不在照片文件夹里留下任何文件"在这种情况下只对项目目录以外成立。

## 9. 静态检查的例外

检查只跳过 `#[cfg(test)]` 的 `mod … { … }` 块本身，块前后的代码、`#[cfg(test)]` 的单个函数都照查。
能只豁免几行的就按整行内容豁免，同一个文件里其他代码照查；清单里的文件或行不再用到时检查也会失败，提醒删掉。
按行匹配，`Path::exists()` 这类挂在路径上的方法、起了别名的写法查不出来。
`src/crates/shimmer-io/tests/fs_access_static.rs` 里的例外清单：

| 文件 | 范围 | 理由 |
|---|---|---|
| `crates/shimmer-io/src/backend/std_fs.rs` | 整个文件 | 访问层的底层，唯一入口 |
| `crates/shimmer-platform/src/logging.rs` | 整个文件 | N04 的日志，写程序自己的日志目录，早于访问层；待迁移 |
| `crates/shimmer-platform/src/window.rs` | 一行 | N04 建 WebView2 数据目录；待迁移 |
| `app/src-tauri/src/main.rs` | 一行 | N04 性能测试模式（发布的安装包不开）写结果文件；待迁移 |
| `crates/shimmer-contract/src/generate.rs` | 整个文件 | N05 的 contract-gen 开发工具读写仓库里生成的 schema 和 TypeScript 文件，不在产品运行路径上；契约包不依赖 `shimmer-io`。已报给 N05：最好挪出产品库 |
| `crates/shimmer-decode/src/files.rs` | 整个文件 | 解码缓存碰自己目录里的文件都在这里，不接触照片：整图要按文件映射给内核，访问层按设计没有映射接口（网络文件映射断线会崩溃，缓存目录在本机，没有这个问题）。长期例外（IO-20261216-01）。原来 `cache.rs`、`decoder.rs` 两项"待迁移"已去掉：读照片都改走访问层 |
| `crates/shimmer-decode/src/shm.rs` | 整个文件 | N06：macOS 上主进程和解码子进程之间的共享内存，不是文件。UI-20261216-02 合并时登记 |
| `crates/shimmer-raw-sys/build.rs` | 整个文件 | N06：编译 LibRaw 的构建脚本，不在产品里。UI-20261216-02 合并时登记 |

## 10. 契约里还缺的（已报给 N05）

- `Engine` 没有"强制只读"的入口：项目被锁、编辑文件读不懂时，由本模块在调用前拦下编辑类命令，回 `readOnly`。
- 指纹的 `quickHash` 为空串表示"还没算"，契约里没有写明。
- 照片状态（在线、离线、被替换、读不了）没有字段，只在内存里。
- `shimmer-contract` 的 `generate` 模块（用标准库读写文件）在产品库里，见第 9 节。

## 11. 打开照片和原图的本机副本（`IO-20261216-01`）

解码子进程不碰任何路径。外壳 `photo.rs` 分两步，读原图全部经过访问层：

1. **从哪里读**（`locate`，不占解码器，可取消）：看一眼原图算出现在的指纹；看不到（断开、没回应、盘拔了）时凭项目里记着的指纹在本机找解码缓存或副本，都没有就报原因。
   已知那个位置连不上、或 3 秒内没回应时先看本机有没有，不去干等。解码缓存里有就直接用；没有、又在网络位置或移动盘上，就先整张复制到本机。
2. **解码**：把文件一块一块读进和子进程共用的内存，再解码。副本读不了时改读原图。

- **副本**（`originals.rs`）：`<缓存>/originals/v1/<快速哈希>-<大小>`，不带原来的名字和路径。边读边算完整哈希，写进临时文件、落盘，再把副本读一遍核对，然后改名换上；
  原图在复制期间变了（大小或修改时间）就重来一次。中途断开、取消不留半截文件，异常退出留下的临时文件下次清掉。
- **上限**默认 20 GB，设置里可调，0 是不留副本（直接读原图，照样有期限、能取消）。超过时删最久没用的；没有单独的索引文件：副本自己的修改时间就是最近使用时间，程序启动后照目录重建。
  正开着、正在导出的（`Lease` 还在）不删。
- 副本这一侧出的问题（盘满、写不进去、比上限还大）都不算打不开照片，直接读原图。本机硬盘上的照片不复制。
- **进展**（`Progress`：`connecting`、`copying {done, total}`、`decoding`）只有网络位置和移动盘才报；`view_open_cancel` 停下来。
- **原因代码**：没有回应 `noResponse`、连不上 `offline`、不见了 `missing`、没有权限 `noPermission`、被占用 `busy` 各说各的。
- 同一路径的内容换了（`replaced`）时，打开看到的是新内容加原来的修改，编辑页有横幅提醒。这是 `IO-20261216-02` 起的行为，没有改。
- 隐私：副本是原图的完整拷贝，只放在本机数据目录，"删除副本"就是删掉；写隐私说明时要写上。

## 12. 大文件夹（`IO-20261216-01` V5、V6）

- 列目录、核对、配对、状态变化都按编号和路径的索引查，不对每张照片扫一遍全部照片；几张照片一起变状态时一个事件说完。
- 核对时陆续补上的指纹攒着存（2.8 节"自动保存"）。以前逐张标记，一万张核对 35 秒、两万张 153 秒。
- 一个位置卡住时，别的位置的文件夹照常列出（第 5 节，按卷分线程池）。
- 测试：`tests/locations.rs` 的 `一万和两万个文件_用时不是平方级`、`卡住的位置不拖慢另一个文件夹`。
