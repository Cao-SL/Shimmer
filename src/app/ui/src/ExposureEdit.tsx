// 空壳页面上的曝光滑块，证明"滑块由登记表驱动、修改走通用操作接口、可以撤销重做"（CORE-20261216-01）。
// 只是最小证明，正式的调整面板由主界面（N08）实现；纯函数在 edit.ts，有单元测试。
import { invoke } from '@tauri-apps/api/core'
import { type RefObject, useEffect, useRef, useState } from 'react'
import type { Command, Reply } from './contract/shimmer-contract.ts'
import {
  BASE_LAYER,
  EXPOSURE,
  SLIDER_KEYS,
  type SliderSpec,
  TONE,
  exposureOf,
  exposureSpec,
  historyShortcut,
  localized,
} from './edit.ts'

const MAC = navigator.userAgent.includes('Mac')

/** 通用操作接口：发一条命令，得到回复（外壳的 edit_command） */
async function edit(cmd: Command): Promise<Reply> {
  return JSON.parse(await invoke<string>('edit_command', { request: JSON.stringify(cmd) })) as Reply
}

/** 焦点在文字输入框里时，撤销重做留给输入框自己 */
function editingText(target: EventTarget | null) {
  if (!(target instanceof HTMLElement)) return false
  if (target.isContentEditable || target instanceof HTMLTextAreaElement) return true
  return target instanceof HTMLInputElement && target.type !== 'range'
}

interface Props {
  sliderRef: RefObject<HTMLInputElement | null>
  disabled: boolean
  locale: string
  /** 登记表还没取到时显示的名称 */
  fallbackLabel: string
  resetTitle: string
  /** 刷新预览：拖动中 release 为 false，松手为 true */
  preview: (value: number, release: boolean) => void
  onError: (e: unknown) => void
}

export function ExposureEdit({ sliderRef, disabled, locale, fallbackLabel, resetTitle, preview, onError }: Props) {
  // 名称、范围、步长、默认值来自登记表（listOperations）
  const [spec, setSpec] = useState<SliderSpec>()
  const [value, setValue] = useState(0)
  const fallback = useRef(0)
  // 一次拖动（或一次按键、双击）一个合并键：拖动中每一下都写进文档，历史里只算一步
  const gesture = useRef<string>(undefined)
  // 命令按顺序一条一条发；还没发出去的同一次拖动只留最新的值
  const queue = useRef<Promise<void>>(Promise.resolve())
  const pending = useRef<{ value: number; key: string }[]>([])
  const pumping = useRef(false)

  const enqueue = (job: () => Promise<void>) => {
    queue.current = queue.current.then(job).catch(onError)
  }

  const write = (v: number, done: boolean) => {
    const key = (gesture.current ??= crypto.randomUUID())
    if (done) gesture.current = undefined
    const last = pending.current.at(-1)
    if (last?.key === key) last.value = v
    else pending.current.push({ value: v, key })
    if (pumping.current) return
    pumping.current = true
    enqueue(async () => {
      try {
        for (let next = pending.current.shift(); next; next = pending.current.shift()) {
          const params = { [EXPOSURE]: next.value }
          const r = await edit({ cmd: 'setOperation', layerId: BASE_LAYER, type: TONE, params, coalesce: next.key })
          if (!r.ok) onError(`setOperation ${TONE}：${r.error?.code}`)
        }
      } finally {
        pumping.current = false
      }
    })
  }

  const release = (v: number) => {
    preview(v, true)
    write(v, true)
  }

  useEffect(() => {
    enqueue(async () => {
      const r = await edit({ cmd: 'listOperations' })
      const found = r.result?.kind === 'operations' ? exposureSpec(r.result.registry) : undefined
      if (!found) throw new Error(`登记表里没有 ${TONE}.${EXPOSURE}：${r.error?.code ?? ''}`)
      fallback.current = found.value.default
      setSpec(found)
      setValue(found.value.default)
    })
    const onKey = (e: KeyboardEvent) => {
      const action = historyShortcut(e, MAC)
      if (!action || editingText(e.target)) return
      e.preventDefault()
      enqueue(async () => {
        // 没有可撤销、可重做的步骤时回复 nothingToUndo / nothingToRedo，什么都不做
        if (!(await edit({ cmd: action })).ok) return
        const d = await edit({ cmd: 'getDocument' })
        if (d.result?.kind !== 'document') return
        const v = exposureOf(d.result.document, fallback.current)
        setValue(v)
        preview(v, true)
      })
    }
    window.addEventListener('keydown', onKey)
    return () => window.removeEventListener('keydown', onKey)
    // 只在挂载时注册一次；preview 和 onError 只转调稳定的引用
  }, [])

  return (
    <div className="adjust">
      <label htmlFor="exposure" className="adjust-label">
        {spec ? localized(spec.label, locale) : fallbackLabel}
      </label>
      {/* 滑块的范围是登记表的建议范围；硬范围由通用接口检查 */}
      <input
        ref={sliderRef}
        id="exposure"
        type="range"
        min={spec?.value.softMin}
        max={spec?.value.softMax}
        step={spec?.value.step}
        value={value}
        disabled={disabled || !spec}
        onInput={(e) => {
          const v = Number(e.currentTarget.value)
          setValue(v)
          preview(v, false)
          write(v, false)
        }}
        onChange={() => {}}
        onPointerUp={(e) => release(Number(e.currentTarget.value))}
        onKeyUp={(e) => SLIDER_KEYS.has(e.key) && release(Number(e.currentTarget.value))}
        onDoubleClick={() => {
          setValue(fallback.current)
          release(fallback.current)
        }}
        title={resetTitle}
      />
      <output htmlFor="exposure" className="adjust-value">
        {value > 0 ? '+' : ''}
        {value.toFixed(2)}
      </output>
    </div>
  )
}
