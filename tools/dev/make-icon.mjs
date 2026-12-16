// 画应用图标的源图（1024×1024 PNG），颜色取自设计 token。只用 Node 自带模块。
// 这是 N03 定下正式图标之前的占位图标：圆角方块上一道斜向的光。
//   node tools/dev/make-icon.mjs <输出.png>
// 然后用 Tauri 命令行（离线）生成各尺寸：
//   cd src/app/src-tauri && node ../ui/node_modules/@tauri-apps/cli/tauri.js icon <输出.png> -o icons
// 生成后只保留 tauri.conf.json 里用到的几个文件。
import { readFileSync, writeFileSync } from 'node:fs'
import { deflateSync } from 'node:zlib'

const out = process.argv[2]
if (!out) {
  console.error('用法：node tools/dev/make-icon.mjs <输出.png>')
  process.exit(2)
}

const tokens = JSON.parse(readFileSync(new URL('../../src/app/ui/tokens/tokens.json', import.meta.url), 'utf8'))
const hex = (s) => s.match(/^#(..)(..)(..)$/).slice(1).map((h) => parseInt(h, 16))
const base = hex(tokens.semantic.color.accent.light)
const glow = hex(tokens.semantic.color['accent-hover'].dark)
const light = hex(tokens.semantic.color['on-accent'].light)

const N = 1024
const margin = 100
const radius = 180
const px = Buffer.alloc(N * N * 4)
const smooth = (e0, e1, x) => {
  const t = Math.min(1, Math.max(0, (x - e0) / (e1 - e0)))
  return t * t * (3 - 2 * t)
}
for (let y = 0; y < N; y++) {
  for (let x = 0; x < N; x++) {
    // 圆角方块的有向距离，边缘做 1.5 像素的抗锯齿
    const qx = Math.abs(x + 0.5 - N / 2) - (N / 2 - margin - radius)
    const qy = Math.abs(y + 0.5 - N / 2) - (N / 2 - margin - radius)
    const d = Math.hypot(Math.max(qx, 0), Math.max(qy, 0)) + Math.min(Math.max(qx, qy), 0) - radius
    const alpha = 1 - smooth(-1.5, 0, d)
    // 底色从上到下由 accent 过渡到更亮的 accent
    const v = y / N
    let c = base.map((b, i) => b + (glow[i] - b) * v * 0.6)
    // 一道斜向的光
    const band = (x - y) / Math.SQRT2
    const streak = Math.exp(-((band / 70) ** 2)) * 0.85 + Math.exp(-(((band - 190) / 26) ** 2)) * 0.5
    c = c.map((ch, i) => ch + (light[i] - ch) * Math.min(1, streak))
    const o = (y * N + x) * 4
    px[o] = Math.round(c[0])
    px[o + 1] = Math.round(c[1])
    px[o + 2] = Math.round(c[2])
    px[o + 3] = Math.round(alpha * 255)
  }
}

function crc32(buf) {
  let c = ~0
  for (const b of buf) {
    c ^= b
    for (let k = 0; k < 8; k++) c = (c >>> 1) ^ (0xedb88320 & -(c & 1))
  }
  return ~c >>> 0
}
function chunk(type, data) {
  const len = Buffer.alloc(4)
  len.writeUInt32BE(data.length)
  const body = Buffer.concat([Buffer.from(type, 'ascii'), data])
  const crc = Buffer.alloc(4)
  crc.writeUInt32BE(crc32(body))
  return Buffer.concat([len, body, crc])
}
const ihdr = Buffer.alloc(13)
ihdr.writeUInt32BE(N, 0)
ihdr.writeUInt32BE(N, 4)
ihdr.set([8, 6, 0, 0, 0], 8)
const raw = Buffer.alloc(N * (N * 4 + 1))
for (let y = 0; y < N; y++) px.copy(raw, y * (N * 4 + 1) + 1, y * N * 4, (y + 1) * N * 4)
const png = Buffer.concat([
  Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
  chunk('IHDR', ihdr),
  chunk('IDAT', deflateSync(raw, { level: 9 })),
  chunk('IEND', Buffer.alloc(0)),
])
writeFileSync(out, png)
console.log(`已写入 ${out}（${png.length} 字节）`)
