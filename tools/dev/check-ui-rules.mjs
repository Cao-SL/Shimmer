#!/usr/bin/env node
// 界面的三项静态检查（UI-20261216-02）：
//   literals  字号、间距、圆角、动效时长、不透明度、层级不写死，只从设计 token 取（V2；颜色另由 check-color-literals.ps1 查）
//   contrast  按 tokens.json 算对比度：正文 ≥4.5:1，控件边框、滑块轨道、焦点框等非文字元素 ≥3:1，浅色深色都算（V6）
//   boundary  界面代码不绕过统一的数据接口：只有指定文件能直接调外壳命令，假数据层只在入口里接上（V7）
// 用法：node tools/dev/check-ui-rules.mjs [--self-test] [--only literals,contrast,boundary]
// 例外：确实需要写死的那一行加注释 `size-literal-ok: <原因>`。
import { readFileSync, readdirSync, statSync } from 'node:fs'
import { join, relative, sep } from 'node:path'
import { fileURLToPath } from 'node:url'

const ROOT = fileURLToPath(new URL('../..', import.meta.url))
const UI = join(ROOT, 'src', 'app', 'ui')
const SRC = join(UI, 'src')
const args = process.argv.slice(2)
const only = args.includes('--only') ? args[args.indexOf('--only') + 1].split(',') : ['literals', 'contrast', 'boundary']

function walk(dir, exts) {
  const out = []
  for (const name of readdirSync(dir)) {
    const p = join(dir, name)
    if (statSync(p).isDirectory()) out.push(...walk(p, exts))
    else if (exts.some((e) => name.endsWith(e))) out.push(p)
  }
  return out
}
const rel = (p) => relative(ROOT, p).split(sep).join('/')

// ---------- literals ----------

