// 最小的状态容器：界面状态放在一个对象里，React 组件按需订阅其中一部分。
// 不引用 React（React 的钩子在 src/ui/hooks.ts），方便用 node --test 测模型。

export type Listener = () => void

export class Store<S extends object> {
  private state: S
  private readonly listeners = new Set<Listener>()

  constructor(initial: S) {
    this.state = initial
  }

  get(): S {
    return this.state
  }

  /** 浅合并；传函数时按当前状态计算 */
  set(patch: Partial<S> | ((s: S) => Partial<S>)) {
    const p = typeof patch === 'function' ? patch(this.state) : patch
    let changed = false
    for (const k of Object.keys(p) as (keyof S)[]) if (!Object.is(p[k], this.state[k])) changed = true
    if (!changed) return
    this.state = { ...this.state, ...p }
    for (const l of [...this.listeners]) l()
  }

  subscribe = (l: Listener) => {
    this.listeners.add(l)
    return () => void this.listeners.delete(l)
  }
}
