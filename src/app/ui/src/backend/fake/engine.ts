// 假的文档引擎：按登记表校验、执行"改"命令、撤销重做、合并连续拖动。只在假数据阶段用，
// 第二段由 N05 的文档引擎（Rust）取代。规则照 CORE-01 2.4：每条"改"命令要么整体成功、要么文档不变；
// 基础调整图层不能删除和移动；同一层里同一种调整只有一份；超出硬范围拒绝，超出建议范围给提示。
import {
  BLEND_MODES,
  type DocRef,
  type DocumentState,
  type EditDocument,
  type HistoryState,
  type Layer,
  type ModifyCommand,
  type ModifyResult,
  type NumberParamSpec,
  type OpSpec,
  type Operation,
  type ParamValue,
  type Warning,
} from '../../contract/edit.ts'
import { BackendError, type ShimmerError } from '../../contract/errors.ts'

/** 只在引擎内部用：把只读类型变成可改的副本 */
type Draft<T> = T extends readonly (infer U)[] ? Draft<U>[] : T extends object ? { -readonly [K in keyof T]: Draft<T[K]> } : T

const fail = (error: ShimmerError): never => {
  throw new BackendError(error)
}

/** 撤销历史最多保留的步数。文档很小（大数据是资产引用），一千份副本也只有几兆 */
export const HISTORY_LIMIT = 1000

interface Entry {
  doc: EditDocument
  revision: number
  undo: EditDocument[]
  redo: EditDocument[]
  /** 上一条成功的"改"命令的合并键 */
  coalesce: string | null
  readOnly: DocumentState['readOnly']
}

export const docKey = (ref: DocRef) => `${ref.photoId}/${ref.variantId}`

/** 一份空文档：只有基础调整图层 */
export function emptyDocument(): EditDocument {
  return {
    formatVersion: '1.0',
    develop: { decode: {}, cameraProfile: 'standard', lensCorrection: true },
    layers: [{ kind: 'adjustment', id: 'base', base: true, name: '', enabled: true, opacity: 1, blend: 'normal', source: { kind: 'user' }, ops: [] }],
    geometry: { crop: null, rotation: 0, flipH: false, flipV: false },
  }
}

const major = (v: string) => Number.parseInt(v.split('.')[0] ?? '', 10)

export class DocEngine {
  private readonly specs: Map<string, OpSpec>
  private readonly docs = new Map<string, Entry>()

  constructor(registry: readonly OpSpec[]) {
    this.specs = new Map(registry.map((s) => [s.type, s]))
  }

  /** 放进一份文档（假数据或新建的修法）。版本比程序新的只读 */
  load(ref: DocRef, doc: EditDocument) {
    const newer = major(doc.formatVersion) > 1
    this.docs.set(docKey(ref), {
      doc,
      revision: 1,
      undo: [],
      redo: [],
      coalesce: null,
      readOnly: newer ? { reason: 'newer-version', version: doc.formatVersion } : null,
    })
  }

  has(ref: DocRef) {
    return this.docs.has(docKey(ref))
  }

  /** 文档里有没有改动（用来给网格上的"已修改"标记） */
  isEdited(ref: DocRef) {
    const e = this.docs.get(docKey(ref))
    return !!e && e.doc.layers.some((l) => l.kind !== 'adjustment' || !l.base || l.ops.length > 0)
  }

  get(ref: DocRef): DocumentState {
    const e = this.entry(ref)
    return { document: e.doc, revision: e.revision, history: this.history(e), readOnly: e.readOnly, unknownOps: this.unknownOps(e.doc) }
  }

  historyState(ref: DocRef): HistoryState {
    return this.history(this.entry(ref))
  }

