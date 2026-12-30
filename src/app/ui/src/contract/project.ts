// 界面上的项目、照片、扫描事件的数据形状。外壳命令给的形状（shimmer-io 的 PhotoView 等）由
// backend/tauri/convert.ts 换成这里的；ProjectSummary、PhotoInfo、EngineInfo 与外壳的字段一一对应。
// 注意和契约里的 PhotoEntry（project.json 里的一条，带原图的绝对路径和指纹）不是一回事：这里的 PhotoItem
// 是给界面看的一张照片，不带路径；星级和旗标的取值与契约相同。
import type { RawWhiteBalance } from '../edit.ts'
import type { IoErrorCode, ShimmerError } from './errors.ts'
import type { PhotoFlag } from './shimmer-contract.ts'

export type { PhotoFlag }

export type ProjectKind = 'folder' | 'loose'

/** 照片所在的位置：后两种随时可能断开 */
export type StorageKind = 'local' | 'network' | 'removable'

export interface ProjectSummary {
  readonly id: string
  /** 文件夹名；"散图"项目由界面按语言显示 */
  readonly name: string
  readonly kind: ProjectKind
  /** 只用来显示的位置说明（例如文件夹的最后两级），不是完整路径 */
  readonly locationLabel: string
  /** 照片在本机硬盘、网络位置（共享目录、NAS）还是移动盘 */
  readonly storage: StorageKind
  readonly online: boolean
  readonly photoCount: number
  /** ISO 8601 */
  readonly lastOpened: string
  /** 用来画封面缩略图的照片 */
  readonly coverPhotoId: string | null
}

/** 照片所在的位置：在线、整个连不上（共享断开、移动盘拔掉）、位置在但文件夹不见了 */
export type LocationState = 'online' | 'offline' | 'missing'

export type PhotoKind = 'photo' | 'video' | 'other'
/**
 * ok：正常；offline：文件不见了或所在位置连不上（编辑记录还在）；
 * unreadable：文件在但打不开（损坏、格式不支持的变体）；replaced：同一路径的文件内容被换了，等用户决定
 */
export type PhotoStatus = 'ok' | 'offline' | 'unreadable' | 'replaced'

export interface Variant {
  readonly id: string
  /** 空字符串时界面显示"修法 N" */
  readonly name: string
  /** 这种修法不是空的 */
  readonly edited: boolean
}

export interface PhotoItem {
  readonly id: string
  readonly fileName: string
  readonly kind: PhotoKind
  /** 大写扩展名，例如 RAW 的 CR3、NEF，或 JPEG */
  readonly format: string
  /** ISO 8601；没有拍摄时间时为 null */
  readonly captureTime: string | null
  readonly width: number | null
  readonly height: number | null
  readonly sizeBytes: number
  /** 0～5 */
  readonly rating: number
  readonly flag: PhotoFlag
  readonly status: PhotoStatus
  /** 不正常时的原因（连不上、不见了、没有权限、被占用） */
  readonly statusReason?: IoErrorCode | null
  /** 同时拍出的另一张（RAW 配 JPEG）的编号：两张显示成一格，星级和旗标共用 */
  readonly companionId?: string | null
  /** 修改记录读不了时是空的 */
  readonly variants: readonly Variant[]
  /** 当前修法：网格的缩略图按它画，进编辑页先打开它 */
  readonly activeVariant: string | null
  /** 改过（任何一种修法不是空的）时为 true，网格上加个小标记 */
  readonly edited: boolean
}

/**
 * 项目的照片文件夹里的一个子文件夹（只列这一层）。它自己是另一个项目，打开时把 token 交给 openFolder。
 * id 只在这次列表里用（选中、画格子），和照片的编号不会重复。
 */
export interface FolderItem {
  readonly kind: 'folder'
  readonly id: string
  readonly name: string
  /** 不透明的路径令牌 */
  readonly token: string
}

export const folderId = (name: string) => `folder/${name}`
export const folderItem = (name: string, token: string): FolderItem => ({ kind: 'folder', id: folderId(name), name, token })

