// 由 tokens.json 生成 tokens.css、tokens.ts 和 src-tauri/src/tokens.rs。只用 Node 自带的模块。
//   node tokens/build-tokens.mjs           生成
//   node tokens/build-tokens.mjs --check   只检查生成结果是否与 tokens.json 一致，不一致时退出码 1
import { readFileSync, writeFileSync } from 'node:fs'
import { dirname, join, relative } from 'node:path'
import { fileURLToPath } from 'node:url'

const here = dirname(fileURLToPath(import.meta.url))
const source = JSON.parse(readFileSync(join(here, 'tokens.json'), 'utf8'))
const HEADER = '由 tokens.json 生成，不要手改。改 tokens.json 后运行 pnpm tokens。'

/** 展开为 [变量名, 浅色值, 深色值]；不分外观的两个值相同 */
function flatten() {
  const out = []
  const add = (name, value) => {
    if (typeof value === 'string') out.push([name, value, value])
    else if (value && typeof value.light === 'string' && typeof value.dark === 'string') out.push([name, value.light, value.dark])
    else throw new Error(`token ${name} 的值既不是字符串，也不是 { light, dark }`)
  }
  for (const layer of ['base', 'semantic', 'component']) {
    for (const [group, entries] of Object.entries(source[layer] ?? {})) {
      for (const [key, value] of Object.entries(entries)) add(`${group}-${key}`, value)
    }
  }
  const seen = new Set()
  for (const [name] of out) {
    if (!/^[a-z][a-z0-9-]*$/.test(name)) throw new Error(`token 名称只能用小写字母、数字和连字符：${name}`)
    if (seen.has(name)) throw new Error(`token 重名：${name}`)
    seen.add(name)
  }
  for (const [set, values] of Object.entries(source.overrides ?? {})) {
    for (const name of Object.keys(values)) if (!seen.has(name)) throw new Error(`overrides.${set} 引用了不存在的 token：${name}`)
  }
  return out
}

function css(tokens) {
  const decl = (entries) => entries.map(([n, v]) => `  --${n}: ${v};`).join('\n')
  const themed = tokens.filter(([, l, d]) => l !== d)
  const o = source.overrides ?? {}
  // 默认跟随系统；根元素 data-theme="light" / "dark" 时固定外观（设置页的"外观"）
  const dark = decl(themed.map(([n, , d]) => [n, d]))
  return `/* ${HEADER} */
:root {
  color-scheme: light;
${decl(tokens.map(([n, l]) => [n, l]))}
}
@media (prefers-color-scheme: dark) {
  :root:not([data-theme="light"]) {
    color-scheme: dark;
${dark.replace(/^/gm, '  ')}
  }
}
:root[data-theme="dark"] {
  color-scheme: dark;
${dark}
}
:root[data-density="compact"] {
${decl(Object.entries(o['density-compact'] ?? {}))}
}
@media (prefers-reduced-motion: reduce) {
  :root {
${decl(Object.entries(o['reduced-motion'] ?? {})).replace(/^/gm, '  ')}
  }
}
`
}

function ts(tokens) {
  const q = (s) => JSON.stringify(s)
  const names = tokens.map(([n]) => `  ${q(n)},`).join('\n')
  const values = (i) => tokens.map((t) => `  ${q(t[0])}: ${q(t[i])},`).join('\n')
  return `// ${HEADER}
export const tokenNames = [
${names}
] as const

export type TokenName = (typeof tokenNames)[number]

/** 在样式里引用 token：cssVar('color-accent') === 'var(--color-accent)' */
export const cssVar = (name: TokenName): string => \`var(--\${name})\`

/** 原始值，给画布上用代码画的东西用（曲线、色轮、标注）。界面元素请用 cssVar。 */
export const lightValues: Readonly<Record<TokenName, string>> = {
${values(1)}
}

export const darkValues: Readonly<Record<TokenName, string>> = {
${values(2)}
}
`
}

function rust(tokens) {
  const get = (name, i) => {
    const t = tokens.find(([n]) => n === name)
    const m = t && /^#([0-9a-f]{2})([0-9a-f]{2})([0-9a-f]{2})$/i.exec(t[i])
    if (!m) throw new Error(`${name} 必须是 #rrggbb 形式，窗口底色要用`)
    return `(${m.slice(1).map((h) => `0x${h.toLowerCase()}`).join(', ')})`
  }
  return `// ${HEADER}
//! 外壳用到的少量 token：网页加载前窗口的底色，避免启动时闪一下别的颜色。

/// \`color-bg-window\`，浅色外观
pub const WINDOW_BG_LIGHT: (u8, u8, u8) = ${get('color-bg-window', 1)};
/// \`color-bg-window\`，深色外观
pub const WINDOW_BG_DARK: (u8, u8, u8) = ${get('color-bg-window', 2)};
`
}

const tokens = flatten()
const outputs = [
  [join(here, 'tokens.css'), css(tokens)],
  [join(here, 'tokens.ts'), ts(tokens)],
  [join(here, '..', '..', 'src-tauri', 'src', 'tokens.rs'), rust(tokens)],
]

if (process.argv.includes('--check')) {
  const stale = outputs.filter(([path, text]) => {
    try {
      return readFileSync(path, 'utf8').replace(/\r\n/g, '\n') !== text
    } catch {
      return true
    }
  })
  for (const [path] of stale) console.error(`与 tokens.json 不一致：${relative(process.cwd(), path)}`)
  if (stale.length) {
    console.error('请运行 pnpm tokens 重新生成，不要手改生成的文件。')
    process.exit(1)
  }
  console.log(`设计 token 共 ${tokens.length} 个，生成结果一致`)
} else {
  for (const [path, text] of outputs) writeFileSync(path, text)
  console.log(`设计 token 共 ${tokens.length} 个，已生成 ${outputs.length} 个文件`)
}
