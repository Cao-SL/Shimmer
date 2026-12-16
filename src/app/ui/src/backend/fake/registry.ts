// 假的操作登记表：形状照 CORE-01 2.4 第 9～11 条，内容是 0.1 预计会有的调整加几项"没有算法"的，
// 用来验证"登记表里有、内核没实现的不出现""需要专用控件的不自动生成滑块"。第二段由内核的 registry.list 取代。
import type { NumberParamSpec, OpSpec, ParamSpec } from '../../contract/edit.ts'

const num = (name: string, zh: string, en: string, soft: [number, number], opts: Partial<NumberParamSpec> = {}): NumberParamSpec => ({
  name,
  label: { 'zh-CN': zh, en },
  type: 'number',
  unit: 'none',
  hard: soft,
  soft,
  default: 0,
  step: 1,
  ...opts,
})

const op = (type: string, order: number, zh: string, en: string, descZh: string, descEn: string, params: ParamSpec[], implemented = true): OpSpec => ({
  type,
  version: 1,
  layerKinds: type.startsWith('adjust.') ? ['adjustment'] : ['retouch'],
  order,
  name: { 'zh-CN': zh, en },
  description: { 'zh-CN': descZh, en: descEn },
  params,
  implemented,
})

const pm: [number, number] = [-100, 100]

export const FAKE_REGISTRY: readonly OpSpec[] = [
  op('adjust.white-balance', 10, '白平衡', 'White balance', '让画面偏暖或偏冷、偏绿或偏洋红', 'Make the image warmer or cooler, greener or more magenta', [
    num('temperature', '色温', 'Temperature', pm),
    num('tint', '色调', 'Tint', pm),
  ]),
  op('adjust.tone', 20, '影调', 'Tone', '明暗和反差', 'Brightness and contrast', [
    num('exposure', '曝光', 'Exposure', [-5, 5], { hard: [-10, 10], step: 0.01, unit: 'ev' }),
    num('contrast', '对比度', 'Contrast', pm),
    num('highlights', '高光', 'Highlights', pm),
    num('shadows', '阴影', 'Shadows', pm),
    num('whites', '白色', 'Whites', pm),
    num('blacks', '黑色', 'Blacks', pm),
  ]),
  op('adjust.color', 30, '色彩', 'Color', '颜色的浓淡', 'How vivid the colors are', [
    num('vibrance', '自然饱和度', 'Vibrance', pm),
    num('saturation', '饱和度', 'Saturation', pm),
  ]),
  op('adjust.vignette', 40, '暗角', 'Vignette', '压暗或提亮画面四角', 'Darken or lighten the corners', [
    num('amount', '数量', 'Amount', pm),
    // 默认值不是 0 的参数：数量为 0 时它不改变画面
    num('midpoint', '中点', 'Midpoint', [0, 100], { default: 50 }),
  ]),
  // 下面几项登记了但"没有算法"，界面上不应出现
  op('adjust.detail', 50, '细节', 'Detail', '锐化和降噪', 'Sharpening and noise reduction', [num('sharpen', '锐化', 'Sharpen', [0, 150]), num('denoise', '降噪', 'Noise reduction', [0, 100])], false),
  op('adjust.curve', 60, '曲线', 'Curve', '按亮度分段调整', 'Adjust by brightness range', [
    { name: 'points', label: { 'zh-CN': '控制点', en: 'Points' }, type: 'points', default: [] },
  ], false),
  op('retouch.heal', 10, '修复画笔', 'Healing brush', '去掉斑点和杂物', 'Remove spots and distractions', [
    { name: 'spots', label: { 'zh-CN': '修复点', en: 'Spots' }, type: 'points', default: [] },
  ], false),
]
