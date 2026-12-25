#!/usr/bin/env node
// 用本机已经装好的 Edge 或 Chrome（无头模式）打开界面的生产构建（src/app/ui/dist，假数据），做截图和自动检查：
//   shots     各页面 × 浅色/深色 × 1280/1600 × 中文/英文 的截图（UI-20261216-02 V3）
//   text      英文界面不残留中文、文字不溢出不截断（V4；中文界面也查溢出）
//   keyboard  只用键盘：打开文件夹 → 选照片 → 打星、标旗 → 进编辑 → 拖滑块 → 撤销 → 返回（V5），每一步焦点都可见；
//             再用键盘在子文件夹里进两层、逐层回来，焦点一直留在网格上（V13 的浏览器部分）；
//             首页从最近项目里移除：鼠标点移除不打开项目、双击只移除一张，键盘移除后焦点不丢（V15 的浏览器部分）
//   editor    编辑页的细节：数值框 Esc 放弃、五位数色温不截断、直方图看得清、筛选后换照片、按住看原图、缩放；
//             再让页面出一次渲染错误，核对出错页和日志内容
//   export    导出：窗口各种样子的截图和文字检查；只用键盘全选 → 导出 → 看结果 → 收起；Ctrl 点、Shift 点多选（IO-20261216-03）
//   tools     第二批调色工具：曲线、HSL、颜色分级、校准、黑白、颗粒的截图和文字检查；鼠标和键盘各操作一遍，撤销各是一步（CORE-20261225-02）
//   perf      一万张照片的网格滚动：单元格数量、帧时间、内存（V8）
//   mock      样稿 prototypes/ui-mock/index.html 的同尺寸截图，和正式界面并排的对照页 compare.html
//   remote    测试版的远程调试界面：设置里的"开发者"一节、顶部标识，截图和文字检查，点标识能关掉（ARCH-20261216-02）。
//             要点名才跑（--tasks remote），用的是 dist-remote，先设 SHIMMER_REMOTE_DEBUG=1 构建；不和其他任务混跑
// 不下载浏览器，也不访问网络：页面由本脚本在 127.0.0.1 上提供，找不到浏览器就报错退出。
// 用法：node tools/dev/ui-browser.mjs --out .tmp/<ChangeId>/<RunId> [--tasks shots,text,keyboard,editor,tools,export,perf,mock | remote] [--rounds 3] [--browser <exe>]
import { spawn } from 'node:child_process'
import { existsSync } from 'node:fs'
import { mkdir, readFile, rm, writeFile } from 'node:fs/promises'
import { createServer } from 'node:http'
import path from 'node:path'
import { fileURLToPath, pathToFileURL } from 'node:url'

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..', '..')
const MOCK = path.join(ROOT, 'prototypes', 'ui-mock', 'index.html')
const ALL_TASKS = ['shots', 'text', 'keyboard', 'editor', 'tools', 'export', 'perf', 'mock']

// ---------- 参数 ----------
const args = process.argv.slice(2)
const opt = (name, fallback) => {
  const i = args.indexOf(`--${name}`)
  return i >= 0 ? args[i + 1] : fallback
}
const outArg = opt('out')
if (!outArg) {
  console.error('需要 --out <目录>（临时输出放在 .tmp/<ChangeId>/<RunId>/）')
  process.exit(2)
}
const OUT = path.resolve(outArg)
const tasks = (opt('tasks', ALL_TASKS.join(',')) ?? '').split(',').filter(Boolean)
const REMOTE = tasks.length === 1 && tasks[0] === 'remote'
const DIST = path.join(ROOT, 'src', 'app', 'ui', REMOTE ? 'dist-remote' : 'dist')
for (const t of tasks) if (!REMOTE && !ALL_TASKS.includes(t)) throw new Error(`不认识的任务 ${t}`)
// perf 滚几轮：每轮从顶滚到底再滚回，停一会儿，强制垃圾回收后量一次内存
const ROUNDS = Math.max(1, Math.floor(Number(opt('rounds', '3'))) || 3)

const BROWSERS = [
  opt('browser'),
  process.env.SHIMMER_BROWSER,
  'C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe',
  'C:/Program Files/Microsoft/Edge/Application/msedge.exe',
  'C:/Program Files/Google/Chrome/Application/chrome.exe',
  '/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge',
  '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome',
].filter(Boolean)

// ---------- 本地页面服务 ----------
const TYPES = { '.html': 'text/html', '.js': 'text/javascript', '.css': 'text/css', '.svg': 'image/svg+xml', '.png': 'image/png', '.ico': 'image/x-icon', '.json': 'application/json' }

function serve(dir) {
  const server = createServer(async (req, res) => {
    const url = new URL(req.url ?? '/', 'http://localhost')
    let file = path.join(dir, decodeURIComponent(url.pathname))
    if (!file.startsWith(dir) || !existsSync(file) || url.pathname === '/') file = path.join(dir, 'index.html')
    try {
      const body = await readFile(file)
      res.writeHead(200, { 'content-type': TYPES[path.extname(file)] ?? 'application/octet-stream', 'cache-control': 'no-store' })
      res.end(body)
    } catch {
      res.writeHead(404).end()
    }
  })
  return new Promise((resolve) => server.listen(0, '127.0.0.1', () => resolve(server)))
}

// ---------- 浏览器和 DevTools 协议 ----------
class Cdp {
  constructor(ws) {
    this.ws = ws
    this.seq = 0
    this.pending = new Map()
    this.handlers = new Map()
    ws.onmessage = (ev) => {
      const m = JSON.parse(String(ev.data))
      if (m.id) {
        const p = this.pending.get(m.id)
        this.pending.delete(m.id)
        if (m.error) p?.reject(new Error(`${m.error.message} ${m.error.data ?? ''}`))
        else p?.resolve(m.result)
      } else for (const f of this.handlers.get(m.method) ?? []) f(m.params)
    }
  }
  static async connect(url) {
    const ws = new WebSocket(url)
    await new Promise((resolve, reject) => {
      ws.onopen = resolve
      ws.onerror = reject
    })
    return new Cdp(ws)
  }
  send(method, params = {}) {
    const id = ++this.seq
    this.ws.send(JSON.stringify({ id, method, params }))
    return new Promise((resolve, reject) => this.pending.set(id, { resolve, reject }))
  }
  on(method, f) {
    this.handlers.set(method, [...(this.handlers.get(method) ?? []), f])
  }
  close() {
    this.ws.close()
  }
}

const sleep = (ms) => new Promise((r) => setTimeout(r, ms))

async function launch(profile) {
  const exe = BROWSERS.find((b) => existsSync(b))
  if (!exe) throw new Error('找不到 Edge 或 Chrome；用 --browser 指定，或设置 SHIMMER_BROWSER')
  await rm(profile, { recursive: true, force: true })
  await mkdir(profile, { recursive: true })
  const proc = spawn(
    exe,
    [
      '--headless=new',
      '--remote-debugging-port=0',
      `--user-data-dir=${profile}`,
      '--no-first-run',
      '--no-default-browser-check',
      '--disable-extensions',
      '--disable-sync',
      '--disable-background-networking',
      '--disable-component-update',
      '--disable-default-apps',
      '--disable-features=msEdgeSidebarV2,msImplicitSignin,Translate,OptimizationHints,MediaRouter',
      '--force-color-profile=srgb',
      '--hide-scrollbars',
      '--mute-audio',
      'about:blank',
    ],
    { stdio: 'ignore' },
  )
  const portFile = path.join(profile, 'DevToolsActivePort')
  for (let i = 0; i < 200 && !existsSync(portFile); i++) await sleep(50)
  const [port] = (await readFile(portFile, 'utf8')).split('\n')
  const list = await (await fetch(`http://127.0.0.1:${port}/json/list`)).json()
  const page = list.find((t) => t.type === 'page')
  const cdp = await Cdp.connect(page.webSocketDebuggerUrl)
  await cdp.send('Page.enable')
  await cdp.send('Runtime.enable')
  return { proc, cdp, exe }
}

// ---------- 页面操作 ----------
class Page {
  constructor(cdp, base) {
    this.cdp = cdp
    this.base = base
    this.n = 0
  }
  async eval(expression) {
    const r = await this.cdp.send('Runtime.evaluate', { expression, awaitPromise: true, returnByValue: true })
    if (r.exceptionDetails) throw new Error(`页面脚本出错：${r.exceptionDetails.exception?.description ?? r.exceptionDetails.text}`)
    return r.result.value
  }
  async waitFor(expression, timeout = 15000, what = expression) {
    const end = Date.now() + timeout
    while (Date.now() < end) {
      if (await this.eval(expression).catch(() => false)) return
      await sleep(80)
    }
    throw new Error(`等待超时：${what}`)
  }
  async viewport(width, height) {
    await this.cdp.send('Emulation.setDeviceMetricsOverride', { width, height, deviceScaleFactor: 1, mobile: false })
  }
  async goto(url) {
    const loaded = new Promise((r) => this.cdp.on('Page.loadEventFired', r))
    await this.cdp.send('Page.navigate', { url })
    await Promise.race([loaded, sleep(10000)])
  }
  /** 清掉本机存储，从头打开界面并进入 hash 对应的页面 */
  async fresh(hash, { lang = 'zh-CN', theme = 'light' } = {}) {
    await this.goto(`${this.base}/?blank`)
    await this.eval('localStorage.clear(), true')
    await this.goto(`${this.base}/?run=${++this.n}#/`)
    await this.waitFor('window.__shimmer?.app.state.ready === true')
    await this.eval(`window.__shimmer.app.updateSettings({ language: ${JSON.stringify(lang)}, appearance: ${JSON.stringify(theme)} }), true`)
    // 机器忙时，改了地址、hashchange 还没到，界面自己的一次更新会按旧页面把地址写回首页（只有从外面改地址才会碰上）：再改一次
    for (let i = 0; i < 20; i++) {
      await this.eval(`location.hash = ${JSON.stringify(hash)}, true`)
      await sleep(50)
      if (hash === '#/' || (await this.eval('location.hash')) !== '#/') break
    }
    await this.settle()
  }
  async settle() {
    await this.waitFor(
      `(() => { const s = window.__shimmer.app.state; const e = window.__shimmer.editor.state;
        if (!s.ready || s.opening) return false
        if (s.project && s.project.scan === 'scanning') return false
        if (e.status === 'loading') return false
        return !document.querySelector('.is-loading, .stage-loading') })()`,
      20000,
      '页面稳定',
    )
    await sleep(450)
  }
  async shot(file) {
    const { data } = await this.cdp.send('Page.captureScreenshot', { format: 'png' })
    await writeFile(file, Buffer.from(data, 'base64'))
  }
  /** phase：'both' 按一下，'down' 只按下，'up' 只松开 */
  async key(key, { ctrl = false, shift = false, phase = 'both' } = {}) {
    const K = {
      Tab: [9, 'Tab'],
      Enter: [13, 'Enter', '\r'],
      Escape: [27, 'Escape'],
      ' ': [32, 'Space', ' '],
      ArrowLeft: [37, 'ArrowLeft'],
      ArrowUp: [38, 'ArrowUp'],
      ArrowRight: [39, 'ArrowRight'],
      ArrowDown: [40, 'ArrowDown'],
      Delete: [46, 'Delete'],
      Backspace: [8, 'Backspace'],
      '\\': [220, 'Backslash', '\\'],
    }
    let [code, name, text] = K[key] ?? []
    if (code === undefined) {
      if (/^[a-z]$/.test(key)) [code, name, text] = [key.toUpperCase().charCodeAt(0), `Key${key.toUpperCase()}`, key]
      else if (/^[0-9]$/.test(key)) [code, name, text] = [key.charCodeAt(0), `Digit${key}`, key]
      else throw new Error(`不支持的按键 ${key}`)
    }
    const modifiers = (ctrl ? 2 : 0) | (shift ? 8 : 0)
    const base = { key, code: name, windowsVirtualKeyCode: code, nativeVirtualKeyCode: code, modifiers }
    if (phase !== 'up') await this.cdp.send('Input.dispatchKeyEvent', { type: text && !ctrl ? 'keyDown' : 'rawKeyDown', ...base, ...(text && !ctrl ? { text, unmodifiedText: text } : {}) })
    if (phase !== 'down') await this.cdp.send('Input.dispatchKeyEvent', { type: 'keyUp', ...base })
    await sleep(60)
  }
  /** 元素中心（或按比例的一点）在窗口里的位置 */
  async at(sel, fx = 0.5, fy = 0.5) {
    return this.eval(`(() => { const r = document.querySelector(${JSON.stringify(sel)}).getBoundingClientRect(); return { x: r.x + r.width * ${fx}, y: r.y + r.height * ${fy} } })()`)
  }
  async mouse(type, p, extra = {}) {
    await this.cdp.send('Input.dispatchMouseEvent', { type, x: p.x, y: p.y, button: type === 'mouseMoved' || type === 'mouseWheel' ? 'none' : 'left', clickCount: 1, ...extra })
    await sleep(60)
  }
}

