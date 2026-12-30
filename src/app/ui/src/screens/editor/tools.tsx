// 调整面板里有专门排法的三种工具：曲线（曲线编辑器）、HSL（色相、饱和度、明亮度三页，每页八条带颜色的滑块）、
// 颜色分级（三个色轮，各段的明亮度，"全局"一组，混合和平衡）。参数、名称、范围都来自登记表。
import { useState } from 'react'
import type { Operation, OperationSpec, ParamSpec, ParamValue } from '../../contract/shimmer-contract.ts'
import { isCurveParam, isNumberParam, labelWidth, localized, type NumberKind, opCurve, opParam, sliderSpec } from '../../model/params.ts'
import { ColorWheel } from '../../ui/ColorWheel.tsx'
import { Segmented } from '../../ui/controls.tsx'
import { useServices } from '../../ui/context.tsx'
import { CurveEditor } from '../../ui/CurveEditor.tsx'
import { SliderRow } from '../../ui/SliderRow.tsx'

export interface ToolProps {
  readonly spec: OperationSpec
  readonly op: Operation | undefined
  readonly disabled: boolean
  readonly onChange: (params: Record<string, ParamValue>, gesture: string | null) => void
  readonly onGesture: (active: boolean) => void
}

type NumberParam = ParamSpec & { value: NumberKind }

const CONTROLS: Readonly<Record<string, (p: ToolProps) => React.JSX.Element>> = {
  'adjust.curve': CurveTool,
  'adjust.hsl': HslTool,
  'adjust.colorGrading': GradingTool,
}

export const hasToolControls = (type: string) => Object.hasOwn(CONTROLS, type)

export function ToolControls(props: ToolProps) {
  const Controls = CONTROLS[props.spec.type]!
  return <Controls {...props} />
}

/** 一条滑块；label 不给时用登记表里的名称 */
function Row({ tool, param, label, ramp, wide }: { tool: ToolProps; param: NumberParam; label?: string; ramp?: string; wide?: boolean | 'long' }) {
  const { locale } = useServices()
  return (
    <SliderRow
      label={label ?? localized(param.label, locale)}
      spec={sliderSpec(param)!}
      wide={wide}
      ramp={ramp}
      disabled={tool.disabled}
      value={opParam(tool.op, param)}
      onGesture={tool.onGesture}
      onChange={(v, gesture) => tool.onChange({ [param.name]: v }, gesture)}
    />
  )
}

const numbers = (spec: OperationSpec): NumberParam[] => spec.params.filter(isNumberParam)

// ---------- 曲线 ----------

function CurveTool(tool: ToolProps) {
  const { t, locale } = useServices()
  const short: Readonly<Record<string, string>> = { rgb: t('curve.rgb'), red: t('curve.red'), green: t('curve.green'), blue: t('curve.blue') }
  return (
    <CurveEditor
      disabled={tool.disabled}
      onGesture={tool.onGesture}
      onChange={(name, points, gesture) => tool.onChange({ [name]: points }, gesture)}
      channels={tool.spec.params.filter(isCurveParam).map((p) => ({
        name: p.name,
        label: localized(p.label, locale),
        short: short[p.name] ?? localized(p.label, locale),
        points: opCurve(tool.op, p),
        initial: p.value.default,
        max: p.value.maxPoints,
      }))}
    />
  )
}

// ---------- HSL ----------

type HslPage = 'hue' | 'saturation' | 'luminance'
const HUES = 8
/** 滑块只写颜色名：哪一项已经写在页签上了 */
const HUE_NAMES = ['hsl.red', 'hsl.orange', 'hsl.yellow', 'hsl.green', 'hsl.aqua', 'hsl.blue', 'hsl.purple', 'hsl.magenta'] as const
const hueToken = (i: number) => `var(--hue-${(i + HUES) % HUES})`

/** 第 i 种颜色的滑轨：色相页从前一种颜色过渡到后一种，饱和度页从灰到浓，明亮度页从暗到亮 */
function hslRamp(page: HslPage, i: number): string {
  const own = hueToken(i)
  const [from, to] =
    page === 'hue' ? [hueToken(i - 1), hueToken(i + 1)] : page === 'saturation' ? ['var(--ramp-neutral)', own] : ['var(--ramp-dark)', 'var(--ramp-light)']
  return `linear-gradient(to right, ${from}, ${own}, ${to})`
}

function HslTool(tool: ToolProps) {
  const { t } = useServices()
  const [page, setPage] = useState<HslPage>('hue')
  const all = numbers(tool.spec)
  // 参数名是"页 + 颜色"：hueRed、saturationRed……
  const rows = all.filter((p) => p.name.startsWith(page))
  const edited = (k: HslPage) => all.some((p) => p.name.startsWith(k) && opParam(tool.op, p) !== p.value.default)
  const tab = (value: HslPage, label: string) => ({ value, label: edited(value) ? t('curve.edited', { name: label }) : label })
  return (
    <div className="tool-pages">
      <Segmented
        label={t('hsl.page')}
        value={page}
        onChange={setPage}
        options={[tab('hue', t('hsl.hue')), tab('saturation', t('hsl.saturation')), tab('luminance', t('hsl.luminance'))]}
      />
      {rows.map((p, i) => (
        <Row key={p.name} tool={tool} param={p} label={t(HUE_NAMES[i]!)} ramp={hslRamp(page, i)} />
      ))}
    </div>
  )
}

// ---------- 颜色分级 ----------

const RANGES = ['shadows', 'midtones', 'highlights'] as const

function GradingTool(tool: ToolProps) {
  const { t, locale } = useServices()
  const params = new Map(numbers(tool.spec).map((p) => [p.name, p]))
  const names: Readonly<Record<string, string>> = { shadows: t('grading.shadows'), midtones: t('grading.midtones'), highlights: t('grading.highlights') }
  const wheels = RANGES.flatMap((r) => {
    const hue = params.get(`${r}Hue`)
    const saturation = params.get(`${r}Saturation`)
    return hue && saturation ? [{ r, hue, saturation }] : []
  })
  // 色轮管的两个数之外，其余按登记表的顺序各一条滑块
  const inWheels = new Set(wheels.flatMap((w) => [w.hue.name, w.saturation.name]))
  return (
    <>
      <div className="wheels">
        {wheels.map(({ r, hue, saturation }) => (
          <ColorWheel
            key={r}
            label={names[r]!}
            disabled={tool.disabled}
            value={{ hue: opParam(tool.op, hue), saturation: opParam(tool.op, saturation) }}
            initial={{ hue: hue.value.default, saturation: saturation.value.default }}
            onGesture={tool.onGesture}
            onChange={(v, gesture) => tool.onChange({ [hue.name]: v.hue, [saturation.name]: v.saturation }, gesture)}
          />
        ))}
      </div>
      {[...params.values()]
        .filter((p) => !inWheels.has(p.name))
        .map((p) => (
          <Row key={p.name} tool={tool} param={p} wide={labelWidth(tool.spec, locale)} ramp={p.name === 'globalHue' ? HUE_RAMP : undefined} />
        ))}
    </>
  )
}

/** 0～360 度一整圈 */
const HUE_RAMP = 'var(--wheel-linear)'