export interface OpenedProject {
  readonly project: ProjectSummary
  /** 照片所在的位置上一次看到的样子；没有写就是在线 */
  readonly location?: LocationState
  /** 另一个实例正在写这个项目，或项目文件版本比程序新（IO-02 V7、V8） */
  readonly readOnly: null | 'locked' | 'newer-version'
  /** 上一层文件夹的令牌；只有上一层以前在浮光里打开过才有，不会带用户去他没选过的文件夹 */
  readonly parent: string | null
}

/** 一张照片配上了另一张、或者拆开了（companionId 为 null），连同共用的星级和旗标 */
export interface PairChange {
  readonly photoId: string
  readonly companionId: string | null
  readonly rating: number
  readonly flag: PhotoFlag
}

export interface PairsEvent {
  readonly projectId: string
  readonly pairs: readonly PairChange[]
}

/** 程序自己重新读文件夹时（位置恢复后）列到的，可能有界面已经列着的 */
export interface ListedEvent {
  readonly projectId: string
  readonly photos: readonly PhotoItem[]
  readonly folders: readonly FolderItem[]
}

/** 扫描照片时分批送来的事件（IO-02 V10：先给第一批，可暂停和取消） */
export type ScanEvent =
  | { readonly kind: 'batch'; readonly photos: readonly PhotoItem[]; readonly folders: readonly FolderItem[]; readonly pairs?: readonly PairChange[] }
  | { readonly kind: 'done'; readonly total: number }
  | { readonly kind: 'failed'; readonly error: ShimmerError }

/** 打开（解码）一张照片后才知道的信息 */
export interface PhotoInfo {
  readonly width: number
  readonly height: number
  /** RAW 的白平衡（拍摄值和范围）；已经成像的图没有，色温滑块是相对值 */
  readonly raw: RawWhiteBalance | null
  /** 解码时的提示，例如"照片数据不完整"。由解码程序直接给出，目前只有中文 */
  readonly warnings: readonly string[]
}

/**
 * 打开照片的进展（外壳 photo.rs 的 Progress）。照片在网络位置或移动盘上时先整张复制到本机（字节数），
 * 复制好了那个位置断开也不影响
 */
export type OpenProgress =
  | { readonly phase: 'connecting' }
  | { readonly phase: 'copying'; readonly done: number; readonly total: number }
  | { readonly phase: 'decoding' }

/** 自动保存失败（error 是原因，数据还在内存里、会自动重试）或恢复（error 为 null） */
export interface SaveStateEvent {
  readonly projectId: string
  readonly error: ShimmerError | null
}

/** 关项目、关窗口时没能写进硬盘的内容（外壳的 notSaved）。这时项目还开着，内容还在内存里 */
export interface Unsaved {
  readonly projectId: string
  /** 项目描述没写进去：星级、旗标、修法名称 */
  readonly marks: boolean
  /** 修改没写进去的照片 */
  readonly photoIds: readonly string[]
  readonly error: ShimmerError
}

/** 浏览时照片状态变了（被删除、恢复、换了内容）；整个文件夹断开时一次可能有上万张 */
export interface PhotoStatusEvent {
  readonly projectId: string
  readonly photoIds: readonly string[]
  readonly status: PhotoStatus
  readonly reason?: IoErrorCode | null
}

export interface LocationEvent {
  readonly projectId: string
  readonly state: LocationState
}

/** 整批重新关联的核对结果（shimmer_io::RelinkReport） */
export interface RelinkReport {
  readonly total: number
  readonly matched: number
  /** 同名但内容变了的：不套用原来的修改 */
  readonly changed: readonly string[]
  /** 新文件夹里没有的 */
  readonly missing: readonly string[]
  /** 有同名的文件，但现在读不了，没法核对 */
  readonly unreadable: readonly string[]
  /** 已经照着改了；只是核对过、还没确认时为 false */
  readonly applied: boolean
}

/** 渲染器状态：没有显卡时用 CPU（R-007），界面给一条不打扰的提示 */
export interface EngineInfo {
  readonly renderer: 'gpu' | 'cpu'
  readonly reason: null | 'no-gpu' | 'gpu-lost'
}

/** 原图的本机副本占了多少、最多占多少（字节） */
export interface OriginalsInfo {
  readonly bytes: number
  readonly maxBytes: number
}

export interface CacheInfo {
  /** 缩略图和解码结果；不含原图副本 */
  readonly bytes: number
  readonly originals: OriginalsInfo
}
