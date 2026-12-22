// 假的文档引擎：按契约（docs/03-规范/契约/通用操作接口.md）执行命令、给出回复。只在假数据阶段和测试里用，
// 真程序里是 N05 的 Engine（Rust）。照契约做到的：命令形状检查（多余字段拒绝）、每条修改要么整体成功
// 要么文档不变、没有变化不进历史、batch 合成一步、基础调整图层的限制、同一种调整一层一份、硬范围拒绝、
// 建议范围警告、不认识的内容只保留和删除、来自更新版本的文档只读、撤销重做、合并键 coalesce。
// 没做的：蒙版形状和像素图层的细节校验、操作版本升级、编号写法的检查。
import type {
  Access,
  Command,
  CommandError,
  EditDocument,
  EditResult,
  HistoryEntry,
  Layer,
  Measurements,
  Metric,
  Operation,
  OperationSpec,
  Outcome,
  ParamSpec,
  ParamValue,
  PreviewImage,
  Rect,
  RegistryExport,
  Reply,
  Stage,
  UnknownContent,
  Warning,
} from '../../contract/shimmer-contract.ts'

export const API_VERSION = '1.0'

/** 撤销历史最多保留的步数（契约：10000） */
export const HISTORY_LIMIT = 10_000

/** 看类命令交给"内核"做；假数据层用程序画的图实现 */
export interface FakeViewer {
  preview(doc: EditDocument, region: Rect, width: number, height: number, stage: Stage): PreviewImage
  measure(doc: EditDocument, region: Rect, metrics: readonly Metric[], stage: Stage): Measurements
}

class Fail extends Error {
  readonly error: CommandError
  constructor(error: CommandError) {
    super(error.code)
    this.error = error
  }
}
const fail = (code: CommandError['code'], field?: string, args?: Record<string, unknown>): never => {
  throw new Fail({ code, field: field ?? null, ...(args ? { args } : {}), message: `${code}${field ? ` (${field})` : ''}` })
}

const EDIT_COMMANDS = new Set(['addLayer', 'removeLayer', 'moveLayer', 'setLayer', 'setMask', 'setOperation', 'removeOperation', 'setDevelop', 'setGeometry', 'batch'])

/** 每种命令允许的字段（契约：多余或拼错的字段被拒绝）；修改命令另外都可以带 coalesce */
const FIELDS: Record<string, readonly string[]> = {
  listOperations: [],
  getDocument: [],
  getHistory: [],
  undo: [],
  redo: [],
  addLayer: ['layer', 'index'],
  removeLayer: ['layerId'],
  moveLayer: ['layerId', 'index'],
  setLayer: ['layerId', 'name', 'enabled', 'opacity', 'blendMode', 'pixel'],
  setMask: ['layerId', 'mask'],
  setOperation: ['layerId', 'type', 'opId', 'params', 'enabled', 'source', 'target'],
  removeOperation: ['layerId', 'opId', 'type'],
  setDevelop: ['develop'],
  setGeometry: ['geometry'],
  batch: ['commands', 'label'],
  renderPreview: ['region', 'width', 'height', 'stage'],
  measure: ['region', 'metrics', 'stage'],
}
const KNOWN_LAYER_KINDS = ['adjustment', 'retouch', 'pixel']
const BLEND_MODES = ['normal', 'multiply', 'screen', 'overlay', 'softLight', 'darken', 'lighten', 'color', 'luminosity']
const MASK_SHAPES = ['brush', 'linearGradient', 'radialGradient', 'luminanceRange', 'colorRange', 'bitmap']
const FULL: Rect = { x: 0, y: 0, width: 1, height: 1 }