// ---------- 检查脚本（在页面里运行） ----------
const TEXT_AUDIT = `(() => {
  const CJK = /[\\u3000-\\u303f\\u3400-\\u9fff\\uff00-\\uffef]/
  const inUser = (el) => !!el.closest('[data-user]')
  const label = (el) => {
    const id = el.id ? '#' + el.id : ''
    const cls = typeof el.className === 'string' && el.className ? '.' + el.className.trim().split(/\\s+/).join('.') : ''
    return el.tagName.toLowerCase() + id + cls
  }
  const visible = (el) => {
    const r = el.getBoundingClientRect()
    if (r.width === 0 || r.height === 0) return false
    const s = getComputedStyle(el)
    return s.visibility !== 'hidden' && s.display !== 'none'
  }
  const cjk = []
  const walker = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT)
  for (let n = walker.nextNode(); n; n = walker.nextNode()) {
    const el = n.parentElement
    if (!el || !n.textContent.trim() || inUser(el) || !visible(el)) continue
    if (CJK.test(n.textContent) && !el.closest('[lang]:not(html)')) cjk.push({ where: label(el), text: n.textContent.trim().slice(0, 60) })
  }
  for (const el of document.querySelectorAll('[aria-label], [title], [placeholder]')) {
    if (el.closest('[data-user-attr]') || inUser(el)) continue
    for (const a of ['aria-label', 'title', 'placeholder']) {
      const v = el.getAttribute(a)
      if (v && CJK.test(v) && !el.closest('[lang]:not(html)')) cjk.push({ where: label(el) + '@' + a, text: v.slice(0, 60) })
    }
  }
  const overflow = []
  const W = innerWidth
  const sel = 'button, label, h1, h2, h3, b, small, .tag, .badge, .chip, .hint, .nav-label, .seg-item, .btn-text, .toast-text, .banner-text, .empty-title, .empty-body, .slider-label, .slider-value, .menu-label, .srow-value, .card-line, .item-text b, .item-text small, dt, kbd, option'
  for (const el of document.querySelectorAll(sel)) {
    // 只给读屏软件看的文字（.sr-only）本来就藏起来，不算被截断
    if (!visible(el) || inUser(el) || el.closest('.sr-only')) continue
    const s = getComputedStyle(el)
    const r = el.getBoundingClientRect()
    if (r.right > W + 1 && !el.closest('.grid-scroller, .filmstrip, .content, .pane, .menu')) overflow.push({ where: label(el), kind: 'outside-window', text: el.textContent.trim().slice(0, 40) })
    // 输入框里的文字没有子节点，内容按 value 算
    const text = (el.matches('input') ? el.value : el.textContent).trim()
    const clipped = el.scrollWidth > el.clientWidth + 1 && el.clientWidth > 0
    const ellipsis = s.textOverflow === 'ellipsis' || [...el.querySelectorAll('*')].some((c) => getComputedStyle(c).textOverflow === 'ellipsis')
    if (clipped && !ellipsis && s.overflowX !== 'auto' && s.overflowX !== 'scroll') overflow.push({ where: label(el), kind: 'clipped', text: text.slice(0, 40), scroll: el.scrollWidth, client: el.clientWidth })
    else if (clipped && ellipsis && !el.closest('[data-user]') && el.textContent.trim() && !el.title && !el.closest('[title]')) overflow.push({ where: label(el), kind: 'ellipsis-without-title', text: el.textContent.trim().slice(0, 40) })
  }
  return { cjk, overflow }
})()`

const FOCUS_INFO = `(() => {
  const el = document.activeElement
  if (!el || el === document.body) return { tag: 'body', visible: false }
  const vis = (e) => { const s = getComputedStyle(e); return (s.outlineStyle !== 'none' && parseFloat(s.outlineWidth) > 0) || (s.boxShadow && s.boxShadow !== 'none') }
  let visible = vis(el)
  // 网格和分段选择：焦点画在选中的单元格上
  if (!visible && el.getAttribute('role') === 'listbox') { const id = el.getAttribute('aria-activedescendant'); const c = id && document.getElementById(id); visible = !!c && vis(c.querySelector('.thumb')) }
  // 滑块：焦点画在滑块的圆点上（伪元素），用 :focus-visible 判断
  if (!visible && el.matches('input[type=range]')) visible = el.matches(':focus-visible')
  return { tag: el.tagName.toLowerCase(), role: el.getAttribute('role'), label: el.getAttribute('aria-label') || el.textContent.trim().slice(0, 30), cls: String(el.className), visible }
})()`

// ---------- 任务 ----------
const PAGES = [
  { id: 'home', hash: '#/', mock: 'home' },
  { id: 'grid', hash: '#/grid/p-weekend', mock: 'grid' },
  { id: 'editor', hash: '#/edit/p-weekend/w2', mock: 'edit' },
  { id: 'settings', hash: '#/settings', mock: 'settings' },
  { id: 'states', hash: '#/dev/states', mock: null },
  // 子文件夹（变更单 1）：最上面一层、里面一层（有返回按钮）、只有子文件夹没有照片的一层
  { id: 'folders', hash: '#/grid/p-trip', mock: null, narrow: true },
  { id: 'folders-sub', hash: '#/grid/p-trip-2', mock: null, narrow: true },
  { id: 'folders-only', hash: '#/grid/p-trip-10', mock: null },
]
const SIZES = [
  { w: 1280, h: 800 },
  { w: 1600, h: 1000 },
]
const THEMES = ['light', 'dark']

async function taskShots(page, report, withText) {
  const dir = path.join(OUT, 'shots')
  await mkdir(dir, { recursive: true })
  const audits = []
  let count = 0
  const shot = (file) => (count++, page.shot(path.join(dir, file)))
  for (const size of SIZES)
    for (const theme of THEMES)
      for (const lang of ['zh-CN', 'en'])
        for (const p of PAGES) {
          await page.viewport(size.w, size.h)
          await page.fresh(p.hash, { lang, theme })
          const file = `${p.id}-${lang}-${theme}-${size.w}.png`
          await shot(file)
          if (withText) {
            const a = await page.eval(TEXT_AUDIT)
            if (lang === 'zh-CN') a.cjk = []
            audits.push({ page: p.id, lang, theme, width: size.w, ...a })
          }
        }
  // 编辑页的记录页签（w2 多图层；w4 来自新版本只读；w5 有不认识的操作）、窄窗口
  await page.viewport(1280, 800)
  for (const lang of ['zh-CN', 'en'])
    for (const [photo, name] of [
      ['w2', 'editor-record'],
      ['w4', 'editor-readonly'],
      ['w5', 'editor-unknown'],
    ]) {
      await page.fresh(`#/edit/p-weekend/${photo}`, { lang, theme: 'light' })
      await page.eval(`document.getElementById('insp-tab-record').click(), true`)
      await page.settle()
      await shot(`${name}-${lang}-light-1280.png`)
      if (withText) {
        const a = await page.eval(TEXT_AUDIT)
        if (lang === 'zh-CN') a.cjk = []
        audits.push({ page: name, lang, theme: 'light', width: 1280, ...a })
      }
    }
  // 照片都被筛掉、只剩子文件夹
  for (const lang of ['zh-CN', 'en']) {
    await page.fresh('#/grid/p-trip', { lang, theme: 'light' })
    await page.eval(`window.__shimmer.app.updateGrid({ minRating: 5, flag: 'reject' }), true`)
    await page.settle()
    await shot(`folders-filtered-${lang}-light-1280.png`)
    if (withText) {
      const a = await page.eval(TEXT_AUDIT)
      if (lang === 'zh-CN') a.cjk = []
      audits.push({ page: 'folders-filtered', lang, theme: 'light', width: 1280, ...a })
    }
  }
  // 关闭时写不进去的提示：回首页（一个项目）、关窗口（多个项目、各种原因、再试过一次）
  for (const { w, h } of [...SIZES, { w: 900, h: 700 }])
    for (const theme of THEMES)
      for (const lang of ['zh-CN', 'en'])
        for (const scope of ['project', 'window']) {
          await page.viewport(w, h)
          await page.fresh(scope === 'window' ? '#/grid/p-trip' : '#/grid/p-weekend', { lang, theme })
          await page.eval(refuse(scope))
          await sleep(300)
          const name = `unsaved-${scope}`
          await shot(`${name}-${lang}-${theme}-${w}.png`)
          if (withText) {
            const a = await page.eval(TEXT_AUDIT)
            if (lang === 'zh-CN') a.cjk = []
            audits.push({ page: name, lang, theme, width: w, ...a })
          }
        }
  // 自动保存失败的提示，每种原因一条
  await page.viewport(1280, 800)
  for (const lang of ['zh-CN', 'en'])
    for (const code of ['offline', 'timeout', 'permission', 'not-found', 'busy', 'disk-full', 'other']) {
      await page.fresh('#/grid/p-weekend', { lang, theme: 'light' })
      await page.eval(`window.__shimmer.backend.setSaveState({ projectId: 'p-weekend', error: { code: '${code}' } }), true`)
      await sleep(300)
      await shot(`save-failed-${code}-${lang}-light-1280.png`)
      if (withText) {
        const a = await page.eval(TEXT_AUDIT)
        if (lang === 'zh-CN') a.cjk = []
        audits.push({ page: `save-failed-${code}`, lang, theme: 'light', width: 1280, ...a })
      }
    }
  // 共享目录（IO-20261216-01）：RAW + JPEG 占一格、位置断开和文件夹不见了的横幅、重新关联的结果、编辑页的一对切换
  const relinked = { matched: 6, changed: ['DSC_0101.NEF'], missing: ['DSC_0102.NEF', 'DSC_0102.JPG'], unreadable: [] }
  const few = { matched: 1, changed: [], missing: ['DSC_0101.NEF', 'DSC_0102.NEF', 'DSC_0102.JPG', 'DSC_0103.NEF'], unreadable: [] }
  const relink = (result, then = '') => `s.backend.setLocation('p-pairs', 'missing'); s.backend.relinkResult = ${JSON.stringify(result)}; void s.app.relinkFolder()${then}`
  const LOCATION = [
    ['pairs', '#/grid/p-pairs', ''],
    ['pairs-editor', '#/edit/p-pairs/d2', ''],
    ['location-offline', '#/grid/p-pairs', `s.backend.setLocation('p-pairs', 'offline')`],
    ['location-missing', '#/grid/p-pairs', `s.backend.setLocation('p-pairs', 'missing')`],
    ['location-editor', '#/edit/p-pairs/d2', `s.backend.setLocation('p-pairs', 'offline')`],
    ['location-network', '#/grid/p-travel', ''],
    ['relink-done', '#/grid/p-pairs', relink(relinked, '.then(() => s.app.confirmRelink())')],
    ['relink-confirm', '#/grid/p-pairs', relink(relinked)],
    ['relink-few', '#/grid/p-pairs', relink(few)],
    ['relink-running', '#/grid/p-pairs', `s.backend.setLocation('p-pairs', 'missing'); s.backend.holdRelink = true; void s.app.relinkFolder()`],
    ['relink-none', '#/grid/p-pairs', relink({ matched: 0 })],
  ]
  for (const w of [1280, 900])
    for (const lang of ['zh-CN', 'en'])
      for (const theme of w === 1280 ? THEMES : ['light'])
        for (const [name, hash, act] of LOCATION) {
          await page.viewport(w, w === 900 ? 700 : 800)
          await page.fresh(hash, { lang, theme })
          if (act) {
            await page.eval(`(() => { const s = window.__shimmer; ${act}; return true })()`)
            if (/^relink-(done|confirm|few|none)$/.test(name)) await page.waitFor(`!!document.querySelector('[data-testid=relink-report]')`)
            await sleep(500)
          }
          await shot(`${name}-${lang}-${theme}-${w}.png`)
          if (withText) {
            const a = await page.eval(TEXT_AUDIT)
            if (lang === 'zh-CN') a.cjk = []
            audits.push({ page: name, lang, theme, width: w, ...a })
          }
        }
  await page.viewport(900, 700)
  for (const p of PAGES.filter((x, i) => i < 3 || x.narrow)) {
    await page.fresh(p.hash, { lang: 'en', theme: 'light' })
    await shot(`${p.id}-en-light-900.png`)
    if (withText) audits.push({ page: p.id, lang: 'en', theme: 'light', width: 900, ...(await page.eval(TEXT_AUDIT)) })
  }
  report.shots = { dir: 'shots', count }
  if (withText) {
    const cjk = audits.flatMap((a) => a.cjk.map((c) => ({ page: a.page, width: a.width, ...c })))
    const overflow = audits.flatMap((a) => a.overflow.map((o) => ({ page: a.page, lang: a.lang, theme: a.theme, width: a.width, ...o })))
    report.text = { screens: audits.length, cjkResidue: cjk, overflow, pass: cjk.length === 0 && overflow.length === 0 }
  }
}

