// 依赖清单与许可证核对（ADR-0005 第 5 条、铁律 8）。只用 Node 自带模块。
//
//   node tools/dev/deps-inventory.mjs --check          核对（verify.ps1 调用）：不一致或许可证不允许时退出码 1
//   node tools/dev/deps-inventory.mjs --write          重新生成 THIRD-PARTY-NOTICES.md「## 产品」一节里的自动清单
//   node tools/dev/deps-inventory.mjs --write --fetch  同上；本机没装的包（另一平台专用的）从 npm 查许可证
//
// 核对内容：
// 1. Rust：cargo metadata 在 Windows（x86_64-pc-windows-msvc）和 macOS（aarch64-apple-darwin）两个目标上解析出的
//    全部第三方包；许可证必须在允许清单里（与 src/deny.toml 相同）。
// 2. 界面：pnpm-lock.yaml 里的全部包，去掉只在其他平台（Linux、Android、Intel Mac 等）安装的二进制包。
//    随产品发布的包（从 dependencies 能到达的）用与 Rust 相同的允许清单；只在开发和构建时用的包另外允许几种
//    不影响产品的许可证。许可证取自已安装包的 package.json；另一平台专用、本机没装的包沿用清单里已记录的值，
//    由该平台上的自动构建核对。
// 3. 自动清单与实际依赖逐条一致；每个直接依赖都在手写的直接依赖表里出现（写成 `名称`）。
import { execFileSync } from 'node:child_process'
import { existsSync, readdirSync, readFileSync, writeFileSync } from 'node:fs'
import { dirname, join } from 'node:path'
import { fileURLToPath } from 'node:url'

const repo = join(dirname(fileURLToPath(import.meta.url)), '..', '..')
const manifest = join(repo, 'src', 'Cargo.toml')
const ui = join(repo, 'src', 'app', 'ui')
const noticesPath = join(repo, 'THIRD-PARTY-NOTICES.md')
const BEGIN = '<!-- deps-inventory:begin 由 tools/dev/deps-inventory.mjs 生成，不要手改 -->'
const END = '<!-- deps-inventory:end -->'
const SECTION = '## 产品'

const PRODUCT_ALLOW = new Set(['Apache-2.0', 'BSD-2-Clause', 'BSD-3-Clause', 'ISC', 'MIT', 'MPL-2.0', 'Unicode-3.0', 'Zlib'])
// 只在开发和构建时使用、不进安装包的工具可以多允许这几种（都允许商用、不限制产出）
const DEV_EXTRA = new Set(['0BSD', 'BlueOak-1.0.0', 'CC0-1.0', 'CC-BY-4.0', 'Python-2.0'])
const RUST_TARGETS = ['x86_64-pc-windows-msvc', 'aarch64-apple-darwin']
// 产品支持的两个平台在 npm 里的写法（Node 的 process.platform / process.arch）
const NPM_PLATFORMS = [
  ['win32', 'x64'],
  ['darwin', 'arm64'],
]

const args = new Set(process.argv.slice(2))
const mode = args.has('--write') ? 'write' : 'check'