  modify(command: ModifyCommand | { cmd: 'batch'; doc: DocRef; commands: readonly ModifyCommand[]; coalesce?: string }): ModifyResult {
    const e = this.entry(command.doc)
    if (e.readOnly) fail({ code: 'read-only' })
    const draft = structuredClone(e.doc) as Draft<EditDocument>
    const warnings: Warning[] = []
    const list = command.cmd === 'batch' ? command.commands : [command]
    for (const c of list) this.apply(draft, c, warnings)
    const next = draft as EditDocument
    if (JSON.stringify(next) !== JSON.stringify(e.doc)) {
      const merge = command.coalesce !== undefined && command.coalesce === e.coalesce && e.undo.length > 0
      if (!merge) {
        e.undo.push(e.doc)
        if (e.undo.length > HISTORY_LIMIT) e.undo.shift()
      }
      e.redo = []
      e.doc = next
      e.revision++
    }
    e.coalesce = command.coalesce ?? null
    return { ...this.get(command.doc), warnings }
  }

  undo(ref: DocRef): ModifyResult {
    const e = this.entry(ref)
    if (e.readOnly) fail({ code: 'read-only' })
    const prev = e.undo.pop() ?? fail({ code: 'nothing-to-undo' })
    e.redo.push(e.doc)
    e.doc = prev
    e.revision++
    e.coalesce = null
    return { ...this.get(ref), warnings: [] }
  }

  redo(ref: DocRef): ModifyResult {
    const e = this.entry(ref)
    if (e.readOnly) fail({ code: 'read-only' })
    const next = e.redo.pop() ?? fail({ code: 'nothing-to-redo' })
    e.undo.push(e.doc)
    e.doc = next
    e.revision++
    e.coalesce = null
    return { ...this.get(ref), warnings: [] }
  }

  // ---------- 内部 ----------

  private entry(ref: DocRef): Entry {
    return this.docs.get(docKey(ref)) ?? fail({ code: 'unknown-document' })
  }

  private history(e: Entry): HistoryState {
    const ro = !!e.readOnly
    return { canUndo: !ro && e.undo.length > 0, canRedo: !ro && e.redo.length > 0, undoDepth: e.undo.length, redoDepth: e.redo.length }
  }

  private unknownOps(doc: EditDocument): string[] {
    const out = new Set<string>()
    for (const l of doc.layers) if (l.kind !== 'pixel') for (const o of l.ops) if (!this.specs.has(o.type)) out.add(o.type)
    return [...out]
  }

  private layer(doc: Draft<EditDocument>, id: string): Draft<Layer> {
    return doc.layers.find((l) => l.id === id) ?? fail({ code: 'unknown-layer', field: 'layerId' })
  }

  private apply(doc: Draft<EditDocument>, c: ModifyCommand, warnings: Warning[]) {
    switch (c.cmd) {
      case 'op.set':
        return this.setOp(doc, c, warnings)
      case 'op.remove': {
        const l = this.layer(doc, c.layerId)
        if (l.kind === 'pixel') return fail({ code: 'op-not-allowed-in-layer', field: 'layerId' })
        const i = l.ops.findIndex((o) => o.type === c.type)
        if (i < 0) return fail({ code: 'unknown-op', field: 'type' })
        l.ops.splice(i, 1)
        return
      }
      case 'layer.set': {
        const l = this.layer(doc, c.layerId)
        const p = c.props
        if (p.opacity !== undefined && !(Number.isFinite(p.opacity) && p.opacity >= 0 && p.opacity <= 1))
          return fail({ code: 'param-out-of-range', field: 'props.opacity' })
        if (p.blend !== undefined && !BLEND_MODES.includes(p.blend)) return fail({ code: 'param-type', field: 'props.blend' })
        if (p.name !== undefined && (typeof p.name !== 'string' || p.name.length > 200)) return fail({ code: 'param-type', field: 'props.name' })
        if ('base' in l && l.base && (p.opacity !== undefined || p.blend !== undefined)) return fail({ code: 'base-layer-locked', field: 'layerId' })
        Object.assign(l, Object.fromEntries(Object.entries(p).filter(([, v]) => v !== undefined)))
        return
      }
      case 'layer.add': {
        const id = `layer-${doc.layers.length + 1}-${Date.now().toString(36)}`
        const base = { id, name: c.layer.name, enabled: true, opacity: 1, blend: 'normal' as const, source: { kind: 'user' as const } }
        if (c.layer.kind === 'pixel') return fail({ code: 'invalid-command', field: 'layer.kind' })
        const index = Math.max(1, Math.min(c.index ?? doc.layers.length, doc.layers.length))
        doc.layers.splice(index, 0, { ...base, kind: c.layer.kind, ops: [] })
        return
      }
      case 'layer.remove': {
        const l = this.layer(doc, c.layerId)
        if ('base' in l && l.base) return fail({ code: 'base-layer-locked', field: 'layerId' })
        doc.layers.splice(doc.layers.indexOf(l), 1)
        return
      }
      case 'layer.move': {
        const l = this.layer(doc, c.layerId)
        if ('base' in l && l.base) return fail({ code: 'base-layer-locked', field: 'layerId' })
        if (!Number.isInteger(c.index) || c.index < 1 || c.index >= doc.layers.length) return fail({ code: 'param-out-of-range', field: 'index' })
        doc.layers.splice(doc.layers.indexOf(l), 1)
        doc.layers.splice(c.index, 0, l)
        return
      }
      case 'mask.set': {
        const l = this.layer(doc, c.layerId)
        if ('base' in l && l.base) return fail({ code: 'base-layer-locked', field: 'layerId' })
        if (c.mask) l.mask = structuredClone(c.mask) as Draft<typeof c.mask>
        else delete l.mask
        return
      }
      case 'develop.set':
        Object.assign(doc.develop, c.develop)
        return
      case 'geometry.set':
        Object.assign(doc.geometry, c.geometry)
        return
      default:
        return fail({ code: 'invalid-command', field: 'cmd' })
    }
  }

