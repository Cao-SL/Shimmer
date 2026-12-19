// 空壳应用的调整面板（CORE-20261216-02，由 CORE-20261216-01 的曝光滑块 ExposureEdit 扩展而来）：
// 滑块全部按登记表生成（内核已有算法的调整里的数字参数），修改走通用操作接口，可以撤销重做。
// 每次修改有了回复之后才请求预览，外壳按那时的文档出图：拖动中出小图，松手后出清晰图。
// 只是空壳，正式的调整面板由主界面（N08）实现；纯函数在 edit.ts，有单元测试。
import { type RefObject, useEffect, useRef, useState } from 'react'
import type { DevelopSettings } from './contract/shimmer-contract.ts'
import {
  EXPOSURE,
  type RawWhiteBalance,
  SLIDER_KEYS,
  type Slider,
  type SliderGroup,
  TONE,
  commandFor,
  defaultOf,
  formatValue,
  fromPosition,
  historyShortcut,
  localized,
  sliderGroups,
  sliderKey,
  sliderRange,
  toPosition,
  valuesOf,
} from './edit.ts'
import type { Translate } from './i18n.ts'
import { edit, serial } from './shell.ts'

const MAC = navigator.userAgent.includes('Mac')
const EXPOSURE_KEY = sliderKey({ op: TONE, param: EXPOSURE })

/** 焦点在文字输入框里时，撤销重做留给输入框自己 */
function editingText(target: EventTarget | null) {
  if (!(target instanceof HTMLElement)) return false
  if (target.isContentEditable || target instanceof HTMLTextAreaElement) return true
  return target instanceof HTMLInputElement && target.type !== 'range'
}

/** 预览：mark 在事件发生时记下序号（测量拖动延迟用），request 在修改有了回复之后请求出图 */
export interface PreviewRequests {
  mark(release: boolean): number
  request(seq: number, release: boolean): void
}

interface Pending {
  slider: Slider
  coalesce: string
  seq: number
  release: boolean
}

interface Props {
  /** 每打开一张照片加一：外壳已经把文档和撤销历史从头开始，面板重新取值 */
  photoKey: number
  /** RAW 的白平衡；已经成像的图为 null（色温、色调是相对值） */
  raw: RawWhiteBalance | null
  disabled: boolean
  locale: string
  t: Translate
  /** 曝光滑块（测量拖动延迟时用脚本拖它） */
  exposureRef: RefObject<HTMLInputElement | null>
  preview: PreviewRequests
  onError: (e: unknown) => void
}

