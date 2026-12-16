// 界面访问内核、项目和本机设置的唯一接口。界面代码只认这里的类型，不知道背后是假数据还是真实的外壳命令。
//
// - core：与 N05 通用操作接口同形，一个入口 execute(命令) → 结果；失败时抛 BackendError（结构化错误）。
// - project：N07 提供的项目命令和事件（打开文件夹、扫描、星级旗标、修法、缩略图）。
// - app：本机设置的读写、项目存放位置、缓存、渲染器状态。设置的格式由界面定（src/model/settings.ts）。
//
// 第一段由 fake/ 实现；第二段加 tauri/ 实现（invoke 外壳的命令），见 docs/02-设计/UI-主界面.md 第 6 节。
import type { Command, PreviewFrame, ResultOf } from '../contract/edit.ts'
import type { CacheInfo, EngineInfo, OpenedProject, PhotoEntry, PhotoFlag, PhotoStatusEvent, ProjectSummary, ScanEvent } from '../contract/project.ts'

export interface CoreApi {
  execute<C extends Command>(command: C): Promise<ResultOf<C>>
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
  openFolder(path: string): Promise<OpenedProject>
  /** 放进"散图"项目，返回这几张照片的编号 */
  openPhotos(paths: readonly string[]): Promise<OpenedProject & { readonly photoIds: readonly string[] }>
  openProject(projectId: string): Promise<OpenedProject>
  /** 按编号取项目概要；项目包已经不在的为 null（最近列表里要标出来） */
  describe(projectIds: readonly string[]): Promise<readonly (ProjectSummary | null)[]>
  /** 分批列出照片；先给第一批 */
  scan(projectId: string, onEvent: (e: ScanEvent) => void): ScanHandle
  setRating(projectId: string, photoId: string, rating: number): Promise<PhotoEntry>
  setFlag(projectId: string, photoId: string, flag: PhotoFlag): Promise<PhotoEntry>
  /** 新建一种修法（从原图开始） */
  createVariant(projectId: string, photoId: string): Promise<PhotoEntry>
  /** 缩略图：长边 edge 像素，反映这种修法当前的样子 */
  thumbnail(projectId: string, photoId: string, variantId: string | null, edge: number): Promise<PreviewFrame>
  onPhotoStatus(listener: (e: PhotoStatusEvent) => void): () => void
}

export interface AppApi {
  /** 本机设置；还没有设置文件时为 null */
  loadSettings(): Promise<unknown>
  saveSettings(value: unknown): Promise<void>
  projectsLocation(): Promise<string>
  pickProjectsLocation(): Promise<string | null>
  cacheInfo(): Promise<CacheInfo>
  clearCache(): Promise<CacheInfo>
  engineInfo(): Promise<EngineInfo>
  onEngineInfo(listener: (e: EngineInfo) => void): () => void
}

export interface Backend {
  readonly kind: 'fake' | 'tauri'
  readonly core: CoreApi
  readonly project: ProjectApi
  readonly app: AppApi
}
