// 曲线编辑器：整体、红、绿、蓝四条，点一下空白处加点（按住接着拖），拖点改形状，双击点或按 Delete 删点。
// 首尾两个点能挪不能删。
// 键盘：Tab 走到一个点，方向键挪动（按住 Shift 一次挪十格），Delete 删除；"加点"按钮在最宽的一段中间加一个。
import { type CSSProperties, type KeyboardEvent, type PointerEvent, useRef, useState } from 'react'
import { addInWidestGap, addPoint, type CurvePoint, type CurvePoints, canRemove, curvePath, movePoint, removePoint, samePoints } from '../model/curve.ts'
import { IconButton, Segmented, cx } from './controls.tsx'
import { useT } from './context.tsx'
import { useGesture } from './gesture.ts'
import { Icon } from './icons.tsx'

export interface CurveChannel {
  readonly name: string
  /** 完整的名称（登记表里的，读屏用） */
  readonly label: string
  /** 切换按钮上的短名称 */
  readonly short: string
  readonly points: CurvePoints
  readonly initial: CurvePoints
  readonly max: number
}

/** 方格图里的坐标范围（SVG 单位） */
const BOX = 100
const GRID = [25, 50, 75]
/** 一格：输入、输出按 0～255 显示 */
const STEP = 1 / 255
const shown255 = (v: number) => Math.round(v * 255)
/** 点的半径（SVG 单位，不是像素，所以不用尺寸 token） */
const RADIUS = 2.4
/** 点到已有的点附近算选中它（占宽度的比例） */
const HIT = 0.045
const DOUBLE_CLICK_MS = 600

const LINE_COLORS: Readonly<Record<string, string>> = { red: 'var(--channel-r)', green: 'var(--channel-g)', blue: 'var(--channel-b)' }

export function CurveEditor({
  channels,
  disabled,
  onChange,
  onGesture,
}: {
  channels: readonly CurveChannel[]
  disabled?: boolean
  onChange: (name: string, points: CurvePoint[], gesture: string | null) => void
  onGesture?: (active: boolean) => void
}) {
  const t = useT()
  const [name, setName] = useState(channels[0]!.name)
  const channel = channels.find((c) => c.name === name) ?? channels[0]!
  return (
    <div className={cx('curve-editor', disabled && 'is-disabled')}>
      <Segmented
        label={t('curve.channel')}
        value={channel.name}
        onChange={setName}
        options={channels.map((c) => ({ value: c.name, label: samePoints(c.points, c.initial) ? c.short : t('curve.edited', { name: c.short }) }))}
      />
      <CurveBox key={channel.name} channel={channel} disabled={disabled} onGesture={onGesture} onChange={(p, g) => onChange(channel.name, p, g)} />
    </div>
  )
}

