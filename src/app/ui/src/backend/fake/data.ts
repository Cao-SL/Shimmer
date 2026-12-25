// 一套固定的假项目和假照片，覆盖界面要处理的各种情况：正常、视频、不支持的格式、离线、打不开、
// 内容被替换、文件名很长、带第二个图层、由更新版本保存（只读）、含不认识的操作、一万张的大项目、
// 空文件夹、离线的共享目录、被另一个窗口占用的项目、带两层子文件夹的文件夹。全部是编出来的，不对应任何真实文件。
import type { EditDocument } from '../../contract/shimmer-contract.ts'
import type { PhotoItem, PhotoKind, PhotoStatus, ProjectSummary } from '../../contract/project.ts'
import { rng } from './scene.ts'

export interface FakePhoto extends PhotoItem {
  readonly seed: number
}

export interface FakeProject {
  readonly summary: ProjectSummary
  readonly photos: () => FakePhoto[]
  /** 打开时的情况 */
  readonly open: 'ok' | 'locked' | 'newer-version'
  /** 扫描时的情况 */
  readonly scan: 'ok' | 'offline'
  /** 里面的子文件夹（项目编号，见 FAKE_SUBFOLDERS）；没有写就是没有 */
  readonly folders?: readonly string[]
}

const DAY = 86_400_000
const BASE_TIME = Date.UTC(2026, 9, 3, 7, 12, 0)

const photo = (id: string, seed: number, fileName: string, opts: Partial<FakePhoto> = {}): FakePhoto => {
  const r = rng(seed + 17)
  const portrait = (opts.height ?? 0) > (opts.width ?? 0)
  return {
    id,
    seed,
    fileName,
    kind: 'photo',
    format: fileName.split('.').pop()!.toUpperCase(),
    captureTime: new Date(BASE_TIME + seed * 47_000 + Math.floor(r() * 30_000)).toISOString(),
    width: portrait ? 4000 : 6000,
    height: portrait ? 6000 : 4000,
    sizeBytes: Math.round(18e6 + r() * 30e6),
    rating: 0,
    flag: 'none',
    status: 'ok',
    variants: [{ id: 'v1', name: '', edited: false }],
    activeVariant: 'v1',
    edited: false,
    ...opts,
  }
}

const other = (id: string, fileName: string, kind: PhotoKind): FakePhoto => ({
  ...photo(id, 0, fileName),
  kind,
  captureTime: null,
  width: null,
  height: null,
  sizeBytes: kind === 'video' ? 412e6 : 2.4e6,
  variants: [],
  activeVariant: null,
})

function weekendPhotos(): FakePhoto[] {
  const ext = ['CR3', 'CR3', 'JPG', 'NEF', 'HEIC', 'CR3']
  const ratings = [0, 3, 5, 2, 4, 0, 1]
  const list: FakePhoto[] = []
  for (let i = 1; i <= 14; i++) {
    const n = String(i).padStart(4, '0')
    list.push(
      photo(`w${i}`, i, `IMG_${n}.${ext[i % ext.length]}`, {
        rating: ratings[i % ratings.length]!,
        flag: i % 5 === 1 ? 'pick' : i % 7 === 3 ? 'reject' : 'none',
        ...(i === 6 ? { width: 4000, height: 6000 } : {}),
      }),
    )
  }
  const status = (id: string, s: PhotoStatus) => {
    const p = list.find((x) => x.id === id)!
    list[list.indexOf(p)] = { ...p, status: s }
  }
  status('w9', 'offline')
  status('w11', 'unreadable')
  status('w13', 'replaced')
  list.push(
    photo('w15', 15, '2026-10-03 海边日落 全家福（妈妈生日那天，和舅舅一家一起在防波堤上，第二组） 最终挑选.JPG', { rating: 5, flag: 'pick' }),
    other('w16', 'MVI_0016.MOV', 'video'),
    other('w17', 'layout_draft.psd', 'other'),
  )
  return list
}

function bigPhotos(): FakePhoto[] {
  const ext = ['NEF', 'NEF', 'JPG', 'NEF', 'DNG']
  return Array.from({ length: 10_000 }, (_, i) => {
    const n = i + 1
    const r = rng(n * 31)
    return photo(`b${n}`, 100 + n, `DSC_${String(n).padStart(5, '0')}.${ext[n % ext.length]}`, {
      rating: Math.floor(r() * 6),
      flag: r() < 0.1 ? 'pick' : r() < 0.04 ? 'reject' : 'none',
      captureTime: new Date(BASE_TIME - 400 * DAY + n * 3_600_000 * 0.9).toISOString(),
    })
  })
}

