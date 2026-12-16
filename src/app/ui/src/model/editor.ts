// 编辑页的模型：当前照片的编辑文档、登记表、改参数、撤销重做、预览和直方图请求。
// 文档只在后端改，这里拿后端返回的最新状态来显示（铁律 3、2.4 第 14 条）。
// 命令和回复的形状全部来自契约（通用操作接口）：修改命令的回复只有修订号、能否撤销重做和警告，
// 不带文档，所以一串修改做完后再用 getDocument 取一次最新的文档。
import type { DocRef, LayerLimit, PreviewFrame } from '../backend/api.ts'
import { type ShimmerError, BackendError, toShimmerError } from '../contract/errors.ts'
import type {
  Access,
  BlendMode,
  Command,
  EditDocument,
  Histogram,
  Operation,
  Outcome,
  ParamValue,
  Rect,
  RegistryExport,
  Reply,
  UnknownContent,
} from '../contract/shimmer-contract.ts'
import type { MessageKey } from '../i18n.ts'
import type { AppModel } from './app.ts'
import { BASE_LAYER_ID, defaultParams, isEdited, layerOps } from './params.ts'
import { Store } from './store.ts'

/** 界面显示的文档状态：getDocument 的结果加上能否撤销重做 */
export interface DocView {
  readonly document: EditDocument
  readonly revision: number
  readonly access: Access
  /** 文档里这个版本不认识的内容；以它为准显示"本程序不认识"（CORE-契约与通用接口 3.5） */
  readonly unknown: readonly UnknownContent[]
  readonly history: { readonly canUndo: boolean; readonly canRedo: boolean }
}

export interface EditorState {
  readonly ref: DocRef | null
  readonly projectId: string | null
  readonly status: 'idle' | 'loading' | 'ready' | 'failed'
  readonly error: ShimmerError | null
  readonly doc: DocView | null
  readonly registry: RegistryExport | null
  /** 最近一次修改里超出建议范围的参数（"操作类型/参数名"） */
  readonly outsideSoft: readonly string[]
}

/** 修改命令（不含 coalesce，由模型加上） */
type EditCommand = Exclude<Command, { cmd: 'listOperations' | 'getDocument' | 'getHistory' | 'renderPreview' | 'measure' }>

interface Pending {
  readonly ref: DocRef
  cmd: EditCommand
  readonly coalesce: string | null
  readonly context: MessageKey
}

const sameRef = (a: DocRef | null, b: DocRef | null) => !!a && !!b && a.photoId === b.photoId && a.variantId === b.variantId

const THUMB_REFRESH_MS = 400

let gestureSeq = 0
/** 一次拖动或一次连续按键用一个合并键，合成一步撤销 */
export const newGesture = () => `g${++gestureSeq}-${Date.now().toString(36)}`

/** 回复里的错误换成界面用的结构化错误 */
function replyError(reply: Reply): BackendError {
  const e = reply.error
  return new BackendError(e ? { code: e.code, field: e.field ?? null, ...(e.args ? { args: e.args } : {}) } : { code: 'other' })
}

/** 取出回复里指定种类的结果；失败或种类不对时抛 BackendError */
export function unwrap<K extends Outcome['kind']>(reply: Reply, kind: K): Extract<Outcome, { kind: K }> {
  if (!reply.ok) throw replyError(reply)
  const r = reply.result
  if (!r || r.kind !== kind) throw new BackendError({ code: 'other' })
  return r as Extract<Outcome, { kind: K }>
}

export class EditorModel {
  readonly store = new Store<EditorState>({ ref: null, projectId: null, status: 'idle', error: null, doc: null, registry: null, outsideSoft: [] })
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

  private get backend() {
    return this.app.backend
  }

  private async run<K extends Outcome['kind']>(ref: DocRef | null, command: Command & { coalesce?: string }, kind: K) {
    return unwrap(await this.backend.core.execute(command, ref), kind)
  }