// ---------- SPDX 表达式 ----------
/** 表达式是否被允许：OR 任一满足，AND 全部满足；WITH 例外按主许可证判断；旧写法 "A/B" 当作 OR */
export function licenseAllowed(expr, allow) {
  if (!expr) return false
  const tokens = expr.replace(/\//g, ' OR ').match(/\(|\)|[^\s()]+/g) ?? []
  let i = 0
  const parseOr = () => {
    let v = parseAnd()
    while (tokens[i] === 'OR') {
      i++
      const r = parseAnd()
      v = v || r
    }
    return v
  }
  const parseAnd = () => {
    let v = parseAtom()
    while (tokens[i] === 'AND') {
      i++
      const r = parseAtom()
      v = v && r
    }
    return v
  }
  const parseAtom = () => {
    const t = tokens[i++]
    if (t === '(') {
      const v = parseOr()
      if (tokens[i++] !== ')') throw new Error(`许可证表达式括号不匹配：${expr}`)
      return v
    }
    if (!t) throw new Error(`许可证表达式不完整：${expr}`)
    if (tokens[i] === 'WITH') i += 2
    return allow.has(t.replace(/\+$/, ''))
  }
  const v = parseOr()
  if (i !== tokens.length) throw new Error(`许可证表达式无法解析：${expr}`)
  return v
}

// ---------- Rust ----------
function cargoMetadata(target) {
  const out = execFileSync('cargo', ['metadata', '--format-version', '1', '--locked', '--manifest-path', manifest, '--filter-platform', target], {
    encoding: 'utf8',
    maxBuffer: 256 * 1024 * 1024,
    stdio: ['ignore', 'pipe', 'inherit'],
  })
  return JSON.parse(out)
}

// ARCH-20261216-02：只有测试版（编译开关 remote-debug）和它的命令行工具用到的包，清单里标出来，发布版里没有它们。
// cargo metadata 按默认配置解析，外壳到这几个包的可选依赖不在图里；它们自己是工作区成员，所以依赖都查得到。
const TEST_EDITION_ROOTS = new Set(['shimmer-remote', 'shimmer-selftest', 'shimmer-remote-cli'])

function rustDeps() {
  const all = new Map()
  const direct = new Set()
  for (const target of RUST_TARGETS) {
    const meta = cargoMetadata(target)
    const members = new Set(meta.workspace_members)
    const byId = new Map(meta.packages.map((p) => [p.id, p]))
    const nodes = new Map(meta.resolve.nodes.map((n) => [n.id, n]))
    const release = new Set(meta.workspace_members.filter((id) => !TEST_EDITION_ROOTS.has(byId.get(id).name)))
    for (const id of release) for (const d of nodes.get(id).deps) release.add(d.pkg)
    for (const node of meta.resolve.nodes) {
      const p = byId.get(node.id)
      if (members.has(node.id)) {
        for (const d of node.deps) if (!members.has(d.pkg)) direct.add(byId.get(d.pkg).name)
        continue
      }
      const key = `${p.name}@${p.version}`
      const entry = all.get(key) ?? { name: p.name, version: p.version, license: p.license ?? (p.license_file ? `见 ${p.license_file}` : ''), targets: new Set() }
      entry.targets.add(target === RUST_TARGETS[0] ? 'Windows' : 'macOS')
      entry.release ||= release.has(node.id)
      all.set(key, entry)
    }
  }
  return { packages: [...all.values()].sort(byNameVersion), direct }
}

// ---------- 界面（pnpm） ----------
/** 读 pnpm-lock.yaml（v9）里需要的部分：importers 的直接依赖、packages 的平台限制、snapshots 的依赖关系 */
function readLock() {
  const text = readFileSync(join(ui, 'pnpm-lock.yaml'), 'utf8').replace(/\r\n/g, '\n')
  if (!/^lockfileVersion: '9\.\d+'/m.test(text)) throw new Error('只支持 pnpm 锁文件格式 9')
  const unquote = (s) => s.trim().replace(/^'(.*)'$/, '$1')
  const stripPeers = (v) => v.replace(/\(.*$/, '')
  const lines = text.split('\n')
  const importer = { prod: [], dev: [] }
  const platform = new Map()
  const edges = new Map()
  let section = ''
  let group = ''
  let key = ''
  let pending = ''
  for (const line of lines) {
    if (/^\S/.test(line)) {
      section = line.replace(/:.*$/, '')
      continue
    }
    if (section === 'importers') {
      let m
      if ((m = /^ {4}(dependencies|devDependencies|optionalDependencies):$/.exec(line))) group = m[1] === 'devDependencies' ? 'dev' : 'prod'
      else if ((m = /^ {6}(\S.*):$/.exec(line))) pending = unquote(m[1])
      else if ((m = /^ {8}version: (.+)$/.exec(line)) && pending) importer[group].push(`${pending}@${stripPeers(unquote(m[1]))}`)
    } else if (section === 'packages' || section === 'snapshots') {
      let m
      if ((m = /^ {2}(\S.*?):(?: \{\})?$/.exec(line))) {
        key = unquote(m[1])
        if (section === 'snapshots') {
          key = stripPeers(key)
          if (!edges.has(key)) edges.set(key, new Set())
        }
      } else if (section === 'packages' && (m = /^ {4}(os|cpu|libc): \[(.*)\]$/.exec(line))) {
        const p = platform.get(key) ?? {}
        p[m[1]] = m[2].split(',').map((s) => unquote(s))
        platform.set(key, p)
      } else if (section === 'snapshots' && (m = /^ {6}(\S.*?): (.+)$/.exec(line))) {
        edges.get(key).add(`${unquote(m[1])}@${stripPeers(unquote(m[2]))}`)
      }
    }
  }
  return { importer, platform, edges }
}

/** 包是否会在产品支持的某个平台上安装 */
function onProductPlatform(p) {
  if (!p) return true
  const match = (list, v) => !list || list.some((x) => (x.startsWith('!') ? x.slice(1) !== v : x === v))
  return NPM_PLATFORMS.some(([os, cpu]) => match(p.os, os) && match(p.cpu, cpu) && !p.libc)
}

const splitKey = (key) => {
  const at = key.lastIndexOf('@')
  return { name: key.slice(0, at), version: key.slice(at + 1) }
}

/** 本机已安装的包：node_modules/.pnpm/<目录>/node_modules/<包名>/package.json */
function installedLicenses() {
  const root = join(ui, 'node_modules', '.pnpm')
  const map = new Map()
  if (!existsSync(root)) return map
  for (const dir of readdirSync(root)) {
    const nm = join(root, dir, 'node_modules')
    if (!existsSync(nm)) continue
    for (const entry of readdirSync(nm)) {
      const names = entry.startsWith('@') ? readdirSync(join(nm, entry)).map((n) => `${entry}/${n}`) : [entry]
      for (const name of names) {
        const pj = join(nm, name, 'package.json')
        if (!existsSync(pj)) continue
        try {
          const j = JSON.parse(readFileSync(pj, 'utf8'))
          const lic = typeof j.license === 'string' ? j.license : (j.license?.type ?? (Array.isArray(j.licenses) ? j.licenses.map((l) => l.type ?? l).join(' OR ') : ''))
          map.set(`${j.name}@${j.version}`, lic)
        } catch {
          // 损坏的 package.json 当作没装
        }
      }
    }
  }
  return map
}

function npmDeps(recorded) {
  const { importer, platform, edges } = readLock()
  const reach = (starts) => {
    const seen = new Set()
    const stack = [...starts]
    while (stack.length) {
      const k = stack.pop()
      if (seen.has(k) || !onProductPlatform(platform.get(k))) continue
      seen.add(k)
      for (const d of edges.get(k) ?? []) stack.push(d)
    }
    return seen
  }
  const prod = reach(importer.prod)
  const all = reach([...importer.prod, ...importer.dev])
  const installed = installedLicenses()
  const packages = []
  const missing = []
  for (const key of [...all].sort()) {
    const { name, version } = splitKey(key)
    let license = installed.get(key)
    let source = 'installed'
    if (license === undefined) {
      license = recorded.get(key)
      source = 'recorded'
      if (license === undefined && args.has('--fetch')) {
        const cmd = process.platform === 'win32' ? 'pnpm.cmd' : 'pnpm'
        license = JSON.parse(execFileSync(cmd, ['view', key, 'license', '--json'], { encoding: 'utf8', shell: process.platform === 'win32' }) || '""')
        source = 'fetched'
      }
      if (license === undefined) missing.push(key)
    }
    packages.push({ name, version, license: license ?? '', prod: prod.has(key), source })
  }
  const direct = new Set([...importer.prod, ...importer.dev].map((k) => splitKey(k).name))
  return { packages, direct, missing }
}

// ---------- 清单文本 ----------
// 按码位排序，不随系统语言变化（两个平台生成的清单必须逐字相同）
const cmp = (x, y) => (x < y ? -1 : x > y ? 1 : 0)
const byNameVersion = (a, b) => (a.name === b.name ? cmp(a.version, b.version) : cmp(a.name, b.name))
const cell = (s) => String(s).replace(/\|/g, '\\|')

function render(rust, npm) {
  const table = (rows, extra) => [
    `| 包 | 版本 | 许可证${extra ? ` | ${extra[0]}` : ''} |`,
    `|---|---|---${extra ? '|---' : ''}|`,
    ...rows.map((r) => `| ${cell(r.name)} | ${cell(r.version)} | ${cell(r.license)}${extra ? ` | ${extra[1](r)}` : ''} |`),
  ]
  const prod = npm.packages.filter((p) => p.prod)
  const dev = npm.packages.filter((p) => !p.prod)
  return [
    BEGIN,
    '',
    `### Rust 依赖（${rust.packages.length} 个，含编译工具和测试用的包；其中 ${rust.packages.filter((p) => !p.release).length} 个标了"测试版"的不在发布版里）`,
    '',
    ...table(rust.packages, ['平台', (r) => [...r.targets].sort((a, b) => b.localeCompare(a)).join('、') + (r.release ? '' : '（测试版）')]),
    '',
    `### 界面依赖：随产品发布（${prod.length} 个）`,
    '',
    ...table(prod),
    '',
    `### 界面依赖：只在开发和构建时使用（${dev.length} 个）`,
    '',
    ...table(dev),
    '',
    END,
  ].join('\n')
}

/** 从现有清单读回已记录的界面依赖许可证 */
function recordedLicenses(block) {
  const map = new Map()
  if (!block) return map
  const part = block.split('### 界面依赖')
  for (const chunk of part.slice(1)) {
    for (const m of chunk.matchAll(/^\| (.+?) \| (.+?) \| (.*?) \|$/gm)) {
      if (m[1] === '包' || m[1].startsWith('---')) continue
      map.set(`${m[1]}@${m[2]}`, m[3].replace(/\\\|/g, '|'))
    }
  }
  return map
}

// ---------- 主流程 ----------
const notices = readFileSync(noticesPath, 'utf8').replace(/\r\n/g, '\n')
const sectionAt = notices.indexOf(`\n${SECTION}\n`)
if (sectionAt < 0) {
  console.error(`THIRD-PARTY-NOTICES.md 里没有「${SECTION}」一节`)
  process.exit(1)
}
const begin = notices.indexOf(BEGIN)
const end = notices.indexOf(END)
const oldBlock = begin >= 0 && end > begin ? notices.slice(begin, end + END.length) : null

const rust = rustDeps()
const npm = npmDeps(recordedLicenses(oldBlock))
const problems = []

for (const p of rust.packages) {
  if (!licenseAllowed(p.license, PRODUCT_ALLOW)) problems.push(`Rust 包 ${p.name} ${p.version} 的许可证不在允许清单里：${p.license || '（未声明）'}`)
}
for (const p of npm.packages) {
  const allow = p.prod ? PRODUCT_ALLOW : new Set([...PRODUCT_ALLOW, ...DEV_EXTRA])
  if (!licenseAllowed(p.license, allow)) problems.push(`界面包 ${p.name} ${p.version}${p.prod ? '（随产品发布）' : ''} 的许可证不在允许清单里：${p.license || '（未声明）'}`)
}
for (const key of npm.missing) problems.push(`界面包 ${key} 本机没有安装，清单里也没有记录许可证；请加 --fetch 重新生成`)
const manual = notices.slice(sectionAt, begin >= 0 ? begin : undefined)
for (const name of [...rust.direct, ...npm.direct].sort()) {
  if (!manual.includes(`\`${name}\``)) problems.push(`直接依赖 ${name} 没有写进「${SECTION}」一节的直接依赖表（写成 \`${name}\`，并说明用途和是否联网）`)
}

const block = render(rust, npm)
if (mode === 'write') {
  const next = oldBlock ? notices.replace(oldBlock, block) : `${notices.replace(/\n*$/, '\n')}\n${block}\n`
  writeFileSync(noticesPath, next)
  console.log(`已更新依赖清单：Rust ${rust.packages.length} 个，界面 ${npm.packages.length} 个`)
} else if (block !== oldBlock) {
  const lines = (s) => new Set((s ?? '').split('\n'))
  const [a, b] = [lines(oldBlock), lines(block)]
  for (const l of b) if (!a.has(l) && l.startsWith('| ')) problems.push(`清单里缺少：${l}`)
  for (const l of a) if (!b.has(l) && l.startsWith('| ')) problems.push(`清单里多出（已不再依赖或版本变了）：${l}`)
  if (!problems.length) problems.push('自动清单与实际依赖不一致（标题或格式不同）')
  problems.push('请运行 node tools/dev/deps-inventory.mjs --write 重新生成，再核对新增依赖的许可证和是否联网')
}

if (problems.length) {
  for (const p of problems) console.error(p)
  process.exit(1)
}
console.log(`依赖清单${mode === 'write' ? '已生成' : '一致'}，许可证都在允许清单内：Rust ${rust.packages.length} 个，界面 ${npm.packages.length} 个（随产品发布 ${npm.packages.filter((p) => p.prod).length} 个）`)
