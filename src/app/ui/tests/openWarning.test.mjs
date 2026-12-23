// 打开照片的提示：解码层给的每一句在界面上都有对应的文字，英文界面不露出中文
import assert from 'node:assert/strict'
import { readFileSync, readdirSync } from 'node:fs'
import test from 'node:test'
import { LOCALES, format } from '../src/locale.ts'
import { openWarningMessage, openWarningText } from '../src/openWarning.ts'

const load = (locale) => JSON.parse(readFileSync(new URL(`../locales/${locale}.json`, import.meta.url), 'utf8'))
const translate = (locale) => {
  const table = load(locale)
  return (key, vars) => {
    assert.ok(table[key], `${locale} 没有 ${key}`)
    return format(table[key], vars)
  }
}

/** 解码层源码里所有给用户看的提示：推进 warnings 的句子，和当作 warning 返回的句子 */
function decoderWarnings() {
  const dir = new URL('../../../crates/shimmer-decode/src/worker/', import.meta.url)
  const found = new Set()
  for (const f of readdirSync(dir)) {
    if (!f.endsWith('.rs')) continue
    const source = readFileSync(new URL(f, dir), 'utf8')
    for (const re of [/warnings\s*\.push\(\s*(?:format!\(\s*)?"([^"]+)"/g, /Some\(\s*"([^"]*[\u4e00-\u9fff][^"]*)"/g, /const \w+: &str = "([^"]*[\u4e00-\u9fff][^"]*)"/g])
      for (const m of source.matchAll(re)) found.add(m[1])
  }
  return [...found]
}

test('解码层给的每一句都认识，中文界面显示的和它一样', () => {
  const all = decoderWarnings()
  assert.ok(all.length >= 6, `只找到 ${all.length} 句，查找的写法可能过时了`)
  const zh = translate('zh-CN')
  for (const template of all) {
    const text = template.replace('{}', '12')
    const m = openWarningMessage(text)
    assert.notEqual(m.key, 'open.warning.other', `不认识：${text}`)
    assert.equal(zh(m.key, m.vars), text)
  }
})

test('英文界面没有中文，数字带得过去', () => {
  const en = translate('en')
  const text = openWarningText(en, decoderWarnings().map((s) => s.replace('{}', '12')), '; ')
  assert.ok(!/[\u3000-\u9fff\uff00-\uffef]/.test(text), text)
  assert.ok(text.includes('12 data errors'))
})

test('不认识的句子用通用说明，几条只说一次，不露出原文', () => {
  for (const l of LOCALES) {
    const t = translate(l)
    assert.equal(openWarningText(t, ['以后才有的提示甲', '以后才有的提示乙'], '; '), load(l)['open.warning.other'])
  }
})