  /** 取最新的文档和撤销重做状态 */
  private async fetchDoc(ref: DocRef): Promise<DocView> {
    const d = await this.run(ref, { cmd: 'getDocument' }, 'document')
    const h = await this.run(ref, { cmd: 'getHistory' }, 'history')
    return {
      document: d.document,
      revision: d.revision,
      access: d.access,
      unknown: d.unknown ?? [],
      history: { canUndo: h.history.canUndo, canRedo: h.history.canRedo },
    }
  }

  async open(projectId: string, photoId: string, variantId: string) {
    const ref = { photoId, variantId }
    if (sameRef(this.state.ref, ref) && this.state.status !== 'failed') return
    this.queue = this.queue.filter((p) => sameRef(p.ref, ref))
    this.store.set({ ref, projectId, status: 'loading', error: null, doc: null, outsideSoft: [] })
    try {
      const registry = this.state.registry ?? (await this.run(null, { cmd: 'listOperations' }, 'operations')).registry
      const doc = await this.fetchDoc(ref)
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

  /**
   * 改参数。gesture 相同的连续调用合成一步撤销（合并键 coalesce），
   * 还没发出去的只把最新的值发给后端
   */
  setParams(layerId: string, type: string, params: Readonly<Record<string, ParamValue>>, gesture: string | null = null) {
    this.modify({ cmd: 'setOperation', layerId, type, params: { ...params } }, gesture ? `${gesture}|${layerId}|${type}` : null)
  }

  /** 参数全部回到默认值（契约里没有复位命令：发一条把每个参数设成默认值的 setOperation） */
  resetOp(layerId: string, op: Operation) {
    const spec = this.state.registry?.operations.find((s) => s.type === op.type)
    if (!spec) return
    this.modify({ cmd: 'setOperation', layerId, type: op.type, opId: op.id, params: defaultParams(spec) })
  }

  setOpEnabled(layerId: string, op: Operation, enabled: boolean) {
    this.modify({ cmd: 'setOperation', layerId, type: op.type, opId: op.id, enabled })
  }

  removeOp(layerId: string, op: Operation) {
    this.modify({ cmd: 'removeOperation', layerId, opId: op.id })
  }

  setLayer(layerId: string, props: { name?: string; enabled?: boolean; opacity?: number; blendMode?: BlendMode }, gesture: string | null = null) {
    this.modify({ cmd: 'setLayer', layerId, ...props }, gesture ? `${gesture}|layer|${layerId}` : null)
  }

  /** 删掉基础调整图层上的所有操作和其他所有图层，回到原图（一步撤销） */
  resetAll() {
    const doc = this.state.doc?.document
    const ref = this.state.ref
    if (!doc || !ref) return
    const commands: EditCommand[] = []
    for (const l of doc.layers) {
      if (l.id === BASE_LAYER_ID) for (const o of layerOps(l)) commands.push({ cmd: 'removeOperation', layerId: l.id, opId: o.id })
      else commands.push({ cmd: 'removeLayer', layerId: l.id })
    }
    if (commands.length) this.modify({ cmd: 'batch', commands: commands as Command[] })
  }

  undo() {
    const ref = this.state.ref
    if (!ref || !this.state.doc?.history.canUndo) return
    this.enqueue({ ref, cmd: { cmd: 'undo' }, coalesce: null, context: 'notice.undoFailed' })
  }

  redo() {
    const ref = this.state.ref
    if (!ref || !this.state.doc?.history.canRedo) return
    this.enqueue({ ref, cmd: { cmd: 'redo' }, coalesce: null, context: 'notice.undoFailed' })
  }

  private modify(cmd: EditCommand, coalesce: string | null = null) {
    const ref = this.state.ref
    const doc = this.state.doc
    if (!ref || !doc) return
    if (doc.access.mode !== 'editable') {
      this.app.notify('warning', 'notice.documentReadOnly')
      return
    }
    this.enqueue({ ref, cmd, coalesce, context: 'notice.editFailed' })
  }

  private enqueue(p: Pending) {
    const last = this.queue[this.queue.length - 1]
    if (p.coalesce && last && last.coalesce === p.coalesce) {
      // 还没发出去的同一次拖动：只留最新的值
      if (last.cmd.cmd === 'setOperation' && p.cmd.cmd === 'setOperation') {
        last.cmd = { ...last.cmd, params: { ...last.cmd.params, ...p.cmd.params } }
        return
      }
      if (last.cmd.cmd === 'setLayer' && p.cmd.cmd === 'setLayer') {
        last.cmd = { ...last.cmd, ...p.cmd }
        return
      }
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
    /** 改过、但还没重新取文档的那份 */
    let stale: DocRef | null = null
    try {
      while (this.queue.length) {
        const p = this.queue.shift()!
        try {
          const command = p.coalesce ? { ...p.cmd, coalesce: p.coalesce } : p.cmd
          const result = await this.run(p.ref, command, 'edited')
          if (!sameRef(this.state.ref, p.ref)) continue
          const type = p.cmd.cmd === 'setOperation' ? p.cmd.type : ''
          const outsideSoft = (result.warnings ?? [])
            .filter((w) => w.code === 'outsideSuggestedRange' && w.field)
            .map((w) => `${type}/${w.field!.replace(/^params\./, '')}`)
          const doc = this.state.doc
          if (doc) this.store.set({ doc: { ...doc, history: { canUndo: result.canUndo, canRedo: result.canRedo } }, outsideSoft })
          if (result.changed) stale = p.ref
        } catch (e) {
          if (!sameRef(this.state.ref, p.ref)) continue
          this.app.notify('error', p.context, { error: toShimmerError(e) })
          // 出错后重新取一次文档，界面和后端保持一致
          stale = p.ref
        }
        // 一串修改都发完了再取文档：拖动中不为每一步都取
        if (stale && !this.queue.length) {
          const ref = stale
          stale = null
          await this.refresh(ref)
        }
      }
    } finally {
      this.running = false
    }
  }

  private async refresh(ref: DocRef) {
    try {
      const doc = await this.fetchDoc(ref)
      if (!sameRef(this.state.ref, ref)) return
      this.store.set({ doc })
      this.app.patchPhoto(ref.photoId, { edited: isEdited(doc.document) })
      this.scheduleThumb(ref.photoId)
    } catch (e) {
      // 取不到就保留现在显示的
      if (sameRef(this.state.ref, ref)) this.app.notify('error', 'notice.editFailed', { error: toShimmerError(e) })
    }
  }

  /** 停手一会儿再让缩略图重画，拖动中不反复重画 */
  private scheduleThumb(photoId: string) {
    if (this.thumbTimer) clearTimeout(this.thumbTimer)
    this.thumbTimer = setTimeout(() => this.app.bumpThumb(photoId), THUMB_REFRESH_MS)
  }

  // ---------- 显示 ----------

  /** 实时预览走平台层的预览显示（不是 renderPreview），见 CORE-契约与通用接口 3.3 */
  preview(region: Rect, width: number, height: number, layers: LayerLimit): Promise<PreviewFrame> {
    const ref = this.state.ref
    if (!ref) return Promise.reject(new Error('no document'))
    return this.backend.view.preview(ref, { region, width, height, layers })
  }

  /** 整张图（全部图层）的直方图 */
  async histogram(): Promise<Histogram> {
    const ref = this.state.ref
    if (!ref) throw new Error('no document')
    const m = await this.run(ref, { cmd: 'measure', metrics: [{ metric: 'histogram', bins: 256 }] }, 'measurements')
    if (!m.measurements.histogram) throw new BackendError({ code: 'other' })
    return m.measurements.histogram
  }
}
