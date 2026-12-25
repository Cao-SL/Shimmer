// 一行滑块：名称、滑块、数值（讨论稿 UI-01 5.5）。
// - 拖动时连续改，松手算一步撤销；方向键连续按也合成一步（停手 0.7 秒或焦点离开时结束）；
// - 双击滑块或名称回到默认值；
// - 点数值可以直接输入，回车确认，Esc 放弃；超出硬范围的输入不接受并提示；
// - 值超出建议范围时滑块停在端点，数值旁边给出提示；
// - 填充从默认值画到当前值。
// - 绝对色温（RAW）的滑轨是对数刻度，输入框照样输 K 值。
import { type CSSProperties, useEffect, useId, useRef, useState } from 'react'
import { KELVIN_STEPS, kelvinToPosition, positionToKelvin } from '../edit.ts'
import type { SliderSpec } from '../model/params.ts'
import { newGesture } from '../model/editor.ts'
import { clampParam, formatParam, outsideSoft, parseParam } from '../model/params.ts'
import { cx } from './controls.tsx'
import { useT } from './context.tsx'
import { Icon } from './icons.tsx'

export interface SliderRowProps {
  label: string
  spec: SliderSpec
  value: number
  disabled?: boolean
  /** gesture 为 null 表示单独的一次修改（输入框、双击复位） */
  onChange: (value: number, gesture: string | null) => void
  /** 拖动开始、结束（编辑页用来切换低清和清晰的预览） */
  onGesture?: (active: boolean) => void
  /** 名称占的宽度，见 params.ts 的 labelWidth */
  wide?: boolean | 'long'
  /** 滑轨的颜色渐变（CSS 渐变，只用设计 token）；给了就不画填充 */
  ramp?: string
}

const KEY_IDLE_MS = 700

const STEP_KEYS = new Set(['ArrowLeft', 'ArrowRight', 'ArrowUp', 'ArrowDown', 'PageUp', 'PageDown', 'Home', 'End'])

export function SliderRow({ label, spec, value, disabled, onChange, onGesture, wide, ramp }: SliderRowProps) {
  const t = useT()
  const id = useId()
  const gesture = useRef<string | null>(null)
  // 拖动中显示本地的值，不等后端返回
  const [local, setLocal] = useState<number | null>(null)
  const [editing, setEditing] = useState<string | null>(null)
  const [invalid, setInvalid] = useState(false)
  // 按了 Esc：接着马上失焦，那时 editing 还是旧的，靠它知道不要提交
  const abandoned = useRef(false)
  const shown = local ?? value

  useEffect(() => {
    if (gesture.current === null) setLocal(null)
  }, [value])

  // 键盘：连续按方向键（停顿不超过 KEY_IDLE_MS）合成一步撤销；拖动时画面先用低清预览，键盘不用
  const keyTimer = useRef<ReturnType<typeof setTimeout> | null>(null)
  const pointer = useRef(false)
  const clearKeyTimer = () => {
    if (keyTimer.current) clearTimeout(keyTimer.current)
    keyTimer.current = null
  }
  useEffect(() => clearKeyTimer, [])
  const begin = (byPointer: boolean) => {
    clearKeyTimer()
    if (gesture.current) return
    gesture.current = newGesture()
    pointer.current = byPointer
    if (byPointer) onGesture?.(true)
  }
  const end = () => {
    clearKeyTimer()
    if (!gesture.current) return
    gesture.current = null
    setLocal(null)
    if (pointer.current) onGesture?.(false)
    pointer.current = false
  }
  const send = (v: number) => {
    setLocal(v)
    onChange(v, gesture.current)
  }

  const [lo, hi] = spec.soft
  const range = spec.kelvin
    ? { min: 0, max: KELVIN_STEPS, step: 1, at: (v: number) => kelvinToPosition(v, [lo, hi]), value: (p: number) => positionToKelvin(p, [lo, hi]) }
    : { min: lo, max: hi, step: spec.step, at: (v: number) => Math.min(hi, Math.max(lo, v)), value: (p: number) => p }
  const pos = (v: number) => ((range.at(v) - range.min) / (range.max - range.min)) * 100
  const from = pos(spec.default)
  const to = pos(shown)
  const fill = { '--fill-from': `${Math.min(from, to)}%`, '--fill-to': `${Math.max(from, to)}%`, ...(ramp ? { '--ramp': ramp } : {}) } as CSSProperties
  const over = outsideSoft(shown, spec)

  const commitText = () => {
    if (editing === null) return
    const v = parseParam(editing, spec)
    if (v === null || v < spec.hard[0] || v > spec.hard[1]) {
      setInvalid(true)
      return
    }
    setInvalid(false)
    setEditing(null)
    if (v !== value) onChange(clampParam(v, spec), null)
  }

  return (
    <div className={cx('slider-row', wide === true && 'is-wide', wide === 'long' && 'is-long', disabled && 'is-disabled')}>
      <label htmlFor={id} className="slider-label" title={label} onDoubleClick={() => !disabled && shown !== spec.default && onChange(spec.default, null)}>
        {label}
      </label>
      <input
        id={id}
        type="range"
        className={cx('slider', ramp && 'has-ramp')}
        style={fill}
        min={range.min}
        max={range.max}
        step={range.step}
        value={range.at(shown)}
        disabled={disabled}
        aria-valuetext={formatParam(shown, spec)}
        onPointerDown={() => begin(true)}
        onPointerUp={() => end()}
        onLostPointerCapture={() => end()}
        onKeyDown={(e) => {
          if (STEP_KEYS.has(e.key)) begin(false)
          else end()
        }}
        onKeyUp={(e) => {
          if (!STEP_KEYS.has(e.key) || pointer.current) return
          clearKeyTimer()
          keyTimer.current = setTimeout(end, KEY_IDLE_MS)
        }}
        onBlur={() => end()}
        onChange={(e) => send(range.value(Number(e.currentTarget.value)))}
        onDoubleClick={() => {
          end()
          if (shown !== spec.default) onChange(spec.default, null)
        }}
      />
      <span className="slider-value-cell">
        {over && (
          <span className="slider-over" title={t('adjust.outsideSoft')} aria-label={t('adjust.outsideSoft')} role="img">
            <Icon.warning />
          </span>
        )}
        <input
          type="text"
          inputMode="decimal"
          className={cx('slider-value', shown !== spec.default && 'is-set', invalid && 'is-invalid')}
          aria-label={t('adjust.valueOf', { name: label })}
          aria-invalid={invalid || undefined}
          title={invalid ? t('adjust.invalidValue', { min: formatParam(spec.hard[0], spec), max: formatParam(spec.hard[1], spec) }) : undefined}
          disabled={disabled}
          value={editing ?? formatParam(shown, spec)}
          onFocus={(e) => {
            abandoned.current = false
            setEditing(formatParam(shown, spec))
            e.currentTarget.select()
          }}
          onChange={(e) => {
            setEditing(e.currentTarget.value)
            setInvalid(false)
          }}
          onKeyDown={(e) => {
            if (e.key === 'Enter') {
              e.preventDefault()
              commitText()
            } else if (e.key === 'Escape') {
              e.preventDefault()
              e.stopPropagation()
              abandoned.current = true
              e.currentTarget.blur()
            }
          }}
          onBlur={() => {
            if (!abandoned.current) commitText()
            abandoned.current = false
            setEditing(null)
            setInvalid(false)
          }}
        />
      </span>
    </div>
  )
}
