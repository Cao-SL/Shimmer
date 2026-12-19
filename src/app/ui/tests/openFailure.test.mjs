// node --test 运行。"这张照片打不开"的原因代码 → 各语言的一句话（CORE-20261216-02）
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { test } from 'node:test'
import { LOCALES } from '../src/locale.ts'
import { OPEN_FAILURE_REASONS, openFailureReason } from '../src/openFailure.ts'

const load = (locale) => JSON.parse(readFileSync(new URL(`../locales/${locale}.json`, import.meta.url), 'utf8'))

test('每个原因代码在每种语言里都有一句话', () => {
  for (const l of LOCALES) {
    const table = load(l)
    for (const r of OPEN_FAILURE_REASONS) assert.ok(table[`open.reason.${r}`]?.trim(), `${l} 缺 open.reason.${r}`)
  }
})

test('认识的代码原样用，不认识的和解码库的原文一律算 other', () => {
  assert.equal(openFailureReason('unsupported'), 'unsupported')
  assert.equal(openFailureReason('tooLarge'), 'tooLarge')
  assert.equal(openFailureReason('打不开（open，-2）：Unsupported file format or not RAW file'), 'other')
  assert.equal(openFailureReason(new Error('unsupported')), 'other')
  assert.equal(openFailureReason(undefined), 'other')
})