const kindOf = (l: Layer) => (l.content as { kind: string }).kind
/** 调整、修复图层里的操作；只读 */
const opsOf = (l: Layer): readonly Operation[] | null => {
  const c = l.content as { kind: string; operations?: Operation[] }
  return c.kind === 'adjustment' || c.kind === 'retouch' ? (c.operations ?? []) : null
}
/** 同上，修改用：没有列表时建一个 */
const editOps = (l: Layer): Operation[] | null => {
  const c = l.content as { kind: string; operations?: Operation[] }
  if (c.kind !== 'adjustment' && c.kind !== 'retouch') return null
  c.operations ??= []
  return c.operations
}
const major = (v: string) => Number.parseInt(v.split('.')[0] ?? '', 10)

/** 一份新文档：只有基础调整图层，其余取默认值（和契约示例 edit-document/minimal.json 相同） */
export function emptyDocument(): EditDocument {
  return {
    format: 'shimmer.edit',
    formatVersion: '1.0',
    canvas: { x: 0, y: 0, width: 1, height: 1 },
    develop: {
      decode: { highlights: 'clip' },
      color: { profile: 'auto', whiteBalance: { mode: 'asShot' } },
      lens: { enabled: false, distortion: true, vignetting: true, chromaticAberration: true },
    },
    layers: [
      { id: 'base', name: '基础调整', enabled: true, opacity: 1, blendMode: 'normal', source: { by: 'user' }, content: { kind: 'adjustment', operations: [] } },
    ],
    geometry: { quarterTurns: 0 },
    nextId: 1,
  }
}

/** 一份编辑文档和它的历史 */
export class FakeDocEngine {
  private readonly registry: RegistryExport
  private readonly specs: Map<string, OperationSpec>
  private readonly viewer: FakeViewer | null
  private doc: EditDocument
  private readonly access: Access
  /** states[i] 是做完前 i 步之后的文档 */
  private states: EditDocument[]
  private entries: HistoryEntry[] = []
  private position = 0
  private revision = 0
  /**
   * 历史最上面那一步的合并键；做了别的修改（哪怕没有改变文档）、撤销、重做后清掉。
   * 读取和失败的命令不打断合并（照 N05 分支上 v6_coalesce 测试的做法）
   */
  private lastCoalesce: string | null = null

  constructor(registry: RegistryExport, doc: EditDocument, viewer: FakeViewer | null = null) {
    this.registry = registry
    this.specs = new Map(registry.operations.map((s) => [s.type, s]))
    this.viewer = viewer
    this.doc = structuredClone(doc)
    this.states = [this.doc]
    this.access =
      major(doc.formatVersion) > 1
        ? { mode: 'readOnly', reason: 'newerVersion', message: `文档格式 ${doc.formatVersion} 来自更新的版本，只能查看` }
        : { mode: 'editable' }
  }

  get document(): EditDocument {
    return this.doc
  }

  /** 和 Engine::handle_json 等价：一条命令进、一个回复出 */
  handle(command: Command): Reply {
    try {
      return { apiVersion: API_VERSION, ok: true, result: this.execute(command) }
    } catch (e) {
      if (e instanceof Fail) return { apiVersion: API_VERSION, ok: false, error: e.error }
      throw e
    }
  }

  private execute(command: Command): Outcome {
    this.checkShape(command, '')
    const c = command
    switch (c.cmd) {
      case 'listOperations':
        return { kind: 'operations', registry: this.registry }
      case 'getDocument':
        return { kind: 'document', document: structuredClone(this.doc), revision: this.revision, access: this.access, unknown: this.unknown() }
      case 'getHistory':
        return {
          kind: 'history',
          history: { entries: [...this.entries], position: this.position, canUndo: this.canUndo(), canRedo: this.canRedo() },
        }
      case 'undo':
      case 'redo':
        return this.undoRedo(c.cmd)
      case 'renderPreview': {
        const v = this.viewer ?? fail('notImplemented')
        this.checkRegion(c.region, 'region')
        if (!(c.width >= 1 && c.width <= 16384 && c.height >= 1 && c.height <= 16384)) fail('invalidValue', 'width')
        return { kind: 'preview', image: v.preview(this.doc, c.region, c.width, c.height, this.stage(c.stage)) }
      }
      case 'measure': {
        const v = this.viewer ?? fail('notImplemented')
        if (!c.metrics.length) fail('invalidCommand', 'metrics')
        if (c.region) this.checkRegion(c.region, 'region')
        return { kind: 'measurements', measurements: v.measure(this.doc, c.region ?? FULL, c.metrics, this.stage(c.stage)) }
      }
      default:
        return this.edit(command)
    }
  }

