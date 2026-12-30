// 界面访问内核、项目和本机设置的唯一接口。界面代码只认这里的类型，不知道背后是假数据还是真实的外壳命令。
//
// - core：N05 的通用操作接口。一条命令进、一个回复 {apiVersion, ok, result | error} 出，形状全部来自契约
//   （contract/shimmer-contract.ts，生成的，不手改）。外壳入口是 Tauri 命令 edit_command。
// - view：实时预览（N06 的平台层预览显示，不走通用操作接口，见 CORE-契约与通用接口 3.3）。
// - project：N07 提供的项目命令和事件（打开文件夹、扫描、星级旗标、修法、缩略图）。
// - export：导出（IO-20261216-03）：默认位置、估算、排队、进展。
// - app：本机设置的读写、项目存放位置、缓存、渲染器状态。设置的格式由界面定（src/model/settings.ts）。
//
// 两个实现：tauri/ 调用外壳命令（应用里用），fake/ 是假数据（浏览器里开发、自动测试和截图用）。
// 见 docs/02-设计/UI-主界面.md 第 6 节。
import type {
  CacheInfo,
  EngineInfo,
  ListedEvent,
  LocationEvent,
  OpenedProject,
  OpenProgress,
  PairsEvent,
  PhotoInfo,
  PhotoItem,
  PhotoFlag,
  PhotoStatusEvent,
  ProjectSummary,
  RelinkReport,
  SaveStateEvent,
  ScanEvent,
  Unsaved,
} from '../contract/project.ts'
import type { ExportEstimate, ExportInfo, ExportPick, ExportSettings, ExportStatus, ExportTarget } from '../contract/export.ts'
import type { Command, Rect, Reply } from '../contract/shimmer-contract.ts'

/** 一份编辑文档：哪张照片的哪种修法 */
export interface DocRef {
  readonly photoId: string
  readonly variantId: string
}

/**
 * 发给内核的命令。修改命令可以带合并键 coalesce：连续几条带相同合并键的修改合成一步撤销
 * （一次拖动用一个键；连续按键 0.7 秒内复用同一个键）。
 */
export type CoreCommand = Command

export interface CoreApi {
  /**
   * 对一份编辑文档发一条命令。命令本身失败时不抛异常，回复里 ok 为 false；
   * 只有送不到（外壳出错、通道断了）时才抛 BackendError。listOperations 不需要文档，doc 给 null。
   */
  execute(command: CoreCommand, doc: DocRef | null): Promise<Reply>
}

/** 处理到哪里为止："none" 只做冲洗（看原图），"all" 全部图层，或者处理到这个编号的图层为止（含） */
export type LayerLimit = 'none' | 'all' | { readonly layerId: string }

export interface PreviewRequest {
  /** 原图坐标（0～1）的一块区域 */
  readonly region: Rect
  readonly width: number
  readonly height: number
  readonly layers: LayerLimit
}

/** 一帧像素：RGBA8、sRGB、按行从上到下 */
export interface PreviewFrame {
  readonly width: number
  readonly height: number
  readonly pixels: Uint8ClampedArray<ArrayBuffer>
  readonly renderMs: number
}

export interface ViewApi {
  /**
   * 打开（解码）一张照片，预览之前要先做。后端只留一张打开的照片：打开别的会放掉这一张，
   * 还没解完的那次抛 cancelled。RAW 第一次要几秒。
   */
  open(projectId: string, photoId: string, onProgress?: (p: OpenProgress) => void): Promise<PhotoInfo>
  /** 不等了：正在打开的这张照片停下来，那次 open 抛 cancelled */
  cancelOpen(photoId: string): Promise<void>
  preview(doc: DocRef, request: PreviewRequest): Promise<PreviewFrame>
}

export interface ScanHandle {
  cancel(): void
  pause(): void
  resume(): void
}