/** 让假后端写不进去，再回首页或关窗口，等提示出来 */
const refuse = (scope) => `(async () => {
  const { app, backend } = window.__shimmer
  const put = (projectId, photos, marks, code) => backend.unsaved.set(projectId, { projectId, marks, photoIds: Array.from({ length: photos }, (_, i) => 'w' + (i + 1)), error: { code } })
  ${
    scope === 'window'
      ? "await app.openProject('p-weekend'); app.navigate({ name: 'editor', projectId: 'p-weekend', photoId: 'w2' }); put('p-weekend', 3, true, 'disk-full'); put('p-trip', 1200, false, 'offline'); await backend.app.closeWindow(false); await app.retryUnsaved()"
      : "put('p-weekend', 3, true, 'disk-full'); app.closeProject()"
  }
  for (let i = 0; i < 100 && (!app.state.unsaved || app.state.unsaved.busy); i++) await new Promise((r) => setTimeout(r, 50))
  if (!app.state.unsaved) throw new Error('提示没有出来')
  return true
})()`

/** 关闭时写不进去的提示：默认焦点、Esc、再试、放弃，只用键盘 */
async function taskUnsaved(page, report) {
  const steps = []
  const read = () =>
    page.eval(`(() => {
      const { app, backend } = window.__shimmer
      const d = document.querySelector('dialog[open]')
      return {
        open: !!d,
        focus: d?.contains(document.activeElement) ? document.activeElement.textContent.trim() : null,
        route: app.state.route.name,
        again: !!app.state.unsaved?.again,
        kept: backend.unsaved.size,
        closed: backend.windowClosed,
        notices: app.state.notices.map((n) => n.key),
      }
    })()`)
  const step = async (name, act, ok) => {
    await act()
    await sleep(400)
    const got = await read()
    steps.push({ name, pass: !!ok(got), got })
  }
  await page.viewport(1280, 800)
  try {
    await page.fresh('#/grid/p-weekend', { lang: 'zh-CN', theme: 'light' })
    await step('回首页写不进去：出提示，焦点在"再试一次"', () => page.eval(refuse('project')), (g) => g.open && g.focus === '再试一次' && g.route === 'home')
    await step('回车再试，还是不行：接着问', () => page.key('Enter'), (g) => g.open && g.again && g.focus === '再试一次')
    await step('Esc 先不关：提示收起，内容还在', () => page.key('Escape'), (g) => !g.open && g.kept === 1)
    await page.fresh('#/grid/p-trip', { lang: 'zh-CN', theme: 'light' })
    await step('编辑页里关窗口写不进去：窗口不关，出提示', () => page.eval(refuse('window')), (g) => g.open && !g.closed && g.route === 'editor')
    await step('Tab 到"放弃"，回车：窗口关掉', async () => {
      for (let i = 0; i < 6 && (await read()).focus !== '放弃这些修改并关闭'; i++) await page.key('Tab')
      await page.key('Enter')
    }, (g) => g.closed && g.kept === 0)
  } catch (e) {
    steps.push({ name: '中断', pass: false, detail: String(e.message ?? e) })
  }
  report.unsaved = { steps, pass: steps.length === 5 && steps.every((s) => s.pass) }
}

async function taskKeyboard(page, report) {
  const steps = []
  const focusLog = []
  const step = async (name, f) => {
    try {
      const detail = await f()
      steps.push({ name, pass: true, detail })
    } catch (e) {
      steps.push({ name, pass: false, detail: String(e.message ?? e) })
      throw e
    }
  }
  const tabTo = async (test, max = 40) => {
    for (let i = 0; i < max; i++) {
      await page.key('Tab')
      const f = await page.eval(FOCUS_INFO)
      focusLog.push(f)
      if (await page.eval(test)) return f
    }
    throw new Error(`按了 ${max} 次 Tab 也没走到目标：${test}`)
  }
  const state = (expr) => page.eval(`(() => { const app = window.__shimmer.app.state, ed = window.__shimmer.editor.state; return ${expr} })()`)
  await page.viewport(1280, 800)
  await page.fresh('#/', { lang: 'zh-CN', theme: 'light' })
  try {
    await step('Tab 到“打开文件夹”', () => tabTo(`document.activeElement?.textContent.includes('打开文件夹')`))
    await step('回车打开文件夹，进入网格', async () => {
      await page.key('Enter')
      await page.waitFor(`window.__shimmer.app.state.route.name === 'grid'`)
      await page.settle()
      return state('app.project.summary.name')
    })
    await step('Tab 到照片网格', () => tabTo(`document.activeElement?.getAttribute('role') === 'listbox'`))
    await step('方向键移动选中', async () => {
      const a = await state('app.project.selected')
      await page.key('ArrowRight')
      await page.key('ArrowRight')
      await page.key('ArrowDown')
      const b = await state('app.project.selected')
      if (!b || a === b) throw new Error(`选中没有变化：${a} → ${b}`)
      focusLog.push(await page.eval(FOCUS_INFO))
      return `${a} → ${b}`
    })
    await step('数字键打 4 星、P 标为留用', async () => {
      await page.key('4')
      await page.key('p')
      await sleep(200)
      const r = await state('(() => { const p = app.project.photos.find((x) => x.id === app.project.selected); return [p.rating, p.flag] })()')
      if (r[0] !== 4 || r[1] !== 'pick') throw new Error(`星级、旗标是 ${r}`)
      return r
    })
    await step('鼠标点格子里的旗标：标为留用、再点去掉；连点不会打开照片', async () => {
      const cell = '.cell[aria-selected=true]'
      const flag = () => state('app.project.photos.find((p) => p.id === app.project.selected).flag')
      const click = async (clickCount) => {
        const p = await page.at(`${cell} .flag-toggle`)
        for (const type of ['mousePressed', 'mouseReleased']) await page.cdp.send('Input.dispatchMouseEvent', { type, ...p, button: 'left', clickCount })
        await sleep(200)
        return flag()
      }
      const got = [await flag(), await click(1), await click(2), await click(1)]
      const want = ['pick', 'none', 'pick', 'none']
      if (String(got) !== String(want)) throw new Error(`旗标依次是 ${got}`)
      if ((await state('app.route.name')) !== 'grid') throw new Error('连点旗标打开了照片')
      await page.eval(`document.querySelector('[role=listbox]').focus(), true`)
      return got
    })
    await step('回车进入编辑页', async () => {
      await page.key('Enter')
      await page.waitFor(`window.__shimmer.app.state.route.name === 'editor'`)
      await page.settle()
      return state('app.route.photoId')
    })
    await step('Tab 到第一个滑块，方向键调整', async () => {
      const f = await tabTo(`document.activeElement?.matches('.inspector input[type=range]')`, 60)
      for (let i = 0; i < 5; i++) await page.key('ArrowRight')
      await sleep(300)
      const h = await state('ed.doc.history')
      if (!h.canUndo) throw new Error('调整后不能撤销，说明没有改到')
      return `${f.label}；可以撤销`
    })
    await step('Ctrl+Z 撤销（连续按键合成一步）', async () => {
      await page.key('z', { ctrl: true })
      await sleep(300)
      const h = await state('ed.doc.history')
      if (h.canUndo) throw new Error("撤销后还能撤销")
      return h
    })
    await step('Ctrl+Shift+Z 重做', async () => {
      await page.key('z', { ctrl: true, shift: true })
      await sleep(300)
      const h = await state('ed.doc.history')
      if (!h.canUndo) throw new Error('重做没有生效')
      return h
    })
    await step('Esc 回到网格', async () => {
      await page.key('Escape')
      await page.waitFor(`window.__shimmer.app.state.route.name === 'grid'`)
      return state('app.route')
    })
  } catch {
    /* 失败的步骤已经记下 */
  }
  const invisible = focusLog.filter((f) => !f.visible)
  report.keyboard = { steps, focusStops: focusLog.length, invisibleFocus: invisible, pass: steps.every((s) => s.pass) && invisible.length === 0 && steps.length === 11 }
}