  // ---------- 改 ----------

  private edit(command: Command): Outcome {
    if (this.access.mode === 'readOnly') fail('readOnly', undefined, { reason: this.access.reason })
    const draft = structuredClone(this.doc)
    const warnings: Warning[] = []
    const created: string[] = []
    if (command.cmd === 'batch') {
      if (!command.commands.length) fail('invalidCommand', 'commands')
      command.commands.forEach((sub, i) => {
        const prefix = `commands[${i}].`
        if (sub.cmd === 'batch' || !EDIT_COMMANDS.has(sub.cmd)) fail('notEditCommand', `commands[${i}].cmd`)
        this.checkShape(sub, prefix)
        this.apply(draft, sub, warnings, created, prefix)
      })
    } else {
      this.apply(draft, command, warnings, created, '')
    }
    const changed = JSON.stringify(draft) !== JSON.stringify(this.doc)
    const key = ('coalesce' in command ? command.coalesce : null) ?? null
    let coalesced = false
    if (changed) {
      const merge = key !== null && key === this.lastCoalesce && this.position === this.entries.length && this.position > 0
      coalesced = merge
      if (merge && JSON.stringify(draft) === JSON.stringify(this.states[this.position - 1])) {
        // 拖回了这一步开始前的样子：这一步从历史里拿掉，同一次拖动再拖就新开一步
        this.entries.pop()
        this.states.pop()
        this.position--
      } else if (merge) {
        this.states[this.position] = draft
      } else {
        this.entries = this.entries.slice(0, this.position)
        this.states = this.states.slice(0, this.position + 1)
        this.entries.push({ command: command.cmd, label: this.label(command) })
        this.states.push(draft)
        this.position++
        if (this.entries.length > HISTORY_LIMIT) {
          this.entries.shift()
          this.states.shift()
          this.position--
        }
      }
      this.doc = draft
      this.revision++
      this.lastCoalesce = this.position > 0 && this.states[this.position] === draft ? key : null
    } else if (key === null || key !== this.lastCoalesce) {
      this.lastCoalesce = null
    }
    // 空的 createdIds、warnings、unknown 和为假的 coalesced 省略（和内核的回复一致）
    const result: EditResult = {
      ...this.state(),
      changed,
      ...(coalesced ? { coalesced } : {}),
      ...(created.length ? { createdIds: created } : {}),
      ...(warnings.length ? { warnings } : {}),
    }
    return { kind: 'edited', ...result }
  }

  private undoRedo(cmd: 'undo' | 'redo'): Outcome {
    if (this.access.mode === 'readOnly') fail('readOnly', undefined, { reason: this.access.reason })
    if (cmd === 'undo') {
      if (!this.canUndo()) fail('nothingToUndo')
      this.position--
    } else {
      if (!this.canRedo()) fail('nothingToRedo')
      this.position++
    }
    this.doc = this.states[this.position]!
    this.revision++
    this.lastCoalesce = null
    return { kind: 'edited', ...this.state(), changed: true }
  }

  /** 修改、撤销、重做之后的共同状态 */
  private state(): Omit<EditResult, 'changed'> {
    const unknown = this.unknown()
    return {
      revision: this.revision,
      canUndo: this.canUndo(),
      canRedo: this.canRedo(),
      access: this.access,
      ...(unknown.length ? { unknown } : {}),
    }
  }

