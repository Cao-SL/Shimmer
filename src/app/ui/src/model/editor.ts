// 编辑页的模型：当前照片的编辑文档、登记表、改参数、撤销重做、预览和直方图请求。
// 文档只在后端改，这里拿后端返回的最新状态来显示（铁律 3、2.4 第 14 条）。
import type {
  BlendMode,
  Command,
  DocRef,
  DocumentState,
  Histogram,
  LayerLimit,
  ModifyCommand,
  ModifyResult,
  OpSpec,
  ParamValue,
  PreviewFrame,
  Region,
} from '../contract/edit.ts'
import { type ShimmerError, toShimmerError } from '../contract/errors.ts'
import type { MessageKey } from '../i18n.ts'
import type { AppModel } from './app.ts'
import { isEdited } from './params.ts'
import { Store } from './store.ts'

export interface EditorState {
  readonly ref: DocRef | null
  readonly projectId: string | null
  readonly status: 'idle' | 'loading' | 'ready' | 'failed'
  readonly error: ShimmerError | null
  readonly doc: DocumentState | null
  readonly registry: readonly OpSpec[]
  /** 最近一次修改里超出建议范围的参数（"操作类型/参数名"） */
  readonly outsideSoft: readonly string[]
}

interface Pending {
  readonly ref: DocRef
  cmd: Command
  readonly merge: string | null
  readonly context: MessageKey
}

const sameRef = (a: DocRef | null, b: DocRef | null) => !!a && !!b && a.photoId === b.photoId && a.variantId === b.variantId

const THUMB_REFRESH_MS = 400

let gestureSeq = 0
/** 一次拖动或一次连续按键用一个合并键，合成一步撤销 */
export const newGesture = () => `g${++gestureSeq}-${Date.now().toString(36)}`

export class EditorModel {
  readonly store = new Store<EditorState>({ ref: null, projectId: null, status: 'idle', error: null, doc: null, registry: [], outsideSoft: [] })
  private readonly app: AppModel
  private queue: Pending[] = []
  private thumbTimer: ReturnType<typeof setTimeout> | null = null
  private running = false

  constructor(app: AppModel) {
    this.app = app
  }

  get state() {
    return this.store.get()
  }

  private get core() {
    return this.app.backend.core
  }

  async open(projectId: string, photoId: string, variantId: string) {
    const ref = { photoId, variantId }
    if (sameRef(this.state.ref, ref) && this.state.status !== 'failed') return
    this.queue = this.queue.filter((p) => sameRef(p.ref, ref))
    this.store.set({ ref, projectId, status: 'loading', error: null, doc: null, outsideSoft: [] })
    try {
      const registry = this.state.registry.length ? this.state.registry : await this.core.execute({ cmd: 'registry.list' })
      const doc = await this.core.execute({ cmd: 'document.get', doc: ref })
      if (!sameRef(this.state.ref, ref)) return
      this.store.set({ registry, doc, status: 'ready' })
    } catch (e) {
      if (!sameRef(this.state.ref, ref)) return
      this.store.set({ status: 'failed', error: toShimmerError(e) })
    }
  }

  retry() {
    const { ref, projectId } = this.state
    if (ref && projectId) void this.open(projectId, ref.photoId, ref.variantId)
  }

  close() {
    this.queue = []
    this.store.set({ ref: null, projectId: null, status: 'idle', doc: null, error: null })
  }

  // ---------- 修改 ----------

  /** 改参数。gesture 相同的连续调用合成一步撤销，并且只把最新的值发给后端 */
  setParams(layerId: string, type: string, params: Readonly<Record<string, ParamValue>>, gesture: string | null = null) {
    this.modify({ cmd: 'op.set', layerId, type, params }, gesture, gesture ? `${gesture}|${layerId}|${type}` : null)
  }

  resetOp(layerId: string, type: string) {
    this.modify({ cmd: 'op.set', layerId, type, reset: true })
  }

  setOpEnabled(layerId: string, type: string, enabled: boolean) {
    this.modify({ cmd: 'op.set', layerId, type, enabled })
  }

  removeOp(layerId: string, type: string) {
    this.modify({ cmd: 'op.remove', layerId, type })
  }

  setLayer(layerId: string, props: { name?: string; enabled?: boolean; opacity?: number; blend?: BlendMode }, gesture: string | null = null) {
    this.modify({ cmd: 'layer.set', layerId, props }, gesture, gesture ? `${gesture}|layer|${layerId}` : null)
  }

