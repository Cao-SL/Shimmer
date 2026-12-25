// 发布版里没有远程调试（ARCH-20261216-02 的 V5）。只用 Node 自带模块。
//
//   node tools/dev/check-release-clean.mjs --exe <shimmer.exe> --dist <界面构建目录> [--expect clean|remote]
//   node tools/dev/check-release-clean.mjs --deps
//
// --expect clean（默认）：程序文件和界面包里都搜不到远程调试的特征。
// --expect remote：同一套特征在测试版里必须全部搜得到。这是给上一条做的自检：特征改了名字而这里没跟着改时，
//   "搜不到"就什么也说明不了，这一条会先失败。
// 界面是压缩后编进程序的，在程序文件里搜不到文字，所以分两步：在界面包里搜文字，再核对这个程序编进去的确实是
// 这份界面包（带哈希的脚本文件名在程序文件里）。
// --deps：发布版配置解析出的依赖里没有测试版的包，打开 remote-debug 后有。
import { execFileSync } from 'node:child_process'
import { readdirSync, readFileSync } from 'node:fs'
import { dirname, join } from 'node:path'
import { fileURLToPath } from 'node:url'

const repo = join(dirname(fileURLToPath(import.meta.url)), '..', '..')
const problems = []
const arg = (name) => {
  const i = process.argv.indexOf(`--${name}`)
  return i > 0 ? process.argv[i + 1] : undefined
}

/** 程序文件里的特征：协议标识、命令名、本地文件的格式名、日志文字 */
const EXE = ['SHIMMER-REMOTE', 'remote_debug_open', 'shimmer-paired-clients', 'shimmer-remote-audit', 'testArtifact', '远程调试']
/** 界面包里的特征：外壳命令、样式名，和几句界面文字 */
const TEXT_KEYS = ['app.title', 'about.edition', 'bar.title', 'allow.title', 'allow.hint', 'code.hint', 'audit.hint']
const uiMarks = () => {
  const marks = ['remote_debug_', 'remote-bar', 'remote-code']
  for (const l of ['zh-CN', 'en']) {
    const j = JSON.parse(readFileSync(join(repo, 'src/app/ui/locales', `remote.${l}.json`), 'utf8'))
    marks.push(...TEXT_KEYS.map((k) => j[k]))
  }
  return marks
}

function files(dir) {
  return readdirSync(dir, { withFileTypes: true }).flatMap((e) => (e.isDirectory() ? files(join(dir, e.name)) : [join(dir, e.name)]))
}

function check(where, bytes, marks, remote) {
  for (const m of marks) {
    const found = bytes.includes(Buffer.from(m, 'utf8'))
    if (remote && !found) problems.push(`测试版的${where}里搜不到"${m}"：特征变了，请同步更新 check-release-clean.mjs`)
    if (!remote && found) problems.push(`发布版的${where}里搜到了远程调试的特征"${m}"`)
  }
}

if (process.argv.includes('--deps')) {
  const tree = (extra) =>
    new Set(
      execFileSync(
        'cargo',
        ['tree', '--manifest-path', join(repo, 'src/Cargo.toml'), '--locked', '-p', 'shimmer', '-e', 'normal,build', '--target', 'all', '--prefix', 'none', '-f', '{p}', ...extra],
        { encoding: 'utf8', maxBuffer: 64 << 20 },
      )
        .split('\n')
        .map((l) => l.trim().split(' ').slice(0, 2).join(' '))
        .filter(Boolean),
    )
  const release = tree([])
  const added = [...tree(['--features', 'remote-debug'])].filter((p) => !release.has(p)).sort()
  const names = new Set([...release].map((p) => p.split(' ')[0]))
  const must = ['shimmer-remote', 'shimmer-selftest', 'opaque-ke', 'x25519-dalek', 'chacha20poly1305']
  for (const m of must) {
    if (names.has(m)) problems.push(`发布版的依赖里有 ${m}`)
    if (!added.some((p) => p.startsWith(`${m} `))) problems.push(`打开 remote-debug 后没有 ${m}：检查清单要更新`)
  }
  console.log(`发布版依赖 ${release.size} 个；测试版另外多 ${added.length} 个：${added.join('、')}`)
} else {
  const [exe, dist] = [arg('exe'), arg('dist')]
  const expect = arg('expect') ?? 'clean'
  if (!exe || !dist || !['clean', 'remote'].includes(expect)) {
    console.error('用法：node check-release-clean.mjs --exe <程序> --dist <界面构建目录> [--expect clean|remote]，或 --deps')
    process.exit(2)
  }
  const remote = expect === 'remote'
  const program = readFileSync(exe)
  const ui = files(dist)
  check('程序文件', program, EXE, remote)
  check('界面包', Buffer.concat(ui.map((f) => readFileSync(f))), uiMarks(), remote)
  const scripts = ui.map((f) => f.slice(dist.length + 1).replaceAll('\\', '/')).filter((f) => f.endsWith('.js'))
  if (!scripts.length) problems.push(`${dist} 里没有脚本文件`)
  for (const s of scripts) if (!program.includes(Buffer.from(s, 'utf8'))) problems.push(`程序里编进去的不是这份界面包：找不到 ${s}`)
  if (!problems.length) console.log(`${remote ? '测试版' : '发布版'}：程序文件 ${EXE.length} 个特征、界面包 ${uiMarks().length} 个特征，${remote ? '都搜得到' : '都搜不到'}`)
}
for (const p of problems) console.error(p)
process.exit(problems.length ? 1 : 0)