  private canUndo() {
    return this.access.mode === 'editable' && this.position > 0
  }

  private canRedo() {
    return this.access.mode === 'editable' && this.position < this.entries.length
  }

  private label(c: Command): string {
    if (c.cmd === 'batch') return c.label ?? 'batch'
    if (c.cmd === 'setOperation' || (c.cmd === 'removeOperation' && c.type)) return `${c.cmd} ${c.type}`
    if (c.cmd === 'addLayer') return `${c.cmd} ${c.layer.kind}`
    if ('layerId' in c) return `${c.cmd} ${c.layerId}`
    return c.cmd
  }

  private apply(doc: EditDocument, c: Command, warnings: Warning[], created: string[], prefix: string) {
    const layer = (id: string): Layer => doc.layers.find((l) => l.id === id) ?? fail('unknownLayer', `${prefix}layerId`)
    const nextId = (p: string) => {
      const n = doc.nextId ?? 1
      doc.nextId = n + 1
      return `${p}${n}`
    }
    switch (c.cmd) {
      case 'setOperation':
        return this.setOperation(layer(c.layerId), c, warnings, created, prefix, nextId)
      case 'removeOperation': {
        const l = layer(c.layerId)
        const ops = editOps(l) ?? fail('layerKindMismatch', `${prefix}layerId`)
        if (kindOf(l) === 'retouch' && !c.opId) fail('invalidCommand', `${prefix}opId`)
        const i = ops.findIndex((o) => (c.opId ? o.id === c.opId : o.type === c.type))
        if (i < 0) fail('operationNotFound', c.opId ? `${prefix}opId` : `${prefix}type`)
        ops.splice(i, 1)
        return
      }
      case 'setLayer': {
        const l = layer(c.layerId)
        const base = l.id === 'base'
        if (c.opacity != null) {
          if (!Number.isFinite(c.opacity)) fail('notFinite', `${prefix}opacity`)
          if (c.opacity < 0 || c.opacity > 1) fail('paramOutOfRange', `${prefix}opacity`, { min: 0, max: 1, value: c.opacity })
          if (base) fail('baseLayerLocked', `${prefix}opacity`)
          l.opacity = c.opacity
        }
        if (c.blendMode != null) {
          if (!BLEND_MODES.includes(c.blendMode)) fail('invalidValue', `${prefix}blendMode`)
          if (base) fail('baseLayerLocked', `${prefix}blendMode`)
          l.blendMode = c.blendMode
        }
        if (c.name != null) l.name = c.name
        if (c.enabled != null) l.enabled = c.enabled
        if (c.pixel != null) {
          if (kindOf(l) !== 'pixel') fail('layerKindMismatch', `${prefix}pixel`)
          l.content = { ...c.pixel, kind: 'pixel' }
        }
        return
      }
      case 'addLayer': {
        const n = c.layer
        if (!KNOWN_LAYER_KINDS.includes(n.kind)) fail('invalidValue', `${prefix}layer.kind`)
        if (n.kind === 'pixel' && !n.pixel) fail('pixelAssetRequired', `${prefix}layer.pixel`)
        if (n.id && doc.layers.some((l) => l.id === n.id)) fail('duplicateId', `${prefix}layer.id`)
        const index = c.index ?? doc.layers.length
        if (!Number.isInteger(index) || index < 1 || index > doc.layers.length) fail('invalidIndex', `${prefix}index`)
        const id = n.id ?? nextId('L')
        const content: Layer['content'] = n.kind === 'pixel' ? { ...n.pixel!, kind: 'pixel' } : { kind: n.kind, operations: [] }
        // 没给的取默认值写进文档；名称默认用图层种类的中文名（和内核一致）
        const kindName = this.registry.layerKinds.find((k) => k.kind === n.kind)?.name.zh ?? n.kind
        const l: Layer = {
          id,
          name: n.name ?? kindName,
          enabled: n.enabled ?? true,
          opacity: n.opacity ?? 1,
          blendMode: n.blendMode ?? 'normal',
          ...(n.mask ? { mask: structuredClone(n.mask) } : {}),
          source: n.source ?? { by: 'user' },
          content,
        }
        doc.layers.splice(index, 0, l)
        created.push(id)
        return
      }
      case 'removeLayer': {
        const l = layer(c.layerId)
        if (l.id === 'base') fail('baseLayerLocked', `${prefix}layerId`)
        doc.layers.splice(doc.layers.indexOf(l), 1)
        return
      }
      case 'moveLayer': {
        const l = layer(c.layerId)
        if (l.id === 'base') fail('baseLayerLocked', `${prefix}layerId`)
        if (!Number.isInteger(c.index) || c.index < 1 || c.index >= doc.layers.length) fail('invalidIndex', `${prefix}index`)
        doc.layers.splice(doc.layers.indexOf(l), 1)
        doc.layers.splice(c.index, 0, l)
        return
      }
      case 'setMask': {
        const l = layer(c.layerId)
        if (l.id === 'base') fail('baseLayerLocked', `${prefix}layerId`)
        if (c.mask) {
          c.mask.parts.forEach((p, i) => {
            if (!MASK_SHAPES.includes(p.shape.kind)) fail('invalidValue', `${prefix}mask.parts[${i}].shape.kind`)
          })
          l.mask = structuredClone(c.mask)
        } else delete l.mask
        return
      }
      case 'setDevelop':
        doc.develop = structuredClone(c.develop)
        return
      case 'setGeometry':
        doc.geometry = structuredClone(c.geometry)
        return
      default:
        return fail('notEditCommand', `${prefix}cmd`)
    }
  }