const summary = (id: string, name: string, extra: Partial<ProjectSummary>): ProjectSummary => ({
  id,
  name,
  kind: 'folder',
  locationLabel: `图片 › ${name}`,
  storage: 'local',
  online: true,
  photoCount: 0,
  lastOpened: new Date(BASE_TIME).toISOString(),
  coverPhotoId: null,
  ...extra,
})

export const FAKE_PROJECTS: readonly FakeProject[] = [
  {
    summary: summary('p-weekend', '周末外拍', { photoCount: 17, lastOpened: new Date(BASE_TIME + 3 * DAY).toISOString(), coverPhotoId: 'w3' }),
    photos: weekendPhotos,
    open: 'ok',
    scan: 'ok',
  },
  {
    summary: summary('p-family', '家庭相册', {
      storage: 'network',
      locationLabel: 'NAS › 照片 › 家庭相册',
      photoCount: 10_000,
      lastOpened: new Date(BASE_TIME + 2 * DAY).toISOString(),
      coverPhotoId: 'b12',
    }),
    photos: bigPhotos,
    open: 'ok',
    scan: 'ok',
  },
  {
    summary: summary('p-travel', '旅行', {
      storage: 'network',
      online: false,
      locationLabel: 'NAS › 照片 › 旅行',
      photoCount: 612,
      lastOpened: new Date(BASE_TIME + 1 * DAY).toISOString(),
      coverPhotoId: null,
    }),
    photos: () => [],
    open: 'ok',
    scan: 'offline',
  },
  {
    summary: summary('p-still', '产品静物', { photoCount: 6, lastOpened: new Date(BASE_TIME - 5 * DAY).toISOString(), coverPhotoId: 's2' }),
    photos: () => Array.from({ length: 6 }, (_, i) => photo(`s${i + 1}`, 40 + i, `PRD_${String(i + 1).padStart(3, '0')}.JPG`)),
    open: 'locked',
    scan: 'ok',
  },
  {
    summary: summary('p-empty', '新建文件夹', { photoCount: 0, lastOpened: new Date(BASE_TIME - 9 * DAY).toISOString() }),
    photos: () => [],
    open: 'ok',
    scan: 'ok',
  },
  {
    summary: summary('p-trip', '云南之行', { photoCount: 5, lastOpened: new Date(BASE_TIME - 12 * DAY).toISOString(), coverPhotoId: 't1' }),
    photos: () => numbered('t', 60, 5),
    open: 'ok',
    scan: 'ok',
    folders: ['p-trip-10', 'p-trip-2', 'p-trip-gone'],
  },
]

const numbered = (prefix: string, seed: number, count: number) =>
  Array.from({ length: count }, (_, i) => photo(`${prefix}${i + 1}`, seed + i, `DSC_${String(seed + i).padStart(4, '0')}.NEF`))

/**
 * "云南之行"下面的子文件夹。不在最近项目里，要从上一层点进去：
 * 第 2 天有照片也有下一层；第 10 天只有子文件夹、没有照片；最后一个在列出来之后被移走了，点进去会失败。
 */
export const FAKE_SUBFOLDERS: readonly FakeProject[] = [
  {
    // 相机同时存 RAW 和 JPEG：前四对，最后一张只有 JPEG
    summary: summary('p-pairs', '双格式', { photoCount: 5, coverPhotoId: 'd1' }),
    photos: () => {
      const both = Array.from({ length: 4 }, (_, i) => [
        photo(`d${i + 1}`, 90 + i, `DSC_010${i}.NEF`, { companionId: `d${i + 1}j`, rating: i }),
        photo(`d${i + 1}j`, 90 + i, `DSC_010${i}.JPG`, { companionId: `d${i + 1}`, rating: i }),
      ])
      return [...both.flat(), photo('d5', 95, 'DSC_0104.JPG')]
    },
    open: 'ok',
    scan: 'ok',
  },
  {
    summary: summary('p-trip-2', '第 2 天 洱海', { locationLabel: '云南之行 › 第 2 天 洱海', photoCount: 8, coverPhotoId: 'u1' }),
    photos: () => numbered('u', 70, 8),
    open: 'ok',
    scan: 'ok',
    folders: ['p-trip-2-best'],
  },
  {
    summary: summary('p-trip-2-best', '精选', { locationLabel: '第 2 天 洱海 › 精选', photoCount: 3, coverPhotoId: 'v1' }),
    photos: () => numbered('v', 80, 3),
    open: 'ok',
    scan: 'ok',
  },
  {
    summary: summary('p-trip-10', '第 10 天 玉龙雪山和蓝月谷（两台相机分开放，回来再合并整理）', {
      locationLabel: '云南之行 › 第 10 天 玉龙雪山和蓝月谷（两台相机分开放，回来再合并整理）',
      photoCount: 0,
    }),
    photos: () => [],
    open: 'ok',
    scan: 'ok',
    folders: ['p-trip-10-a'],
  },
  {
    summary: summary('p-trip-10-a', '相机 A', { photoCount: 2, coverPhotoId: 'x1' }),
    photos: () => numbered('x', 90, 2),
    open: 'ok',
    scan: 'ok',
  },
]
/** 列得出名字、打不开的子文件夹 */
export const FAKE_GONE_FOLDERS: Readonly<Record<string, string>> = { 'p-trip-gone': '已经移走的文件夹' }

