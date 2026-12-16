// 界面文字。文字资源在 locales/，每种语言一个 JSON，键必须完全相同（tests/i18n.test.mjs 检查）
import en from '../locales/en.json'
import zhCN from '../locales/zh-CN.json'
import { type Locale, format } from './locale.ts'

export type MessageKey = keyof typeof en
export type Translate = (key: MessageKey, vars?: Record<string, string | number>) => string

const messages: Record<Locale, Record<MessageKey, string>> = { 'zh-CN': zhCN, en }

export function translator(locale: Locale): Translate {
  const table = messages[locale]
  return (key, vars) => format(table[key], vars)
}