  private setOperation(
    l: Layer,
    c: Extract<Command, { cmd: 'setOperation' }>,
    warnings: Warning[],
    created: string[],
    prefix: string,
    nextId: (p: string) => string,
  ) {
    const ops = editOps(l) ?? fail('layerKindMismatch', `${prefix}layerId`)
    const kind = kindOf(l) as 'adjustment' | 'retouch'
    let op = c.opId ? (ops.find((o) => o.id === c.opId) ?? fail('operationNotFound', `${prefix}opId`)) : kind === 'adjustment' ? ops.find((o) => o.type === c.type) : undefined
    if (op && op.type !== c.type) fail('invalidValue', `${prefix}type`)
    const spec = this.specs.get(c.type)
    // 不认识的操作（来自更新的版本）不能修改，只能删除
    if (!spec) return fail(op ? 'operationNotAllowed' : 'unknownOperationType', `${prefix}type`)
    if (op && (op.opVersion ?? 1) > spec.opVersion) fail('operationNotAllowed', `${prefix}type`)
    if (!spec.layerKinds.includes(kind)) fail('operationNotAllowed', `${prefix}type`)
    if (l.mask && !spec.localizable) fail('operationNotAllowed', `${prefix}type`)
    if (!op) {
      const params: Record<string, ParamValue> = {}
      for (const p of spec.params) if ('default' in p.value) params[p.name] = structuredClone(p.value.default)
      op = { id: nextId('op'), type: c.type, opVersion: spec.opVersion, enabled: true, params, source: c.source ?? { by: 'user' } }
      const at = kind === 'adjustment' ? ops.findIndex((o) => (this.specs.get(o.type)?.order ?? Number.MAX_SAFE_INTEGER) > spec.order) : -1
      ops.splice(at < 0 ? ops.length : at, 0, op)
      created.push(op.id)
    }
    for (const [name, value] of Object.entries(c.params ?? {})) {
      const p = spec.params.find((x) => x.name === name) ?? fail('unknownParam', `${prefix}params.${name}`)
      this.checkParam(p, value, `${prefix}params.${name}`, warnings)
      op.params ??= {}
      op.params[name] = structuredClone(value)
    }
    if (c.enabled != null) op.enabled = c.enabled
    if (c.target !== undefined) op.target = c.target
    const by = c.source?.by ?? 'user'
    if (by === 'user' && op.source && op.source.by !== 'user' && (c.params || c.enabled != null)) op.userModified = true
  }

