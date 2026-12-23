// 把模型、文字和缩略图加载器交给组件。组件只通过这里拿到数据和动作，不直接碰后端（V7）。
import { createContext, useContext, useSyncExternalStore } from 'react'
import type { Translate } from '../i18n.ts'
import type { Locale } from '../locale.ts'
import type { AppModel, AppState } from '../model/app.ts'
import type { EditorModel, EditorState } from '../model/editor.ts'
import type { ExportModel, ExportState } from '../model/export.ts'
import type { Store } from '../model/store.ts'
import type { ThumbLoader } from '../model/thumbs.ts'

export interface Services {
  readonly app: AppModel
  readonly editor: EditorModel
  readonly exports: ExportModel
  readonly thumbs: ThumbLoader
  readonly t: Translate
  readonly locale: Locale
  readonly mac: boolean
}

export const ServicesContext = createContext<Services | null>(null)

export function useServices(): Services {
  const s = useContext(ServicesContext)
  if (!s) throw new Error('ServicesContext 没有提供')
  return s
}

export const useT = () => useServices().t

function useSlice<S extends object, T>(store: Store<S>, select: (s: S) => T): T {
  return useSyncExternalStore(store.subscribe, () => select(store.get()))
}

/** 订阅应用状态的一部分；select 要返回已有的对象或基本类型，不要每次新建 */
export function useApp<T>(select: (s: AppState) => T): T {
  return useSlice(useServices().app.store, select)
}

export function useEditor<T>(select: (s: EditorState) => T): T {
  return useSlice(useServices().editor.store, select)
}

export function useExport<T>(select: (s: ExportState) => T): T {
  return useSlice(useServices().exports.store, select)
}
