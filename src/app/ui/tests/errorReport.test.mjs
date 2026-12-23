// 界面程序错误的日志：记得到在哪里出的错，记不到说明文字里的照片名和路径
import assert from 'node:assert/strict'
import test from 'node:test'
import { describeError, errorReporter } from '../src/errorReport.ts'

const SECRET = ['D:\\Photos\\someone\\IMG_0001.CR3', '/Volumes/someone/IMG_0001.CR3', 'IMG_0001.CR3 打不开\n    at someone (D:\\Photos\\someone\\a.js:1:2)']
const make = (Type, message, frames) => Object.assign(new Type(message), { stack: `${Type.name}: ${message}\n${frames}` })
const chromium = '    at Histogram (http://tauri.localhost/assets/index-AbC1.js:9:1234)\n    at http://tauri.localhost/assets/index-AbC1.js:9:99\n    at async Object.open (http://tauri.localhost/assets/index-AbC1.js:3:7)'
const webkit = 'Histogram@tauri://localhost/assets/index-AbC1.js:9:1234\n@tauri://localhost/assets/index-AbC1.js:9:99'

test('记错误的种类和调用位置，两种浏览器内核的写法都认', () => {
  assert.equal(describeError(make(TypeError, 'x', chromium)), 'TypeError < Histogram index-AbC1.js:9:1234 < ? index-AbC1.js:9:99 < async Object.open index-AbC1.js:3:7')
  const safari = Object.assign(new RangeError('x'), { stack: webkit })
  assert.equal(describeError(safari), 'RangeError < Histogram index-AbC1.js:9:1234 < ? index-AbC1.js:9:99')
})

test('说明文字、抛出的不是错误对象、错误名：都不带出照片名和路径', () => {
  for (const s of SECRET)
    for (const e of [make(Error, s, chromium), s, { message: s }, null, undefined, 42, Object.assign(new Error('x'), { name: s }), Object.assign(new Error(s), { stack: undefined })]) {
      const text = describeError(e)
      assert.ok(!/someone|IMG_0001|[A-Za-z]:\\|\/Volumes/.test(text), text)
      assert.ok(text)
    }
})

test('同一处反复出错只记一次，总数有上限', () => {
  const log = []
  const report = errorReporter((m) => log.push(m))
  const e = make(Error, 'x', chromium)
  report('render', e)
  report('render', e)
  assert.equal(log.length, 1)
  assert.ok(log[0].startsWith('界面出错（render）：Error < Histogram'))
  for (let i = 0; i < 100; i++) report('error', make(Error, 'x', `    at f${i} (http://h/a.js:1:${i})`))
  assert.equal(log.length, 20)
})