  private checkParam(p: ParamSpec, value: ParamValue, field: string, warnings: Warning[]) {
    const v = p.value
    switch (v.type) {
      case 'number': {
        if (typeof value !== 'number') return fail('paramTypeMismatch', field)
        if (!Number.isFinite(value)) return fail('notFinite', field)
        if (value < v.min || value > v.max) return fail('paramOutOfRange', field, { min: v.min, max: v.max, value })
        if (value < v.softMin || value > v.softMax)
          warnings.push({ code: 'outsideSuggestedRange', field, args: { softMin: v.softMin, softMax: v.softMax, value }, message: '超出建议范围' })
        return
      }
      case 'bool':
        if (typeof value !== 'boolean') fail('paramTypeMismatch', field)
        return
      case 'choice':
        if (typeof value !== 'string') return fail('paramTypeMismatch', field)
        if (!v.options.some((o) => o.value === value)) fail('invalidValue', field)
        return
      default:
        return
    }
  }

  // ---------- 检查 ----------

  private checkShape(c: Command, prefix: string) {
    if (!c || typeof c !== 'object' || typeof (c as { cmd?: unknown }).cmd !== 'string') fail('invalidCommand', `${prefix}cmd`)
    const allowed = FIELDS[c.cmd] ?? fail('invalidCommand', `${prefix}cmd`)
    for (const key of Object.keys(c)) {
      if (key === 'cmd') continue
      if (key === 'coalesce' && EDIT_COMMANDS.has(c.cmd) && !prefix) continue
      if (!allowed.includes(key)) fail('invalidCommand', `${prefix}${key}`)
    }
  }

  private checkRegion(r: Rect, field: string) {
    const ok = [r.x, r.y, r.width, r.height].every(Number.isFinite) && r.width > 0 && r.height > 0
    if (!ok) fail('invalidValue', field)
  }

  private stage(s: Stage | undefined): Stage {
    const stage = s ?? { kind: 'full' }
    if (stage.kind === 'upToLayer' && !this.doc.layers.some((l) => l.id === stage.layerId)) fail('unknownLayer', 'stage.layerId')
    return stage
  }

  /** 文档里不认识的内容（原样保留，渲染时跳过） */
  private unknown(): UnknownContent[] {
    const out: UnknownContent[] = []
    for (const l of this.doc.layers) {
      const kind = kindOf(l)
      if (!KNOWN_LAYER_KINDS.includes(kind)) out.push({ what: 'layerKind', layerId: l.id, name: kind })
      if (l.blendMode && !BLEND_MODES.includes(l.blendMode)) out.push({ what: 'blendMode', layerId: l.id, name: l.blendMode })
      for (const p of l.mask?.parts ?? []) {
        const s = (p.shape as { kind: string }).kind
        if (!MASK_SHAPES.includes(s)) out.push({ what: 'maskShape', layerId: l.id, name: s })
      }
      for (const op of opsOf(l) ?? []) {
        const spec = this.specs.get(op.type)
        if (!spec) out.push({ what: 'operationType', layerId: l.id, opId: op.id, name: op.type })
        else if ((op.opVersion ?? 1) > spec.opVersion) out.push({ what: 'operationVersion', layerId: l.id, opId: op.id, name: op.type })
      }
    }
    return out
  }
}

/** 文档里有没有改动（网格上的"已修改"标记） */
export function documentEdited(doc: EditDocument): boolean {
  return doc.layers.some((l) => l.id !== 'base' || (opsOf(l)?.length ?? 0) > 0)
}