function CurveBox({
  channel,
  disabled,
  onChange,
  onGesture,
}: {
  channel: CurveChannel
  disabled?: boolean
  onChange: (points: CurvePoint[], gesture: string | null) => void
  onGesture?: (active: boolean) => void
}) {
  const t = useT()
  const svg = useRef<SVGSVGElement>(null)
  const dragging = useRef<number | null>(null)
  const [selected, setSelected] = useState<number | null>(null)
  const g = useGesture<CurvePoints>(channel.points, (p, gesture) => onChange(p as CurvePoint[], gesture), onGesture)
  const points = g.shown
  const index = selected !== null && selected < points.length ? selected : null

  /** 按下时刚加的点：同一次双击里不要马上又删掉 */
  const addedAt = useRef(-Infinity)
  const locate = (e: { clientX: number; clientY: number }): [number, number] => {
    const r = svg.current!.getBoundingClientRect()
    return [(e.clientX - r.left) / r.width, 1 - (e.clientY - r.top) / r.height]
  }
  const focusPoint = (i: number) => requestAnimationFrame(() => svg.current?.querySelector<SVGElement>(`[data-point="${i}"]`)?.focus({ preventScroll: true }))
  const nearest = (x: number, y: number) => {
    const d = points.map((p) => Math.hypot(p[0] - x, p[1] - y))
    const i = d.indexOf(Math.min(...d))
    return d[i]! < HIT ? i : -1
  }
  const down = (e: PointerEvent) => {
    if (disabled || e.button !== 0 || dragging.current !== null) return
    const [x, y] = locate(e)
    let i = nearest(x, y)
    if (i < 0) {
      const added = addPoint(points, x, y, channel.max)
      if (!added) return
      i = added.index
      addedAt.current = e.timeStamp
      g.begin(true)
      g.send(added.points)
    } else g.begin(true)
    e.preventDefault()
    svg.current!.setPointerCapture(e.pointerId)
    dragging.current = i
    setSelected(i)
    focusPoint(i)
  }
  const move = (e: PointerEvent) => {
    if (dragging.current === null) return
    const [x, y] = locate(e)
    const next = movePoint(points, dragging.current, x, y)
    if (!samePoints(next, points)) g.send(next)
  }
  const up = () => {
    dragging.current = null
    g.end()
  }
  const remove = (i: number) => {
    const next = removePoint(points, i)
    if (!next) return
    g.once(next)
    const to = Math.min(i, next.length - 1)
    setSelected(to)
    focusPoint(to)
  }
  const add = () => {
    const added = addInWidestGap(points, channel.max)
    if (!added) return
    g.once(added.points)
    setSelected(added.index)
    focusPoint(added.index)
  }
  const keyDown = (e: KeyboardEvent, i: number) => {
    if (disabled) return
    const step = (e.shiftKey ? 10 : 1) * STEP
    const by: Record<string, [number, number]> = { ArrowLeft: [-step, 0], ArrowRight: [step, 0], ArrowUp: [0, step], ArrowDown: [0, -step] }
    const d = by[e.key]
    if (d) {
      const p = points[i]!
      g.key(movePoint(points, i, p[0] + d[0], p[1] + d[1]))
    } else if (e.key === 'Delete' || e.key === 'Backspace') remove(i)
    else return
    e.preventDefault()
    e.stopPropagation()
  }
  const at = index === null ? null : points[index]!
  const color = LINE_COLORS[channel.name]

  return (
    <>
      <svg
        ref={svg}
        className="curve"
        viewBox={`0 0 ${BOX} ${BOX}`}
        role="group"
        aria-label={t('curve.boxLabel', { name: channel.label })}
        style={color ? ({ '--curve-color': color } as CSSProperties) : undefined}
        onPointerDown={down}
        onPointerMove={move}
        onPointerUp={up}
        onLostPointerCapture={up}
        onDoubleClick={(e) => {
          if (disabled || e.timeStamp - addedAt.current < DOUBLE_CLICK_MS) return
          const i = nearest(...locate(e))
          if (i >= 0) remove(i)
        }}
      >
        {GRID.map((v) => (
          <path key={v} className="curve-grid" d={`M${v} 0V${BOX}M0 ${v}H${BOX}`} />
        ))}
        <path className="curve-diagonal" d={`M0 ${BOX}L${BOX} 0`} />
        <path className="curve-line" d={curvePath(points)} />
        {points.map((p, i) => (
          <circle
            key={i}
            data-point={i}
            className={cx('curve-point', i === index && 'is-selected')}
            cx={p[0] * BOX}
            cy={(1 - p[1]) * BOX}
            r={RADIUS}
            role="slider"
            tabIndex={disabled ? -1 : 0}
            aria-disabled={disabled || undefined}
            aria-label={t('curve.point', { n: i + 1, total: points.length })}
            aria-valuemin={0}
            aria-valuemax={255}
            aria-valuenow={shown255(p[1])}
            aria-valuetext={t('curve.pointValue', { x: shown255(p[0]), y: shown255(p[1]) })}
            onFocus={() => setSelected(i)}
            onBlur={() => dragging.current === null && g.end()}
            onKeyDown={(e) => keyDown(e, i)}
          />
        ))}
      </svg>
      <div className="curve-foot">
        <span className={cx('hint', at && 'num')}>{at ? t('curve.pointValue', { x: shown255(at[0]), y: shown255(at[1]) }) : t('curve.hint')}</span>
        <IconButton label={t('curve.add')} className="sm" disabled={disabled || points.length >= channel.max} onClick={add}>
          <Icon.plus />
        </IconButton>
        <IconButton label={t('curve.remove')} className="sm" disabled={disabled || index === null || !canRemove(points, index)} onClick={() => index !== null && remove(index)}>
          <Icon.trash />
        </IconButton>
        <IconButton
          label={t('curve.reset', { name: channel.label })}
          className="sm"
          disabled={disabled || samePoints(points, channel.initial)}
          onClick={() => {
            setSelected(null)
            g.once(channel.initial)
          }}
        >
          <Icon.reset />
        </IconButton>
      </div>
    </>
  )
}
