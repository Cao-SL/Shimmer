// 选界面语言。不引用其他文件，方便用 node --test 直接测试
export const LOCALES = ['zh-CN', 'en'] as const
export type Locale = (typeof LOCALES)[number]

/**
 * 命令行指定的优先，其次按系统语言列表依次匹配；中文的各种写法都用简体中文，
 * 都不认识时用英文。
 */
export function pickLocale(preferred: readonly string[], forced?: string | null): Locale {
  for (const tag of forced ? [forced, ...preferred] : preferred) {
    const lower = tag.toLowerCase()
    if (lower === 'zh' || lower.startsWith('zh-')) return 'zh-CN'
    if (lower === 'en' || lower.startsWith('en-')) return 'en'
  }
  return 'en'
}

/** 把 {name} 换成变量值；没给的变量原样保留，方便发现漏传 */
export function format(template: string, vars?: Record<string, string | number>): string {
  return template.replace(/\{(\w+)\}/g, (whole, name: string) => (vars && name in vars ? String(vars[name]) : whole))
}