// 这些属性的值里不能出现带单位的数字（0 和百分比可以）
const CSS_PROPS = /^\s*(font-size|line-height|letter-spacing|padding(-[a-z]+)?|margin(-[a-z]+)?|gap|row-gap|column-gap|border-radius|border(-[a-z]+)*-radius|transition(-duration)?|animation(-duration)?|transition-delay)\s*:/
const UNIT_NUM = /(?<![\w-])-?\d*\.?\d+(px|rem|em|ms|s)\b/
const TSX_KEYS = /\b(fontSize|lineHeight|letterSpacing|padding\w*|margin\w*|gap|rowGap|columnGap|borderRadius|transition\w*|animation\w*)\s*:\s*(['"`]?-?\d*\.?\d+(px|rem|em|ms|s)?['"`]?)/
// 不透明度和层级没有单位，值里除了 0 和 1 不能出现数字（取 --opacity-*、--z-* token）
const CSS_UNITLESS = /^\s*(opacity|z-index)\s*:/
const BARE_NUM = /(?<![\w.-])-?\d*\.?\d+(?![\w.%])/g
// 只查 .tsx 的内联样式：.ts 里的 opacity 是图层数据（契约字段），不是样式
const TSX_UNITLESS = /\b(opacity|zIndex)\s*:\s*(['"`]?-?\d*\.?\d+['"`]?)/
const zeroOrOne = (v) => /^['"`]?-?(0|1)(\.0*)?['"`]?$/.test(v)

export function literalHits(text, kind) {
  const hits = []
  const lines = text.split(/\r?\n/)
  let inComment = false
  lines.forEach((raw, i) => {
    if (raw.includes('size-literal-ok:')) return
    let line = raw
    if (kind === 'css') {
      // 去掉注释
      if (inComment) {
        const end = line.indexOf('*/')
        if (end < 0) return
        line = line.slice(end + 2)
        inComment = false
      }
      line = line.replace(/\/\*.*?\*\//g, '')
      const start = line.indexOf('/*')
      if (start >= 0) {
        inComment = true
        line = line.slice(0, start)
      }
      // 一行里可能有几条声明（.a { x: 1; y: 2 }）
      for (const decl of line.split(/[{};]/)) {
        const unitless = CSS_UNITLESS.test(decl)
        if (!unitless && !CSS_PROPS.test(decl)) continue
        const value = decl.slice(decl.indexOf(':') + 1).replace(/var\([^)]*\)/g, '')
        const bad = unitless ? (value.match(BARE_NUM) ?? []).some((n) => !zeroOrOne(n)) : UNIT_NUM.test(value)
        if (bad) {
          hits.push({ line: i + 1, text: raw.trim() })
          break
        }
      }
    } else {
      const code = line.replace(/\/\/.*$/, '')
      const m = TSX_KEYS.exec(code)
      // 纯数字 0 可以；其余数字（React 会当成 px）和带单位的字符串都不行
      if (m && !/^['"`]?0['"`]?$/.test(m[2])) hits.push({ line: i + 1, text: raw.trim() })
      else if (kind === 'tsx') {
        const u = TSX_UNITLESS.exec(code)
        if (u && !zeroOrOne(u[2])) hits.push({ line: i + 1, text: raw.trim() })
      }
    }
  })
  return hits
}

function checkLiterals() {
  const files = walk(SRC, ['.css', '.tsx', '.ts'])
  const problems = []
  for (const f of files) {
    const kind = f.endsWith('.css') ? 'css' : f.endsWith('.tsx') ? 'tsx' : 'ts'
    for (const h of literalHits(readFileSync(f, 'utf8'), kind)) problems.push(`${rel(f)}:${h.line}  ${h.text}`)
  }
  return { name: 'literals', files: files.length, problems }
}

// ---------- contrast ----------

function parseColor(s) {
  s = s.trim()
  let m = /^#([0-9a-f]{6})$/i.exec(s)
  if (m) return [parseInt(m[1].slice(0, 2), 16), parseInt(m[1].slice(2, 4), 16), parseInt(m[1].slice(4, 6), 16), 1]
  m = /^#([0-9a-f]{3})$/i.exec(s)
  if (m) return [...m[1]].map((c) => parseInt(c + c, 16)).concat(1)
  m = /^rgba?\(\s*([\d.]+)\s*,\s*([\d.]+)\s*,\s*([\d.]+)\s*(?:,\s*([\d.]+)\s*)?\)$/.exec(s)
  if (m) return [+m[1], +m[2], +m[3], m[4] === undefined ? 1 : +m[4]]
  throw new Error(`看不懂的颜色：${s}`)
}

/** 半透明颜色叠在不透明的底色上 */
export function over(fg, bg) {
  const a = fg[3]
  return [fg[0] * a + bg[0] * (1 - a), fg[1] * a + bg[1] * (1 - a), fg[2] * a + bg[2] * (1 - a), 1]
}

function luminance([r, g, b]) {
  const f = (c) => {
    c /= 255
    return c <= 0.03928 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4
  }
  return 0.2126 * f(r) + 0.7152 * f(g) + 0.0722 * f(b)
}

export function contrast(a, b) {
  const la = luminance(a)
  const lb = luminance(b)
  return (Math.max(la, lb) + 0.05) / (Math.min(la, lb) + 0.05)
}

// 每一项：前景、背景链（从最底下往上叠）、最低对比度、说明
// 背景链里最底下的必须是不透明色
const TEXT = 4.5
const UI_PART = 3
const PAIRS = [
  ...['bg-content', 'surface-panel', 'surface-raised', 'bg-window'].flatMap((bg) => [
    { fg: 'text-primary', bg: [bg], min: TEXT, what: '正文' },
    { fg: 'text-secondary', bg: [bg], min: TEXT, what: '次要文字' },
    { fg: 'text-tertiary', bg: [bg], min: TEXT, what: '提示文字' },
    { fg: 'text-accent', bg: [bg], min: TEXT, what: '强调文字' },
    { fg: 'danger', bg: [bg], min: TEXT, what: '错误文字' },
  ]),
  { fg: 'text-primary', bg: ['bg-window', 'material-sidebar'], min: TEXT, what: '侧栏文字' },
  { fg: 'text-secondary', bg: ['bg-window', 'material-sidebar'], min: TEXT, what: '侧栏次要文字' },
  { fg: 'text-tertiary', bg: ['bg-window', 'material-sidebar'], min: TEXT, what: '侧栏分组标题' },
  { fg: 'text-primary', bg: ['bg-content', 'material-toolbar'], min: TEXT, what: '工具栏文字' },
  { fg: 'text-secondary', bg: ['bg-content', 'material-toolbar'], min: TEXT, what: '工具栏次要文字' },
  { fg: 'text-primary', bg: ['bg-window', 'material-sidebar', 'surface-selected'], min: TEXT, what: '侧栏选中项' },
  { fg: 'text-primary', bg: ['surface-panel', 'surface-control'], min: TEXT, what: '分段控件文字' },
  { fg: 'text-secondary', bg: ['surface-panel', 'surface-control'], min: TEXT, what: '分段控件未选文字' },
  { fg: 'text-accent', bg: ['surface-panel', 'accent-soft'], min: TEXT, what: '强调底色上的文字' },
  { fg: 'text-accent', bg: ['bg-content', 'accent-soft'], min: TEXT, what: '强调底色上的文字' },
  { fg: 'danger', bg: ['bg-content', 'danger-soft'], min: TEXT, what: '错误横幅文字' },
  { fg: 'text-primary', bg: ['bg-content', 'danger-soft'], min: TEXT, what: '错误横幅正文' },
  { fg: 'on-accent', bg: ['accent'], min: TEXT, what: '主按钮文字' },
  { fg: 'on-accent', bg: ['accent-hover'], min: TEXT, what: '主按钮悬停文字' },
  // 角标叠在照片上：照片可能全白也可能全黑
  { fg: 'on-badge', bg: ['#ffffff', 'badge-bg'], min: TEXT, what: '缩略图角标（白底照片）' },
  { fg: 'on-badge', bg: ['#000000', 'badge-bg'], min: TEXT, what: '缩略图角标（黑底照片）' },
  // 非文字
  ...['surface-panel', 'surface-raised', 'bg-content'].flatMap((bg) => [
    { fg: 'track', bg: [bg], min: UI_PART, what: '滑块轨道' },
    { fg: 'border-control', bg: [bg], min: UI_PART, what: '控件边框' },
    { fg: 'accent', bg: [bg], min: UI_PART, what: '焦点框、选中态、滑块已调部分' },
  ]),
  { fg: 'accent', bg: ['bg-canvas'], min: UI_PART, what: '画布上的焦点框' },
  { fg: 'accent', bg: ['bg-window', 'material-sidebar'], min: UI_PART, what: '侧栏焦点框' },
]

function resolve(theme, name, tokens) {
  if (name.startsWith('#')) return parseColor(name)
  const v = tokens.semantic.color[name]
  if (v === undefined) throw new Error(`tokens.json 里没有颜色 ${name}`)
  return parseColor(typeof v === 'string' ? v : v[theme])
}

function stack(theme, chain, tokens) {
  let c = resolve(theme, chain[0], tokens)
  if (c[3] !== 1) throw new Error(`背景链最底下的 ${chain[0]} 不是不透明色`)
  for (const n of chain.slice(1)) c = over(resolve(theme, n, tokens), c)
  return c
}

function checkContrast() {
  const tokens = JSON.parse(readFileSync(join(UI, 'tokens', 'tokens.json'), 'utf8'))
  const problems = []
  const rows = []
  for (const theme of ['light', 'dark']) {
    for (const p of PAIRS) {
      const bg = stack(theme, p.bg, tokens)
      const fg = over(resolve(theme, p.fg, tokens), bg)
      const r = contrast(fg, bg)
      rows.push({ theme, fg: p.fg, bg: p.bg.join(' + '), ratio: +r.toFixed(2), min: p.min })
      if (r < p.min) problems.push(`${theme}  ${p.what}：${p.fg} 在 ${p.bg.join(' + ')} 上 ${r.toFixed(2)}:1，要求 ≥${p.min}:1`)
    }
    // 滑块的圆钮：圆钮本身或它的描边，至少有一个和面板拉开 3:1
    for (const bgName of ['surface-panel', 'surface-raised']) {
      const bg = stack(theme, [bgName], tokens)
      const thumb = contrast(resolve(theme, 'thumb', tokens), bg)
      const ring = contrast(over(resolve(theme, 'thumb-ring', tokens), bg), bg)
      const r = Math.max(thumb, ring)
      rows.push({ theme, fg: 'thumb / thumb-ring', bg: bgName, ratio: +r.toFixed(2), min: UI_PART })
      if (r < UI_PART) problems.push(`${theme}  滑块圆钮在 ${bgName} 上 ${r.toFixed(2)}:1，要求 ≥3:1`)
    }
  }
  const worst = (min) => rows.filter((r) => r.min === min).reduce((a, b) => (b.ratio < a.ratio ? b : a))
  return { name: 'contrast', pairs: rows.length, worstText: worst(TEXT), worstPart: worst(UI_PART), problems }
}

// ---------- boundary ----------

// 能直接调外壳命令（@tauri-apps/api）的文件
const SHELL_ALLOWED = [/^platform\.ts$/, /^preview\.ts$/, /^dev\//, /^backend\/tauri\//]
// 能引用假数据层的文件：入口、数据层自己、开发页
const FAKE_ALLOWED = [/^App\.tsx$/, /^backend\//, /^dev\//]

export function boundaryHits(path, text) {
  const hits = []
  const imports = [...text.matchAll(/(?:import|export)\s[^'"]*?from\s*['"]([^'"]+)['"]|import\(\s*['"]([^'"]+)['"]\s*\)/g)].map((m) => m[1] ?? m[2])
  for (const spec of imports) {
    if (spec.startsWith('@tauri-apps/') && !SHELL_ALLOWED.some((r) => r.test(path))) hits.push(`直接引用外壳接口 ${spec}（只能经 backend/api.ts 或 platform.ts）`)
    if (/(^|\/)backend\/fake(\/|$)|^\.\/fake(\/|$)|^\.\.\/fake(\/|$)/.test(spec) && !FAKE_ALLOWED.some((r) => r.test(path))) hits.push(`引用假数据层 ${spec}（只能在入口接上）`)
  }
  if (/\b__TAURI_INTERNALS__\b|\bwindow\.__TAURI__\b/.test(text) && !SHELL_ALLOWED.some((r) => r.test(path))) hits.push('直接访问外壳的全局对象')
  return hits
}

function checkBoundary() {
  const files = walk(SRC, ['.ts', '.tsx'])
  const problems = []
  for (const f of files) {
    const path = relative(SRC, f).split(sep).join('/')
    for (const h of boundaryHits(path, readFileSync(f, 'utf8'))) problems.push(`src/app/ui/src/${path}  ${h}`)
  }
  return { name: 'boundary', files: files.length, problems }
}

// ---------- 自测：检查本身会不会漏报、误报 ----------

function selfTest() {
  const fails = []
  let total = 0
  const expect = (ok, what) => {
    total++
    if (!ok) fails.push(what)
  }
  expect(literalHits('.a { font-size: 12px; }', 'css').length === 1, 'CSS 写死字号要报')
  expect(literalHits('.a {\n  padding: var(--space-2) 6px;\n}', 'css').length === 1, 'CSS 间距里混一个写死的值要报')
  expect(literalHits('.a { transition: opacity 120ms; }', 'css').length === 1, 'CSS 写死时长要报')
  expect(literalHits('.a { border-radius: var(--radius-md); gap: 0; }', 'css').length === 0, 'token 和 0 不报')
  expect(literalHits('.a { padding: calc(var(--space-2) * 2); }', 'css').length === 0, 'token 的倍数不报')
  expect(literalHits('/* font-size: 12px */\n.a { margin: 0 auto; }', 'css').length === 0, '注释里的不报')
  expect(literalHits('.a { font-size: 12px; } /* size-literal-ok: 测试 */', 'css').length === 0, '标了例外的不报')
  expect(literalHits('const s = { fontSize: 12 }', 'ts').length === 1, 'TSX 内联字号要报')
  expect(literalHits("const s = { padding: '8px' }", 'ts').length === 1, 'TSX 内联间距字符串要报')
  expect(literalHits('const s = { margin: 0, gap: tokenPx("--space-2") }', 'ts').length === 0, 'TSX 0 和 token 不报')
  expect(literalHits('.a { opacity: 0.5; }', 'css').length === 1, 'CSS 写死不透明度要报')
  expect(literalHits('.a { opacity: .4 }', 'css').length === 1, 'CSS 写死不透明度（省略 0）要报')
  expect(literalHits('.a { z-index: 25; }', 'css').length === 1, 'CSS 写死层级要报')
  expect(literalHits('.a { opacity: var(--opacity-disabled); z-index: var(--z-menu); }', 'css').length === 0, '不透明度和层级用 token 不报')
  expect(literalHits('.a { opacity: 1; }\n.b { opacity: 0; z-index: 0; }', 'css').length === 0, '不透明度 0、1 和层级 0 不报')
  expect(literalHits('.a { transition: opacity var(--motion-fast); }', 'css').length === 0, '过渡里的 opacity 属性名不报')
  expect(literalHits('const s = { opacity: 0.5 }', 'tsx').length === 1, 'TSX 内联不透明度要报')
  expect(literalHits("const s = { zIndex: '3' }", 'tsx').length === 1, 'TSX 内联层级要报')
  expect(literalHits('const layer = { opacity: 0.8 }', 'ts').length === 0, '.ts 里的图层不透明度是数据，不报')
  expect(Math.abs(contrast([0, 0, 0, 1], [255, 255, 255, 1]) - 21) < 0.01, '黑白对比度应是 21')
  expect(Math.abs(contrast([119, 119, 119, 1], [255, 255, 255, 1]) - 4.48) < 0.01, '#777 在白底上应是 4.48')
  expect(over([0, 0, 0, 0.5], [255, 255, 255, 1])[0] === 127.5, '半透明叠加')
  expect(boundaryHits('screens/Grid.tsx', "import { invoke } from '@tauri-apps/api/core'").length === 1, '页面直接调外壳要报')
  expect(boundaryHits('platform.ts', "import { invoke } from '@tauri-apps/api/core'").length === 0, 'platform.ts 可以调外壳')
  expect(boundaryHits('model/app.ts', "import { FakeBackend } from '../backend/fake/index.ts'").length === 1, '界面状态引用假数据要报')
  expect(boundaryHits('App.tsx', "import { FakeBackend } from './backend/fake/index.ts'").length === 0, '入口可以接假数据')
  expect(boundaryHits('screens/x.tsx', "const m = await import('@tauri-apps/api/event')").length === 1, '动态引用外壳也要报')
  expect(boundaryHits('ui/x.tsx', 'window.__TAURI_INTERNALS__.invoke()').length === 1, '直接访问外壳全局对象要报')
  return { fails, total }
}

if (args.includes('--self-test')) {
  const { fails, total } = selfTest()
  if (fails.length) {
    console.error(`界面规则检查的自测失败：\n  ${fails.join('\n  ')}`)
    process.exit(1)
  }
  console.log(`界面规则检查的自测通过（${total} 项）`)
  process.exit(0)
}

let failed = false
for (const r of [only.includes('literals') && checkLiterals(), only.includes('contrast') && checkContrast(), only.includes('boundary') && checkBoundary()].filter(Boolean)) {
  if (r.problems.length) {
    failed = true
    console.error(`${r.name}：${r.problems.length} 处问题`)
    for (const p of r.problems) console.error(`  ${p}`)
  } else if (r.name === 'contrast') {
    console.log(`contrast 通过：${r.pairs} 组；文字最低 ${r.worstText.ratio}:1（${r.worstText.theme} ${r.worstText.fg} 在 ${r.worstText.bg}），非文字最低 ${r.worstPart.ratio}:1（${r.worstPart.theme} ${r.worstPart.fg} 在 ${r.worstPart.bg}）`)
  } else {
    console.log(`${r.name} 通过（${r.files} 个文件）`)
  }
}
process.exit(failed ? 1 : 0)
