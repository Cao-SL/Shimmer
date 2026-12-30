// 自己画的控件（曲线、色轮）共用：一次拖动、一次连续按键各用一个合并键，合成一步撤销（规则同 SliderRow）；
// 拖动中显示本地的值，不等后端返回。
import { useEffect, useRef, useState } from 'react'
import { newGesture } from '../model/editor.ts'

const KEY_IDLE_MS = 700
/** 松手后最多再显示这么久本地的值：正常情况下后端的新值先到；修改失败时靠它回到实际的值 */
const SETTLE_MS = 1000

export function useGesture<T>(value: T, onChange: (v: T, gesture: string | null) => void, onGesture?: (active: boolean) => void) {
  const id = useRef<string | null>(null)
  const pointer = useRef(false)
  const keyTimer = useRef<ReturnType<typeof setTimeout> | null>(null)
  const settleTimer = useRef<ReturnType<typeof setTimeout> | null>(null)
  const [local, setLocal] = useState<{ readonly v: T } | null>(null)
  const clear = (t: typeof keyTimer) => {
    if (t.current) clearTimeout(t.current)
    t.current = null
  }
  useEffect(
    () => () => {
      clear(keyTimer)
      clear(settleTimer)
    },
    [],
  )
  // 值按内容比，每次渲染新建的对象不算变化
  const content = JSON.stringify(value)
  useEffect(() => {
    if (id.current === null) setLocal(null)
  }, [content])

  const settle = () => {
    clear(settleTimer)
    settleTimer.current = setTimeout(() => id.current === null && setLocal(null), SETTLE_MS)
  }
  const begin = (byPointer: boolean, gesture?: string) => {
    clear(keyTimer)
    if (id.current) return
    id.current = gesture ?? newGesture()
    pointer.current = byPointer
    if (byPointer) onGesture?.(true)
  }
  const end = () => {
    clear(keyTimer)
    if (!id.current) return
    id.current = null
    if (pointer.current) onGesture?.(false)
    pointer.current = false
    settle()
  }
  const send = (v: T) => {
    setLocal({ v })
    onChange(v, id.current)
  }
  return {
    /** 现在该显示的值 */
    shown: local ? local.v : value,
    begin,
    end,
    /** 拖动中的一步 */
    send,
    /** 按了一次方向键：停手一会儿后算结束 */
    key(v: T) {
      begin(false)
      send(v)
      keyTimer.current = setTimeout(end, KEY_IDLE_MS)
    },
    /** 单独的一次修改（按钮加点、删点、复位）。给了合并键时与用同一个键的上一次修改合成一步 */
    once(v: T, gesture: string | null = null) {
      end()
      setLocal({ v })
      onChange(v, gesture)
      settle()
    },
  }
}