export function AdjustPanel({ photoKey, raw, disabled, locale, t, exposureRef, preview, onError }: Props) {
  const [groups, setGroups] = useState<SliderGroup[]>()
  const [values, setValues] = useState<Record<string, number>>({})
  // 命令在队列里异步执行，用到的最新状态放在 ref 里
  const latest = useRef({ groups: [] as SliderGroup[], values: {} as Record<string, number>, raw, disabled })
  latest.current.raw = raw
  latest.current.disabled = disabled
  const develop = useRef<DevelopSettings>(undefined)
  // 一次拖动（或一次按键、双击）一个合并键：拖动中每一下都写进文档，历史里只算一步
  const gesture = useRef<string>(undefined)
  // 还没发出去的同一次拖动只留最新的一条
  const pending = useRef<Pending[]>([])
  const pumping = useRef(false)

  const setAll = (v: Record<string, number>) => {
    latest.current.values = v
    setValues(v)
  }

  /** 按文档重新取各滑块的值（打开照片、撤销重做、修改被拒绝之后） */
  const refresh = async () => {
    const d = await edit({ cmd: 'getDocument' })
    if (d.result?.kind !== 'document') throw new Error(`getDocument：${d.error?.code ?? ''}`)
    develop.current = d.result.document.develop
    setAll(valuesOf(d.result.document, latest.current.groups, latest.current.raw))
  }

  const pump = () => {
    if (pumping.current) return
    pumping.current = true
    serial(async () => {
      try {
        for (let next = pending.current.shift(); next; next = pending.current.shift()) {
          const { values: v, raw: r } = latest.current
          const cmd = commandFor(next.slider, v, next.coalesce, r, develop.current)
          const reply = await edit(cmd)
          if (reply.ok) {
            if (cmd.cmd === 'setDevelop') develop.current = cmd.develop
          } else {
            onError(`${cmd.cmd} ${next.slider.op}.${next.slider.param}：${reply.error?.code}`)
            await refresh()
          }
          preview.request(next.seq, next.release)
        }
      } finally {
        pumping.current = false
      }
    }).catch(onError)
  }

  const change = (slider: Slider, value: number, release: boolean) => {
    const seq = preview.mark(release)
    setAll({ ...latest.current.values, [sliderKey(slider)]: value })
    const coalesce = (gesture.current ??= crypto.randomUUID())
    if (release) gesture.current = undefined
    const last = pending.current.at(-1)
    if (last?.coalesce === coalesce) Object.assign(last, { slider, seq, release: last.release || release })
    else pending.current.push({ slider, coalesce, seq, release })
    pump()
  }

  // 名称、范围、步长、默认值来自登记表（listOperations）
  useEffect(() => {
    serial(async () => {
      const r = await edit({ cmd: 'listOperations' })
      if (r.result?.kind !== 'operations') throw new Error(`listOperations：${r.error?.code ?? ''}`)
      const found = sliderGroups(r.result.registry)
      latest.current.groups = found
      setGroups(found)
      await refresh()
    }).catch(onError)
    const onKey = (e: KeyboardEvent) => {
      const action = historyShortcut(e, MAC)
      if (!action || editingText(e.target)) return
      e.preventDefault()
      if (latest.current.disabled) return
      serial(async () => {
        // 没有可撤销、可重做的步骤时回复 nothingToUndo / nothingToRedo，什么都不做
        if (!(await edit({ cmd: action })).ok) return
        await refresh()
        preview.request(preview.mark(true), true)
      }).catch(onError)
    }
    window.addEventListener('keydown', onKey)
    return () => window.removeEventListener('keydown', onKey)
    // 只在挂载时注册一次；preview 和 onError 只转调稳定的引用
  }, [])

  // 换了照片：外壳已经把文档从头开始，按新文档（和 RAW 的拍摄白平衡）重新取值
  const firstPhoto = useRef(photoKey)
  useEffect(() => {
    if (photoKey === firstPhoto.current) return
    gesture.current = undefined
    pending.current = []
    serial(refresh).catch(onError)
  }, [photoKey])

  if (!groups) return null
  return (
    <>
      {groups.map((g) => (
        <section className="group" key={g.op}>
          <h3 className="group-title">{localized(g.name, locale)}</h3>
          {g.sliders.map((s) => {
            const key = sliderKey(s)
            const id = `adjust-${key.replaceAll('.', '-')}`
            const value = values[key] ?? defaultOf(s, raw)
            const range = sliderRange(s, raw)
            const at = (input: HTMLInputElement) => fromPosition(s, Number(input.value), raw)
            return (
              <div className="adjust" key={key}>
                <label htmlFor={id} className="adjust-label">
                  {localized(s.label, locale)}
                </label>
                {/* 滑块的范围是登记表的建议范围（RAW 的色温、色调是绝对范围）；硬范围由通用接口检查 */}
                <input
                  ref={key === EXPOSURE_KEY ? exposureRef : undefined}
                  id={id}
                  type="range"
                  min={range.min}
                  max={range.max}
                  step={range.step}
                  value={toPosition(s, value, raw)}
                  disabled={disabled}
                  onInput={(e) => change(s, at(e.currentTarget), false)}
                  onChange={() => {}}
                  onPointerUp={(e) => change(s, at(e.currentTarget), true)}
                  onKeyUp={(e) => SLIDER_KEYS.has(e.key) && change(s, at(e.currentTarget), true)}
                  onDoubleClick={() => change(s, defaultOf(s, raw), true)}
                  title={t('adjust.reset')}
                />
                <output htmlFor={id} className="adjust-value">
                  {formatValue(s, value, raw)}
                </output>
              </div>
            )
          })}
        </section>
      ))}
    </>
  )
}