/** 只用键盘在子文件夹里进两层、逐层回来。每一步焦点都要在网格上、看得见，选中的那一格在视野里 */
async function taskFolders(page, report) {
  const steps = []
  const read = () =>
    page.eval(`(() => {
      const p = window.__shimmer.app.state.project
      const list = document.querySelector('[role=listbox]')
      const cell = list && document.getElementById(list.getAttribute('aria-activedescendant'))
      const r = cell?.getBoundingClientRect(), v = document.querySelector('.grid-scroller')?.getBoundingClientRect()
      return {
        folder: p.summary.name,
        selected: cell?.querySelector('.cell-name')?.textContent.trim() ?? null,
        inView: !!r && r.top >= v.top - 1 && r.bottom <= v.bottom + 1,
        focused: !!list && document.activeElement === list,
        folders: document.querySelectorAll('.cell.is-folder').length,
        photos: p.photos.length,
        up: !!document.querySelector('.grid-toolbar > button[aria-label="回到上一层"]'),
      }
    })()`)
  const step = async (name, keys, want) => {
    for (const k of keys) await page.key(k)
    await page.settle()
    const got = { ...(await read()), visible: (await page.eval(FOCUS_INFO)).visible }
    const bad = Object.entries({ focused: true, visible: true, inView: true, ...want }).filter(([k, v]) => got[k] !== v)
    steps.push({ name, pass: bad.length === 0, got, ...(bad.length ? { want: Object.fromEntries(bad) } : {}) })
  }
  await page.viewport(1280, 800)
  await page.fresh('#/grid/p-weekend', { lang: 'zh-CN', theme: 'light' })
  const plain = await read()
  steps.push({ name: '没有子文件夹的文件夹：没有条目和返回按钮', pass: plain.folders === 0 && !plain.up, got: plain })
  await page.fresh('#/grid/p-trip', { lang: 'zh-CN', theme: 'light' })
  try {
    for (let i = 0; i < 40 && !(await read()).focused; i++) await page.key('Tab')
    await step('Tab 到网格，选中第一个子文件夹', [], { selected: '第 2 天 洱海', folders: 3, photos: 5, up: false })
    await step('Esc 在最上面一层不起作用', ['Escape'], { folder: '云南之行' })
    await step('回车进第一层', ['Enter'], { folder: '第 2 天 洱海', selected: '精选', folders: 1, photos: 8, up: true })
    await step('回车进第二层', ['Enter'], { folder: '精选', folders: 0, photos: 3, up: true })
    await step('Esc 回第一层，选中刚离开的', ['Escape'], { folder: '第 2 天 洱海', selected: '精选' })
    await step('Esc 回最上面一层，选中刚离开的', ['Escape'], { folder: '云南之行', selected: '第 2 天 洱海', up: false })
    await step('方向键移到下一个，进只有子文件夹的一层', ['ArrowRight', 'Enter'], { selected: '相机 A', folders: 1, photos: 0, up: true })
    await step('Esc 回来', ['Escape'], { folder: '云南之行', folders: 3 })
    await step('打不开的子文件夹：留在原处', ['ArrowRight', 'Enter'], { folder: '云南之行', selected: '已经移走的文件夹', folders: 3 })
  } catch (e) {
    steps.push({ name: '中断', pass: false, detail: String(e.message ?? e) })
  }
  report.folders = { steps, pass: steps.length === 10 && steps.every((s) => s.pass) }
}

/** 首页：从最近项目里移除（变更单 3）。鼠标点移除不打开项目，双击只移除一张；键盘移除后焦点不丢；按住回车不会一路删下去 */
async function taskHome(page, report) {
  const steps = []
  const read = () =>
    page.eval(`(() => {
      const cards = [...document.querySelectorAll('.cards > li')]
      const a = document.activeElement
      return {
        route: window.__shimmer.app.state.route.name,
        cards: cards.map((e) => e.querySelector('b').textContent.trim()),
        saved: window.__shimmer.app.state.settings.recent.length,
        side: document.querySelectorAll('.sidebar .side-title ~ .nav-item [data-user]').length,
        focus: cards.findIndex((e) => e.contains(a)),
        onRemove: !!a?.matches('.card-remove'),
        label: a?.getAttribute('aria-label') ?? a?.textContent.trim().slice(0, 30) ?? null,
        // 移除按钮本来就有阴影，只认焦点框
        visible: !!a?.matches(':focus-visible') && getComputedStyle(a).outlineStyle !== 'none' && parseFloat(getComputedStyle(a).outlineWidth) > 0,
        describes: document.getElementById(a?.getAttribute('aria-describedby') ?? '')?.textContent.trim() ?? null,
      }
    })()`)
  const step = async (name, act, ok) => {
    const was = await read()
    await act()
    await page.settle()
    const got = await read()
    steps.push({ name, pass: ok(got, was), got })
  }
  const click = async (sel, times = 1) => {
    const p = await page.eval(`(() => { const r = document.querySelector(${JSON.stringify(sel)}).getBoundingClientRect(); return { x: r.x + r.width / 2, y: r.y + r.height / 2 } })()`)
    await page.cdp.send('Input.dispatchMouseEvent', { type: 'mouseMoved', ...p, button: 'none' })
    for (let clickCount = 1; clickCount <= times; clickCount++)
      for (const type of ['mousePressed', 'mouseReleased']) await page.cdp.send('Input.dispatchMouseEvent', { type, ...p, button: 'left', clickCount })
  }
  const gone = (g, w, i) => g.route === 'home' && JSON.stringify(g.cards) === JSON.stringify(w.cards.filter((_, k) => k !== i)) && g.saved === g.cards.length
  await page.viewport(1280, 800)
  await page.fresh('#/', { lang: 'zh-CN', theme: 'light' })
  try {
    await step('每张卡片都有移除按钮', async () => {}, (g) => g.cards.length >= 4)
    await step('鼠标点第二张的移除：只少这一张，不打开项目', () => click('.cards > li:nth-child(2) .card-remove'), (g, w) => gone(g, w, 1))
    await step('双击移除：也只少一张', () => click('.cards > li:nth-child(2) .card-remove', 2), (g, w) => gone(g, w, 1))
    await page.fresh('#/', { lang: 'zh-CN', theme: 'light' })
    await step('Tab：先到卡片，再到它的移除按钮，说明是哪个项目', async () => {
      for (let i = 0; i < 40 && !(await read()).onRemove; i++) await page.key('Tab')
    }, (g) => g.focus === 0 && g.visible && g.label === '从最近项目里去掉' && g.describes === g.cards[0])
    await page.shot(path.join(OUT, 'home-remove-focus.png'))
    await step('回车移除：焦点到下一张的移除按钮', () => page.key('Enter'), (g, w) => gone(g, w, 0) && g.focus === 0 && g.onRemove && g.visible)
    await step('按住回车：不再往下删', async () => {
      const base = { key: 'Enter', code: 'Enter', windowsVirtualKeyCode: 13, text: '\r', unmodifiedText: '\r' }
      for (let i = 0; i < 5; i++) await page.cdp.send('Input.dispatchKeyEvent', { type: 'keyDown', autoRepeat: true, ...base })
      await page.cdp.send('Input.dispatchKeyEvent', { type: 'keyUp', key: 'Enter', code: 'Enter', windowsVirtualKeyCode: 13 })
    }, (g, w) => g.cards.length === w.cards.length && g.route === 'home')
    await step('一张张移除到空：显示空状态，焦点到"打开文件夹"', async () => {
      for (let i = 0; i < 20 && (await read()).cards.length; i++) await page.key('Enter')
    }, (g) => g.cards.length === 0 && g.saved === 0 && g.side === 0 && g.visible && g.label === '打开文件夹')
    await page.fresh('#/', { lang: 'zh-CN', theme: 'light' })
    await page.eval(`(() => { const app = window.__shimmer.app; app.updateSettings({ recent: [{ id: 'gone', openedAt: '' }, ...app.state.settings.recent] }); return app.refreshRecent() })()`)
    await page.settle()
    await page.shot(path.join(OUT, 'home-missing.png'))
    await step('找不到的项目也能移除', () => click('.cards > li:nth-child(1) .card-remove'), (g, w) => w.cards[0] === '找不到这个项目' && gone(g, w, 0))
  } catch (e) {
    steps.push({ name: '中断', pass: false, detail: String(e.message ?? e) })
  }
  report.home = { steps, pass: steps.length === 8 && steps.every((s) => s.pass) }
}