/** "打开照片"进入的散图项目（IO-02 2.1 第 2 条） */
export const LOOSE_PROJECT_ID = 'p-loose'
export const looseSummary = (count: number): ProjectSummary =>
  summary(LOOSE_PROJECT_ID, '', { kind: 'loose', locationLabel: '', photoCount: count, lastOpened: new Date().toISOString(), coverPhotoId: count ? 'l1' : null })

/**
 * 几张照片预先带编辑，覆盖图层、只读、不认识的内容这几种显示。
 * w2：基础调整加两个带蒙版的图层（一个关着、用柔光混合）；w4：格式 2.1，来自更新的版本，只读；
 * w5：含一个这个版本不认识的操作类型和一个更高版本的操作，原样保留、渲染时跳过、让用户看到。
 */
export function presetDocument(photoId: string): EditDocument | null {
  const user = { by: 'user' as const }
  if (photoId === 'w2') {
    return {
      format: 'shimmer.edit',
      formatVersion: '1.0',
      nextId: 7,
      layers: [
        {
          id: 'base',
          content: {
            kind: 'adjustment',
            operations: [
              { id: 'op1', type: 'adjust.whiteBalance', opVersion: 1, params: { temperature: 18, tint: 0 }, source: user },
              {
                id: 'op2',
                type: 'adjust.tone',
                opVersion: 1,
                params: { exposure: 0.35, contrast: 12, highlights: -30, shadows: 25, whites: 0, blacks: 0 },
                source: user,
              },
            ],
          },
        },
        {
          id: 'L3',
          name: '压暗天空',
          opacity: 0.8,
          source: user,
          mask: { parts: [{ shape: { kind: 'linearGradient', start: [0.5, 0.05], end: [0.5, 0.55] }, mode: 'add', feather: 0.05 }] },
          content: {
            kind: 'adjustment',
            operations: [
              { id: 'op4', type: 'adjust.tone', opVersion: 1, params: { exposure: -0.6, contrast: 0, highlights: -20, shadows: 0, whites: 0, blacks: 0 }, source: user },
            ],
          },
        },
        {
          id: 'L5',
          enabled: false,
          blendMode: 'softLight',
          source: user,
          mask: { parts: [{ shape: { kind: 'radialGradient', center: [0.6, 0.4], radiusX: 0.2, radiusY: 0.25 }, mode: 'add', feather: 0.1 }] },
          content: { kind: 'adjustment', operations: [{ id: 'op6', type: 'adjust.color', opVersion: 1, params: { vibrance: 30, saturation: 0 }, source: user }] },
        },
      ],
    }
  }
  if (photoId === 'w4') {
    // 由更新版本的浮光保存：只读打开
    return {
      format: 'shimmer.edit',
      formatVersion: '2.1',
      nextId: 2,
      layers: [
        { id: 'base', content: { kind: 'adjustment', operations: [{ id: 'op1', type: 'adjust.color', opVersion: 3, params: { vibrance: 20, saturation: -10 }, source: user }] } },
      ],
    }
  }
  if (photoId === 'w5') {
    // 含这个版本不认识的内容：一种没见过的操作类型、一个版本比登记表新的操作
    return {
      format: 'shimmer.edit',
      formatVersion: '1.0',
      nextId: 4,
      layers: [
        {
          id: 'base',
          content: {
            kind: 'adjustment',
            operations: [
              { id: 'op1', type: 'adjust.tone', opVersion: 1, params: { exposure: 0.2, contrast: 0, highlights: 0, shadows: 0, whites: 0, blacks: 0 }, source: user },
              { id: 'op2', type: 'adjust.color', opVersion: 2, params: { vibrance: 15, saturation: 0, grain: 4 }, source: user },
              { id: 'op3', type: 'adjust.filmEmulation', opVersion: 2, params: { stock: 'portra-400', strength: 60 }, source: { by: 'preset', ref: '胶片' } },
            ],
          },
        },
      ],
    }
  }
  return null
}
