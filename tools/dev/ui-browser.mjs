#!/usr/bin/env node
// 用本机已经装好的 Edge 或 Chrome（无头模式）打开界面的生产构建（src/app/ui/dist，假数据），做截图和自动检查：
//   shots     各页面 × 浅色/深色 × 1280/1600 × 中文/英文 的截图（UI-20261216-02 V3）
//   text      英文界面不残留中文、文字不溢出不截断（V4；中文界面也查溢出）
//   keyboard  只用键盘：打开文件夹 → 选照片 → 打星、标旗 → 进编辑 → 拖滑块 → 撤销 → 返回（V5），每一步焦点都可见；
//             再用键盘在子文件夹里进两层、逐层回来，焦点一直留在网格上（V13 的浏览器部分）；
//             首页从最近项目里移除：鼠标点移除不打开项目、双击只移除一张，键盘移除后焦点不丢（V15 的浏览器部分）
//   perf      一万张照片的网格滚动：单元格数量、帧时间、内存（V8）
//   mock      样稿 prototypes/ui-mock/index.html 的同尺寸截图，和正式界面并排的对照页 compare.html
// 不下载浏览器，也不访问网络：页面由本脚本在 127.0.0.1 上提供，找不到浏览器就报错退出。
// 用法：node tools/dev/ui-browser.mjs --out .tmp/<ChangeId>/<RunId> [--tasks shots,text,keyboard,perf,mock] [--rounds 3] [--browser <exe>]
import { spawn } from 'node:child_process'
import { existsSync } from 'node:fs'
import { mkdir, readFile, rm, writeFile } from 'node:fs/promises'
import { createServer } from 'node:http'
import path from 'node:path'
import { fileURLToPath, pathToFileURL } from 'node:url'

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..', '..')
const DIST = path.join(ROOT, 'src', 'app', 'ui', 'dist')
const MOCK = path.join(ROOT, 'prototypes', 'ui-mock', 'index.html')
const ALL_TASKS = ['shots', 'text', 'keyboard', 'perf', 'mock']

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
for (const t of tasks) if (!ALL_TASKS.includes(t)) throw new Error(`不认识的任务 ${t}`)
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
    await this.eval(`location.hash = ${JSON.stringify(hash)}, true`)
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
  async key(key, { ctrl = false, shift = false } = {}) {
    const K = {
      Tab: [9, 'Tab'],
      Enter: [13, 'Enter', '\r'],
      Escape: [27, 'Escape'],
      ' ': [32, 'Space', ' '],
      ArrowLeft: [37, 'ArrowLeft'],
      ArrowUp: [38, 'ArrowUp'],
      ArrowRight: [39, 'ArrowRight'],
      ArrowDown: [40, 'ArrowDown'],
    }
    let [code, name, text] = K[key] ?? []
    if (code === undefined) {
      if (/^[a-z]$/.test(key)) [code, name, text] = [key.toUpperCase().charCodeAt(0), `Key${key.toUpperCase()}`, key]
      else if (/^[0-9]$/.test(key)) [code, name, text] = [key.charCodeAt(0), `Digit${key}`, key]
      else throw new Error(`不支持的按键 ${key}`)
    }
    const modifiers = (ctrl ? 2 : 0) | (shift ? 8 : 0)
    const base = { key, code: name, windowsVirtualKeyCode: code, nativeVirtualKeyCode: code, modifiers }
    await this.cdp.send('Input.dispatchKeyEvent', { type: text && !ctrl ? 'keyDown' : 'rawKeyDown', ...base, ...(text && !ctrl ? { text, unmodifiedText: text } : {}) })
    await this.cdp.send('Input.dispatchKeyEvent', { type: 'keyUp', ...base })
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
  const sel = 'button, label, h1, h2, h3, b, small, .tag, .badge, .chip, .hint, .nav-label, .seg-item, .btn-text, .toast-text, .banner-text, .empty-title, .empty-body, .slider-label, .menu-label, .srow-value, .card-line, .item-text b, .item-text small, dt, kbd, option'
  for (const el of document.querySelectorAll(sel)) {
    // 只给读屏软件看的文字（.sr-only）本来就藏起来，不算被截断
    if (!visible(el) || inUser(el) || el.closest('.sr-only')) continue
    const s = getComputedStyle(el)
    const r = el.getBoundingClientRect()
    if (r.right > W + 1 && !el.closest('.grid-scroller, .filmstrip, .content, .pane, .menu')) overflow.push({ where: label(el), kind: 'outside-window', text: el.textContent.trim().slice(0, 40) })
    const clipped = el.scrollWidth > el.clientWidth + 1 && el.clientWidth > 0
    const ellipsis = s.textOverflow === 'ellipsis' || [...el.querySelectorAll('*')].some((c) => getComputedStyle(c).textOverflow === 'ellipsis')
    if (clipped && !ellipsis && s.overflowX !== 'auto' && s.overflowX !== 'scroll') overflow.push({ where: label(el), kind: 'clipped', text: el.textContent.trim().slice(0, 40), scroll: el.scrollWidth, client: el.clientWidth })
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
  report.keyboard = { steps, focusStops: focusLog.length, invisibleFocus: invisible, pass: steps.every((s) => s.pass) && invisible.length === 0 && steps.length === 10 }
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
const failed = [report.text && !report.text.pass && 'text', report.keyboard && !report.keyboard.pass && 'keyboard', report.folders && !report.folders.pass && 'folders', report.home && !report.home.pass && 'home', errors.length && 'page-errors'].filter(Boolean)
console.log(JSON.stringify({ out: OUT, text: report.text?.pass, cjk: report.text?.cjkResidue.length, overflow: report.text?.overflow.length, keyboard: report.keyboard?.pass, folders: report.folders?.pass, home: report.home?.pass, idle: report.perf?.idle, perf: report.perf?.passes?.map((p) => ({ p95: p.p95, cells: p.maxCells, heap: p.after.heapMB })), uiOnly: report.perf?.uiOnly?.map((p) => ({ p50: p.p50, p95: p.p95, worst: p.worst })), pageErrors: errors.length }, null, 1))
process.exit(failed.length ? 1 : 0)