/** 编辑页的细节（UI-20261216-02 合入前审查）。每一步自己从头打开页面，互不影响 */
async function taskEditor(page, report, errors) {
  const steps = []
  const step = async (name, f) => {
    try {
      steps.push({ name, pass: true, detail: await f() })
    } catch (e) {
      steps.push({ name, pass: false, detail: String(e.message ?? e) })
    }
  }
  const check = (ok, what) => {
    if (!ok) throw new Error(what)
  }
  const S = 'window.__shimmer'
  const openPhoto = async (id, { lang = 'zh-CN', before = 'true', project = 'p-weekend' } = {}) => {
    await page.fresh('#/', { lang })
    await page.eval(`(() => { ${before}; return true })()`)
    await page.eval(`location.hash = '#/edit/${project}/${id}', true`)
    await page.waitFor(`${S}.editor.state.status === 'ready' && ${S}.editor.state.ref.photoId === '${id}'`)
    await page.settle()
  }
  const doc = () => page.eval(`(() => { const e = ${S}.editor.state; return { canUndo: e.doc.history.canUndo, revision: e.doc.revision } })()`)
  // 每一次向后端要的画面：哪一块、是不是原图
  const SPY = `const v = ${S}.backend.view, real = v.preview; window.__frames = []; v.preview = (d, r) => { window.__frames.push({ region: r.region, layers: r.layers }); return real(d, r) }`
  const stage = () => page.eval(`(() => { const r = document.querySelector('.stage').getBoundingClientRect(); return { x: r.x, y: r.y, w: r.width, h: r.height, region: window.__frames.at(-1).region } })()`)
  await page.viewport(1280, 800)

  await step('数值框：输入后按 Esc 放弃，不改照片；回车照常提交', async () => {
    await openPhoto('w3')
    const was = await doc()
    const p = await page.at('.inspector .slider-value')
    const type = async (text) => {
      await page.mouse('mousePressed', p)
      await page.mouse('mouseReleased', p)
      await page.eval(`document.activeElement.select(), true`)
      await page.cdp.send('Input.insertText', { text })
    }
    const shown = `document.querySelector('.inspector .slider-value').value`
    const original = await page.eval(shown)
    await type('0.5')
    check((await page.eval(shown)) === '0.5', '没有输进去')
    await page.key('Escape')
    await sleep(300)
    const now = await doc()
    check(now.revision === was.revision && now.canUndo === was.canUndo, `Esc 之后照片被改了：修订号 ${was.revision} → ${now.revision}`)
    check((await page.eval(shown)) === original, '数值没有回到原来的')
    check(await page.eval(`${S}.app.state.route.name === 'editor'`), 'Esc 离开了编辑页')
    await type('0.5')
    await page.key('Enter')
    await sleep(300)
    const saved = await doc()
    check(saved.canUndo && saved.revision > was.revision, '回车没有提交')
    await page.key('Escape')
    await sleep(300)
    check((await doc()).revision === saved.revision, '提交之后再按 Esc 又改了一次')
    return { original, saved: await page.eval(shown) }
  })

  for (const lang of ['zh-CN', 'en'])
    await step(`五位数色温连同单位都看得见（${lang}）`, async () => {
      const wb = '{ asShotKelvin: 14620, asShotTint: -112, kelvin: [2000, 50000], tint: [-150, 150] }'
      await openPhoto('w1', { lang, before: `${S}.backend.rawWhiteBalance.set('w1', ${wb})` })
      const read = () => page.eval(`[...document.querySelectorAll('.inspector .slider-value')].map((e) => ({ value: e.value, scroll: e.scrollWidth, client: e.clientWidth }))`)
      const idle = await read()
      check(idle.some((v) => v.value === '14620 K'), `没有五位数色温：${idle.map((v) => v.value).join('、')}`)
      await page.eval(`[...document.querySelectorAll('.inspector .slider-value')].find((e) => e.value === '14620 K').focus(), true`)
      const focused = await read()
      const audit = await page.eval(TEXT_AUDIT)
      await page.shot(path.join(OUT, `editor-kelvin-${lang}.png`))
      const cut = [...idle, ...focused].filter((v) => v.scroll > v.client)
      check(cut.length === 0 && audit.overflow.length === 0, `被截掉：${JSON.stringify([...cut, ...audit.overflow])}`)
      return idle.slice(0, 2)
    })

  await step('直方图：高光堆在相邻几格时，其余部分仍然看得出来', async () => {
    // 右端相邻六格堆着一半像素，其余的平缓地分布在中间
    const pile = `const bins = Array.from({ length: 256 }, (_, i) => (i >= 249 && i < 255 ? 80000 : Math.round(3000 * Math.exp(-(((i - 110) / 60) ** 2)))))
      ${S}.editor.histogram = async () => ({ bins: 256, luminance: bins, red: bins, green: bins, blue: bins })`
    await openPhoto('w3', { before: pile })
    await sleep(400)
    await page.shot(path.join(OUT, 'editor-histogram-pile.png'))
    const heights = await page.eval(`(() => {
      const c = document.querySelector('.histogram canvas'), { data } = c.getContext('2d').getImageData(0, 0, c.width, c.height)
      return Array.from({ length: c.width }, (_, x) => { let n = 0; for (let y = 0; y < c.height; y++) if (data[(y * c.width + x) * 4 + 3] > 40) n++; return n / c.height })
    })()`)
    const at = (bin) => heights[Math.round((bin / 255) * (heights.length - 1))]
    check(at(110) > 0.25, `中间调最高处只有画面高度的 ${Math.round(at(110) * 100)}%`)
    check(at(252) > at(110), '堆积的地方应该仍然最高')
    // 画布比外框高时，下半截被裁掉，矮的部分正好看不见
    const [canvas, box] = await page.eval(`['.histogram canvas', '.histogram'].map((s) => document.querySelector(s).getBoundingClientRect().height)`)
    check(canvas === box, `画布高 ${canvas}，外框高 ${box}，超出的部分看不见`)
    return { mid: at(110), pile: at(252) }
  })

  await step('当前照片被筛掉后，下一张、上一张从它原来的位置接着走', async () => {
    await openPhoto('w3')
    // 三星以上：w3 自己打成一星，就不在胶片条里了
    await page.eval(`(async () => { const { app } = ${S}; app.updateGrid({ minRating: 3, sort: 'name' }); await app.setRating('w3', 1); return true })()`)
    await page.settle()
    const strip = await page.eval(`[...document.querySelectorAll('.filmstrip-item')].map((e) => e.getAttribute('aria-label'))`)
    const name = 'IMG_0003'
    check(!strip.some((n) => n.startsWith(name)), 'w3 还在胶片条里')
    const says = await page.eval(`document.querySelector('.editor > .sr-only').textContent`)
    check(!/第 0 张/.test(says), `位置报成了：${says}`)
    const numbered = strip.filter((n) => n.startsWith('IMG_')).sort()
    const after = numbered.find((n) => n > name), prev = numbered.findLast((n) => n < name)
    const title = `document.querySelector('.editor-title').textContent.trim()`
    await page.eval(`document.activeElement?.blur(), true`)
    await page.key('ArrowRight')
    await page.settle()
    const right = await page.eval(title)
    check(right === after, `下一张应是 ${after}，实际 ${right}`)
    await page.eval(`${S}.app.navigate({ name: 'editor', projectId: 'p-weekend', photoId: 'w3' }), true`)
    await page.settle()
    await page.key('ArrowLeft')
    await page.settle()
    const left = await page.eval(title)
    check(left === (prev ?? 'IMG_0003.NEF'), `上一张应是 ${prev}，实际 ${left}`)
    return { says, right, left }
  })

  await step('按住看原图：松开就回来；窗口失去焦点也回来', async () => {
    await openPhoto('w2')
    const showing = () => page.eval(`!!document.querySelector('.badge-before')`)
    const p = await page.at('.editor-toolbar button[aria-label^="按住看原图"], .editor-toolbar button[aria-label^="看原图"]')
    await page.mouse('mousePressed', p)
    check(await showing(), '按下按钮没有显示原图')
    await page.mouse('mouseReleased', p)
    check(!(await showing()), '松开按钮还停在原图')
    await page.mouse('mousePressed', p)
    await page.mouse('mouseMoved', { x: p.x, y: p.y + 300 }, { button: 'left', buttons: 1 })
    await page.mouse('mouseReleased', { x: p.x, y: p.y + 300 })
    check(!(await showing()), '在按钮外面松开还停在原图')
    await page.eval(`document.activeElement?.blur(), true`)
    await page.key('\\', { phase: 'down' })
    check(await showing(), '按住反斜杠没有显示原图')
    await page.key('\\', { phase: 'up' })
    check(!(await showing()), '松开反斜杠还停在原图')
    await page.key('\\', { phase: 'down' })
    await page.eval(`window.dispatchEvent(new Event('blur')), true`)
    await sleep(100)
    check(!(await showing()), '按着时窗口失去焦点，卡在了原图')
    await page.key('\\', { phase: 'up' })
  })

  await step('滚轮以鼠标所在的位置为中心缩放', async () => {
    await openPhoto('w3', { before: SPY })
    // 鼠标下面是原图的哪一点（0～1）
    const under = (g, p) => ({ x: g.region.x + ((p.x - g.x) / g.w) * g.region.width, y: g.region.y + ((p.y - g.y) / g.h) * g.region.height })
    let g = await stage()
    const p = { x: Math.round(g.x + g.w * 0.3), y: Math.round(g.y + g.h * 0.35) }
    const want = under(g, p)
    const log = []
    for (const [n, deltaY] of [[1, -120], [2, -120], [3, -120], [4, 120], [5, -120]]) {
      await page.mouse('mouseWheel', p, { deltaX: 0, deltaY })
      await page.settle()
      g = await stage()
      const got = under(g, p)
      log.push({ n, zoom: await page.eval(`document.querySelector('.zoom-readout').textContent.trim()`), x: +got.x.toFixed(4), y: +got.y.toFixed(4) })
      // 允许两个屏幕像素的取整误差；画面还没铺满画布的方向是居中的，不检查
      if (g.region.width < 1) check(Math.abs(got.x - want.x) <= (2 / g.w) * g.region.width + 1e-4, `第 ${n} 次后横向偏了：${JSON.stringify({ want, log })}`)
      if (g.region.height < 1) check(Math.abs(got.y - want.y) <= (2 / g.h) * g.region.height + 1e-4, `第 ${n} 次后纵向偏了：${JSON.stringify({ want, log })}`)
    }
    check(g.region.width < 1 && g.region.height < 1, '没有放大到铺满画布，检查没有意义')
    return { want, log }
  })

  await step('适合窗口时点放大一定变大、点缩小一定变小（小图也一样）', async () => {
    const small = `{ const v = ${S}.backend.view, real = v.open; v.open = async (...a) => ({ ...(await real(...a)), width: 900, height: 600 }) }`
    const out = {}
    for (const [name, before] of [['大图', 'true'], ['小图', small]]) {
      await openPhoto('w3', { before: `${SPY}; ${before}` })
      const width = async () => { const g = await stage(); return g.w / g.region.width }
      const press = async (label) => {
        await page.eval(`document.querySelector('.editor-toolbar button[aria-label^="${label}"]').click(), true`)
        await page.settle()
        return width()
      }
      const fit = await width()
      const bigger = await press('放大')
      await press('适合窗口')
      const smaller = await press('缩小')
      out[name] = { fit: Math.round(fit), bigger: Math.round(bigger), smaller: Math.round(smaller) }
      check(bigger > fit && smaller < fit, JSON.stringify(out))
    }
    return out
  })

  // 下面两步故意让页面出错：把它们产生的错误单独收起来，不算页面自己的错误
  const mark = errors.length
  const PHOTO_PATH = 'D:\\Photos\\someone\\IMG_0001.CR3'
  await step('渲染出错：显示出错页，说得清、能重新载入；日志里没有路径和照片名', async () => {
    for (const lang of ['zh-CN', 'en']) {
      await page.fresh('#/grid/p-weekend', { lang })
      await page.eval(`Number.prototype.toLocaleString = () => { throw new TypeError(${JSON.stringify(`坏了 ${PHOTO_PATH}`)}) }, true`)
      await page.eval(`${S}.app.navigate({ name: 'home' }), true`)
      await sleep(400)
      await page.shot(path.join(OUT, `crash-${lang}.png`))
      const text = await page.eval('document.body.innerText.trim()')
      check(text.length > 0, '窗口空白')
      check(!text.includes('IMG_0001'), '出错页上有照片名')
      if (lang === 'en') check(!/[\u3400-\u9fff]/.test(text), `英文出错页有中文：${text}`)
      const audit = await page.eval(TEXT_AUDIT)
      check(audit.overflow.length === 0, JSON.stringify(audit.overflow))
      for (let i = 0; i < 5 && !(await page.eval(`document.activeElement?.tagName === 'BUTTON'`)); i++) await page.key('Tab')
      await page.key('Enter')
      await page.waitFor(`${S}?.app.state.ready === true && !!document.querySelector('.home')`, 15000, '重新载入后回到首页')
    }
    const log = errors.splice(mark)
    check(log.length > 0, '没有记日志')
    check(!log.some((l) => /someone|IMG_0001|[A-Za-z]:\\/.test(l)), `日志里有路径或照片名：${log.join(' | ')}`)
    return log
  })
  await step('没人接住的异常也记一条日志，页面照常', async () => {
    await page.fresh('#/')
    await page.eval(`setTimeout(() => { throw new RangeError(${JSON.stringify(PHOTO_PATH)}) }), void Promise.reject(new TypeError(${JSON.stringify(PHOTO_PATH)})), true`)
    await sleep(300)
    check(await page.eval(`!!document.querySelector('.home')`), '页面没了')
    // 浏览器自己也会报一次（带原文），只看界面记的那几条
    const log = errors.splice(mark).filter((l) => l.startsWith('界面出错'))
    check(log.some((l) => l.includes('RangeError')) && log.some((l) => l.includes('TypeError')), `记下的是：${log.join(' | ')}`)
    check(!log.some((l) => /someone|IMG_0001/.test(l)), '日志里有路径或照片名')
    return log
  })
  errors.splice(mark)
  report.editor = { steps, pass: steps.length === 10 && steps.every((s) => s.pass) }
}

