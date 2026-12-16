// node --test 运行。Node 22.18 起能直接加载 .ts（只去掉类型）
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { test } from 'node:test'
import { LOCALES, format, pickLocale } from '../src/locale.ts'

const load = (locale) => JSON.parse(readFileSync(new URL(`../locales/${locale}.json`, import.meta.url), 'utf8'))

test('按系统语言选择，中文各种写法都用简体中文', () => {
  assert.equal(pickLocale(['zh-CN']), 'zh-CN')
  assert.equal(pickLocale(['zh-Hans-CN', 'en-US']), 'zh-CN')
  assert.equal(pickLocale(['zh-TW']), 'zh-CN')
  assert.equal(pickLocale(['en-GB']), 'en')
})

test('不认识的语言回落到英文，跳过不认识的继续找', () => {
  assert.equal(pickLocale(['fr-FR', 'de']), 'en')
  assert.equal(pickLocale(['fr-FR', 'zh-CN']), 'zh-CN')
  assert.equal(pickLocale([]), 'en')
})

test('命令行指定的语言优先', () => {
  assert.equal(pickLocale(['zh-CN'], 'en'), 'en')
  assert.equal(pickLocale(['en-US'], 'zh-CN'), 'zh-CN')
  assert.equal(pickLocale(['zh-CN'], 'xx'), 'zh-CN')
})

test('各语言的文字键完全相同，没有空文字', () => {
  const keys = LOCALES.map((l) => Object.keys(load(l)).sort())
  for (const k of keys) assert.deepEqual(k, keys[0])
  for (const l of LOCALES) for (const [k, v] of Object.entries(load(l))) assert.ok(v.trim(), `${l} 的 ${k} 是空的`)
})

test('各语言里同一条文字的占位符相同', () => {
  const vars = (s) => [...s.matchAll(/\{(\w+)\}/g)].map((m) => m[1]).sort()
  const [first, ...rest] = LOCALES.map(load)
  for (const other of rest) for (const k of Object.keys(first)) assert.deepEqual(vars(other[k]), vars(first[k]), k)
})

test('填入变量，漏传的保留原样', () => {
  assert.equal(format('渲染 {ms} 毫秒', { ms: 12 }), '渲染 12 毫秒')
  assert.equal(format('{a} 和 {b}', { a: 1 }), '1 和 {b}')
})