export interface ProjectApi {
  /** 系统的"选择文件夹"对话框；用户取消时为 null。返回的是不透明的路径令牌，界面不解析也不显示 */
  pickFolder(): Promise<string | null>
  /** 系统的"选择照片"对话框，可多选 */
  pickPhotos(): Promise<readonly string[] | null>
  /** 打开文件夹；子文件夹（扫描事件的 folders）和上一层（OpenedProject.parent）也用它，令牌是同一种 */
  openFolder(path: string): Promise<OpenedProject>
  /** 放进"散图"项目，返回这几张照片的编号 */
  openPhotos(paths: readonly string[]): Promise<OpenedProject & { readonly photoIds: readonly string[] }>
  openProject(projectId: string): Promise<OpenedProject>
  /**
   * 关闭项目：写完没保存的改动，放掉项目锁。有内容写不进去时返回是哪些，项目还开着，可以再关一次；
   * `discard`（用户决定放弃）时再写一次，写不成也关掉。
   */
  close(projectId: string, discard?: boolean): Promise<Unsaved | null>
  /** 按编号取项目概要；项目包已经不在的为 null（最近列表里要标出来） */
  describe(projectIds: readonly string[]): Promise<readonly (ProjectSummary | null)[]>
  /** 分批列出照片和这一层的子文件夹；先给第一批 */
  scan(projectId: string, onEvent: (e: ScanEvent) => void): ScanHandle
  setRating(projectId: string, photoId: string, rating: number): Promise<PhotoItem>
  setFlag(projectId: string, photoId: string, flag: PhotoFlag): Promise<PhotoItem>
  /** 新建一种修法（从原图开始），并成为当前修法 */
  createVariant(projectId: string, photoId: string): Promise<PhotoItem>
  setActiveVariant(projectId: string, photoId: string, variantId: string): Promise<PhotoItem>
  /** 缩略图：长边 edge 像素，反映这种修法当前的样子 */
  thumbnail(projectId: string, photoId: string, variantId: string | null, edge: number): Promise<PreviewFrame>
  /**
   * 照片文件夹改了名、挪了地方或盘符变了：核对能不能重新关联到 token 指的文件夹。什么都不改；取消时抛 cancelled。
   * 配上了的等用户确认，再调 applyRelink
   */
  checkRelink(projectId: string, token: string, onProgress: (done: number, total: number) => void): Promise<RelinkReport>
  /** 照刚才核对好的改。之后要重新扫描 */
  applyRelink(projectId: string): Promise<RelinkReport>
  /** 停掉正在进行的核对，或丢掉等着确认的结果 */
  cancelRelink(): Promise<void>
  /** 照片所在的位置断开、不见了或恢复了；恢复后照片的状态由 onPhotoStatus 送来 */
  onLocation(listener: (e: LocationEvent) => void): () => void
  /** 位置恢复后，后端自己重新读文件夹列到的：断开期间新增的照片和文件夹在里面 */
  onListed(listener: (e: ListedEvent) => void): () => void
  /** 后端自己重新核对时，照片配上了、拆开了 */
  onPairs(listener: (e: PairsEvent) => void): () => void
  onPhotoStatus(listener: (e: PhotoStatusEvent) => void): () => void
  onSaveState(listener: (e: SaveStateEvent) => void): () => void
}

export interface ExportApi {
  /** 打开导出窗口时要的：上一次导出到的位置（第一次是默认位置），现在能用的格式 */
  info(): Promise<ExportInfo>
  /** 选导出到哪个文件夹；用户取消时为 null */
  pickFolder(from: string): Promise<ExportTarget | null>
  /** 估算一共多大、放不放得下 */
  estimate(projectId: string, photoIds: readonly string[], settings: ExportSettings, target: string): Promise<ExportEstimate>
  /** 加进导出队列。today 是本地日期 YYYYMMDD */
  start(projectId: string, photos: readonly ExportPick[], settings: ExportSettings, target: string, today: string): Promise<ExportStatus>
  cancel(id: number): Promise<void>
  /** 界面收起了这一批的结果 */
  dismiss(id: number): Promise<void>
  /** 在资源管理器或访达里显示最后导出的文件 */
  reveal(id: number): Promise<void>
  /** 进展；开始监听时，已经在队列里的各通知一次 */
  onStatus(listener: (s: ExportStatus) => void): () => void
}

/** 外壳要知道的设置（设置文件的格式由界面定，外壳不读它） */
export interface IoConfig {
  /** 原图副本最多占多少字节；0 表示不留副本 */
  readonly originalsMaxBytes: number
  /** 每隔几秒看一次照片所在的位置还在不在；0 表示不自动看 */
  readonly watchSeconds: number
}

export interface AppApi {
  /** 本机设置；还没有设置文件时为 null */
  loadSettings(): Promise<unknown>
  saveSettings(value: unknown): Promise<void>
  projectsLocation(): Promise<string>
  pickProjectsLocation(): Promise<string | null>
  cacheInfo(): Promise<CacheInfo>
  clearCache(): Promise<CacheInfo>
  /** 删掉原图的本机副本（正在用的留着） */
  clearOriginals(): Promise<CacheInfo>
  /** 把和文件访问有关的设置告诉外壳；启动时和改了以后各一次 */
  configureIo(config: IoConfig): Promise<void>
  engineInfo(): Promise<EngineInfo>
  onEngineInfo(listener: (e: EngineInfo) => void): () => void
  /** 启动参数指定要打开的照片（只在调试构建里有）；没有时为空 */
  startupPhotos(): Promise<readonly string[]>
  /** 用户要关窗口：等 listener 写完还没写的东西再关（外壳最多等 2 秒） */
  onClose(listener: () => Promise<void>): () => void
  /** 有内容写不进去，窗口这次没有关 */
  onCloseRefused(listener: (unsaved: readonly Unsaved[]) => void): () => void
  /** 再关一次窗口（写不进去时还是不关，再走一遍 onCloseRefused）；`discard` 时写不进去也关 */
  closeWindow(discard: boolean): Promise<void>
}

export interface Backend {
  readonly kind: 'fake' | 'tauri'
  readonly core: CoreApi
  readonly view: ViewApi
  readonly project: ProjectApi
  readonly export: ExportApi
  readonly app: AppApi
}
