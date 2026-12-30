// 色轮：方向是颜色、离中心的远近是浓度。拖动改两个数，合成一步撤销；双击回到中心，也是一步。
// 键盘：左右改颜色、上下改浓度，按住 Shift 一次十格。
import { type CSSProperties, type PointerEvent, useRef, useState } from 'react'
import { newGesture } from '../model/editor.ts'
import { PressChain } from '../model/press.ts'
import { type Tint, tintAt, tintKey, tintPosition } from '../model/wheel.ts'
import { cx } from './controls.tsx'
import { useT } from './context.tsx'
import { useGesture } from './gesture.ts'

export function ColorWheel({
  label,
  value,
  initial,
  disabled,
  onChange,
  onGesture,
}: {
  label: string
  value: Tint
  initial: Tint
  disabled?: boolean
  onChange: (v: Tint, gesture: string | null) => void
  onGesture?: (active: boolean) => void
}) {
  const t = useT()
  const ref = useRef<HTMLDivElement>(null)
  const dragging = useRef(false)
  const [presses] = useState(() => new PressChain(newGesture))
  const g = useGesture<Tint>(value, onChange, onGesture)
  const now = g.shown
  const at = tintPosition(now)
  const read = (e: PointerEvent): Tint => {
    const r = ref.current!.getBoundingClientRect()
    const half = r.width / 2
    return tintAt((e.clientX - r.left - half) / half, (e.clientY - r.top - half) / half, now.hue)
  }
  const send = (v: Tint) => {
    if (v.hue !== now.hue || v.saturation !== now.saturation) g.send(v)
  }
  const up = () => {
    dragging.current = false
    g.end()
  }
  return (
    <div className={cx('wheel-box', disabled && 'is-disabled')}>
      <span className="wheel-name">{label}</span>
      <div
        ref={ref}
        className="wheel"
        role="slider"
        tabIndex={disabled ? -1 : 0}
        aria-disabled={disabled || undefined}
        aria-label={t('wheel.label', { name: label })}
        aria-valuemin={0}
        aria-valuemax={100}
        aria-valuenow={now.saturation}
        aria-valuetext={t('wheel.value', { hue: now.hue, saturation: now.saturation })}
        style={{ '--puck-x': `${50 + at.x * 50}%`, '--puck-y': `${50 + at.y * 50}%` } as CSSProperties}
        onPointerDown={(e) => {
          if (disabled || e.button !== 0) return
          e.currentTarget.setPointerCapture(e.pointerId)
          dragging.current = true
          g.begin(true, presses.press(e.clientX, e.clientY, e.timeStamp))
          send(read(e))
        }}
        onPointerMove={(e) => {
          if (!dragging.current) return
          presses.move(e.clientX, e.clientY)
          send(read(e))
        }}
        onPointerUp={up}
        onLostPointerCapture={up}
        onBlur={() => !dragging.current && g.end()}
        onDoubleClick={() => !disabled && g.once(initial, presses.current())}
        onKeyDown={(e) => {
          const next = disabled ? null : tintKey(now, e.key, e.shiftKey)
          if (!next) return
          e.preventDefault()
          e.stopPropagation()
          g.key(next)
        }}
      >
        <i className="wheel-puck" />
      </div>
      <output className="hint num">{t('wheel.short', { hue: now.hue, saturation: now.saturation })}</output>
    </div>
  )
}