async function taskExport(page, report) {
  const dir = path.join(OUT, 'export')
  await mkdir(dir, { recursive: true })
  const steps = []
  const audits = []
  const focusLog = []
  const ex = (expr) => page.eval(`(() => { const { app, exports, backend } = window.__shimmer; const d = exports.state.dialog, jobs = exports.state.jobs; return ${expr} })()`)
  const ready = () => page.waitFor('!!window.__shimmer.exports.state.dialog?.estimate', 5000, '导出窗口的估算')
  const step = async (name, f) => {
    try {
      steps.push({ name, pass: true, detail: (await f()) ?? null })
    } catch (e) {
      steps.push({ name, pass: false, detail: String(e.message ?? e) })
      throw e
    }
  }
  const look = async (name, lang, theme, width) => {
    await sleep(250)
    await page.shot(path.join(dir, `${name}-${lang}-${theme}-${width}.png`))
    const a = await page.eval(TEXT_AUDIT)
    audits.push(...(lang === 'en' ? a.cjk : []).map((x) => ({ name, lang, width, ...x })), ...a.overflow.map((x) => ({ name, lang, width, ...x })))
  }
  try {
    // 各种样子
    for (const [width, height, theme, lang] of [
      [1280, 800, 'light', 'zh-CN'],
      [1280, 800, 'dark', 'en'],
      [900, 700, 'light', 'en'],
    ]) {
      await step(`截图和文字检查 ${width} ${lang}`, async () => {
        await page.viewport(width, height)
        await page.fresh('#/edit/p-weekend/w2', { lang, theme })
        await page.key('e', { ctrl: true })
        await ready()
        await look('dialog', lang, theme, width)
        await page.eval(`window.__shimmer.backend.exportFreeBytes = 1e6, window.__shimmer.exports.update({ format: 'tiff', bitDepth: 16, colorSpace: 'proPhotoRgb', metadata: 'all', size: { mode: 'percent', value: 150, enlarge: false }, nameTemplate: '{date}-{name}-{seq}' }), true`)
        await page.waitFor('window.__shimmer.exports.state.dialog.estimate.freeBytes === 1e6')
        await look('dialog-all', lang, theme, width)
        await page.key('Escape')
        await page.waitFor('!window.__shimmer.exports.state.dialog')
        const item = { projectId: 'p-weekend', photoId: 'w1', fileName: 'DSC_0001_很长的文件名_a_very_long_file_name_for_checking.NEF' }
        const job = { total: 24, succeeded: 7, failures: [], current: item, progress: 0.31, unrecorded: 0, incomplete: 0 }
        const reasons = ['cancelled', 'originalMissing', 'notInProject', 'cannotOpen', 'editsUnreadable', 'noSpace', 'permissionDenied', 'unsupportedFolder', 'offline', 'timeout', 'folderMissing', 'badPath', 'tooLarge', 'outOfMemory', 'other', 'someFutureReason']
        const send = (s) => page.eval(`window.__shimmer.backend.setExportStatus(${JSON.stringify(s)}), true`)
        await send({ ...job, id: 101, phase: 'running' })
        await send({ ...job, id: 102, phase: 'waiting', succeeded: 0, progress: 0, current: null })
        await look('bar-running', lang, theme, width)
        await send({ ...job, id: 101, phase: 'finished', current: null, progress: 1, unrecorded: 2, incomplete: 3, succeeded: 9, failures: reasons.map((reason) => ({ ...item, fileName: reason === 'notInProject' ? '' : item.fileName, reason })) })
        await send({ ...job, id: 102, phase: 'cancelled', current: null })
        await look('bar-finished', lang, theme, width)
        await page.eval(`document.querySelector('.export-row .btn').click(), true`)
        await look('failures', lang, theme, width)
      })
    }
    // 只用键盘走一遍
    await page.viewport(1280, 800)
    await page.fresh('#/grid/p-weekend', { lang: 'zh-CN', theme: 'light' })
    await step('Ctrl+A 全选，Ctrl+E 打开导出窗口', async () => {
      await page.eval(`document.querySelector('.grid').focus(), true`)
      await page.key('a', { ctrl: true })
      await page.key('e', { ctrl: true })
      await ready()
      const n = await ex('d.photos.length')
      if (n < 5) throw new Error(`只有 ${n} 张`)
      return n
    })
    await step('Tab 走完窗口里的每一项，焦点都看得见；方向键换格式', async () => {
      const first = await page.eval(FOCUS_INFO)
      const seen = new Set()
      for (let i = 0; i < 24; i++) {
        const f = await page.eval(FOCUS_INFO)
        focusLog.push(f)
        const inside = await page.eval(`!!document.activeElement.closest('dialog')`)
        if (f.tag !== 'body' && !inside) throw new Error(`焦点跑到窗口外：${f.label}`)
        seen.add(f.label)
        if (f.label === 'JPEG') for (let k = 0; k < 2; k++) await page.key('ArrowRight')
        if (f.label === '开始导出') break
        await page.key('Tab')
      }
      if ((await ex('d.settings.format')) !== 'tiff') throw new Error('方向键没有换格式')
      if (!seen.has('开始导出')) throw new Error(`走不到“开始导出”：${[...seen]}`)
      return { first: first.label, stops: [...seen] }
    })
    await step('回车开始；导出时还能打星；做完看到结果', async () => {
      await page.eval('window.__shimmer.backend.latency = 0.2, true')
      await page.key('Enter')
      await page.waitFor('window.__shimmer.exports.state.jobs.length === 1')
      await page.waitFor(`!document.querySelector('dialog[open]')`)
      focusLog.push(await page.eval(FOCUS_INFO))
      await page.key('4')
      const rated = await ex('[app.photo(app.state.project.selected).rating, jobs[0].phase]')
      if (rated[0] !== 4 || !['waiting', 'running'].includes(rated[1])) throw new Error(`${rated}`)
      await page.waitFor(`window.__shimmer.exports.state.jobs[0].phase === 'finished'`, 20000)
      return ex('[jobs[0].succeeded, jobs[0].failures.length]')
    })
    await step('Tab 到进度条，收起结果', async () => {
      for (let i = 0; i < 40; i++) {
        await page.key('Tab')
        focusLog.push(await page.eval(FOCUS_INFO))
        if (await page.eval(`!!document.activeElement.closest('.export-bar') && document.activeElement.matches('.icon-btn')`)) break
      }
      await page.key('Enter')
      if ((await ex('jobs.length')) !== 0) throw new Error('没有收起')
    })
    await step('Ctrl 点、Shift 点多选，Esc 先取消多选', async () => {
      const ids = await page.eval(`[...document.querySelectorAll('.cell[data-photo]:not(.is-other)')].slice(0, 4).map((c) => c.dataset.photo)`)
      const click = async (id, modifiers) => {
        const p = await page.at(`[data-photo="${id}"] .thumb`)
        await page.mouse('mousePressed', p, { modifiers })
        await page.mouse('mouseReleased', p, { modifiers })
      }
      await click(ids[0], 0)
      await click(ids[2], 2)
      const two = await ex('app.state.project.multi.length')
      await click(ids[3], 8)
      const range = await ex('[...app.state.project.multi]')
      const label = await page.eval(`document.querySelector('.export-button').textContent`)
      await page.shot(path.join(dir, 'multi-zh-CN-light-1280.png'))
      await page.key('Escape')
      const after = await ex('[app.state.project.multi.length, app.state.route.name]')
      if (two !== 2 || range.length !== 2 || label !== '导出 2 张' || after[0] !== 0 || after[1] !== 'grid') throw new Error(JSON.stringify({ two, range, label, after }))
      return label
    })
  } catch {
    /* 失败的步骤已经记下 */
  }
  const invisible = focusLog.filter((f) => !f.visible)
  report.export = { steps, audits, invisibleFocus: invisible, pass: steps.length === 8 && steps.every((s) => s.pass) && audits.length === 0 && invisible.length === 0 }
}

async function taskRemote(page, report) {
  const dir = path.join(OUT, 'remote')
  await mkdir(dir, { recursive: true })
  const audits = []
  const problems = []
  const click = (text) => page.eval(`(() => { const b = [...document.querySelectorAll('.settings button, .remote-bar')].find((b) => ${JSON.stringify(text)}.includes(b.textContent.trim()) || ${JSON.stringify(text)}.includes(b.getAttribute('aria-label'))); if (!b) throw new Error('没有这个按钮'); b.click(); return true })()`)
  for (const [w, h] of [[1280, 800], [900, 700]])
    for (const lang of ['zh-CN', 'en'])
      for (const theme of THEMES) {
        await page.viewport(w, h)
        await page.fresh('#/settings', { lang, theme })
        const view = async (name) => {
          await sleep(300)
          await page.eval("document.querySelector('.remote-audit, .remote-code, .remote-port')?.closest('.panel').scrollIntoView({ block: 'start' }), true")
          await page.shot(path.join(dir, `${name}-${lang}-${theme}-${w}.png`))
          const a = await page.eval(TEXT_AUDIT)
          if (lang === 'zh-CN') a.cjk = []
          audits.push({ page: name, lang, theme, width: w, ...a })
        }
        if (await page.eval("!!document.querySelector('.remote-bar')")) problems.push('没打开时就有标识')
        await view('off')
        await click(['允许远程调试', 'Allow remote debugging'])
        await page.waitFor("!!document.querySelector('.remote-bar') && !!document.querySelector('.remote-code')", 5000, '打开后有标识和配对码')
        await click(['查看', 'Show'])
        await page.waitFor("!!document.querySelector('.remote-audit')", 5000, '审计日志')
        await view('on')
        // 标识在别的页面也在，点一下就关
        await page.eval("location.hash = '#/', true")
        await sleep(300)
        await page.shot(path.join(dir, `bar-${lang}-${theme}-${w}.png`))
        await page.eval("document.querySelector('.remote-bar').click(), true")
        await page.waitFor("!document.querySelector('.remote-bar')", 5000, '点标识后关闭')
      }
  const bad = audits.flatMap((a) => [...a.cjk, ...a.overflow].map((o) => ({ page: a.page, lang: a.lang, width: a.width, ...o })))
  report.remote = { screens: audits.length, problems, text: bad, pass: !problems.length && !bad.length }
}

