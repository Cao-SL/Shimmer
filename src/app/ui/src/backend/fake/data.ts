// 一套固定的假项目和假照片，覆盖界面要处理的各种情况：正常、视频、不支持的格式、离线、打不开、
// 内容被替换、文件名很长、带第二个图层、由更新版本保存（只读）、含不认识的操作、一万张的大项目、
// 空文件夹、离线的共享目录、被另一个窗口占用的项目。全部是编出来的，不对应任何真实文件。
import type { EditDocument } from '../../contract/edit.ts'
import type { PhotoEntry, PhotoKind, PhotoStatus, ProjectSummary } from '../../contract/project.ts'
import { emptyDocument } from './engine.ts'
import { rng } from './scene.ts'

export interface FakePhoto extends PhotoEntry {
  readonly seed: number
}

export interface FakeProject {
  readonly summary: ProjectSummary
  readonly photos: () => FakePhoto[]
  /** 打开时的情况 */
  readonly open: 'ok' | 'locked' | 'newer-version'
  /** 扫描时的情况 */
  readonly scan: 'ok' | 'offline'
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
    variants: [{ id: 'v1', name: '' }],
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
      storage: 'shared',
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
      storage: 'shared',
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
]

/** "打开照片"进入的散图项目（IO-02 2.1 第 2 条） */
export const LOOSE_PROJECT_ID = 'p-loose'
export const looseSummary = (count: number): ProjectSummary =>
  summary(LOOSE_PROJECT_ID, '', { kind: 'loose', locationLabel: '', photoCount: count, lastOpened: new Date().toISOString(), coverPhotoId: count ? 'l1' : null })

/** 几张照片预先带编辑，覆盖图层、只读、不认识的操作这几种显示 */
export function presetDocument(photoId: string): EditDocument | null {
  const base = emptyDocument()
  const baseLayer = base.layers[0]!
  if (baseLayer.kind !== 'adjustment') return null
  const user = { kind: 'user' as const }
  if (photoId === 'w2') {
    return {
      ...base,
      layers: [
        {
          ...baseLayer,
          ops: [
            { type: 'adjust.white-balance', version: 1, enabled: true, params: { temperature: 18, tint: 0 }, source: user, userModified: true },
            {
              type: 'adjust.tone',
              version: 1,
              enabled: true,
              params: { exposure: 0.35, contrast: 12, highlights: -30, shadows: 25, whites: 0, blacks: 0 },
              source: user,
              userModified: true,
            },
          ],
        },
        {
          kind: 'adjustment',
          id: 'sky',
          name: '压暗天空',
          enabled: true,
          opacity: 0.8,
          blend: 'normal',
          source: user,
          mask: { parts: [{ kind: 'linear', mode: 'add', feather: 0.5, invert: false, data: { y0: 0.05, y1: 0.55 } }] },
          ops: [
            {
              type: 'adjust.tone',
              version: 1,
              enabled: true,
              params: { exposure: -0.6, contrast: 0, highlights: -20, shadows: 0, whites: 0, blacks: 0 },
              source: user,
              userModified: true,
            },
          ],
        },
        {
          kind: 'adjustment',
          id: 'sun',
          name: '',
          enabled: false,
          opacity: 1,
          blend: 'soft-light',
          source: user,
          mask: { parts: [{ kind: 'radial', mode: 'add', feather: 0.6, invert: false, data: { cx: 0.6, cy: 0.4, rx: 0.2, ry: 0.25 } }] },
          ops: [{ type: 'adjust.color', version: 1, enabled: true, params: { vibrance: 30, saturation: 0 }, source: user, userModified: true }],
        },
      ],
    }
  }
  if (photoId === 'w4') {
    // 由更新版本的浮光保存：只读打开
    return {
      ...base,
      formatVersion: '2.1',
      layers: [
        { ...baseLayer, ops: [{ type: 'adjust.color', version: 3, enabled: true, params: { vibrance: 20, saturation: -10 }, source: user, userModified: true }] },
      ],
    }
  }
  if (photoId === 'w5') {
    // 含一个这个版本不认识的操作：原样保留、渲染时跳过、让用户看到
    return {
      ...base,
      layers: [
        {
          ...baseLayer,
          ops: [
            { type: 'adjust.tone', version: 1, enabled: true, params: { exposure: 0.2, contrast: 0, highlights: 0, shadows: 0, whites: 0, blacks: 0 }, source: user, userModified: true },
            { type: 'adjust.film-emulation', version: 2, enabled: true, params: { stock: 'portra-400', strength: 60 }, source: { kind: 'preset', ref: '胶片' }, userModified: false },
          ],
        },
      ],
    }
  }
  return null
}
