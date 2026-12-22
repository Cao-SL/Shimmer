// 照片网格的筛选、排序和虚拟滚动的计算。纯函数，node --test 直接测。
import type { FolderItem, PhotoItem } from '../contract/project.ts'
import type { GridPrefs } from './settings.ts'

const collator = new Intl.Collator(undefined, { numeric: true, sensitivity: 'base' })

export function filterSort(photos: readonly PhotoItem[], prefs: GridPrefs): PhotoItem[] {
  const out = photos.filter((p) => {
    if (p.kind !== 'photo') return prefs.showOther && prefs.minRating === 0 && (prefs.flag === 'all' || prefs.flag === 'not-reject')
    if (p.rating < prefs.minRating) return false
    switch (prefs.flag) {
      case 'pick':
        return p.flag === 'pick'
      case 'reject':
        return p.flag === 'reject'
      case 'not-reject':
        return p.flag !== 'reject'
      default:
        return true
    }
  })
  const byName = (a: PhotoItem, b: PhotoItem) => collator.compare(a.fileName, b.fileName)
  if (prefs.sort === 'name') return out.sort(byName)
  // 按拍摄时间：没有拍摄时间的排在最后，再按文件名
  return out.sort((a, b) => {
    if (a.captureTime === b.captureTime) return byName(a, b)
    if (a.captureTime === null) return 1
    if (b.captureTime === null) return -1
    return a.captureTime < b.captureTime ? -1 : 1
  })
}

/** 子文件夹按名字的数字顺序排（"第 2 天"在"第 10 天"前面），不受照片的筛选和排序影响 */
export const sortFolders = (folders: readonly FolderItem[]): FolderItem[] => [...folders].sort((a, b) => collator.compare(a.name, b.name))

export interface GridLayout {
  readonly columns: number
  readonly cellWidth: number
  readonly rowHeight: number
  readonly rows: number
  readonly totalHeight: number
}

/**
 * 按容器宽度和期望的缩略图宽度排列：列数取整，单元格把剩余宽度平分。
 * infoHeight 是缩略图下面文件名那一行的高度，gap 是间距。
 */
export function gridLayout(width: number, thumb: number, gap: number, infoHeight: number, count: number, aspect = 3 / 2): GridLayout {
  const columns = Math.max(1, Math.floor((width + gap) / (thumb + gap)))
  const cellWidth = Math.max(1, (width - gap * (columns - 1)) / columns)
  const rowHeight = Math.round(cellWidth / aspect + infoHeight + gap)
  const rows = Math.ceil(count / columns)
  return { columns, cellWidth, rowHeight, rows, totalHeight: Math.max(0, rows * rowHeight - gap) }
}

/** 需要画出来的行：可见的加上下各 overscan 行 */
export function visibleRows(scrollTop: number, viewport: number, rowHeight: number, rows: number, overscan = 2): { first: number; last: number } {
  if (rows === 0 || rowHeight <= 0) return { first: 0, last: -1 }
  const first = Math.max(0, Math.floor(scrollTop / rowHeight) - overscan)
  // 窗口下边缘所在的那一行（露出一部分）就是最后一行可见行
  const last = Math.min(rows - 1, Math.floor((scrollTop + viewport) / rowHeight) + overscan)
  return { first, last }
}

/** 方向键在网格里移动后的下标 */
export function moveIndex(index: number, key: string, columns: number, count: number, pageRows: number): number {
  if (count === 0) return -1
  const i = index < 0 ? 0 : index
  const to = (() => {
    switch (key) {
      case 'ArrowLeft':
        return i - 1
      case 'ArrowRight':
        return i + 1
      case 'ArrowUp':
        return i - columns
      case 'ArrowDown':
        return i + columns
      case 'PageUp':
        return i - columns * pageRows
      case 'PageDown':
        return i + columns * pageRows
      case 'Home':
        return 0
      case 'End':
        return count - 1
      default:
        return i
    }
  })()
  if (index < 0) return 0
  return Math.max(0, Math.min(count - 1, to))
}