async function taskPerf(page, report) {
  await page.viewport(1600, 1000)
  await page.fresh('#/grid/p-family', { lang: 'zh-CN', theme: 'dark' })
  await page.cdp.send('Performance.enable')
  // 每次测量前强制垃圾回收（连做两次，中间停一下，让终结器释放的对象也回收掉），再读已用堆和 DOM 节点数
  const heap = async () => {
    await page.cdp.send('HeapProfiler.collectGarbage')
    await sleep(100)
    await page.cdp.send('HeapProfiler.collectGarbage')
    const { metrics } = await page.cdp.send('Performance.getMetrics')
    const m = Object.fromEntries(metrics.map((x) => [x.name, x.value]))
    return { heapMB: +(m.JSHeapUsedSize / 1048576).toFixed(2), nodes: m.Nodes }
  }
  // 会随浏览增长的容器：界面的缩略图缓存（有上限）、假后端里的编辑文档数
  const counts = () =>
    page.eval(`(() => {
      const s = window.__shimmer
      return { thumbCache: s.thumbs?.size ?? null, fakeEngines: s.backend.engineCount ?? null }
    })()`)
  const measure = async () => ({ ...(await heap()), ...(await counts()) })
  const photos = await page.eval(`window.__shimmer.app.state.project.photos.length`)
  const before = await measure()
  const scroll = (seconds) =>
    page.eval(`new Promise((resolve) => {
      const el = document.querySelector('.grid-scroller')
      const max = el.scrollHeight - el.clientHeight
      const frames = []
      let cells = 0
      const t0 = performance.now()
      let last = t0
      const tick = (now) => {
        frames.push(now - last)
        last = now
        const k = Math.min(1, (now - t0) / ${seconds * 1000})
        el.scrollTop = (k < 0.5 ? k * 2 : 2 - k * 2) * max
        cells = Math.max(cells, document.querySelectorAll('.cell').length)
        if (k < 1) requestAnimationFrame(tick)
        else {
          frames.shift()
          const sorted = [...frames].sort((a, b) => a - b)
          const pct = (p) => +sorted[Math.min(sorted.length - 1, Math.floor(sorted.length * p))].toFixed(1)
          resolve({ frames: frames.length, maxScroll: max, avgMs: +(frames.reduce((a, b) => a + b, 0) / frames.length).toFixed(1), p50: pct(0.5), p95: pct(0.95), worst: +sorted[sorted.length - 1].toFixed(1), over50ms: frames.filter((f) => f > 50).length, maxCells: cells })
        }
      }
      requestAnimationFrame(tick)
    })`)
  // 基线：不滚动时同一个页面的帧间隔。无头浏览器的帧节奏本身就不是 60Hz，滚动的数要和它比
  const idle = await page.eval(`new Promise((resolve) => {
    const frames = []
    let last = performance.now()
    const t0 = last
    const tick = (now) => {
      frames.push(now - last)
      last = now
      if (now - t0 < 2000) requestAnimationFrame(tick)
      else {
        frames.shift()
        const sorted = [...frames].sort((a, b) => a - b)
        resolve({ frames: frames.length, p50: +sorted[Math.floor(sorted.length / 2)].toFixed(1), p95: +sorted[Math.floor(sorted.length * 0.95)].toFixed(1) })
      }
    }
    requestAnimationFrame(tick)
  })`)
  const passes = []
  for (let i = 0; i < ROUNDS; i++) {
    passes.push(await scroll(6))
    await sleep(1500)
    passes[i].after = await measure()
  }
  // 再滚两遍，缩略图不在页面线程里画（假数据层的画图在真程序里由内核线程做），量界面本身的开销
  await page.eval(`window.__shimmer.backend.thumbStub = true; window.__shimmer.app.bumpThumbs?.(); true`)
  const uiOnly = []
  for (let i = 0; i < 2; i++) {
    uiOnly.push(await scroll(6))
    await sleep(1000)
    uiOnly[i].after = await measure()
  }
  await page.eval(`window.__shimmer.backend.thumbStub = false; true`)
  const thumbs = await page.eval(`window.__shimmer && document.querySelectorAll('.cell').length`)
  report.perf = {
    photos,
    cellsInDom: thumbs,
    before,
    idle,
    passes,
    uiOnly,
    note: '无头浏览器、没有显卡，帧时间只能说明趋势；实机流畅度要在 Windows 实机上看（V8 的人工部分）',
  }
}

async function taskMock(page, report) {
  if (!existsSync(MOCK)) {
    report.mock = { skipped: '找不到样稿' }
    return
  }
  const dir = path.join(OUT, 'mock')
  await mkdir(dir, { recursive: true })
  const url = pathToFileURL(MOCK).href
  for (const size of SIZES)
    for (const theme of THEMES)
      for (const p of PAGES.filter((x) => x.mock)) {
        await page.viewport(size.w, size.h)
        await page.goto(url)
        await page.eval(`document.documentElement.dataset.theme = ${JSON.stringify(theme)}; document.documentElement.dataset.platform = 'win'; document.body.dataset.view = ${JSON.stringify(p.mock)}; true`)
        await sleep(400)
        await page.shot(path.join(dir, `${p.id}-${theme}-${size.w}.png`))
      }
  report.mock = { dir: 'mock' }
  await writeCompare()
}

/** 第二批调色工具（CORE-20261225-02 V7、V8）：截图、文字检查，鼠标和键盘各操作一遍 */
async function taskTools(page, report) {
  const steps = []
  const audits = []
  const check = (ok, what) => {
    if (!ok) throw new Error(what)
  }
  const step = async (name, f) => {
    try {
      steps.push({ name, pass: true, detail: await f() })
    } catch (e) {
      steps.push({ name, pass: false, detail: String(e.message ?? e) })
    }
  }
  const S = 'window.__shimmer'
  const TOOLS = ['calibration', 'curve', 'hsl', 'blackWhite', 'colorGrading', 'grain'].map((n) => 'adjust.' + n)
  // 打开几组、收起其余的；照片用没有改动过的 w3
  const open = async (groups, { lang = 'zh-CN', theme = 'light' } = {}) => {
    const collapsed = ['adjust.whiteBalance', 'adjust.tone', 'adjust.color', ...groups.map((g) => 'open:' + g)]
    await page.fresh('#/', { lang, theme })
    await page.eval(`${S}.app.updateSettings({ collapsedGroups: ${JSON.stringify(collapsed)} }), true`)
    await page.eval(`location.hash = '#/edit/p-weekend/w3', true`)
    await page.waitFor(`${S}.editor.state.status === 'ready'`)
    await page.settle()
  }
  const state = () => page.eval(`(() => { const d = ${S}.editor.state.doc; return { undo: d.history.canUndo, revision: d.revision, ops: Object.fromEntries((d.document.layers[0].content.operations ?? []).map((o) => [o.type, o.params])) } })()`)
  const undo = async () => {
    await page.eval('document.activeElement?.blur(), true')
    await page.key('z', { ctrl: true })
    await sleep(300)
    return state()
  }
  const drag = async (sel, from, to, count = 6) => {
    const a = await page.at(sel, ...from)
    const b = await page.at(sel, ...to)
    await page.mouse('mousePressed', a)
    for (let i = 1; i <= count; i++) await page.mouse('mouseMoved', { x: a.x + ((b.x - a.x) * i) / count, y: a.y + ((b.y - a.y) * i) / count }, { button: 'left', buttons: 1 })
    await page.mouse('mouseReleased', b)
    await sleep(300)
  }
  const near = (a, b, tol = 0.02) => Math.abs(a - b) <= tol

  // 截图：六组全打开，窗口拉高到放得下
  for (const theme of THEMES)
    for (const lang of ['zh-CN', 'en']) {
      await page.viewport(1280, 2000)
      await open(TOOLS, { lang, theme })
      await page.eval(`(async () => { const e = ${S}.editor
        e.setParams('base', 'adjust.curve', { rgb: [[0, 0], [0.25, 0.17], [0.75, 0.85], [1, 1]], blue: [[0, 0.1], [1, 0.9]] })
        e.setParams('base', 'adjust.hsl', { hueGreen: -30, saturationBlue: 40 })
        e.setParams('base', 'adjust.colorGrading', { shadowsHue: 220, shadowsSaturation: 40, highlightsHue: 40, highlightsSaturation: 55 })
        e.setParams('base', 'adjust.grain', { amount: 40 }); await e.idle(); return true })()`)
      await page.settle()
      await page.shot(path.join(OUT, `tools-${lang}-${theme}.png`))
      const a = await page.eval(TEXT_AUDIT)
      if (lang === 'zh-CN') a.cjk = []
      audits.push({ lang, theme, ...a })
      await page.eval(`document.getElementById('insp-tab-record').click(), true`)
      await page.settle()
      await page.shot(path.join(OUT, `tools-record-${lang}-${theme}.png`))
      const r = await page.eval(TEXT_AUDIT)
      if (lang === 'zh-CN') r.cjk = []
      audits.push({ page: 'record', lang, theme, ...r })
    }
  await step('文字：英文不残留中文，不溢出、不截断', async () => {
    const bad = audits.flatMap((a) => [...a.cjk, ...a.overflow].map((x) => ({ lang: a.lang, theme: a.theme, page: a.page, ...x })))
    check(bad.length === 0, JSON.stringify(bad.slice(0, 12)))
    return `${audits.length} 屏`
  })

  await page.viewport(1280, 900)
  await step('默认只展开原来三组', async () => {
    await page.fresh('#/edit/p-weekend/w3')
    const groups = await page.eval(`[...document.querySelectorAll('.inspector .group')].map((g) => ({ name: g.querySelector('.group-title').textContent, open: g.classList.contains('is-open') }))`)
    check(groups.length === 9 && groups.filter((g) => g.open).length === 3, JSON.stringify(groups))
    return groups.map((g) => (g.open ? g.name : `（${g.name}）`)).join(' ')
  })
  const rgb = (s) => s.ops['adjust.curve']?.rgb
  await step('曲线：点空白处加点并接着拖，一步撤销', async () => {
    await open(['adjust.curve'])
    await drag('.curve', [0.5, 0.5], [0.4, 0.3])
    const s = await state()
    check(rgb(s)?.length === 3 && near(rgb(s)[1][0], 0.4) && near(rgb(s)[1][1], 0.7), JSON.stringify(rgb(s)))
    const u = await undo()
    check(!u.undo && !u.ops['adjust.curve'], '撤销一次没有回到拖之前')
    return rgb(s)
  })
  await step('曲线：拖已有的点；双击删点；分通道互不影响', async () => {
    await open(['adjust.curve'])
    await drag('.curve', [0.5, 0.5], [0.5, 0.3])
    await sleep(700)
    await drag('.curve', [0.5, 0.3], [0.6, 0.2])
    const moved = rgb(await state())
    check(moved.length === 3 && near(moved[1][0], 0.6) && near(moved[1][1], 0.8), `拖点：${JSON.stringify(moved)}`)
    await sleep(700)
    const p = await page.at('.curve', 0.6, 0.2)
    for (const clickCount of [1, 2]) for (const type of ['mousePressed', 'mouseReleased']) await page.mouse(type, p, { clickCount })
    await sleep(300)
    check(rgb(await state()).length === 2, '双击没有删掉点')
    await page.eval(`document.querySelectorAll('.curve-editor [role=radio]')[1].click(), true`)
    await drag('.curve', [0.5, 0.5], [0.5, 0.6])
    const s = await state()
    check(s.ops['adjust.curve'].red.length === 3 && rgb(s).length === 2, '红色通道没有单独改')
    return s.ops['adjust.curve'].red
  })
  await step('曲线：只用键盘加点、挪点、删点', async () => {
    await open(['adjust.curve'])
    await page.eval(`document.querySelectorAll('.curve-foot button')[0].focus(), true`)
    await page.key('Enter')
    await sleep(200)
    const f = await page.eval(FOCUS_INFO)
    check(f.role === 'slider' && f.visible, `加点后焦点不在点上或看不见：${JSON.stringify(f)}`)
    for (const [k, o] of [['ArrowUp', { shift: true }], ['ArrowUp', { shift: true }], ['ArrowLeft', {}]]) await page.key(k, o)
    await sleep(900)
    const s = rgb(await state())
    check(s.length === 3 && near(s[1][1], 0.5 + 20 / 255, 0.003) && near(s[1][0], 0.5 - 1 / 255, 0.003), JSON.stringify(s))
    check(await page.eval(`${S}.app.state.route.photoId === 'w3'`), '方向键把照片翻走了')
    await page.shot(path.join(OUT, 'tools-curve-focus.png'))
    await page.key('Delete')
    await sleep(300)
    check(rgb(await state()).length === 2, 'Delete 没有删掉点')
    let u = await undo()
    u = await undo()
    check(rgb(u).length === 3 && rgb(u)[1][1] === 0.5, `连续按键应当是一步：${JSON.stringify(rgb(u))}`)
    return s
  })
  await step('曲线：首尾两个点删不掉，双击、按键、按钮都一样', async () => {
    await open(['adjust.curve'])
    await drag('.curve', [0.5, 0.5], [0.5, 0.3])
    await sleep(700)
    for (const [x, y] of [[0, 1], [1, 0]]) {
      const p = await page.at('.curve', x, y)
      for (const clickCount of [1, 2]) for (const type of ['mousePressed', 'mouseReleased']) await page.mouse(type, p, { clickCount })
      await sleep(700)
    }
    check(rgb(await state()).length === 3, '双击删掉了首尾的点')
    for (const i of [0, 2]) {
      await page.eval(`document.querySelector('.curve [data-point="${i}"]').focus(), true`)
      await sleep(100)
      check(await page.eval(`document.querySelectorAll('.curve-foot button')[1].disabled`), `选中第 ${i + 1} 个点时"删点"按钮还能按`)
      for (const k of ['Delete', 'Backspace']) await page.key(k)
      await sleep(200)
    }
    const s = rgb(await state())
    check(s.length === 3 && s[0][0] === 0 && s[2][0] === 1, `按键删掉了首尾的点：${JSON.stringify(s)}`)
    return s
  })
  await step('色轮：拖一次是一步，双击复位也是一步，方向键能调', async () => {
    await open(['adjust.colorGrading'])
    await drag('.wheel', [0.5, 0.5], [0.5, 0.25])
    let g = (await state()).ops['adjust.colorGrading']
    check(near(g.shadowsHue, 90, 2) && near(g.shadowsSaturation, 50, 3), JSON.stringify(g))
    const got = { hue: g.shadowsHue, saturation: g.shadowsSaturation }
    const u = await undo()
    check(!u.undo && !u.ops['adjust.colorGrading'], '撤销一次没有回到拖之前')
    await page.eval(`document.querySelectorAll('.wheel')[2].focus(), true`)
    await page.key('ArrowUp', { shift: true })
    await page.key('ArrowUp', { shift: true })
    await page.key('ArrowRight', { shift: true })
    await sleep(900)
    g = (await state()).ops['adjust.colorGrading']
    check(g.highlightsHue === 10 && g.highlightsSaturation === 20, `方向键：${JSON.stringify(g)}`)
    const p = await page.at('.wheel-box:nth-child(3) .wheel', 0.7, 0.7)
    for (const clickCount of [1, 2]) for (const type of ['mousePressed', 'mouseReleased']) await page.mouse(type, p, { clickCount })
    await sleep(300)
    g = (await state()).ops['adjust.colorGrading']
    check(g.highlightsSaturation === 0, `双击没有复位：${JSON.stringify(g)}`)
    g = (await undo()).ops['adjust.colorGrading']
    check(g?.highlightsHue === 10 && g.highlightsSaturation === 20, `撤销一次没有回到双击之前：${JSON.stringify(g)}`)
    return got
  })
  await step('HSL：三页各八条，拖一条是一步', async () => {
    await open(['adjust.hsl'])
    const counts = []
    for (let i = 0; i < 3; i++) {
      await page.eval(`document.querySelectorAll('.tool-pages [role=radio]')[${i}].click(), true`)
      await sleep(100)
      counts.push(await page.eval(`document.querySelectorAll('.tool-pages .slider-row').length`))
      await page.shot(path.join(OUT, `tools-hsl-${i}.png`))
    }
    check(counts.every((n) => n === 8), JSON.stringify(counts))
    await drag('.tool-pages .slider-row:nth-of-type(3) .slider', [0.5, 0.5], [0.8, 0.5])
    const h = (await state()).ops['adjust.hsl']
    const changed = Object.entries(h ?? {}).filter(([, v]) => v !== 0)
    check(changed.length === 1 && changed[0][0].startsWith('luminance') && changed[0][1] > 20, JSON.stringify(changed))
    const u = await undo()
    check(!u.undo, '拖一条应当是一步')
    return changed
  })
  await step('黑白、校准、颗粒：普通滑块；复位、停用', async () => {
    await open(['adjust.blackWhite', 'adjust.calibration', 'adjust.grain'])
    const rows = await page.eval(`document.querySelectorAll('.inspector .group.is-open .slider-row').length`)
    check(rows === 9 + 7 + 3, `${rows} 条滑块`)
    await page.eval(`(async () => { ${S}.editor.setParams('base', 'adjust.blackWhite', { amount: 100 }); await ${S}.editor.idle(); return true })()`)
    await page.settle()
    await page.shot(path.join(OUT, 'tools-black-white.png'))
    const reset = await page.eval(`(() => { const g = [...document.querySelectorAll('.inspector .group')].find((x) => x.querySelector('.dot')); const b = g.querySelector('.chip'); const was = b.disabled; b.click(); return was })()`)
    await sleep(300)
    check(reset === false && (await state()).ops['adjust.blackWhite'].amount === 0, '复位没有生效')
    return rows
  })
  report.tools = { steps, pass: steps.every((s) => s.pass) }
}