  /** 删掉所有图层上的所有操作和附加图层，回到原图（一步撤销） */
  resetAll() {
    const doc = this.state.doc?.document
    if (!doc) return
    const commands: ModifyCommand[] = []
    const ref = this.state.ref!
    for (const l of doc.layers) {
      if (l.kind === 'adjustment' && l.base) for (const o of l.ops) commands.push({ cmd: 'op.remove', doc: ref, layerId: l.id, type: o.type })
      else commands.push({ cmd: 'layer.remove', doc: ref, layerId: l.id })
    }
    if (commands.length) this.enqueue({ ref, cmd: { cmd: 'batch', doc: ref, commands }, merge: null, context: 'notice.editFailed' })
  }

  undo() {
    const ref = this.state.ref
    if (!ref || !this.state.doc?.history.canUndo) return
    this.enqueue({ ref, cmd: { cmd: 'undo', doc: ref }, merge: null, context: 'notice.undoFailed' })
  }

  redo() {
    const ref = this.state.ref
    if (!ref || !this.state.doc?.history.canRedo) return
    this.enqueue({ ref, cmd: { cmd: 'redo', doc: ref }, merge: null, context: 'notice.undoFailed' })
  }

  private modify(body: DistributiveOmit<ModifyCommand, 'doc' | 'coalesce'>, gesture: string | null = null, merge: string | null = null) {
    const ref = this.state.ref
    const doc = this.state.doc
    if (!ref || !doc) return
    if (doc.readOnly) {
      this.app.notify('warning', 'notice.documentReadOnly')
      return
    }
    const cmd = { ...body, doc: ref, ...(gesture ? { coalesce: gesture } : {}) } as ModifyCommand
    this.enqueue({ ref, cmd, merge, context: 'notice.editFailed' })
  }

  private enqueue(p: Pending) {
    const last = this.queue[this.queue.length - 1]
    if (p.merge && last && last.merge === p.merge && last.cmd.cmd === 'op.set' && p.cmd.cmd === 'op.set') {
      // 还没发出去的同一次拖动：只留最新的值
      last.cmd = { ...last.cmd, params: { ...last.cmd.params, ...p.cmd.params } }
      return
    }
    if (p.merge && last && last.merge === p.merge && last.cmd.cmd === 'layer.set' && p.cmd.cmd === 'layer.set') {
      last.cmd = { ...last.cmd, props: { ...last.cmd.props, ...p.cmd.props } }
      return
    }
    this.queue.push(p)
    void this.pump()
  }

  /** 等队列里的修改都做完（测试和切换照片前用） */
  async idle() {
    while (this.running || this.queue.length) await new Promise((r) => setTimeout(r, 0))
  }

  private async pump() {
    if (this.running) return
    this.running = true
    try {
      while (this.queue.length) {
        const p = this.queue.shift()!
        try {
          const result = (await this.core.execute(p.cmd)) as ModifyResult
          if (!sameRef(this.state.ref, p.ref)) continue
          const outsideSoft = result.warnings
            .filter((w) => w.code === 'param.outside-soft-range')
            .map((w) => `${p.cmd.cmd === 'op.set' ? p.cmd.type : ''}/${w.field.replace(/^params\./, '')}`)
          this.store.set({ doc: result, outsideSoft })
          this.app.patchPhoto(p.ref.photoId, { edited: isEdited(result.document) })
          this.scheduleThumb(p.ref.photoId)
        } catch (e) {
          if (!sameRef(this.state.ref, p.ref)) continue
          const error = toShimmerError(e)
          this.app.notify('error', p.context, { error })
          // 出错后重新取一次文档，界面和后端保持一致；取不到就保留现在显示的
          try {
            const doc = await this.core.execute({ cmd: 'document.get', doc: p.ref })
            if (sameRef(this.state.ref, p.ref)) this.store.set({ doc })
          } catch {
            /* 已经提示过 */
          }
        }
      }
    } finally {
      this.running = false
    }
  }

  /** 停手一会儿再让缩略图重画，拖动中不反复重画 */
  private scheduleThumb(photoId: string) {
    if (this.thumbTimer) clearTimeout(this.thumbTimer)
    this.thumbTimer = setTimeout(() => this.app.bumpThumb(photoId), THUMB_REFRESH_MS)
  }

  // ---------- 显示 ----------

  preview(region: Region, width: number, height: number, layers: LayerLimit): Promise<PreviewFrame> {
    const ref = this.state.ref
    if (!ref) return Promise.reject(new Error('no document'))
    return this.core.execute({ cmd: 'view.preview', doc: ref, region, width, height, layers })
  }

  histogram(layers: LayerLimit): Promise<Histogram> {
    const ref = this.state.ref
    if (!ref) return Promise.reject(new Error('no document'))
    return this.core.execute({ cmd: 'view.measure', doc: ref, region: { x: 0, y: 0, w: 1, h: 1 }, what: 'histogram', layers })
  }
}

type DistributiveOmit<T, K extends PropertyKey> = T extends unknown ? Omit<T, K> : never
