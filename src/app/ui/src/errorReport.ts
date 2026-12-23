// 界面自己的程序错误记进本机日志：只记错误的种类和出错的位置（函数名、脚本文件名、行列号）。
// 错误的说明文字不记：里面可能带着照片名或路径（铁律 7）。
const FRAMES = 6
/** 一次运行最多记几条不同的；同一处反复出错只记一次，不把日志刷满 */
const LIMIT = 20

/** "at 函数 (http://…/index-abc.js:1:234)"（Chromium）和"函数@http://…/index-abc.js:1:234"（WebKit） */
const FRAME = /^\s*(?:at (?:(?<v8>[^()]+?) \()?|(?<webkit>[^@\s]*)@)\S*?(?<file>[\w.-]+\.(?:js|mjs|tsx?)):(?<line>\d+):(?<column>\d+)\)?$/

export function describeError(error: unknown): string {
  if (!(error instanceof Error)) return error === null ? 'null' : typeof error
  const name = /^[A-Za-z]\w{0,40}$/.test(error.name) ? error.name : 'Error'
  // Chromium 的堆栈开头是"种类: 说明文字"，说明可能有好几行：去掉它，只认后面的调用位置。WebKit 的没有这一段
  const stack = error.stack ?? ''
  const header = `: ${error.message}`
  const at = error.message ? stack.indexOf(header) : -1
  const frames = (at >= 0 ? stack.slice(at + header.length) : stack)
    .split('\n')
    .map((l) => FRAME.exec(l)?.groups)
    .filter((g) => g !== undefined)
    .slice(0, FRAMES)
    .map((g) => `${(g.v8 ?? g.webkit ?? '').replace(/[^\w$.<> ]/g, '').slice(0, 60) || '?'} ${g.file}:${g.line}:${g.column}`)
  return [name, ...frames].join(' < ')
}

/** 返回一个"记下这个错误"的函数，自己去重和限量 */
export function errorReporter(log: (message: string) => void): (kind: string, error: unknown) => void {
  const seen = new Set<string>()
  return (kind, error) => {
    const message = `界面出错（${kind}）：${describeError(error)}`
    if (seen.has(message) || seen.size >= LIMIT) return
    seen.add(message)
    log(message)
  }
}