async function writeCompare() {
  const rows = []
  for (const p of PAGES.filter((x) => x.mock))
    for (const size of SIZES)
      for (const theme of THEMES)
        rows.push(`<tr><th colspan="2">${p.id} · ${theme} · ${size.w}</th></tr>
<tr><td><img src="shots/${p.id}-zh-CN-${theme}-${size.w}.png" alt="正式界面"></td><td><img src="mock/${p.id}-${theme}-${size.w}.png" alt="样稿"></td></tr>`)
  const extra = ['states-zh-CN-light-1280', 'states-zh-CN-dark-1280', 'editor-record-zh-CN-light-1280', 'home-en-light-1280', 'grid-en-dark-1280', 'editor-en-light-1280', 'settings-en-dark-1280', 'home-en-light-900', 'grid-en-light-900', 'editor-en-light-900']
  const html = `<!doctype html><html lang="zh-CN"><meta charset="utf-8"><title>正式界面与样稿对照</title>
<style>body{font:14px system-ui,sans-serif;margin:16px;background:#f4f4f4}table{border-collapse:collapse;width:100%}td{width:50%;vertical-align:top;padding:4px}th{text-align:left;padding:16px 4px 4px;font-size:16px}img{width:100%;border:1px solid #ccc}h2{margin-top:32px}.cap td{font-weight:600}</style>
<h1>正式界面（左，假数据）与样稿（右）</h1>
<p>截图由 tools/dev/ui-browser.mjs 生成：Edge 无头模式，设备像素比 1。画面全是程序生成的图形。样稿的窗口控制区按 Windows 显示；正式界面用系统标题栏，截图里没有。</p>
<table><tr class="cap"><td>正式界面</td><td>样稿</td></tr>${rows.join('\n')}</table>
<h2>其他截图（状态展示页、记录页签、英文、窄窗口）</h2>
${extra.map((f) => `<h3>${f}</h3><img src="shots/${f}.png" alt="${f}">`).join('\n')}
</html>`
  await writeFile(path.join(OUT, 'compare.html'), html)
}

// ---------- 主流程 ----------
if (!existsSync(path.join(DIST, 'index.html'))) throw new Error('没有找到界面的生产构建，先在 src/app/ui 里运行 pnpm build')
await mkdir(OUT, { recursive: true })
const server = await serve(DIST)
const base = `http://127.0.0.1:${server.address().port}`
const profile = path.join(OUT, 'browser-profile')
const { proc, cdp, exe } = await launch(profile)
const page = new Page(cdp, base)
const errors = []
cdp.on('Runtime.exceptionThrown', (e) => errors.push(e.exceptionDetails?.exception?.description ?? e.exceptionDetails?.text))
cdp.on('Runtime.consoleAPICalled', (e) => {
  if (e.type === 'error') errors.push(e.args.map((a) => a.value ?? a.description).join(' '))
})
const report = { browser: path.basename(exe), started: new Date().toISOString(), tasks }
try {
  if (tasks.includes('shots') || tasks.includes('text')) await taskShots(page, report, tasks.includes('text'))
  if (tasks.includes('keyboard')) await taskKeyboard(page, report)
  if (tasks.includes('keyboard')) await taskFolders(page, report)
  if (tasks.includes('keyboard')) await taskHome(page, report)
  if (tasks.includes('keyboard')) await taskUnsaved(page, report)
  if (tasks.includes('editor')) await taskEditor(page, report, errors)
  if (tasks.includes('tools')) await taskTools(page, report)
  if (tasks.includes('export')) await taskExport(page, report)
  if (REMOTE) await taskRemote(page, report)
  if (tasks.includes('perf')) await taskPerf(page, report)
  if (tasks.includes('mock')) await taskMock(page, report)
} finally {
  report.pageErrors = errors
  report.finished = new Date().toISOString()
  await writeFile(path.join(OUT, 'report.json'), JSON.stringify(report, null, 2))
  cdp.close()
  proc.kill()
  server.close()
  await sleep(500)
  await rm(profile, { recursive: true, force: true, maxRetries: 5, retryDelay: 300 }).catch(() => {})
}
const failed = [report.text && !report.text.pass && 'text', report.keyboard && !report.keyboard.pass && 'keyboard', report.folders && !report.folders.pass && 'folders', report.home && !report.home.pass && 'home', report.unsaved && !report.unsaved.pass && 'unsaved', report.editor && !report.editor.pass && 'editor', report.tools && !report.tools.pass && 'tools', report.export && !report.export.pass && 'export', report.remote && !report.remote.pass && 'remote', errors.length && 'page-errors'].filter(Boolean)
console.log(JSON.stringify({ out: OUT, text: report.text?.pass, cjk: report.text?.cjkResidue.length, overflow: report.text?.overflow.length, keyboard: report.keyboard?.pass, folders: report.folders?.pass, home: report.home?.pass, unsaved: report.unsaved?.pass, editor: report.editor?.pass, tools: report.tools?.pass, export: report.export?.pass, remote: report.remote?.pass, idle: report.perf?.idle, perf: report.perf?.passes?.map((p) => ({ p95: p.p95, cells: p.maxCells, heap: p.after.heapMB })), uiOnly: report.perf?.uiOnly?.map((p) => ({ p50: p.p50, p95: p.p95, worst: p.worst })), pageErrors: errors.length }, null, 1))
process.exit(failed.length ? 1 : 0)