  private setOp(doc: Draft<EditDocument>, c: Extract<ModifyCommand, { cmd: 'op.set' }>, warnings: Warning[]) {
    const l = this.layer(doc, c.layerId)
    if (l.kind === 'pixel') return fail({ code: 'op-not-allowed-in-layer', field: 'layerId' })
    const spec = this.specs.get(c.type)
    let op = l.ops.find((o) => o.type === c.type)
    if (!spec) {
      // 不认识的操作只能开关，不能改参数（参数含义不知道）
      if (!op || c.params || c.reset) return fail({ code: 'unknown-op', field: 'type' })
    } else if (!spec.layerKinds.includes(l.kind)) {
      return fail({ code: 'op-not-allowed-in-layer', field: 'type' })
    }
    if (!op) {
      const params = Object.fromEntries(spec!.params.map((p) => [p.name, p.default])) as Record<string, Draft<ParamValue>>
      const fresh: Draft<Operation> = { type: c.type, version: spec!.version, enabled: true, params, source: { kind: 'user' }, userModified: true }
      // 图层内按登记表的顺序处理
      const order = (t: string) => this.specs.get(t)?.order ?? Number.MAX_SAFE_INTEGER
      const at = l.ops.findIndex((o) => order(o.type) > spec!.order)
      l.ops.splice(at < 0 ? l.ops.length : at, 0, fresh)
      op = fresh
    }
    if (c.reset && spec) for (const p of spec.params) op.params[p.name] = structuredClone(p.default) as Draft<ParamValue>
    for (const [name, value] of Object.entries(c.params ?? {})) {
      const p = spec!.params.find((x) => x.name === name) ?? fail({ code: 'param-type', field: `params.${name}` })
      if (p.type === 'number') {
        const n = p as NumberParamSpec
        if (typeof value !== 'number' || !Number.isFinite(value)) return fail({ code: 'param-type', field: `params.${name}` })
        if (value < n.hard[0] || value > n.hard[1])
          return fail({ code: 'param-out-of-range', field: `params.${name}`, params: { min: n.hard[0], max: n.hard[1] } })
        if (value < n.soft[0] || value > n.soft[1]) warnings.push({ code: 'param.outside-soft-range', field: `params.${name}` })
      }
      op.params[name] = structuredClone(value) as Draft<ParamValue>
    }
    if (c.enabled !== undefined) op.enabled = c.enabled
    if (c.params || c.reset) op.userModified = true
  }
}
