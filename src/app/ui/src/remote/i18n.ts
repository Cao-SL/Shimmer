// 远程调试的界面文字，单独放，发布版的界面包里没有（locales/remote.*.json，键相同由 tests/remote.test.mjs 检查）
import en from '../../locales/remote.en.json'
import zhCN from '../../locales/remote.zh-CN.json'
import { type Locale, format } from '../locale.ts'

export type RemoteKey = keyof typeof en
const messages: Record<Locale, Record<RemoteKey, string>> = { 'zh-CN': zhCN, en }

export const remoteText =
  (locale: Locale) =>
  (key: RemoteKey, vars?: Record<string, string | number>): string =>
    format(messages[locale][key], vars)
